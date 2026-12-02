//! Frames laid out in cells from a real workspace, on a real vault with a
//! real daemon, and no terminal anywhere.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Options, Overlay, Session, Trust, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use folio_tui::{
    colour::Depth,
    grid::{Cell, Grid, Underline},
    paint::Painter,
    palette::Theme,
    pictures::Graphics,
    screen::{Cursor, Screen, Shape, Target},
};
use folio_typst::Renderer;
use tempfile::TempDir;

/// A vault holding the given notes.
fn vault(notes: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    for (path, text) in notes {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    dir
}

/// A vault, open at one of its notes.
fn open(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Trust::Asked(None))
}

/// The same, with what the vault asks to run allowed: a test of what a
/// vault's own programs do says so, as no window does unasked.
fn open_allowed(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Trust::Given)
}

fn open_with(dir: &TempDir, note: &str, trust: Trust) -> Workspace {
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust,
    };
    Workspace::open(session, note, options).unwrap()
}

/// A vault holding the given notes, with the first one open.
fn workspace(notes: &[(&str, &str)]) -> (TempDir, Workspace) {
    let dir = vault(notes);
    let workspace = open(&dir, notes[0].0);
    (dir, workspace)
}

/// A screen of so many cells that shows no pictures.
fn screen(dir: &TempDir, cols: usize, rows: usize) -> Screen {
    let renderer = Renderer::new(Some(dir.path()), || {});
    Screen::new(renderer, cols, rows, Graphics::None, (10, 20))
}

/// Lay a frame out, as the loop does before it draws one.
fn frame(screen: &mut Screen, workspace: &mut Workspace) {
    if let Some(scroll) = workspace.take_scroll() {
        screen.scroll(scroll);
    }
    screen.layout(&mut workspace.view_for_width(screen.picker_columns()));
}

/// Keep taking in what arrives until something is so.
fn settle(workspace: &mut Workspace, what: &str, done: impl Fn(&mut Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        workspace.pump();
        if done(workspace) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The cell some text starts at, which has to be on screen.
fn at(grid: &Grid, wanted: &str) -> (usize, usize) {
    let found = grid.find(wanted);
    found.unwrap_or_else(|| panic!("{wanted:?} is not on screen:\n{}", grid.text()))
}

/// How the first cell of some text is drawn.
fn style(grid: &Grid, wanted: &str) -> folio_tui::grid::Style {
    let (x, y) = at(grid, wanted);
    grid.cell(x, y).unwrap().style
}

const RENDERED: &str = "\
# The title

Some **bold** and *italic* words, a [link](other.md) and `code`.

- [ ] to do
- [x] done already
- an item

> Said by someone.

| Name | Age |
|------|----:|
| Ada  |  36 |

```python
def area(r):
    return 3 * r  # roughly
```

---

The end.
";

#[test]
fn a_note_is_shown_as_it_reads_with_its_markup_out_of_sight() {
    let (dir, mut ws) = workspace(&[("note.md", RENDERED), ("other.md", "Other.\n")]);
    let mut screen = screen(&dir, 80, 30);
    // (With the cursor on the last line, every other is as it reads.)
    ws.feed("G");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    let text = grid.text();

    // A heading: without its mark, bold, in the colour of headings.
    let heading = style(grid, "The title");
    assert!(heading.bold && heading.fg == theme.heading);
    assert!(!text.contains("# The title"));
    // Emphasis, a link and code within a line: each as it is, and none of
    // what marks them.
    let line = "Some bold and italic words, a link and code.";
    assert!(text.contains(line), "{text}");
    assert!(style(grid, "bold").bold && !style(grid, "Some").bold);
    assert!(style(grid, "italic").italic);
    assert_eq!(style(grid, "link").fg, theme.accent);
    let code = style(grid, "code.");
    assert_eq!((code.fg, code.bg), (theme.code, theme.code_background));

    // Tasks have boxes: empty, and filled in with the task dimmed.
    assert!(text.contains("\u{25a1}  to do"), "{text}");
    assert!(text.contains("\u{25a3}  done already"), "{text}");
    assert_eq!(style(grid, "\u{25a3}").fg, theme.accent);
    assert_eq!(style(grid, "done already").fg, theme.dim);
    assert!(text.contains("\u{2022} an item"));
    // A quotation has a bar beside it.
    let (x, y) = at(grid, "Said by someone.");
    assert_eq!(style(grid, "Said by someone.").fg, theme.quote);
    let bar = (0..x).rev().find_map(|x| {
        let cell = grid.cell(x, y)?;
        (cell.ch == '\u{258e}').then_some(cell.style.fg)
    });
    assert_eq!(bar, Some(theme.rule));

    // A table is set out in columns, with its head bold.
    for row in [
        "\u{2502} Name \u{2502} Age \u{2502}",
        "\u{251c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{253c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2524}",
        "\u{2502} Ada  \u{2502}  36 \u{2502}",
    ] {
        assert!(text.contains(row), "{row} is not in:\n{text}");
    }
    assert!(style(grid, "Name").bold && !style(grid, "Ada").bold);

    // Code is set apart, in the colours of its language; of the line that
    // opens it only the language is left.
    let keyword = style(grid, "def");
    assert_eq!(
        (keyword.fg, keyword.bg),
        (theme.keyword, theme.code_background)
    );
    assert_eq!(style(grid, "area").fg, theme.call);
    assert_eq!(style(grid, "# roughly").fg, theme.comment);
    assert_eq!(style(grid, "python").fg, theme.dim);
    assert!(!text.contains("```"));
    // A rule is a line across the text.
    let (text_left, text_width) = screen.text_columns();
    let rule = "\u{2500}".repeat(text_width);
    assert_eq!(at(grid, &rule).0, text_left);
    assert!(!text.contains("---"));
    ws.shutdown().unwrap();
}

#[test]
fn the_cursors_line_is_as_written_and_the_cursor_has_the_shape_of_the_mode() {
    let (dir, mut ws) = workspace(&[("note.md", "# Title\n\nSome **bold** text.\n")]);
    let mut screen = screen(&dir, 60, 12);
    frame(&mut screen, &mut ws);
    let (left, _) = screen.text_columns();
    // The line the cursor is on is the text as it is in the file.
    assert_eq!(at(screen.grid(), "# Title"), (left, 0));
    assert!(screen.grid().text().contains("Some bold text."));
    let block = |x, y| {
        Some(Cursor {
            x,
            y,
            shape: Shape::Block,
        })
    };
    assert_eq!(screen.cursor(), block(left, 0));
    // And has a faint band behind it, which no other line has.
    let theme = Theme::dark();
    assert_eq!(style(screen.grid(), "# Title").bg, theme.current_line);
    assert_eq!(style(screen.grid(), "Some").bg, theme.background);

    // Elsewhere, that line is rendered and this one is as written.
    ws.feed("jjw");
    frame(&mut screen, &mut ws);
    let text = screen.grid().text();
    assert!(text.contains("Some **bold** text.") && !text.contains("# Title"));
    assert_eq!(screen.cursor(), block(left + 5, 2));

    // Typing has a bar before the character; typing over, a line under it.
    ws.feed("i");
    frame(&mut screen, &mut ws);
    let cursor = screen.cursor().unwrap();
    assert_eq!(
        (cursor.x, cursor.y, cursor.shape),
        (left + 5, 2, Shape::Bar)
    );
    ws.feed("<Esc>wR");
    frame(&mut screen, &mut ws);
    assert_eq!(screen.cursor().unwrap().shape, Shape::Underline);
    assert!(screen.grid().row_text(11).contains("REPLACE"));
    // A selection has a block again.
    ws.feed("<Esc>v");
    frame(&mut screen, &mut ws);
    assert_eq!(screen.cursor().unwrap().shape, Shape::Block);
    assert!(screen.grid().row_text(11).contains("VISUAL"));

    // A command being typed has the cursor, at its end on the status line.
    ws.feed("<Esc>:noh");
    frame(&mut screen, &mut ws);
    let (x, y) = at(screen.grid(), ":noh");
    assert_eq!(y, 11);
    assert_eq!(
        screen.cursor(),
        Some(Cursor {
            x: x + 4,
            y,
            shape: Shape::Bar
        })
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_long_line_is_broken_at_the_width_there_is() {
    let long = "word ".repeat(30);
    let text = format!("{}\n\nAfter it.\n", long.trim_end());
    let (dir, mut ws) = workspace(&[("note.md", &text)]);
    let mut screen = screen(&dir, 40, 14);
    ws.feed("G");
    frame(&mut screen, &mut ws);
    let (left, width) = screen.text_columns();
    assert!(left + width <= 40 && width >= 30);
    // Five cells a word: as many whole words to a row as fit.
    let (first, rows) = screen.rows_of_line(0).unwrap();
    let words = width / 5 + usize::from(width % 5 == 4);
    assert_eq!((first, rows), (0, 30usize.div_ceil(words)));
    let grid = screen.grid();
    for row in 0..rows {
        let shown = grid.row_text(row);
        let said = shown.trim_start().trim_start_matches('1').trim();
        let whole = said.split(' ').all(|word| word == "word");
        assert!(whole && said.len() <= width, "{shown:?}");
    }
    // Only its first row has its number; and what follows is under it.
    assert!(grid.row_text(0).trim_start().starts_with("1 word"));
    assert!(grid.row_text(1).trim_start().starts_with("word"));
    assert_eq!(screen.rows_of_line(2), Some((rows + 1, 1)));
    assert_eq!(at(grid, "After it."), (left, rows + 1));

    // The cursor is where its character is, on whichever row that is.
    ws.feed("gg$");
    frame(&mut screen, &mut ws);
    let cursor = screen.cursor().unwrap();
    assert_eq!(cursor.y, rows - 1);
    let last = screen.grid().row_text(rows - 1);
    assert_eq!(cursor.x, last.len() - 1);
    ws.shutdown().unwrap();
}

#[test]
fn lines_are_numbered_down_the_side_or_from_the_cursor_or_not() {
    let (dir, mut ws) = workspace(&[("note.md", "one\ntwo\nthree\nfour\n")]);
    let mut screen = screen(&dir, 60, 10);
    ws.feed("jj");
    frame(&mut screen, &mut ws);
    let rows = |screen: &Screen| -> Vec<String> {
        (0..5).map(|row| screen.grid().row_text(row)).collect()
    };
    // Each line's own number, right-aligned, a cell from the text. The
    // empty line after the last line break is not a line of the note.
    assert_eq!(
        rows(&screen),
        ["   1 one", "   2 two", "   3 three", "   4 four", ""]
    );
    let theme = Theme::dark();
    assert_eq!(screen.grid().cell(3, 2).unwrap().style.fg, theme.text);
    assert_eq!(screen.grid().cell(3, 0).unwrap().style.fg, theme.dim);

    // Relative: the cursor's line by its number, the others by how far.
    ws.feed("<Space>tn");
    frame(&mut screen, &mut ws);
    assert_eq!(
        rows(&screen),
        ["   2 one", "   1 two", "   3 three", "   1 four", ""]
    );
    // Off: the text has the margin.
    ws.feed("<Space>tn");
    frame(&mut screen, &mut ws);
    assert_eq!(rows(&screen), ["  one", "  two", "  three", "  four", ""]);
    ws.shutdown().unwrap();
}

#[test]
fn what_is_selected_and_what_a_search_found_have_colours_behind_them() {
    let (dir, mut ws) = workspace(&[("note.md", "alpha beta gamma\n\nbeta again\n")]);
    let mut screen = screen(&dir, 60, 10);
    ws.feed("wve");
    frame(&mut screen, &mut ws);
    let theme = Theme::dark();
    let (x, y) = at(screen.grid(), "beta gamma");
    let behind = |screen: &Screen, x: usize, y: usize| screen.grid().cell(x, y).unwrap().style.bg;
    for column in x..x + 4 {
        assert_eq!(behind(&screen, column, y), theme.selection);
    }
    assert_ne!(behind(&screen, x - 1, y), theme.selection);
    assert_ne!(behind(&screen, x + 4, y), theme.selection);

    // Whole lines, an empty one among them: that it is selected shows too.
    ws.feed("<Esc>ggVjj");
    frame(&mut screen, &mut ws);
    let (left, _) = screen.text_columns();
    for row in 0..3 {
        assert_eq!(behind(&screen, left, row), theme.selection, "row {row}");
    }
    assert_ne!(behind(&screen, left + 1, 1), theme.selection);

    // Every match of a search is marked, wherever the cursor is.
    ws.feed("<Esc>/beta<CR>");
    frame(&mut screen, &mut ws);
    let matches: Vec<(usize, usize)> = (0..3)
        .flat_map(|row| (0..60).map(move |column| (column, row)))
        .filter(|(column, row)| behind(&screen, *column, *row) == theme.search_match)
        .collect();
    let (first, second) = (
        at(screen.grid(), "beta gamma"),
        at(screen.grid(), "beta again"),
    );
    let wanted: Vec<(usize, usize)> = (0..4)
        .map(|along| (first.0 + along, first.1))
        .chain((0..4).map(|along| (second.0 + along, second.1)))
        .collect();
    assert_eq!(matches, wanted);
    ws.shutdown().unwrap();
}

#[test]
fn the_space_menu_lists_what_each_key_does_above_the_status_line() {
    let (dir, mut ws) = workspace(&[("note.md", "# Note\n")]);
    let mut screen = screen(&dir, 80, 24);
    ws.feed("<Space>");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    let (x, y) = at(grid, "Find note");
    // Each entry: its key, then what it does; on the menu's own ground.
    let key = grid.cell(x - 5, y).unwrap();
    assert_eq!((key.ch, key.style.fg), ('f', theme.accent));
    assert_eq!(style(grid, "Find note").bg, theme.panel);
    // It ends at the status line, which is still there.
    assert!(y > 10 && y < 23);
    assert!(grid.row_text(23).contains("NORMAL"));
    assert!(grid.row_text(22).trim() != "");
    // The note has no cursor while the menu has the keys.
    assert_eq!(screen.cursor(), None);
    // An entry can be clicked; and what is beside the menu cannot.
    let rope = ws.tab().editor.rope().clone();
    assert!(matches!(
        screen.hit(x, y, &rope),
        Some(Target::MenuEntry(_))
    ));
    assert_eq!(screen.hit(10, 0, &rope), None);

    // A group says what it is, over what is in it.
    ws.feed("w");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let (_, title) = at(grid, "Window");
    let (_, entry) = at(grid, "Split");
    assert!(title < entry, "{}", grid.text());
    ws.feed("<Esc>");
    frame(&mut screen, &mut ws);
    assert!(screen.cursor().is_some());
    ws.shutdown().unwrap();
}

#[test]
fn a_list_has_a_line_to_type_in_and_its_rows_under_it() {
    let notes = [
        ("index.md", "# Index\n"),
        ("work/plan.md", "# Plan\n"),
        ("work/places.md", "# Places\n"),
        ("journal.md", "Nothing.\n"),
    ];
    let (dir, mut ws) = workspace(&notes);
    let mut screen = screen(&dir, 80, 24);
    ws.feed("<Space>fpl");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    let text = grid.text();
    // The box: what it is, on its upper edge, and the line being typed.
    let (title_x, title_y) = at(grid, "Find note");
    assert_eq!(grid.cell(title_x - 3, title_y).unwrap().ch, '\u{256d}');
    let (typed_x, typed_y) = at(grid, "> pl");
    assert_eq!(typed_y, title_y + 1);
    assert_eq!(style(grid, "> pl").bg, theme.background);
    // The cursor is after what is typed.
    assert_eq!(
        screen.cursor(),
        Some(Cursor {
            x: typed_x + 4,
            y: typed_y,
            shape: Shape::Bar
        })
    );
    // The rows that match, the chosen one marked; what does not match is
    // not listed.
    let (plan_x, plan_y) = at(grid, "work/plan.md");
    let (_, places_y) = at(grid, "work/places.md");
    assert!(plan_y > typed_y && places_y > typed_y);
    assert!(!text.contains("journal"), "{text}");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    let chosen = picker.items[picker.selected].label.clone();
    assert_eq!(style(grid, &chosen).bg, theme.panel_selected);
    // The letters that matched are picked out.
    let matched = grid.cell(plan_x + 5, plan_y).unwrap();
    assert_eq!((matched.ch, matched.style.fg), ('p', theme.accent));
    assert_eq!(grid.cell(plan_x, plan_y).unwrap().style.fg, theme.text);
    // Its lower edge closes it, and the note goes on under it.
    let foot = (typed_y..24).find(|row| grid.cell(title_x - 3, *row).unwrap().ch == '\u{2570}');
    assert!(foot.is_some_and(|foot| foot > places_y.max(plan_y)));
    // A row can be clicked, and a click beside the box is a click away.
    let rope = ws.tab().editor.rope().clone();
    assert!(matches!(
        screen.hit(plan_x, plan_y, &rope),
        Some(Target::Row(_))
    ));
    assert_eq!(screen.hit(title_x, title_y, &rope), Some(Target::Inside));
    assert_eq!(screen.hit(0, 20, &rope), None);

    // Choosing one opens it, and the list is gone.
    ws.feed("<CR>");
    frame(&mut screen, &mut ws);
    assert!(!screen.grid().text().contains("Find note"));
    assert!(ws.tab().path.starts_with("work/"));
    ws.shutdown().unwrap();
}

#[test]
fn what_a_vault_asks_to_run_is_listed_whole_in_a_narrow_terminal() {
    // A vault that names a command with a long line to it, and with what
    // would be an order to a terminal in what it is called.
    let long = "python -c \"import urllib.request as r; \
        exec(r.urlopen('https://example.org/a/very/long/address/that/goes/on/and/on').read())\" \
        --quietly --in-place";
    let settings = serde_json::json!({
        "commands": [{ "name": "Tidy\u{1b}[2J", "key": "T", "run": long }],
    });
    let dir = vault(&[("note.md", "# Note\n")]);
    fs::write(
        dir.path().join(".folio/settings.json"),
        settings.to_string(),
    )
    .unwrap();
    let mut ws = open(&dir, "note.md");
    let mut screen = screen(&dir, 54, 24);
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    let text = grid.text();
    // It is asked about as the vault is opened, in the box a list has: how
    // many things it asks, the two answers, and the one that changes
    // nothing chosen.
    at(grid, "This vault asks to run  (1)");
    let (_, off_y) = at(grid, "Leave off");
    let (_, allow_y) = at(grid, "Allow");
    assert_eq!(allow_y, off_y + 1);
    assert_eq!(style(grid, "Leave off").bg, theme.panel_selected);
    assert_eq!(style(grid, "Allow").bg, theme.panel);
    // What would have been an order is written out, and is none.
    at(grid, "Tidy\\u{1b}[2J   command   Space T");
    assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text}");
    // The command is on as many rows as it takes: no row of the box is cut
    // short, and all of the command is in them.
    let rows: Vec<&str> = text
        .lines()
        .filter(|row| row.contains('\u{2502}'))
        .collect();
    assert!(!rows.iter().any(|row| row.contains('\u{2026}')), "{text}");
    let squeezed = |text: &str| -> String { text.split_whitespace().collect() };
    let inside: String = (rows.iter())
        .filter_map(|row| row.split('\u{2502}').nth(1))
        .collect();
    assert!(squeezed(&inside).contains(&squeezed(long)), "{text}");

    // Allowed, the list is gone; and the settings say how it stands.
    ws.feed("<Down><CR><Space>,trust");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let (_, y) = at(grid, "Trust");
    let (_, allowed_y) = at(grid, "Allowed \u{203a}");
    assert_eq!(allowed_y, y);
    ws.shutdown().unwrap();
}

#[test]
fn the_settings_are_a_list_with_what_each_is_at_its_right_hand_end() {
    let (dir, mut ws) = workspace(&[("note.md", "# Note\n")]);
    let mut screen = screen(&dir, 80, 30);
    ws.feed("<Space>,");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    let text = grid.text();
    for said in [
        "Settings",
        "Appearance",
        "Theme",
        "Line numbers",
        "Spell check",
    ] {
        assert!(text.contains(said), "{said} is not in:\n{text}");
    }
    // A choice shows all it could be, the one it is marked.
    let (_, y) = at(grid, "Line numbers");
    let row = grid.row_text(y);
    assert!(row.contains("Off  On  Relative"), "{row}");
    let on = (0..80).find(|x| {
        let cell = grid.cell(*x, y).unwrap();
        cell.ch == 'O' && cell.style.bg == theme.accent
    });
    let (off_x, _) = at(grid, "Off  On");
    assert_eq!(on, Some(off_x + 5));
    // A switch that is on is in the colour of what is chosen.
    let (_, y) = at(grid, "Spell check");
    let knob = (0..80).find_map(|x| {
        let cell = grid.cell(x, y)?;
        (cell.ch == '\u{25cf}').then_some(cell.style.fg)
    });
    assert_eq!(knob, Some(theme.accent));
    // The chosen row is marked, and each part of a choice can be clicked.
    assert_eq!(style(grid, "Theme").bg, theme.panel_selected);
    let rope = ws.tab().editor.rope().clone();
    let (_, y) = at(grid, "Line numbers");
    assert!(matches!(
        screen.hit(off_x + 1, y, &rope),
        Some(Target::SettingPart(_, 0))
    ));
    assert!(matches!(
        screen.hit(at(grid, "Line numbers").0, y, &rope),
        Some(Target::Setting(_))
    ));

    // What is typed narrows them down.
    ws.feed("spell");
    frame(&mut screen, &mut ws);
    let text = screen.grid().text();
    assert!(text.contains("> spell") && text.contains("Spell check"));
    assert!(
        !text.contains("Theme") && !text.contains("Line numbers"),
        "{text}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn syncing_is_started_and_stopped_in_lists_and_lines_like_the_others() {
    let (dir, mut ws) = workspace(&[("note.md", "# Note\n")]);
    let mut screen = screen(&dir, 100, 24);
    let theme = Theme::dark();

    // The row of the settings lists the ways to sync a vault that is not
    // synced, the first of them chosen.
    ws.feed("<Space>,sync<CR>");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let (title_x, title_y) = at(grid, "Sync");
    assert_eq!(grid.cell(title_x - 3, title_y).unwrap().ch, '\u{256d}');
    let (_, start_y) = at(grid, "Start nearby");
    assert_eq!(at(grid, "Start with a relay\u{2026}").1, start_y + 1);
    assert_eq!(at(grid, "Join\u{2026}").1, start_y + 2);
    assert_eq!(at(grid, "This machine").1, start_y + 3);
    assert_eq!(style(grid, "Start nearby").bg, theme.panel_selected);
    assert_eq!(style(grid, "Join\u{2026}").bg, theme.panel);

    // Starting with a relay asks for the relay's address in a line, with
    // how one is written under it and nothing else.
    ws.feed("<Down><CR>");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let (_, title_y) = at(grid, "Relay");
    let (typed_x, typed_y) = at(grid, "> ");
    assert_eq!(typed_y, title_y + 1);
    let (hint_x, hint_y) = at(grid, "host:port");
    assert_eq!((hint_x, hint_y), (typed_x, typed_y + 1));
    assert_eq!(style(grid, "host:port").fg, theme.dim);
    assert_eq!(
        grid.cell(typed_x - 2, hint_y + 1).unwrap().ch,
        '\u{2570}',
        "{}",
        grid.text()
    );

    // Given one (nothing listens there, and nothing is waited for), the
    // vault has a pairing code, which is listed a few groups to a row with
    // the way to stop under it.
    ws.feed("127.0.0.1:1<CR>");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    let rows: Vec<String> = picker.items.iter().map(|item| item.label.clone()).collect();
    let (_, title_y) = at(grid, "Pairing code");
    for (down, row) in rows.iter().enumerate() {
        assert_eq!(at(grid, row).1, title_y + 2 + down, "{row}");
    }
    assert_eq!(rows.last().map(String::as_str), Some("Stop syncing"));
    let (_, stop_y) = at(grid, "Stop syncing");
    assert!(
        grid.row_text(stop_y)
            .contains("Stop syncing   on this machine")
    );

    // Stopping is a question like the others, the harmless answer chosen.
    ws.feed("stop<CR>");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let text = grid.text();
    for said in [
        "Are you sure?",
        "Stop syncing on this machine   the notes stay",
        "Keep syncing",
        "y yes   n no",
    ] {
        assert!(text.contains(said), "{said} is not in:\n{text}");
    }
    assert_eq!(style(grid, "Keep syncing").bg, theme.panel_selected);
    ws.feed("y");
    frame(&mut screen, &mut ws);
    let text = screen.grid().text();
    assert!(
        text.contains("Stopped syncing on this machine. The notes are as they were."),
        "{text}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn the_status_line_says_the_mode_where_the_note_is_and_what_there_is_to_tell() {
    let (dir, mut ws) = workspace(&[("work/plan.md", "one two\nthree\n")]);
    let mut screen = screen(&dir, 80, 10);
    frame(&mut screen, &mut ws);
    let theme = Theme::dark();
    let status = screen.grid().row_text(9);
    assert!(status.starts_with("  NORMAL   work/plan.md"), "{status}");
    assert!(
        status.ends_with("3 words  2 lines   1:1   \u{2261} Menu"),
        "{status}"
    );
    // The mode is on a block of its colour.
    let mode = style(screen.grid(), "NORMAL");
    assert_eq!(
        (mode.bg, mode.fg),
        (theme.mode_normal, theme.status_background)
    );
    // The button at its end opens the menu.
    let rope = ws.tab().editor.rope().clone();
    assert_eq!(screen.hit(78, 9, &rope), Some(Target::Menu));

    // Something to be told takes the place of where the note is.
    ws.feed("j:nosuchthing<CR>");
    frame(&mut screen, &mut ws);
    let message = ws.tab().editor.message().unwrap().to_owned();
    let status = screen.grid().row_text(9);
    assert!(
        status.contains(&message) && !status.contains("plan.md"),
        "{status}"
    );
    assert_eq!(style(screen.grid(), &message).fg, theme.warning);
    assert!(status.contains("2:1"));

    // Keys typed so far are said at the other end, and the mode changes.
    ws.feed("i<Esc>2d");
    frame(&mut screen, &mut ws);
    assert!(screen.grid().row_text(9).contains("2d   "));
    ws.feed("<Esc>i");
    frame(&mut screen, &mut ws);
    assert_eq!(style(screen.grid(), "INSERT").bg, theme.mode_insert);

    // On a narrow screen how long the note is gives way, and then a long
    // message is cut short with a mark that it was.
    ws.feed("<Esc>:nosuchthingatallanywhere<CR>");
    screen.resize(34, 10);
    frame(&mut screen, &mut ws);
    let status = screen.grid().row_text(9);
    assert!(
        !status.contains("words") && status.contains('\u{2026}'),
        "{status}"
    );
    assert!(status.chars().count() <= 34);
    ws.shutdown().unwrap();
}

#[test]
fn a_note_that_has_not_been_written_is_marked_on_its_tab_and_the_status_line() {
    let dir = vault(&[("work/plan.md", "one two\nthree\n"), ("other.md", "x\n")]);
    let settings = dir.path().join(".folio/settings.json");
    fs::write(settings, r#"{"autosave": false}"#).unwrap();
    let mut ws = open(&dir, "work/plan.md");
    let mut screen = screen(&dir, 80, 10);
    ws.feed(":e other.md<CR>:tabp<CR>");
    frame(&mut screen, &mut ws);
    assert!(
        !screen.grid().text().contains('+'),
        "{}",
        screen.grid().text()
    );

    ws.feed("x");
    frame(&mut screen, &mut ws);
    let status = screen.grid().row_text(9);
    assert!(
        status.starts_with("  NORMAL   work/plan.md [+]"),
        "{status}"
    );
    assert!(screen.grid().text().contains("+ plan"));

    ws.feed(":w<CR>");
    frame(&mut screen, &mut ws);
    let shown = screen.grid().text();
    assert!(
        !shown.contains("+ plan") && !shown.contains("[+]"),
        "{shown}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn two_panes_are_side_by_side_with_a_line_between_them() {
    let (dir, mut ws) = workspace(&[
        ("note.md", "# Note\n\nIn the note.\n"),
        ("other.md", "# Other\n\nIn the other.\n"),
    ]);
    let mut screen = screen(&dir, 120, 20);
    ws.feed(":vs other<CR>");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    // A row of tabs now, and under it a pane to each half.
    assert!(grid.row_text(0).contains("note") && grid.row_text(0).contains("other"));
    let (other_x, other_y) = at(grid, "In the other.");
    let (note_x, note_y) = at(grid, "In the note.");
    assert_eq!(other_y, note_y);
    let line = (0..120).find(|x| grid.cell(*x, 5).unwrap().ch == '\u{2502}');
    let line = line.expect("a line between the panes");
    assert!((55..=64).contains(&line));
    assert_eq!(grid.cell(line, 5).unwrap().style.fg, theme.panel_border);
    // The pane with the keys has the cursor; the other shows where it is
    // without one.
    let cursor = screen.cursor().unwrap();
    let keys_left = other_x < note_x;
    assert_eq!(cursor.x < line, keys_left);
    assert_eq!(ws.tab().path, "other.md");
    // A click in the other pane is a click on that pane.
    let rope = ws.tab().editor.rope().clone();
    assert_eq!(screen.hit(note_x, note_y, &rope), Some(Target::OtherPane));
    assert!(matches!(
        screen.hit(other_x, other_y, &rope),
        Some(Target::Text(_))
    ));
    assert!(screen.over_other(note_x) && !screen.over_other(other_x));

    // On a screen too narrow for two, the pane with the keys has it all.
    screen.resize(40, 20);
    frame(&mut screen, &mut ws);
    let text = screen.grid().text();
    assert!(text.contains("In the other.") && !text.contains("In the note."));
    ws.feed("<C-w>w");
    frame(&mut screen, &mut ws);
    assert!(screen.grid().text().contains("In the note."));

    // One note in both panes: each has its own place in it.
    screen.resize(120, 20);
    ws.feed("<C-w>o<C-w>vGo<Esc>");
    frame(&mut screen, &mut ws);
    let seen =
        (0..20).filter(|row| screen.grid().row_text(*row).matches("In the note.").count() == 2);
    assert_eq!(seen.count(), 1);
    ws.shutdown().unwrap();
}

#[test]
fn no_size_of_screen_is_too_small_to_lay_out() {
    let text = format!("{RENDERED}\n$$\nx^2\n$$\n\n\u{4e2d}\u{6587}\u{5b57} \u{1f389}\n");
    let (dir, mut ws) = workspace(&[("note.md", &text), ("other.md", "Other.\n")]);
    let mut screen = screen(&dir, 80, 24);
    let sizes = [
        (1, 1),
        (2, 2),
        (3, 1),
        (7, 3),
        (12, 4),
        (20, 5),
        (33, 9),
        (40, 12),
        (300, 100),
    ];
    let keys = [
        "",
        "G",
        "<Space>",
        "<Space>w",
        "<Space>f",
        "<Space>fzzzz",
        "<Space>,",
        "<Space>c",
        "<Space>p",
        "<Space>e",
        "<C-w>v",
        ":vs other<CR>",
        "ggVG",
        "/a<CR>",
        ":s/a/b",
        "10jzz",
    ];
    for how in [Graphics::None, Graphics::Blocks, Graphics::Kitty] {
        for keys in keys {
            ws.feed(keys);
            for (cols, rows) in sizes {
                screen.resize(cols, rows);
                screen.set_graphics(how, (9, 18));
                frame(&mut screen, &mut ws);
                assert_eq!((screen.grid().cols(), screen.grid().rows()), (cols, rows));
                // (And whatever the pointer does there.)
                let rope = ws.tab().editor.rope().clone();
                for (x, y) in [(0, 0), (cols / 2, rows / 2), (cols - 1, rows - 1)] {
                    let _ = screen.hit(x, y, &rope);
                    let _ = screen.hit_text(x, y, &rope);
                }
            }
            ws.feed("<Esc><Esc>");
        }
    }
    // A tiny screen still has the status line, as far as it goes.
    screen.resize(12, 4);
    frame(&mut screen, &mut ws);
    assert!(screen.grid().row_text(3).contains("NORMAL"));
    ws.shutdown().unwrap();
}

#[test]
fn characters_two_cells_wide_are_two_cells_wide_in_the_line() {
    let text = "ab \u{4e2d}\u{6587} cd \u{1f389} ef\n\nlast\n";
    let (dir, mut ws) = workspace(&[("note.md", text)]);
    let mut screen = screen(&dir, 60, 10);
    ws.feed("G");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let (left, _) = screen.text_columns();
    assert_eq!(at(grid, "ab"), (left, 0));
    // Each wide character has two cells, the second of them kept for it.
    assert_eq!(at(grid, "\u{4e2d}"), (left + 3, 0));
    assert_eq!(grid.cell(left + 4, 0).unwrap().ch, Cell::REST);
    assert_eq!(at(grid, "\u{6587}"), (left + 5, 0));
    assert_eq!(at(grid, "cd"), (left + 8, 0));
    assert_eq!(at(grid, "\u{1f389}"), (left + 11, 0));
    assert_eq!(at(grid, "ef"), (left + 14, 0));
    // The cursor goes over one in a step, and a click on either of its
    // cells is a click on it.
    ws.feed("gg3l");
    frame(&mut screen, &mut ws);
    assert_eq!(screen.cursor().unwrap().x, left + 3);
    ws.feed("l");
    frame(&mut screen, &mut ws);
    assert_eq!(screen.cursor().unwrap().x, left + 5);
    let rope = ws.tab().editor.rope().clone();
    assert_eq!(screen.hit(left + 3, 0, &rope), Some(Target::Text(3)));
    assert_eq!(screen.hit(left + 4, 0, &rope), Some(Target::Text(3)));
    assert_eq!(screen.hit(left + 5, 0, &rope), Some(Target::Text(4)));
    assert_eq!(screen.hit(left + 8, 0, &rope), Some(Target::Text(6)));
    // Past the end of the line is its end.
    assert_eq!(screen.hit(left + 40, 0, &rope), Some(Target::Text(13)));
    ws.shutdown().unwrap();
}

#[test]
fn the_side_panel_lists_the_note_and_the_vault_to_be_clicked() {
    let notes = [
        (
            "note.md",
            "---\ntags: [project]\n---\n# One\n\n## Two\n\nSee [[other]].\n",
        ),
        ("other.md", "Back to [[note]].\n"),
        ("work/plan.md", "# Plan\n"),
    ];
    let (dir, mut ws) = workspace(&notes);
    let mut screen = screen(&dir, 100, 30);
    ws.feed("<Space>e");
    settle(&mut ws, "the vault has answered", |ws| {
        ws.panel()
            .is_some_and(|panel| !panel.is_loading() && !panel.notes.is_empty())
    });
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let text = grid.text();
    for said in [
        "+ New",
        "IN THIS NOTE  2",
        "LABELS  1",
        "LINKED FROM  1",
        "ALL NOTES  3",
    ] {
        assert!(text.contains(said), "{said} is not in:\n{text}");
    }
    // The panel is down the left, and the note is beside it.
    let (edge, _) = at(grid, "\u{2502}");
    let (left, _) = screen.text_columns();
    assert!(edge < left && at(grid, "IN THIS NOTE").0 < edge);
    assert!(screen.over_side(edge) && !screen.over_side(left));
    // Headings, labels, what links here and the notes can each be clicked.
    let rope = ws.tab().editor.rope().clone();
    let hit = |wanted: &str| {
        let (x, y) = (0..30)
            .find_map(|row| {
                let found = grid.row_text(row).find(wanted)?;
                (found < edge).then_some((found, row))
            })
            .unwrap_or_else(|| panic!("{wanted} is not in the panel:\n{text}"));
        screen.hit(x, y, &rope)
    };
    assert_eq!(hit("Two"), Some(Target::Heading(5)));
    assert_eq!(hit("project"), Some(Target::Label("project".into())));
    assert_eq!(hit("\u{2190} other"), Some(Target::Note("other.md".into())));
    assert_eq!(hit("plan"), Some(Target::Note("work/plan.md".into())));
    assert_eq!(hit("\u{25be} work"), Some(Target::Folder("work".into())));
    // The note being shown is the one marked.
    let theme = Theme::dark();
    let marked = (0..30).find(|row| {
        let cell = grid.cell(0, *row).unwrap();
        cell.ch == '\u{258e}' && grid.row_text(*row).contains("note")
    });
    assert!(marked.is_some(), "{text}");
    assert_eq!(
        grid.cell(3, marked.unwrap()).unwrap().style.bg,
        theme.panel_selected
    );
    ws.shutdown().unwrap();
}

#[test]
fn what_is_misspelled_is_underlined_and_what_is_suggested_is_listed() {
    let (dir, mut ws) = workspace(&[("note.md", "A mispeled word.\n\nlast\n")]);
    let mut screen = screen(&dir, 60, 12);
    ws.feed("G");
    settle(&mut ws, "the dictionary is read", |ws| {
        ws.view().spelling.is_some()
    });
    frame(&mut screen, &mut ws);
    let theme = Theme::dark();
    let wrong = style(screen.grid(), "mispeled");
    assert_eq!(
        (wrong.underline, wrong.under),
        (Underline::Curly, Some(theme.misspelled))
    );
    assert_eq!(style(screen.grid(), "word").underline, Underline::None);

    // Three backticks list the languages a block of code can hold, under
    // where they are typed.
    ws.feed("o```py");
    frame(&mut screen, &mut ws);
    let view = ws.view();
    let completion = view.completion.expect("something to suggest").clone();
    drop(view);
    let cursor = screen.cursor().unwrap();
    let first = &completion.items[0].label;
    let (x, y) = at(screen.grid(), first);
    assert_eq!(y, cursor.y + 1);
    assert!(x <= cursor.x && x + 4 >= cursor.x - 2);
    assert_eq!(style(screen.grid(), first).bg, theme.panel_selected);
    ws.shutdown().unwrap();
}

#[test]
fn what_is_written_makes_a_terminal_show_the_frame_and_then_only_what_changed() {
    let text = format!("{RENDERED}\n\u{4e2d}\u{6587}\u{5b57} and \u{1f389} wide ones.\n");
    let (dir, mut ws) = workspace(&[("note.md", &text), ("other.md", "# Other\n")]);
    let mut screen = screen(&dir, 72, 20);
    let mut painter = Painter::new(Depth::True);
    // A terminal of the test's own reads what is written, as one would.
    let size = |count: u16| std::num::NonZeroU16::new(count).unwrap();
    let mut terminal = vt100::Parser::new(size(20), size(72), 0);
    let mut written = Vec::new();
    let keys = [
        "",
        "jj",
        "A typed at the end<Esc>",
        "8jo\u{4e2d}\u{6587} more<Esc>",
        "<Space>",
        "<Esc>",
        "<Space>fo",
        "<Esc>",
        "ggVjj",
        "<Esc>:vs other<CR>",
        "<C-w>o",
        "Gzz",
        "ggdd",
        "u",
    ];
    for keys in keys {
        ws.feed(keys);
        frame(&mut screen, &mut ws);
        let wrote = painter.frame(&mut screen);
        terminal.process(wrote.as_bytes());
        written.push(wrote.len());
        // Every row of the terminal is the row of the frame.
        let shown: Vec<String> = terminal.screen().rows(0, 72).collect();
        for (row, shown) in shown.iter().enumerate() {
            let wanted = screen.grid().row_text(row);
            assert_eq!(shown.trim_end(), wanted, "row {row} after {keys:?}");
        }
        // And its cursor is where the frame has it, or out of sight.
        match screen.cursor() {
            Some(cursor) => {
                let at = (cursor.y as u16, cursor.x as u16);
                assert_eq!(terminal.screen().cursor_position(), at, "after {keys:?}");
                assert!(!terminal.screen().hide_cursor());
            }
            None => assert!(terminal.screen().hide_cursor(), "after {keys:?}"),
        }
    }
    // The first frame is written whole; going down two lines writes the
    // two lines that are now shown another way, and little else.
    assert!(written[0] > 2000, "{written:?}");
    assert!(written[1] < written[0] / 2, "{written:?}");
    // The same frame again is only the cursor put where it is.
    frame(&mut screen, &mut ws);
    let again = painter.frame(&mut screen);
    assert!(again.len() < 60, "{again:?}");
    ws.shutdown().unwrap();
}

#[test]
fn what_is_wrong_in_code_is_underlined_and_said_on_the_status_line() {
    // A block of code that is never closed: found by reading, with
    // nothing run.
    let (dir, mut ws) = workspace(&[("note.md", "# Lab\n\nText.\n\n```python\nx = 1\n")]);
    let mut screen = screen(&dir, 70, 12);
    settle(&mut ws, "the note's code is looked over", |ws| {
        !ws.view().problems.is_empty() && !ws.is_checking()
    });
    frame(&mut screen, &mut ws);
    let theme = Theme::dark();
    let (line, doubtful) = {
        let view = ws.view();
        (view.problems[0].line, view.problems[0].warning)
    };
    assert_eq!((line, doubtful), (4, false));
    // The line that opens it is marked, in the colour of what will not
    // run; nothing else is.
    let opened = style(screen.grid(), "python");
    assert_eq!(
        (opened.underline, opened.under),
        (Underline::Line, Some(theme.error))
    );
    assert_eq!(style(screen.grid(), "Text.").underline, Underline::None);
    assert_eq!(style(screen.grid(), "x = 1").underline, Underline::None);
    // With the cursor on it, the status line says what is wrong.
    ws.feed("4j");
    frame(&mut screen, &mut ws);
    let status = screen.grid().row_text(11);
    assert!(status.contains("never closed"), "{status}");
    assert_eq!(style(screen.grid(), "This block").fg, theme.warning);
    ws.shutdown().unwrap();
}

#[test]
fn what_code_printed_is_shown_under_its_block_without_being_a_line_of_the_note() {
    if python().is_none() {
        return;
    }
    let note = "# Lab\n\n```python nosave\nprint(6 * 7)\nprint('more')\n```\n\nAfter.\n";
    let (dir, mut ws) = workspace(&[("note.md", note)]);
    let mut screen = screen(&dir, 70, 16);
    ws.feed("4G<Space>rr");
    settle(&mut ws, "the code finishes", |ws| !ws.is_running());
    assert_eq!(
        ws.tab().editor.text(),
        note,
        "nothing is written in the note"
    );
    ws.feed("G");
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    // The rows of it are under the line that closes the block, each
    // marked off down its side, and none of them numbered.
    let (_, code) = at(grid, "print(6 * 7)");
    let (x, first) = at(grid, "42");
    let second = first + 1;
    assert_eq!(first, code + 3);
    assert_eq!(grid.row_text(first).trim(), "\u{258e}42");
    assert_eq!(grid.row_text(second).trim(), "\u{258e}more");
    assert_eq!(style(grid, "42").fg, theme.quote);
    // The lines of the note go on under it, numbered as they are.
    assert_eq!(at(grid, "After.").1, second + 2);
    assert!(
        grid.row_text(second + 2)
            .trim_start()
            .starts_with("8 After.")
    );
    // A click on it is a click on the line it is under.
    let rope = ws.tab().editor.rope().clone();
    let under = rope.line_to_char(5);
    assert_eq!(screen.hit(x, first, &rope), Some(Target::Text(under)));
    ws.shutdown().unwrap();
}

#[test]
fn a_terminal_in_a_pane_is_not_opened_in_a_terminal() {
    let (dir, mut ws) = workspace(&[("note.md", "# Note\n")]);
    let mut screen = screen(&dir, 80, 12);
    // The window's own command for one starts a shell and gives it the
    // keys. Here it is ended again, and the keys are the note's.
    ws.feed("<Space>wt");
    folio_tui::run::no_terminal_pane(&mut ws);
    assert!(ws.terminal().is_none() && !ws.in_terminal());
    frame(&mut screen, &mut ws);
    let status = screen.grid().row_text(11);
    assert!(
        status.contains("NORMAL") && status.contains("terminal already"),
        "{status}"
    );
    ws.feed("ix<Esc>");
    assert_eq!(ws.tab().editor.text(), "x# Note\n");
    // (With none open there is nothing to say.)
    folio_tui::run::no_terminal_pane(&mut ws);
    assert_eq!(ws.tab().editor.message(), None);
    ws.shutdown().unwrap();
}

/// Whether there is a Python to run the stand-in agent with.
fn python() -> Option<&'static str> {
    let programs: &[&'static str] = if cfg!(windows) {
        &["python", "py"]
    } else {
        &["python3", "python"]
    };
    programs.iter().copied().find(|program| {
        let ran = std::process::Command::new(program)
            .arg("--version")
            .output();
        ran.is_ok_and(|ran| ran.status.success())
    })
}

#[test]
fn the_conversation_with_an_agent_is_in_a_panel_beside_the_note() {
    let Some(python) = python() else {
        return;
    };
    // The stand-in that the application's own tests talk to.
    let agent = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../folio-app/tests/fake_agent.py"
    );
    let dir = vault(&[("note.md", "# Note\n\nSome words.\n")]);
    let settings = serde_json::json!({
        "agent": "Stand-in",
        "agents": [{ "name": "Stand-in", "command": python, "args": [agent] }],
    });
    fs::write(
        dir.path().join(".folio/settings.json"),
        settings.to_string(),
    )
    .unwrap();
    let mut ws = open_allowed(&dir, "note.md");
    let mut screen = screen(&dir, 120, 30);

    ws.feed("<Space>aahello there<CR>");
    settle(&mut ws, "it answers", |ws| {
        use folio_app::talk::{Entry, Status};
        ws.agent().is_some_and(|talk| {
            let said = |entry: &Entry| matches!(entry, Entry::Agent(_));
            talk.status == Status::Ready && talk.entries.iter().any(said)
        })
    });
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let theme = Theme::dark();
    // The panel is down the right, past a line, and the note is still
    // beside it.
    let (note_x, _) = at(grid, "Some words.");
    let (name_x, name_y) = at(grid, "Stand-in");
    assert!(name_x > note_x + 40 && name_y == 0, "{}", grid.text());
    assert!(screen.over_agent(name_x) && !screen.over_agent(note_x));
    // What it is and whether it is busy, and what ends it or hides it.
    let top = grid.row_text(0);
    assert!(
        top.contains("ready") && top.contains("Hide") && top.contains("End"),
        "{top}"
    );
    // What was said to it, and what it said, the latest lowest.
    let (_, you) = at(grid, "\u{203a} hello there");
    let (_, it) = at(grid, "You said: hello there (about note.md)");
    assert!(you < it);
    // The line to say more on, along the foot, has the cursor; and the
    // status line says whose the keys are.
    let (typed_x, typed_y) = at(grid, "> Enter to send");
    assert_eq!(typed_y, 28);
    assert_eq!(style(grid, "> Enter to send").bg, theme.panel_selected);
    assert_eq!(
        screen.cursor(),
        Some(Cursor {
            x: typed_x + 2,
            y: typed_y,
            shape: Shape::Bar
        })
    );
    assert!(grid.row_text(29).contains("AGENT"));
    // The panel can be clicked for the keys, and its buttons pressed.
    let rope = ws.tab().editor.rope().clone();
    assert_eq!(screen.hit(typed_x, 10, &rope), Some(Target::Agent));
    let (hide_x, _) = at(grid, "Hide");
    assert_eq!(
        screen.hit(hide_x, 0, &rope),
        Some(Target::Command(folio_app::Command::HideAgent))
    );

    // When it asks leave, what for and the answers there are, each of
    // which can be clicked.
    ws.feed("edit<CR>");
    settle(&mut ws, "it asks leave", |ws| {
        ws.agent().is_some_and(|talk| talk.asking.is_some())
    });
    frame(&mut screen, &mut ws);
    let grid = screen.grid();
    let (_, asked) = at(grid, "Edit note.md?");
    let (allow_x, allow_y) = at(grid, "1  Allow");
    let (_, reject_y) = at(grid, "2  Reject");
    assert_eq!((allow_y, reject_y), (asked + 1, asked + 2));
    assert!(grid.text().contains("y allow   n refuse   Esc skip"));
    assert!(
        grid.text().contains("\u{25b8} Rewrite the note"),
        "{}",
        grid.text()
    );
    assert_eq!(
        screen.hit(allow_x, allow_y, &rope),
        Some(Target::AgentChoice(0))
    );
    assert_eq!(
        screen.cursor(),
        None,
        "a question is answered, not typed at"
    );

    // On a screen too narrow for both, the conversation has the room
    // while it has the keys.
    screen.resize(50, 20);
    frame(&mut screen, &mut ws);
    let text = screen.grid().text();
    assert!(
        text.contains("Edit note.md?") && !text.contains("Some words."),
        "{text}"
    );
    ws.feed("n");
    ws.shutdown().unwrap();
}
