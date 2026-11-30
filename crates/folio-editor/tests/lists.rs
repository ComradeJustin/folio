//! Lists that look after themselves.

use std::sync::Arc;

use folio_core::NoteDoc;
use folio_editor::{Editor, Keymap};

fn editor(text: &str) -> Editor {
    Editor::new(
        Arc::new(NoteDoc::with_text(text, "setup")),
        "me",
        Keymap::Modal,
    )
}

fn run(text: &str, keys: &str) -> String {
    let mut e = editor(text);
    e.feed(keys);
    e.text()
}

#[test]
fn enter_continues_a_list() {
    assert_eq!(run("- a", "A<CR>b<Esc>"), "- a\n- b");
    assert_eq!(run("* a", "A<CR>b<Esc>"), "* a\n* b");
    assert_eq!(run("  - a", "A<CR>b<Esc>"), "  - a\n  - b");
    assert_eq!(run("1. a", "A<CR>b<CR>c<Esc>"), "1. a\n2. b\n3. c");
    assert_eq!(run("9) a", "A<CR>b<Esc>"), "9) a\n10) b");
    // A new checkbox starts unticked.
    assert_eq!(
        run("- [x] done", "A<CR>next<Esc>"),
        "- [x] done\n- [ ] next"
    );
    // In the middle of an item, Enter splits it into two.
    assert_eq!(run("- ab", "$i<CR><Esc>"), "- a\n- b");
}

#[test]
fn enter_on_an_empty_item_ends_the_list() {
    // The empty item's marker goes, and the cursor stays on that line.
    assert_eq!(run("- a", "A<CR><CR>after<Esc>"), "- a\nafter");
    // (The empty line the list ends on is a line of the note: it has a line
    // break of its own, after the one that ends the item.)
    assert_eq!(run("1. a", "A<CR><CR><Esc>"), "1. a\n\n");
    assert_eq!(run("- [ ] a", "A<CR><CR>x<Esc>"), "- [ ] a\nx");
}

#[test]
fn enter_elsewhere_is_unchanged() {
    assert_eq!(run("plain", "A<CR>x<Esc>"), "plain\nx");
    assert_eq!(run("  indented", "A<CR>x<Esc>"), "  indented\n  x");
    assert_eq!(run("-not a list", "A<CR>x<Esc>"), "-not a list\nx");
    // Before the item's text, Enter just breaks the line.
    assert_eq!(run("- a", "I<Left><Left><CR><Esc>"), "\n- a");
}

#[test]
fn numbered_lists_renumber() {
    assert_eq!(
        run("1. a\n2. b\n3. c", "A<CR>new<Esc>"),
        "1. a\n2. new\n3. b\n4. c"
    );
    // Nested items are skipped over; the list ends at a blank line.
    assert_eq!(
        run("1. a\n   - sub\n2. b\n\n2. other", "A<CR>new<Esc>"),
        "1. a\n2. new\n   - sub\n3. b\n\n2. other"
    );
    // Only the same list: bullets at this level stop it.
    assert_eq!(
        run("1. a\n- b\n2. c", "A<CR>x<Esc>"),
        "1. a\n2. x\n- b\n2. c"
    );
}

#[test]
fn opening_a_line_in_a_list_makes_an_item() {
    assert_eq!(run("- a\n- b", "ox<Esc>"), "- a\n- x\n- b");
    assert_eq!(run("1. a\n2. b", "ox<Esc>"), "1. a\n2. x\n3. b");
    assert_eq!(run("1. a\n2. b", "Ox<Esc>"), "1. x\n2. a\n3. b");
    assert_eq!(run("- [x] a", "Ox<Esc>"), "- [ ] x\n- [x] a");
    assert_eq!(run("plain", "ox<Esc>"), "plain\nx");
}

#[test]
fn tab_moves_an_item_in_and_out() {
    assert_eq!(run("- a\n- b", "jA<Tab>!<Esc>"), "- a\n    - b!");
    assert_eq!(run("- a\n    - b", "jA<S-Tab>!<Esc>"), "- a\n- b!");
    assert_eq!(run("- a", "A<S-Tab>!<Esc>"), "- a!");
    // Outside a list, Tab still inserts space.
    assert_eq!(run("ab", "A<Tab>c<Esc>"), "ab    c");
}

#[test]
fn checkboxes_toggle() {
    let mut e = editor("- [ ] task\n- item\nplain\n  1. [X] numbered");
    e.toggle_checkbox();
    assert_eq!(e.text().lines().next(), Some("- [x] task"));
    e.toggle_checkbox();
    assert_eq!(e.text().lines().next(), Some("- [ ] task"));

    // A list item gains a box; so does a plain line.
    e.feed("j$");
    e.toggle_checkbox();
    assert_eq!(e.text().lines().nth(1), Some("- [ ] item"));
    assert_eq!(
        e.line_col(),
        (1, 9),
        "the cursor stays on the same character"
    );
    e.feed("j");
    e.toggle_checkbox();
    assert_eq!(e.text().lines().nth(2), Some("- [ ] plain"));
    e.feed("j");
    e.toggle_checkbox();
    assert_eq!(e.text().lines().nth(3), Some("  1. [ ] numbered"));

    // Each toggle is its own undo step.
    e.feed("u");
    assert_eq!(e.text().lines().nth(3), Some("  1. [X] numbered"));
}

#[test]
fn list_edits_repeat_and_undo_as_one_step() {
    assert_eq!(run("- a", "A<CR>b<Esc>."), "- a\n- b\n- b");
    assert_eq!(run("1. a\n2. b", "A<CR>new<Esc>u"), "1. a\n2. b");
}

#[test]
fn tab_goes_from_cell_to_cell_and_keeps_a_table_in_line() {
    // A row typed by itself becomes a table at its end: the rule is put
    // under it, and a row to go on in.
    assert_eq!(
        run("", "i| Name | Age |<Tab>Ada<Tab>36<Esc>"),
        "| Name | Age |\n| ---- | --- |\n| Ada  | 36  |"
    );
    // Tab in the last cell starts another row; the columns widen to what
    // is put in them.
    assert_eq!(
        run(
            "| a | b |\n|---|---|\n| 1 | 2 |",
            "GA<Tab>a longer one<Tab>x<Esc>"
        ),
        "| a            | b   |\n| ------------ | --- |\n| 1            | 2   |\n| a longer one | x   |"
    );
    // Shift-Tab goes back, over the rule to the row above it.
    assert_eq!(
        run("| a | b |\n|---|---|\n| 1 | 2 |", "Gi<S-Tab>!<Esc>"),
        "| a   | b!  |\n| --- | --- |\n| 1   | 2   |"
    );
    // How the rule says a column is set is kept, and kept to.
    assert_eq!(
        run(
            "| item | cost |\n|:--|--:|\n| tea | 2 |",
            "GA<Tab>coffee<Tab>30<Esc>"
        ),
        "| item   | cost |\n| :----- | ---: |\n| tea    |    2 |\n| coffee |   30 |"
    );
    // A bar that is text is not the end of a cell; a row short of cells is
    // filled out.
    assert_eq!(
        run("| a \\| b | c |\n|---|---|\n| 1 |", "ggA<Esc>"),
        "| a \\| b | c   |\n| ------ | --- |\n| 1      |     |"
    );
    // A line that only starts with a bar is not made a table by leaving it.
    assert_eq!(run("", "i| not a table<Esc>"), "| not a table");
    // Outside a table Tab is as it was.
    assert_eq!(run("plain", "A<Tab>x<Esc>"), "plain    x");
    assert_eq!(run("- item", "A<Tab><Esc>"), "    - item");
}
