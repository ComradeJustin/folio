//! Selecting text and getting rid of it, with the keyboard and as the mouse
//! does it.

use std::sync::Arc;

use folio_core::NoteDoc;
use folio_editor::{Editor, Keymap, Mode};

fn editor(text: &str, keymap: Keymap) -> Editor {
    Editor::new(Arc::new(NoteDoc::with_text(text, "setup")), "me", keymap)
}

#[test]
fn the_delete_keys_delete_what_is_selected() {
    // The whole note, selected by lines.
    let mut e = editor("one\ntwo\nthree\n", Keymap::Modal);
    e.feed("ggVG<Del>");
    assert_eq!((e.text().as_str(), e.mode()), ("", Mode::Normal));
    e.feed("u");
    assert_eq!(e.text(), "one\ntwo\nthree\n");

    // Backspace does the same, and so do they on part of a line.
    e.feed("ggVj<BS>");
    assert_eq!(e.text(), "three\n");
    e.feed("lvl<Del>");
    assert_eq!(e.text(), "tee\n");

    // With nothing selected they are what they were: one character.
    e.feed("<Del>");
    assert_eq!(e.text(), "te\n");
}

#[test]
fn a_drag_selects_between_two_places() {
    let mut e = editor("hello brave new world\n", Keymap::Modal);
    // From before "brave" to after "new", in either direction.
    e.select(6, 15);
    assert_eq!((e.mode(), e.selection()), (Mode::Visual, Some((6, 15))));
    e.select(15, 6);
    assert_eq!(e.selection(), Some((6, 15)));
    assert_eq!(
        e.cursor(),
        6,
        "the cursor is at the end that was dragged to"
    );

    // What is selected can be deleted, or changed, like any selection.
    e.feed("d");
    assert_eq!(e.text(), "hello  world\n");
    e.select(0, 5);
    e.feed("cgoodbye<Esc>");
    assert_eq!(e.text(), "goodbye  world\n");

    // A click that does not move selects nothing.
    e.select(3, 3);
    assert_eq!(
        (e.mode(), e.selection(), e.cursor()),
        (Mode::Normal, None, 3)
    );

    // A drag out of Insert mode selects too.
    e.feed("i");
    e.select(0, 7);
    assert_eq!(e.mode(), Mode::Visual);
    e.feed("<Del>");
    assert_eq!(e.text(), "  world\n");
}

#[test]
fn clicks_select_words_and_lines() {
    let mut e = editor("alpha beta_two gamma\nsecond line\n", Keymap::Modal);
    e.select_word(8);
    assert_eq!(e.selection(), Some((6, 14)));
    // On a space there is no word to select.
    e.feed("<Esc>");
    e.select_word(5);
    assert_eq!((e.selection(), e.cursor()), (None, 5));

    e.select_line(3);
    assert_eq!((e.mode(), e.selection()), (Mode::VisualLine, Some((0, 21))));
    e.feed("<Del>");
    assert_eq!(e.text(), "second line\n");
}

#[test]
fn the_plain_keymap_types_over_a_selection() {
    let mut e = editor("hello brave world\n", Keymap::Plain);
    e.select(6, 11);
    e.feed("new");
    assert_eq!(e.text(), "hello new world\n");
    assert_eq!(e.mode(), Mode::Insert);

    e.select(0, 6);
    e.feed("<BS>");
    assert_eq!(e.text(), "new world\n");

    // Moving lets go of the selection without changing anything.
    e.select(0, 3);
    e.feed("<Right>x");
    assert!(e.selection().is_none());
    assert_eq!(e.text().matches("new").count(), 1, "{}", e.text());
}
