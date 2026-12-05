//! Shows typeset math, Typst blocks and note images in a terminal, with the
//! best method that the terminal supports. [`Graphics`] selects the kitty
//! protocol, sixel or half blocks. Each picture is first set on a [`Canvas`] of
//! whole cells, with the background filled in. A canvas goes on screen and off
//! screen one cell at a time, as text does.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use base64::Engine;
use folio_typst::Picture;

use crate::{
    colour::Rgb,
    grid::{Grid, Style},
};

/// Picture method of the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Graphics {
    Kitty,
    Sixel,
    /// Two pixels per cell, with half-block characters.
    Blocks,
    /// No pictures: all text shows as written.
    None,
}

impl Graphics {
    /// Returns the mode for a name: `kitty`, `sixel`, `blocks` or `none`.
    pub fn named(name: &str) -> Option<Graphics> {
        match name.to_lowercase().as_str() {
            "kitty" => Some(Graphics::Kitty),
            "sixel" => Some(Graphics::Sixel),
            "blocks" | "half-blocks" | "halfblocks" => Some(Graphics::Blocks),
            "none" | "off" => Some(Graphics::None),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Graphics::Kitty => "kitty",
            Graphics::Sixel => "sixel",
            Graphics::Blocks => "blocks",
            Graphics::None => "none",
        }
    }
}

/// A picture set on a whole number of cells, over the background colour.
#[derive(Debug, PartialEq, Eq)]
pub struct Canvas {
    /// Canvas id, by which a kitty terminal identifies the stored picture.
    pub id: u32,
    pub cols: usize,
    pub rows: usize,
    /// Size in pixels.
    pub width: usize,
    pub height: usize,
    /// Pixels, four bytes each, all fully opaque.
    pub rgba: Vec<u8>,
}

impl Canvas {
    /// Sets `picture` on a canvas of `cols` by `rows` cells, `cell` pixels
    /// each, with its top left at offset `at`.
    pub fn of(
        id: u32,
        picture: &Picture,
        (cols, rows): (usize, usize),
        cell: (usize, usize),
        at: (i64, i64),
        ground: Rgb,
    ) -> Canvas {
        let (width, height) = (cols * cell.0, rows * cell.1);
        let mut rgba = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            rgba.extend([ground.0, ground.1, ground.2, 255]);
        }
        let (wide, tall) = (picture.width as i64, picture.height as i64);
        for row in 0..tall {
            let y = at.1 + row;
            if y < 0 || y >= height as i64 {
                continue;
            }
            for column in 0..wide {
                let x = at.0 + column;
                if x < 0 || x >= width as i64 {
                    continue;
                }
                let from = ((row * wide + column) * 4) as usize;
                let Some(pixel) = picture.rgba.get(from..from + 4) else {
                    continue;
                };
                let to = (y as usize * width + x as usize) * 4;
                let alpha = pixel[3] as u32;
                for part in 0..3 {
                    let under = rgba[to + part] as u32;
                    let over = pixel[part] as u32;
                    rgba[to + part] = ((over * alpha + under * (255 - alpha) + 127) / 255) as u8;
                }
            }
        }
        Canvas {
            id,
            cols,
            rows,
            width,
            height,
            rgba,
        }
    }

    /// Returns the colour of the pixel at `x`, `y`.
    pub fn pixel(&self, x: usize, y: usize) -> Rgb {
        let at = (y * self.width + x) * 4;
        Rgb(self.rgba[at], self.rgba[at + 1], self.rgba[at + 2])
    }

    /// Returns the height of a cell, in pixels.
    pub fn cell_height(&self) -> usize {
        self.height / self.rows.max(1)
    }

    pub fn cell_width(&self) -> usize {
        self.width / self.cols.max(1)
    }
}

/// A canvas on screen: the screen cell of its first visible row, and the range
/// of visible rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub canvas: Rc<Canvas>,
    /// Screen cell of the first visible row.
    pub x: usize,
    pub y: usize,
    /// Visible rows of the canvas.
    pub rows: std::ops::Range<usize>,
}

impl Placement {
    /// Returns the screen cells that it covers as left, top, right, bottom,
    /// with right and bottom exclusive.
    pub fn cells(&self) -> [usize; 4] {
        [
            self.x,
            self.y,
            self.x + self.canvas.cols,
            self.y + self.rows.len(),
        ]
    }
}

/// Canvas cache key: picture address, offset on the canvas, canvas size in
/// cells, and background colour.
type CanvasKey = (usize, (i64, i64), (usize, usize), Rgb);

/// Cache of shown canvases, to avoid a new canvas and a new terminal upload for
/// each frame.
#[derive(Default)]
pub struct Canvases {
    made: HashMap<CanvasKey, (Rc<Canvas>, Arc<Picture>, u64)>,
    next: u32,
    frame: u64,
    /// Ids of canvases released since the last `take_dropped`, for removal from
    /// a kitty terminal.
    dropped: Vec<u32>,
}

/// Number of frames without display before the cache releases a canvas.
const KEPT_FOR: u64 = 240;

impl Canvases {
    /// Returns the canvas of `picture` with this placement, and makes it if it
    /// is not in the cache.
    pub fn canvas(
        &mut self,
        picture: &Arc<Picture>,
        size: (usize, usize),
        cell: (usize, usize),
        at: (i64, i64),
        ground: Rgb,
    ) -> Rc<Canvas> {
        // The cache holds the `Arc` of the picture, so its address stays unique
        // while the key uses it.
        let key = (Arc::as_ptr(picture) as usize, at, size, ground);
        let frame = self.frame;
        if let Some((canvas, _, used)) = self.made.get_mut(&key) {
            *used = frame;
            return canvas.clone();
        }
        self.next += 1;
        let canvas = Rc::new(Canvas::of(self.next, picture, size, cell, at, ground));
        self.made
            .insert(key, (canvas.clone(), picture.clone(), frame));
        canvas
    }

    /// Counts a frame and releases each canvas that is not shown for
    /// [`KEPT_FOR`] frames.
    pub fn frame_done(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        let dropped = &mut self.dropped;
        self.made.retain(|_, (canvas, _, used)| {
            let keep = frame - *used < KEPT_FOR;
            if !keep {
                dropped.push(canvas.id);
            }
            keep
        });
    }

    /// Releases every canvas, for a change of cell size or colours.
    pub fn clear(&mut self) {
        let ids = self.made.values().map(|(canvas, ..)| canvas.id);
        self.dropped.extend(ids);
        self.made.clear();
    }

    /// Returns and clears the ids of canvases released since the last call.
    pub fn take_dropped(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.dropped)
    }
}

/// Maximum bytes of picture data in one kitty escape sequence, from the
/// protocol.
const KITTY_CHUNK: usize = 4096;

/// Returns the kitty sequences that store a picture in the terminal, as base64
/// in chunks of [`KITTY_CHUNK`] bytes. The picture stays hidden until
/// [`kitty_place`].
pub fn kitty_send(id: u32, width: usize, height: usize, rgba: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(rgba);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / KITTY_CHUNK * 16 + 64);
    let mut pieces = encoded.as_bytes().chunks(KITTY_CHUNK).peekable();
    let mut first = true;
    while let Some(piece) = pieces.next() {
        let more = u8::from(pieces.peek().is_some());
        match first {
            // `q=2` suppresses all replies, because the program reads a reply
            // as keys.
            true => out.push_str(&format!(
                "\x1b_Ga=t,q=2,f=32,i={id},s={width},v={height},m={more};"
            )),
            false => out.push_str(&format!("\x1b_Gm={more};")),
        }
        // Base64 is ASCII, so the conversion from bytes cannot fail.
        out.push_str(std::str::from_utf8(piece).unwrap_or_default());
        out.push_str("\x1b\\");
        first = false;
    }
    out
}

/// Returns a sequence that shows pixel rows `top` to `top + tall` of a stored
/// picture over `cols` by `rows` cells. The picture starts at the cursor, and
/// the cursor does not move.
pub fn kitty_place(
    id: u32,
    placement: u32,
    (width, top, tall): (usize, usize, usize),
    (cols, rows): (usize, usize),
) -> String {
    format!(
        "\x1b_Ga=p,q=2,i={id},p={placement},x=0,y={top},w={width},h={tall},c={cols},r={rows},C=1\x1b\\"
    )
}

/// Returns the sequence that removes all pictures from the screen. The terminal
/// keeps the stored pictures.
pub fn kitty_clear() -> &'static str {
    "\x1b_Ga=d,q=2,d=a\x1b\\"
}

/// Returns the sequence that deletes the stored picture `id` from the terminal.
pub fn kitty_forget(id: u32) -> String {
    format!("\x1b_Ga=d,q=2,d=I,i={id}\x1b\\")
}

/// Returns `rgba` as a sixel sequence to draw at the cursor, with the alpha
/// byte ignored. A picture with more than 256 colours gets the nearest 256.
pub fn sixel(width: usize, height: usize, rgba: &[u8]) -> String {
    let (palette, pixels) = quantize(width, height, rgba);
    // `P2=1` leaves undrawn pixels unchanged, so a height that is not a
    // multiple of six paints nothing below the picture.
    let mut out = format!("\x1bP0;1;0q\"1;1;{width};{height}");
    for (index, colour) in palette.iter().enumerate() {
        // Sixel colour components are percentages.
        let part = |part: u8| (part as u32 * 100 + 127) / 255;
        out.push_str(&format!(
            "#{index};2;{};{};{}",
            part(colour.0),
            part(colour.1),
            part(colour.2)
        ));
    }
    let mut used = vec![false; palette.len()];
    for band in 0..height.div_ceil(6) {
        // `-` goes between bands only: a `-` after the last band adds a row.
        if band > 0 {
            out.push('-');
        }
        let rows = band * 6..(band * 6 + 6).min(height);
        used.fill(false);
        for &pixel in &pixels[rows.start * width..rows.end * width] {
            used[pixel as usize] = true;
        }
        let mut drawn = false;
        for (colour, _) in used.iter().enumerate().filter(|(_, used)| **used) {
            // `$` returns to the left edge of the band before each colour.
            if drawn {
                out.push('$');
            }
            drawn = true;
            out.push_str(&format!("#{colour}"));
            let mut run: Option<(u8, usize)> = None;
            for x in 0..width {
                let mut six = 0u8;
                for (bit, y) in rows.clone().enumerate() {
                    if pixels[y * width + x] as usize == colour {
                        six |= 1 << bit;
                    }
                }
                match &mut run {
                    Some((same, count)) if *same == six => *count += 1,
                    _ => {
                        if let Some(run) = run.take() {
                            sixel_run(&mut out, run);
                        }
                        run = Some((six, 1));
                    }
                }
            }
            // Omit the final run with no pixels of this colour.
            if let Some(run) = run.filter(|(six, _)| *six != 0) {
                sixel_run(&mut out, run);
            }
        }
    }
    out.push_str("\x1b\\");
    out
}

/// Writes a run of one sixel: literal for up to three, else a `!` repeat count.
fn sixel_run(out: &mut String, (six, count): (u8, usize)) {
    let character = (b'?' + six) as char;
    match count {
        0 => {}
        1..=3 => (0..count).for_each(|_| out.push(character)),
        _ => out.push_str(&format!("!{count}{character}")),
    }
}

/// Returns at most 256 colours for a picture, and the palette index of each
/// pixel.
fn quantize(width: usize, height: usize, rgba: &[u8]) -> (Vec<Rgb>, Vec<u8>) {
    let count = width * height;
    let pixel = |at: usize| {
        let from = at * 4;
        match rgba.get(from..from + 3) {
            Some(parts) => Rgb(parts[0], parts[1], parts[2]),
            None => Rgb(0, 0, 0),
        }
    };
    // Group colours by their top bits, from all eight down, until 256 groups or
    // fewer remain.
    for bits in [8u32, 6, 5, 4, 3] {
        let shift = 8 - bits;
        let key = |colour: Rgb| {
            ((colour.0 as u32 >> shift) << 16)
                | ((colour.1 as u32 >> shift) << 8)
                | (colour.2 as u32 >> shift)
        };
        let mut lots: HashMap<u32, (usize, [u64; 3], u64)> = HashMap::new();
        let mut too_many = false;
        for at in 0..count {
            let colour = pixel(at);
            let next = lots.len();
            let lot = lots.entry(key(colour)).or_insert((next, [0; 3], 0));
            lot.1[0] += colour.0 as u64;
            lot.1[1] += colour.1 as u64;
            lot.1[2] += colour.2 as u64;
            lot.2 += 1;
            if lots.len() > 256 {
                too_many = true;
                break;
            }
        }
        if too_many && bits > 3 {
            continue;
        }
        // Three bits each allow 512 groups, so the fallback drops a bit of
        // blue, the least visible loss.
        if too_many {
            return quantize_coarsely(count, pixel);
        }
        let mut palette = vec![Rgb(0, 0, 0); lots.len()];
        for (index, sum, members) in lots.values() {
            let mean = |sum: u64| ((sum + members / 2) / (*members).max(1)) as u8;
            palette[*index] = Rgb(mean(sum[0]), mean(sum[1]), mean(sum[2]));
        }
        let pixels = (0..count).map(|at| lots[&key(pixel(at))].0 as u8).collect();
        return (palette, pixels);
    }
    quantize_coarsely(count, pixel)
}

/// Maps each pixel to a fixed palette of 256 colours: three bits red, three
/// green, two blue.
fn quantize_coarsely(count: usize, pixel: impl Fn(usize) -> Rgb) -> (Vec<Rgb>, Vec<u8>) {
    let key = |colour: Rgb| (colour.0 >> 5 << 5) | (colour.1 >> 5 << 2) | (colour.2 >> 6);
    let palette = (0..=255u8)
        .map(|index| {
            let (red, green, blue) = (index >> 5, index >> 2 & 7, index & 3);
            Rgb(red * 36 + 2, green * 36 + 2, blue * 85)
        })
        .collect();
    (palette, (0..count).map(|at| key(pixel(at))).collect())
}

/// Draws visible canvas rows into `grid` as upper half blocks: foreground is
/// the upper pixel, background the lower. The canvas has one pixel per cell
/// across and two per cell down.
pub fn blocks(grid: &mut Grid, placement: &Placement) {
    let canvas = &placement.canvas;
    for (down, row) in placement.rows.clone().enumerate() {
        for column in 0..canvas.cols.min(canvas.width) {
            let upper = canvas.pixel(column, row * 2);
            let lower = match row * 2 + 1 < canvas.height {
                true => canvas.pixel(column, row * 2 + 1),
                false => upper,
            };
            let style = Style::new(upper, lower);
            grid.set(placement.x + column, placement.y + down, '\u{2580}', style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn picture(width: u32, height: u32, colour: impl Fn(u32, u32) -> [u8; 4]) -> Picture {
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                rgba.extend(colour(x, y));
            }
        }
        Picture {
            width,
            height,
            rgba,
            baseline: None,
        }
    }

    #[test]
    fn a_picture_is_set_on_whole_cells_over_what_is_behind_it() {
        let small = picture(2, 2, |x, y| match (x, y) {
            (1, 1) => [255, 255, 255, 128],
            _ => [200, 0, 0, 255],
        });
        let ground = Rgb(0, 0, 100);
        let canvas = Canvas::of(7, &small, (2, 1), (3, 4), (1, 1), ground);
        assert_eq!((canvas.width, canvas.height, canvas.id), (6, 4, 7));
        assert_eq!((canvas.cell_width(), canvas.cell_height()), (3, 4));
        assert_eq!(canvas.pixel(0, 0), ground);
        assert_eq!(canvas.pixel(1, 1), Rgb(200, 0, 0));
        assert_eq!(canvas.pixel(2, 2), Rgb(128, 128, 178));
        assert_eq!(canvas.pixel(3, 1), ground);
        assert!(canvas.rgba.chunks(4).all(|pixel| pixel[3] == 255));
        let over = Canvas::of(8, &small, (1, 1), (2, 2), (-1, 1), ground);
        assert_eq!(over.pixel(0, 1), Rgb(200, 0, 0));
        assert_eq!(over.pixel(1, 1), ground);

        let mut canvases = Canvases::default();
        let small = Arc::new(small);
        let one = canvases.canvas(&small, (2, 1), (3, 4), (1, 1), ground);
        let again = canvases.canvas(&small, (2, 1), (3, 4), (1, 1), ground);
        assert!(Rc::ptr_eq(&one, &again));
        let moved = canvases.canvas(&small, (2, 1), (3, 4), (0, 1), ground);
        assert_ne!(moved.id, one.id);
        for _ in 0..KEPT_FOR {
            canvases.frame_done();
            canvases.canvas(&small, (2, 1), (3, 4), (0, 1), ground);
        }
        assert_eq!(canvases.take_dropped(), [one.id]);
        canvases.clear();
        assert_eq!(canvases.take_dropped(), [moved.id]);
    }

    #[test]
    fn a_picture_goes_to_kitty_in_pieces_of_base64() {
        let rgba: Vec<u8> = (0..40 * 40 * 4).map(|at| (at % 251) as u8).collect();
        let sent = kitty_send(3, 40, 40, &rgba);
        let pieces: Vec<&str> = sent.split_inclusive("\x1b\\").collect();
        assert_eq!(pieces.len(), 3);
        assert!(pieces[0].starts_with("\x1b_Ga=t,q=2,f=32,i=3,s=40,v=40,m=1;"));
        assert!(pieces[1].starts_with("\x1b_Gm=1;"));
        assert!(pieces[2].starts_with("\x1b_Gm=0;"));
        let mut encoded = String::new();
        for piece in &pieces {
            let data = piece.split_once(';').unwrap().1;
            let data = data.strip_suffix("\x1b\\").unwrap();
            assert!(data.len() <= KITTY_CHUNK && data.len() % 4 == 0);
            encoded.push_str(data);
        }
        let back = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(back, rgba);
        let small = kitty_send(4, 1, 1, &[1, 2, 3, 255]);
        assert_eq!(small, "\x1b_Ga=t,q=2,f=32,i=4,s=1,v=1,m=0;AQID/w==\x1b\\");
        assert_eq!(
            kitty_place(4, 2, (40, 20, 60), (4, 3)),
            "\x1b_Ga=p,q=2,i=4,p=2,x=0,y=20,w=40,h=60,c=4,r=3,C=1\x1b\\"
        );
        assert_eq!(kitty_forget(4), "\x1b_Ga=d,q=2,d=I,i=4\x1b\\");
    }

    #[test]
    fn a_picture_is_drawn_with_half_blocks_two_pixels_to_a_cell() {
        let stripes = picture(3, 4, |x, y| [(x * 100) as u8, (y * 60) as u8, 0, 255]);
        let canvas = Canvas::of(1, &stripes, (3, 2), (1, 2), (0, 0), Rgb(9, 9, 9));
        let placement = Placement {
            canvas: Rc::new(canvas),
            x: 2,
            y: 1,
            rows: 0..2,
        };
        let mut grid = Grid::new(8, 4, Style::new(Rgb(1, 1, 1), Rgb(2, 2, 2)));
        blocks(&mut grid, &placement);
        assert_eq!(grid.row_text(1), "  \u{2580}\u{2580}\u{2580}");
        assert_eq!(grid.row_text(2), "  \u{2580}\u{2580}\u{2580}");
        assert_eq!(grid.row_text(0), "");
        for (x, y) in [(0, 0), (2, 0), (1, 1)] {
            let style = grid.cell(2 + x, 1 + y).unwrap().style;
            let upper = Rgb((x * 100) as u8, (y * 120) as u8, 0);
            let lower = Rgb((x * 100) as u8, (y * 120 + 60) as u8, 0);
            assert_eq!((style.fg, style.bg), (upper, lower));
        }
        assert_eq!(placement.cells(), [2, 1, 5, 3]);

        let cut = Placement {
            rows: 1..2,
            ..placement.clone()
        };
        let mut grid = Grid::new(8, 4, Style::new(Rgb(1, 1, 1), Rgb(2, 2, 2)));
        blocks(&mut grid, &cut);
        assert_eq!(grid.row_text(1), "  \u{2580}\u{2580}\u{2580}");
        assert_eq!(grid.row_text(2), "");
        assert_eq!(grid.cell(2, 1).unwrap().style.fg, Rgb(0, 120, 0));
    }

    #[test]
    fn a_picture_with_many_colours_is_cut_down_to_what_sixel_has() {
        // 4096 colours, more than the sixel colour registers hold.
        let many = picture(64, 64, |x, y| [(x * 4) as u8, (y * 4) as u8, 128, 255]);
        let (palette, pixels) = quantize(64, 64, &many.rgba);
        assert!(palette.len() <= 256 && palette.len() > 32);
        assert_eq!(pixels.len(), 64 * 64);
        for (at, index) in pixels.iter().enumerate() {
            let was = Rgb(
                many.rgba[at * 4],
                many.rgba[at * 4 + 1],
                many.rgba[at * 4 + 2],
            );
            let is = palette[*index as usize];
            let far = |one: u8, other: u8| (one as i32 - other as i32).abs();
            assert!(far(was.0, is.0) <= 16 && far(was.1, is.1) <= 16 && far(was.2, is.2) <= 16);
        }
        let said = sixel(64, 64, &many.rgba);
        assert!(said.starts_with("\x1bP0;1;0q\"1;1;64;64#0;2;"));
        assert!(said.ends_with("\x1b\\"));
        assert_eq!(said.matches('-').count(), 10);
    }
}
