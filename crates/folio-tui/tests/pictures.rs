//! Pictures in a terminal: a small picture through each of the three ways
//! of showing one, and typeset math given its room in a line of cells.

use std::{collections::HashMap, fs, rc::Rc, sync::Arc};

use base64::Engine;
use folio_app::{Options, Session, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use folio_tui::{
    colour::{Depth, Rgb},
    grid::{Grid, Style},
    paint::{Frame, Painter},
    palette::Theme,
    pictures::{self, Canvas, Graphics, Placement},
    screen::Screen,
};
use folio_typst::{Picture, Renderer};
use tempfile::TempDir;

/// A small picture: six colours in stripes, a corner of it seen through.
/// (Each part of each colour is a whole number of hundredths, which is
/// how sixel says colours: what comes back is then what went in.)
fn stripes(width: u32, height: u32) -> Picture {
    let colours = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [51, 102, 153],
        [204, 204, 0],
        [0, 0, 0],
    ];
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let [red, green, blue] = colours[((x + 2 * y) % 6) as usize];
            let alpha = if x == 0 && y == 0 { 0 } else { 255 };
            rgba.extend([red, green, blue, alpha]);
        }
    }
    Picture {
        width,
        height,
        rgba,
        baseline: None,
    }
}

/// The ground the picture is set on: a colour sixel can say exactly.
const GROUND: Rgb = Rgb(102, 51, 255);

/// The picture on a canvas of four cells by two, each five pixels by
/// seven: with a margin of the ground round it.
fn canvas() -> Canvas {
    Canvas::of(5, &stripes(17, 11), (4, 2), (5, 7), (2, 1), GROUND)
}

/// What the canvas ought to hold at a pixel.
fn expected(x: usize, y: usize) -> Rgb {
    let picture = stripes(17, 11);
    let inside = (2..19).contains(&x) && (1..12).contains(&y);
    if !inside || (x, y) == (2, 1) {
        return GROUND;
    }
    let at = ((y - 1) * 17 + (x - 2)) * 4;
    Rgb(picture.rgba[at], picture.rgba[at + 1], picture.rgba[at + 2])
}

#[test]
fn a_picture_set_on_cells_is_the_picture_over_its_ground() {
    let canvas = canvas();
    assert_eq!((canvas.width, canvas.height), (20, 14));
    for y in 0..14 {
        for x in 0..20 {
            assert_eq!(canvas.pixel(x, y), expected(x, y), "at {x},{y}");
        }
    }
}

#[test]
fn kitty_is_given_the_picture_in_pieces_and_shows_the_rows_in_sight() {
    let canvas = canvas();
    let sent = pictures::kitty_send(canvas.id, canvas.width, canvas.height, &canvas.rgba);
    // Each piece is an escape sequence of its own; put together again and
    // read back, they are the canvas.
    let mut encoded = String::new();
    let pieces: Vec<&str> = sent.split_inclusive("\x1b\\").collect();
    for (index, piece) in pieces.iter().enumerate() {
        let (said, data) = piece
            .strip_prefix("\x1b_G")
            .and_then(|piece| piece.strip_suffix("\x1b\\"))
            .and_then(|piece| piece.split_once(';'))
            .expect("a piece of a picture");
        let keys: HashMap<&str, &str> = said
            .split(',')
            .filter_map(|key| key.split_once('='))
            .collect();
        let last = index + 1 == pieces.len();
        assert_eq!(keys["m"], if last { "0" } else { "1" });
        if index == 0 {
            assert_eq!((keys["a"], keys["f"], keys["i"]), ("t", "32", "5"));
            assert_eq!((keys["s"], keys["v"]), ("20", "14"));
        }
        assert!(data.len() <= 4096);
        encoded.push_str(data);
    }
    let back = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    assert_eq!(back, canvas.rgba);

    // A larger one takes several pieces.
    let large = Canvas::of(6, &stripes(90, 60), (20, 10), (5, 7), (0, 0), GROUND);
    let sent = pictures::kitty_send(large.id, large.width, large.height, &large.rgba);
    assert!(sent.matches("\x1b_G").count() > 4);
    assert_eq!(sent.matches("m=0;").count(), 1);

    // On screen: sent once, and put where it is; then, with its first row
    // off the top, only put again, the rows in sight of it.
    let canvas = Rc::new(canvas);
    let mut painter = Painter::new(Depth::True);
    let how = Graphics::Kitty;
    let wrote = painted(&mut painter, how, Some((&canvas, (3, 2), 0..2)));
    assert_eq!(wrote.matches("a=t,").count(), 1);
    let put = "\x1b[3;4H\x1b_Ga=p,q=2,i=5,p=1,x=0,y=0,w=20,h=14,c=4,r=2,C=1\x1b\\";
    assert!(wrote.contains(put), "{wrote:?}");
    let wrote = painted(&mut painter, how, Some((&canvas, (3, 2), 1..2)));
    assert!(!wrote.contains("a=t,"));
    assert!(wrote.contains("\x1b_Ga=d,q=2,d=a\x1b\\"));
    let put = "\x1b[3;4H\x1b_Ga=p,q=2,i=5,p=1,x=0,y=7,w=20,h=7,c=4,r=1,C=1\x1b\\";
    assert!(wrote.contains(put), "{wrote:?}");
    // Where nothing has moved, nothing is said of pictures.
    let wrote = painted(&mut painter, how, Some((&canvas, (3, 2), 1..2)));
    assert!(!wrote.contains("\x1b_G"), "{wrote:?}");
}

/// A sixel picture read back into pixels: how wide, how tall, and each
/// pixel's colour, or nothing where no colour was drawn.
fn read_sixel(said: &str) -> (usize, usize, Vec<Option<Rgb>>) {
    let body = said
        .strip_prefix("\x1bP")
        .and_then(|said| said.strip_suffix("\x1b\\"))
        .expect("a device control string");
    let (_, body) = body.split_once('q').expect("that it is sixels");
    let bytes = body.as_bytes();
    let mut at = 0;
    // A number, where one is written.
    let number = |at: &mut usize| -> Option<usize> {
        let from = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        body[from..*at].parse().ok()
    };
    let (mut width, mut height) = (0, 0);
    let mut pixels: Vec<Option<Rgb>> = Vec::new();
    let mut colours: HashMap<usize, Rgb> = HashMap::new();
    let (mut colour, mut x, mut band, mut times) = (0, 0, 0, 1);
    while at < bytes.len() {
        let byte = bytes[at];
        at += 1;
        match byte {
            // How large it is: the shape of a pixel, then wide and tall.
            b'"' => {
                let mut said = Vec::new();
                while let Some(part) = number(&mut at) {
                    said.push(part);
                    if bytes.get(at) != Some(&b';') {
                        break;
                    }
                    at += 1;
                }
                (width, height) = (said[2], said[3]);
                pixels = vec![None; width * height];
            }
            // A colour: what it is, in hundredths, or that it is next.
            b'#' => {
                colour = number(&mut at).expect("which colour");
                if bytes.get(at) == Some(&b';') {
                    let mut parts = Vec::new();
                    while bytes.get(at) == Some(&b';') {
                        at += 1;
                        parts.push(number(&mut at).expect("a part of a colour"));
                    }
                    assert_eq!(parts[0], 2, "said as red, green and blue");
                    let part = |hundredths: usize| ((hundredths * 255 + 50) / 100) as u8;
                    colours.insert(colour, Rgb(part(parts[1]), part(parts[2]), part(parts[3])));
                }
            }
            b'!' => times = number(&mut at).expect("how many times"),
            b'$' => x = 0,
            b'-' => (x, band) = (0, band + 1),
            b'?'..=b'~' => {
                let six = byte - b'?';
                for _ in 0..std::mem::replace(&mut times, 1) {
                    for bit in 0..6 {
                        let y = band * 6 + bit;
                        if six & (1 << bit) != 0 && x < width && y < height {
                            pixels[y * width + x] = Some(colours[&colour]);
                        }
                    }
                    x += 1;
                }
            }
            other => panic!("{:?} is not sixel", other as char),
        }
    }
    (width, height, pixels)
}

#[test]
fn a_sixel_picture_read_back_is_the_same_pixels() {
    let canvas = canvas();
    let said = pictures::sixel(canvas.width, canvas.height, &canvas.rgba);
    // (What is not drawn on is left as it was: the picture is fourteen
    // pixels tall, which is not a whole number of sixes.)
    assert!(said.starts_with("\x1bP0;1;0q\"1;1;20;14#0;2;"));
    assert!(said.is_ascii());
    let (width, height, pixels) = read_sixel(&said);
    assert_eq!((width, height), (20, 14));
    for y in 0..14 {
        for x in 0..20 {
            assert_eq!(pixels[y * 20 + x], Some(expected(x, y)), "at {x},{y}");
        }
    }
    // Runs of one colour are said as a count: a plain ground is short.
    let plain = Canvas::of(7, &stripes(1, 1), (8, 2), (5, 6), (0, 0), GROUND);
    let said = pictures::sixel(plain.width, plain.height, &plain.rgba);
    assert_eq!(
        said,
        "\x1bP0;1;0q\"1;1;40;12#0;2;40;20;100#0!40~-#0!40~\x1b\\"
    );

    // On screen it is drawn where it is, after the cells it is over; left
    // alone while nothing under it changes; and when it has gone, the
    // cells it was over are written again.
    let canvas = Rc::new(canvas);
    let mut painter = Painter::new(Depth::True);
    let how = Graphics::Sixel;
    let wrote = painted(&mut painter, how, Some((&canvas, (3, 2), 0..2)));
    let drawn = wrote
        .find("\x1b[3;4H\x1bP0;1;0q\"1;1;20;14")
        .expect("the picture");
    assert!(wrote[..drawn].contains("\x1b[2J"));
    let wrote = painted(&mut painter, how, Some((&canvas, (3, 2), 0..2)));
    assert!(!wrote.contains("\x1bP"), "{wrote:?}");
    // Its second row only, a row further up: seven pixels of it.
    let wrote = painted(&mut painter, how, Some((&canvas, (3, 1), 1..2)));
    assert!(wrote.contains("\x1b[2;4H\x1bP0;1;0q\"1;1;20;7"));
    // (The row it has left is written again, to wipe it.)
    assert!(wrote.contains("\x1b[3;4H"), "{wrote:?}");
    let gone = painted(&mut painter, how, None);
    assert!(
        !gone.contains("\x1bP") && gone.contains("\x1b[2;4H"),
        "{gone:?}"
    );
}

#[test]
fn half_blocks_draw_two_pixels_to_a_cell() {
    // With half blocks a cell is one pixel across and two down.
    let picture = stripes(6, 5);
    let canvas = Canvas::of(1, &picture, (6, 3), (1, 2), (0, 0), GROUND);
    let placement = Placement {
        canvas: Rc::new(canvas),
        x: 1,
        y: 1,
        rows: 0..3,
    };
    let blank = Style::new(Rgb(1, 1, 1), Rgb(2, 2, 2));
    let mut grid = Grid::new(8, 5, blank);
    pictures::blocks(&mut grid, &placement);
    let pixel = |x: usize, y: usize| -> Rgb {
        let at = (y * 6 + x) * 4;
        match (x, y) {
            // (The corner that is seen through, and the row under the
            // picture's last, are the ground.)
            (0, 0) | (_, 5) => GROUND,
            _ => Rgb(picture.rgba[at], picture.rgba[at + 1], picture.rgba[at + 2]),
        }
    };
    for row in 0..3 {
        for column in 0..6 {
            let cell = grid.cell(1 + column, 1 + row).unwrap();
            assert_eq!(cell.ch, '\u{2580}');
            let wanted = (pixel(column, row * 2), pixel(column, row * 2 + 1));
            assert_eq!((cell.style.fg, cell.style.bg), wanted, "at {column},{row}");
        }
    }
    // Nothing is drawn beside it.
    assert_eq!(grid.row_text(0), "");
    assert_eq!(grid.cell(0, 1).unwrap().ch, ' ');
    assert_eq!(grid.cell(7, 1).unwrap().ch, ' ');
    // A terminal is written them as cells like any others.
    let wrote = grid.changes(None, folio_tui::grid::Pen::new(Depth::True));
    assert!(
        wrote.contains("\x1b[0;38;2;0;255;0;48;2;51;102;153m\u{2580}"),
        "{wrote:?}"
    );
}

/// A canvas, the cell its first row in sight is at, and which of its rows
/// are in sight.
type Put<'a> = (&'a Rc<Canvas>, (usize, usize), std::ops::Range<usize>);

/// What is written for a frame with nothing on it but one picture (or
/// none): these rows of a canvas, at a cell.
fn painted(painter: &mut Painter, graphics: Graphics, picture: Option<Put<'_>>) -> String {
    let grid = Grid::new(12, 6, Style::new(Rgb(200, 200, 200), Rgb(0, 0, 0)));
    let pictures: Vec<Placement> = picture
        .into_iter()
        .map(|(canvas, (x, y), rows)| Placement {
            canvas: canvas.clone(),
            x,
            y,
            rows,
        })
        .collect();
    painter.paint(Frame {
        graphics,
        grid: &grid,
        pictures: &pictures,
        cursor: None,
        dropped: Vec::new(),
    })
}

/// A vault holding one note, open.
fn workspace(text: &str) -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    fs::write(dir.path().join("note.md"), text).unwrap();
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let workspace = Workspace::open(session, "note.md", options).unwrap();
    (dir, workspace)
}

const MATH: &str = "Energy is $E = mc^2$ here.\n\n$$\nx^2 + y^2\n$$\n\nlast\n";

#[test]
fn math_in_a_line_is_given_room_in_cells_and_its_picture_put_there() {
    let (dir, mut ws) = workspace(MATH);
    ws.feed("G");
    let renderer = Renderer::new(Some(dir.path()), || {});
    let mut screen = Screen::new(renderer, 80, 20, Graphics::Kitty, (10, 20));
    screen.layout_complete(&mut ws.view());
    let (left, width) = screen.text_columns();
    let grid = screen.grid();
    // The line is its words with room between them where the math was
    // written, and none of the math as it is written.
    let row = grid.row_text(0);
    assert!(
        row.contains("Energy is ") && row.contains(" here."),
        "{row}"
    );
    assert!(!row.contains('$') && !row.contains("mc"), "{row}");
    let (from, to) = (row.find("is ").unwrap() + 3, row.find(" here.").unwrap());
    let room = to - from;
    assert!((4..=12).contains(&room), "room for {room} cells");

    // Its picture is there: as many cells wide as the room, and (being no
    // taller than a row of text) on the line's own row.
    let placements = screen.placements();
    assert_eq!(placements.len(), 2, "the math in the line, and the block");
    let inline = &placements[0];
    assert_eq!(inline.cells(), [from, 0, to, 1]);
    assert_eq!(inline.canvas.width, room * 10);
    assert_eq!(inline.canvas.height, 20);
    // It is the colour of text on the colour of the page.
    let theme = Theme::dark();
    let pixels = (0..inline.canvas.width).map(|x| inline.canvas.pixel(x, 12));
    let inked = pixels.filter(|pixel| *pixel != theme.background).count();
    assert!(inked > 10, "something is drawn on it");
    assert_eq!(inline.canvas.pixel(0, 0), theme.background);

    // Math on lines of its own is one picture, in the middle of the text,
    // with the lines it was written on folded away under it.
    let block = &placements[1];
    let [block_left, block_top, block_right, block_bottom] = block.cells();
    assert_eq!(block_top, 2);
    let middle = (block_left + block_right) as f32 / 2.0;
    assert!((middle - (left + width / 2) as f32).abs() <= 1.0);
    assert!(!grid.text().contains("x^2"));
    let (last_x, last_y) = grid.find("last").unwrap();
    assert_eq!((last_x, last_y), (left, block_bottom + 1));

    // With the cursor in the math, the line is as written and the picture
    // has room of its own under it.
    ws.feed("gg3w");
    screen.layout_complete(&mut ws.view());
    assert!(
        screen
            .grid()
            .row_text(0)
            .contains("Energy is $E = mc^2$ here.")
    );
    let under = &screen.placements()[0];
    assert_eq!(under.cells()[1], 1);
    assert_eq!(under.canvas.pixel(0, 0), theme.panel);
    ws.shutdown().unwrap();
}

#[test]
fn each_way_of_showing_pictures_shows_the_same_note_its_own_way() {
    let (dir, mut ws) = workspace(MATH);
    ws.feed("G");
    let frame = |graphics: Graphics, ws: &mut Workspace| {
        let renderer = Renderer::new(Some(dir.path()), || {});
        let mut screen = Screen::new(renderer, 80, 24, graphics, (10, 20));
        screen.layout_complete(&mut ws.view());
        let wrote = Painter::new(Depth::True).frame(&mut screen);
        (screen.grid().text(), screen.placements().len(), wrote)
    };
    // The kitty protocol: each picture given once, and put on screen.
    let (text, pictures, wrote) = frame(Graphics::Kitty, &mut ws);
    assert!(!text.contains('$') && pictures == 2);
    assert_eq!(wrote.matches("\x1b_Ga=t,").count(), 2);
    assert_eq!(wrote.matches("\x1b_Ga=p,").count(), 2);
    // Sixels: each drawn where it is.
    let (text, pictures, wrote) = frame(Graphics::Sixel, &mut ws);
    assert!(!text.contains('$') && pictures == 2);
    assert_eq!(wrote.matches("\x1bP0;1;0q").count(), 2);
    assert!(!wrote.contains("\x1b_G"));
    // Half blocks: the block of math is cells of the grid like any other;
    // math in a line would be rows tall, and is left as written.
    let (text, pictures, wrote) = frame(Graphics::Blocks, &mut ws);
    assert_eq!(pictures, 0);
    assert!(text.contains("Energy is $E = mc^2$ here."), "{text}");
    assert!(text.contains('\u{2580}') && !text.contains("x^2"), "{text}");
    assert!(!wrote.contains("\x1bP") && !wrote.contains("\x1b_G"));
    // None: everything is as it is written.
    let (text, pictures, _) = frame(Graphics::None, &mut ws);
    assert_eq!(pictures, 0);
    assert!(
        text.contains("$E = mc^2$") && text.contains("x^2 + y^2"),
        "{text}"
    );
    assert!(!text.contains('\u{2580}'));
    ws.shutdown().unwrap();
}

#[test]
fn a_picture_under_a_list_or_scrolled_away_is_not_left_on_screen() {
    let tall_math =
        "Energy is $E = mc^2$ here.\n\n$$\n\\sum_{i=1}^{n} \\frac{a_i}{b_i}\n$$\n\nlast\n";
    let (dir, mut ws) = workspace(tall_math);
    ws.feed("G");
    let renderer = Renderer::new(Some(dir.path()), || {});
    let mut screen = Screen::new(renderer, 80, 24, Graphics::Kitty, (10, 20));
    screen.layout_complete(&mut ws.view());
    let mut painter = Painter::new(Depth::True);
    painter.frame(&mut screen);
    assert_eq!(screen.placements().len(), 2);
    // A list comes up over the note: the picture it is over is taken off
    // the screen, and nothing is put back under it.
    ws.feed("<Space>f");
    screen.layout(&mut ws.view());
    assert_eq!(screen.placements().len(), 1);
    let wrote = painter.frame(&mut screen);
    assert!(wrote.contains("\x1b_Ga=d,q=2,d=a\x1b\\"));
    assert_eq!(wrote.matches("\x1b_Ga=p,").count(), 1);
    // When it has gone they are put back, without being sent again.
    ws.feed("<Esc>");
    screen.layout(&mut ws.view());
    let wrote = painter.frame(&mut screen);
    assert_eq!(wrote.matches("\x1b_Ga=p,").count(), 2);
    assert!(!wrote.contains("a=t,"));

    // Scrolled so that the block is part-way off the top, only the rows
    // of it in sight are shown; scrolled away, it is gone.
    let tall = screen.placements()[1].canvas.rows;
    assert!(tall >= 2, "a block of math two rows tall or more");
    screen.scroll_by(&mut ws.view(), 3);
    let shown = screen.placements();
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].y, shown[0].rows.clone()), (0, 1..tall));
    let wrote = painter.frame(&mut screen);
    let cell = shown_height(&wrote);
    assert_eq!(cell, Some(((tall - 1) * 20, tall - 1)));
    screen.scroll_by(&mut ws.view(), 40);
    assert!(screen.placements().is_empty());
    let wrote = painter.frame(&mut screen);
    assert!(wrote.contains("\x1b_Ga=d,q=2,d=a\x1b\\") && !wrote.contains("a=p,"));
    ws.shutdown().unwrap();
}

/// How many pixels of a picture, and how many rows of cells, the one
/// placement in what was written shows.
fn shown_height(wrote: &str) -> Option<(usize, usize)> {
    let said = wrote.split("\x1b_Ga=p,").nth(1)?.split("\x1b\\").next()?;
    let key = |name: &str| -> Option<usize> {
        let found = said.split(',').find_map(|key| key.strip_prefix(name))?;
        found.parse().ok()
    };
    Some((key("h=")?, key("r=")?))
}
