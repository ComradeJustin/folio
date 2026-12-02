//! Keystrokes in, text and cursor out.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use folio_core::NoteDoc;
use folio_editor::{Clipboard, Editor, Keymap, Mode, Request};

fn editor(text: &str) -> Editor {
    Editor::new(
        Arc::new(NoteDoc::with_text(text, "setup")),
        "me",
        Keymap::Modal,
    )
}

/// Type `keys` into a note containing `text`; return the text and cursor.
fn run(text: &str, keys: &str) -> (String, usize) {
    let mut e = editor(text);
    e.feed(keys);
    (e.text(), e.cursor())
}

fn s(text: &str, cursor: usize) -> (String, usize) {
    (text.to_owned(), cursor)
}

#[test]
fn inserting() {
    assert_eq!(run("", "ihello<Esc>"), s("hello", 4));
    assert_eq!(run("hello", "A world<Esc>"), s("hello world", 10));
    assert_eq!(run("hello", "aX<Esc>"), s("hXello", 1));
    assert_eq!(run("  hello", "IX<Esc>"), s("  Xhello", 2));
    assert_eq!(run("ab", "i<Right>X<BS><Del><Esc>"), s("a", 0));
}

#[test]
fn opening_lines_keeps_indentation() {
    assert_eq!(run("  a", "ob<Esc>"), s("  a\n  b", 6));
    assert_eq!(run("a", "Ob<Esc>"), s("b\na", 0));
    assert_eq!(run("  x", "A<CR>y<Esc>"), s("  x\n  y", 6));
}

#[test]
fn insert_mode_deletions() {
    // Backspace at the start of a line joins it to the one above.
    assert_eq!(run("a\nb", "ji<BS><Esc>"), s("ab", 0));
    assert_eq!(run("a\nb", "A<Del><Esc>"), s("ab", 0));
    assert_eq!(run("foo bar", "A<C-w><Esc>"), s("foo ", 3));
    assert_eq!(run("x", "i<Tab><Esc>"), s("    x", 3));
}

#[test]
fn deleting_characters() {
    assert_eq!(run("abc", "x"), s("bc", 0));
    assert_eq!(run("abc", "$x"), s("ab", 1));
    assert_eq!(run("abc", "2x"), s("c", 0));
    assert_eq!(run("abc", "$X"), s("ac", 1));
    assert_eq!(run("ab", "$xx"), s("", 0));
    assert_eq!(run("hello world", "wD"), s("hello ", 5));
}

#[test]
fn operators_with_word_motions() {
    assert_eq!(run("one two three", "dw"), s("two three", 0));
    assert_eq!(run("one two three", "wdw"), s("one three", 4));
    assert_eq!(run("one two three", "2dw"), s("three", 0));
    assert_eq!(run("one two three", "d2w"), s("three", 0));
    assert_eq!(run("one two three", "$db"), s("one two e", 8));
    assert_eq!(run("one two three", "de"), s(" two three", 0));
    // The last word of a line: the line break survives.
    assert_eq!(run("one two\nthree", "wdw"), s("one \nthree", 3));
    // `cw` changes the word, not the space after it.
    assert_eq!(run("one two three", "wcwX<Esc>"), s("one X three", 4));
    assert_eq!(run("hello world", "wC!<Esc>"), s("hello !", 6));
}

#[test]
fn operators_on_lines() {
    assert_eq!(run("a\nb\nc", "jdd"), s("a\nc", 2));
    assert_eq!(run("a\nb\nc", "Gdd"), s("a\nb", 2));
    assert_eq!(run("a", "dd"), s("", 0));
    assert_eq!(run("a\nb\nc", "2dd"), s("c", 0));
    assert_eq!(run("a\nb\nc", "dj"), s("c", 0));
    assert_eq!(run("a\nb\nc", "Gdk"), s("a", 0));
    assert_eq!(run("a\nb\nc\nd", "jdG"), s("a", 0));
    assert_eq!(run("  foo\nbar", "ccx<Esc>"), s("  x\nbar", 2));
    assert_eq!(run("a\nb\nc", "jSx<Esc>"), s("a\nx\nc", 2));
}

#[test]
fn yanking_and_pasting() {
    assert_eq!(run("a\nb\nc", "yyjp"), s("a\nb\na\nc", 4));
    assert_eq!(run("a\nb\nc", "yyGp"), s("a\nb\nc\na", 6));
    assert_eq!(run("a\nb\nc", "yyP"), s("a\na\nb\nc", 0));
    assert_eq!(run("a\nb", "yy3p"), s("a\na\na\na\nb", 2));
    assert_eq!(run("abc", "ylp"), s("aabc", 1));
    assert_eq!(run("abc", "ylP"), s("aabc", 0));
    assert_eq!(run("one two", "yw$p"), s("one twoone ", 10));
    // Deleting also fills the register.
    assert_eq!(run("ab", "xp"), s("ba", 1));
    assert_eq!(run("a\nb", "ddp"), s("b\na", 2));
}

#[test]
fn text_objects() {
    assert_eq!(run("one two three", "wdiw"), s("one  three", 4));
    assert_eq!(run("one two three", "wdaw"), s("one three", 4));
    assert_eq!(run("one two", "wdaw"), s("one", 2));
    assert_eq!(run("foo(bar, baz)", "fbci(x<Esc>"), s("foo(x)", 4));
    assert_eq!(run("f(a(b)c)", "fbda("), s("f(ac)", 3));
    assert_eq!(run("f(a(b)c)", "fcdi("), s("f()", 2));
    assert_eq!(
        run("say \"hi there\" now", "fhci\"yo<Esc>"),
        s("say \"yo\" now", 6)
    );
    assert_eq!(run("x = [1, 2]", "$di["), s("x = []", 5));
    assert_eq!(run("a\nb\n\nc\nd", "dap"), s("c\nd", 0));
    // (The empty line before the paragraph is left, and the cursor on it.)
    assert_eq!(run("a\nb\n\nc\nd", "Gdip"), s("a\nb\n\n", 4));
}

#[test]
fn single_commands() {
    assert_eq!(run("a\n  b", "J"), s("a b", 1));
    assert_eq!(run("a\n\nb", "J"), s("a\nb", 0));
    assert_eq!(run("abc", "rx"), s("xbc", 0));
    assert_eq!(run("abc", "2rx"), s("xxc", 1));
    assert_eq!(run("abc", "5rx"), s("abc", 0));
    assert_eq!(run("abc", "sX<Esc>"), s("Xbc", 0));
    // Shifting leaves the cursor in the column it was in.
    assert_eq!(run("a\nb", ">>"), s("    a\nb", 0));
    assert_eq!(run("    a\n\tb\n  c", "3<<"), s("a\nb\nc", 0));
    assert_eq!(run("a\nb", "Vj>"), s("    a\n    b", 0));
}

#[test]
fn motions() {
    assert_eq!(run("a b c d", "3w").1, 6);
    assert_eq!(run("a b c d", "$").1, 6);
    assert_eq!(run("  ab", "$0").1, 0);
    assert_eq!(run("  ab", "$^").1, 2);
    assert_eq!(run("a\nb\nc\nd", "2j").1, 4);
    assert_eq!(run("a\nb\nc\nd", "G").1, 6);
    assert_eq!(run("a\nb\nc\nd", "Ggg").1, 0);
    assert_eq!(run("a\nb\nc\nd", "3G").1, 4);
    assert_eq!(run("a\nb\nc\nd", ":2<CR>").1, 2);
    assert_eq!(run("a\nb\n\nc", "}").1, 4);
    assert_eq!(run("a\nb\n\nc", "G{").1, 4);
    assert_eq!(run("a\nb\n\nc", "d}"), s("\nc", 0));
    assert_eq!(run("abc,def", "dt,"), s(",def", 0));
    assert_eq!(run("abc,def", "df,"), s("def", 0));
    assert_eq!(run("abc,def", "$dFc"), s("abf", 2));
    assert_eq!(run("abc", "fz").1, 0);
}

#[test]
fn vertical_movement_remembers_its_column() {
    let text = "abcdef\nab\nabcdef";
    assert_eq!(run(text, "4lj").1, 8); // clamped to the short line
    assert_eq!(run(text, "4ljj").1, 14); // and back out to column 4
    assert_eq!(run(text, "$jj").1, 15); // `$` sticks to line ends
}

#[test]
fn visual_mode() {
    assert_eq!(run("one two three", "wved"), s("one  three", 4));
    assert_eq!(run("a\nb\nc", "Vjd"), s("c", 0));
    assert_eq!(run("hello", "vly$p"), s("hellohe", 6));
    assert_eq!(run("one two", "viwcX<Esc>"), s("X two", 0));
    assert_eq!(run("one two", "wviwohd"), s("one", 2));
    assert_eq!(run("one two", "yiwwviwp"), s("one one", 6));

    let mut e = editor("abc\ndef");
    e.feed("lv");
    assert_eq!((e.mode(), e.selection()), (Mode::Visual, Some((1, 2))));
    e.feed("j");
    assert_eq!(e.selection(), Some((1, 6)));
    e.feed("V");
    assert_eq!((e.mode(), e.selection()), (Mode::VisualLine, Some((0, 7))));
    e.feed("<Esc>");
    assert_eq!((e.mode(), e.selection()), (Mode::Normal, None));
}

#[test]
fn undo_and_redo() {
    let mut e = editor("abc");
    e.feed("xx");
    assert_eq!(e.text(), "c");
    e.feed("u");
    assert_eq!((e.text(), e.cursor()), s("bc", 0));
    e.feed("u");
    assert_eq!(e.text(), "abc");
    e.feed("u");
    assert_eq!(e.message(), Some("Already at oldest change"));
    e.feed("<C-r>");
    assert_eq!(e.text(), "bc");
    e.feed("2u");
    assert_eq!(e.text(), "abc");
}

#[test]
fn an_insert_session_is_one_undo_step() {
    let mut e = editor("");
    e.feed("ione<Esc>a two<Esc>");
    assert_eq!(e.text(), "one two");
    e.feed("u");
    assert_eq!((e.text(), e.cursor()), s("one", 2));
    e.feed("u");
    assert_eq!(e.text(), "");

    // A change that opens Insert mode is undone together with what was typed.
    let mut e = editor("one two");
    e.feed("cwthree<Esc>u");
    assert_eq!(e.text(), "one two");
}

#[test]
fn searching() {
    let text = "foo bar\nBaz foo";
    assert_eq!(run(text, "/foo<CR>").1, 12);
    assert_eq!(run(text, "/foo<CR>n").1, 0); // wraps around
    assert_eq!(run(text, "/foo<CR>N").1, 0);
    assert_eq!(run(text, "/baz<CR>").1, 8); // lowercase pattern ignores case
    assert_eq!(run(text, "/BAZ<CR>").1, 0); // uppercase pattern does not
    assert_eq!(run(text, "d/bar<CR>"), s("bar\nBaz foo", 0));

    let mut e = editor(text);
    e.feed("/nope<CR>");
    assert_eq!(e.message(), Some("E486: Pattern not found: nope"));
}

#[test]
fn the_command_line() {
    let mut e = editor("a");
    assert_eq!(e.feed(":q<CR>"), [Request::Close]);
    assert_eq!(e.feed(":qa<CR>"), [Request::Quit]);
    assert_eq!(e.feed(":q!<CR>:quit!<CR>"), vec![Request::CloseAnyway; 2]);
    assert_eq!(e.feed(":qa!<CR>:qall!<CR>"), vec![Request::QuitAnyway; 2]);
    assert_eq!(
        e.feed(":bd!<CR>:tabc!<CR>"),
        vec![Request::CloseTabAnyway; 2]
    );
    assert_eq!(
        e.feed(":wq!<CR>:x!<CR>:exit<CR>"),
        [
            Request::WriteClose,
            Request::UpdateClose,
            Request::UpdateClose
        ]
    );
    assert_eq!(e.feed(":wqa!<CR>:xa!<CR>"), vec![Request::WriteQuit; 2]);
    assert_eq!(e.feed(":w<CR>:w!<CR>"), vec![Request::Save; 2]);
    assert_eq!(
        e.feed(":wa<CR>:up<CR>:update<CR>"),
        [Request::SaveAll, Request::Update, Request::Update]
    );
    assert_eq!(e.feed(":e<CR>"), [Request::FindNote]);
    assert_eq!(e.feed(":e!<CR>:edit!<CR>"), vec![Request::Revert; 2]);
    assert_eq!(
        e.feed(":e ideas/next.md<CR>"),
        [Request::Open("ideas/next.md".into())]
    );
    assert_eq!(e.feed(":bogus<CR>"), []);
    assert_eq!(e.message(), Some("E492: Not an editor command: bogus"));

    e.feed(":wq");
    assert_eq!(e.prompt(), Some((':', "wq")));
    e.feed("<BS><BS><BS>");
    assert_eq!(e.prompt(), None);
    e.feed(":q<Esc>");
    assert_eq!(e.prompt(), None);
    assert_eq!(e.text(), "a");
}

#[test]
fn pending_keys_are_shown_until_the_command_completes() {
    let mut e = editor("one two three");
    e.feed("2d");
    assert_eq!(e.pending_keys(), "2d");
    e.feed("w");
    assert_eq!(e.text(), "three");
    e.feed("d<Esc>x");
    assert_eq!(e.text(), "hree");
}

#[test]
fn user_perceived_characters_are_edited_whole() {
    // "e" + combining accent is one character to the user.
    assert_eq!(run("e\u{301}x", "x"), s("x", 0));
    assert_eq!(run("xe\u{301}", "$x"), s("x", 0));
    assert_eq!(run("e\u{301}x", "a<BS><Esc>"), s("x", 0));
}

#[test]
fn windows_line_endings_are_kept() {
    assert_eq!(run("a\r\nb", "A!<Esc>"), s("a!\r\nb", 1));
    assert_eq!(run("a\r\nb", "oz<Esc>"), s("a\r\nz\r\nb", 3));
    assert_eq!(run("a\r\nb", "$").1, 0);
    assert_eq!(run("a\r\nb", "jdd"), s("a", 0));
}

#[test]
fn the_plain_keymap_just_types() {
    let mut e = Editor::new(
        Arc::new(NoteDoc::with_text("", "setup")),
        "me",
        Keymap::Plain,
    );
    e.feed("hi there<Left><Left>X<Esc>dd<CR>");
    assert_eq!(e.text(), "hi theXdd\nre");
    e.feed("<Home>> <End>!");
    assert_eq!(e.text(), "hi theXdd\n> re!");
    e.feed("<C-Left><C-Left>_");
    assert_eq!(e.text(), "hi theXdd\n> _re!");
    e.feed("<C-z>");
    assert_eq!(e.text(), "hi theXdd\n> re!");
    assert_eq!(e.feed("<C-s>"), [Request::Save]);
    assert_eq!(e.feed("<C-q>"), [Request::Quit]);
}

#[test]
fn a_final_line_break_does_not_make_an_extra_line() {
    assert_eq!(run("a\nb\n", "G").1, 2);
    assert_eq!(run("a\nb\n", "jjj").1, 2);
    assert_eq!(run("a\nb\n", "Gox<Esc>"), s("a\nb\nx\n", 4));
    assert_eq!(run("a\n", "dd"), s("", 0));
    assert_eq!(run("a\nb\n", "Gdd"), s("a\n", 0));
    assert_eq!(run("a\nb\n", "dG"), s("", 0));
    assert_eq!(run("a\nb\n", "yyGp"), s("a\nb\na\n", 4));
    assert_eq!(run("a\nb\n", "}").1, 2);
    // An empty line before the final break is a line like any other.
    assert_eq!(run("a\nb\n\n", "G").1, 4);

    // The plain keymap lets the cursor go after the final break.
    let mut e = Editor::new(
        Arc::new(NoteDoc::with_text("a\n", "setup")),
        "me",
        Keymap::Plain,
    );
    e.feed("<C-End>x");
    assert_eq!(e.text(), "a\nx");
}

#[test]
fn clicking_places_the_cursor() {
    let mut e = editor("abc\ndef");
    e.feed("v");
    e.set_cursor(5);
    assert_eq!((e.mode(), e.cursor()), (Mode::Normal, 5));
    e.set_cursor(99);
    assert_eq!(e.cursor(), 6);
    // Outside Insert mode the cursor cannot sit past the last character.
    e.set_cursor(3);
    assert_eq!(e.cursor(), 2);
}

#[derive(Clone, Default)]
struct FakeClipboard(Rc<RefCell<Option<String>>>);

impl Clipboard for FakeClipboard {
    fn get(&mut self) -> Option<String> {
        self.0.borrow().clone()
    }
    fn set(&mut self, text: &str) {
        *self.0.borrow_mut() = Some(text.to_owned());
    }
}

#[test]
fn the_system_clipboard_is_the_register() {
    let clipboard = FakeClipboard::default();
    let mut e = editor("one two");
    e.set_clipboard(Box::new(clipboard.clone()));

    e.feed("yiw");
    assert_eq!(clipboard.0.borrow().as_deref(), Some("one"));

    // Something copied in another program is what `p` pastes.
    *clipboard.0.borrow_mut() = Some("EXT".into());
    e.feed("$p");
    assert_eq!(e.text(), "one twoEXT");

    // A copied line pastes as a line.
    *clipboard.0.borrow_mut() = Some("whole line\r\n".into());
    e.feed("p");
    assert_eq!(e.text(), "one twoEXT\nwhole line");

    e.feed("i<C-v><Esc>");
    assert_eq!(e.text(), "one twoEXT\nwhole line\r\nwhole line");
}

#[test]
fn clipboard_paste_replaces_a_selection_only_when_content_is_available() {
    let selected = |keymap| {
        let mut e = Editor::new(
            Arc::new(NoteDoc::with_text("a word", "setup")),
            "me",
            keymap,
        );
        let clipboard = FakeClipboard::default();
        e.set_clipboard(Box::new(clipboard.clone()));
        e.select(2, 6);
        (e, clipboard)
    };

    let (mut e, clipboard) = selected(Keymap::Plain);
    e.feed("<C-v>");
    assert_eq!(e.selection(), Some((2, 6)));
    assert_eq!(e.text(), "a word");
    *clipboard.0.borrow_mut() = Some("picture".into());
    e.feed("<C-v>");
    assert_eq!(e.text(), "a picture");
    e.feed("<C-z>");
    assert_eq!(e.text(), "a word");

    let (mut e, clipboard) = selected(Keymap::Modal);
    *clipboard.0.borrow_mut() = Some("picture".into());
    e.feed("p");
    assert_eq!(e.text(), "a picture");
    e.feed("u");
    assert_eq!(e.text(), "a word");
    e.select(2, 6);
    e.feed("\"+p");
    assert_eq!(e.text(), "a picture");
}

#[test]
fn ctrl_v_is_not_a_paste_where_the_keys_are_vims() {
    let mut e = editor("a word\nanother");
    let clipboard = FakeClipboard::default();
    e.set_clipboard(Box::new(clipboard.clone()));
    *clipboard.0.borrow_mut() = Some("picture".into());

    e.feed("<C-v>");
    assert_eq!(e.text(), "a word\nanother");
    assert_eq!(e.message(), Some("Block selection is not supported yet"));
    e.feed("wve<C-v>");
    assert_eq!(
        (e.text(), e.mode()),
        ("a word\nanother".into(), Mode::Visual)
    );
    assert_eq!(e.selection(), Some((2, 6)));
    e.feed("<Esc>d<C-v>j");
    assert_eq!(e.text(), "a word\nanother");
}

// ---- more than one writer ---------------------------------------------------

/// Two editors on replicas of the same note, exchanging updates by hand.
fn pair(text: &str) -> (Editor, Editor) {
    let a = Arc::new(NoteDoc::with_text(text, "setup"));
    let b = Arc::new(NoteDoc::from_bytes(&a.snapshot().unwrap()).unwrap());
    (
        Editor::new(a, "alice", Keymap::Modal),
        Editor::new(b, "bob", Keymap::Modal),
    )
}

fn deliver(from: &mut Editor, to: &mut Editor) {
    let updates = from.take_updates();
    to.apply_remote(&updates);
}

#[test]
fn two_editors_converge_and_cursors_stay_on_their_text() {
    let (mut alice, mut bob) = pair("hello world");
    alice.feed("w"); // on "world"
    assert_eq!(alice.cursor(), 6);

    bob.feed("I>>> <Esc>");
    deliver(&mut bob, &mut alice);
    assert_eq!(alice.text(), ">>> hello world");
    assert_eq!(alice.cursor(), 10, "still on the w of world");

    // Both type at once, each without having seen the other's edit.
    alice.feed("cwthere<Esc>");
    bob.feed("A!<Esc>");
    deliver(&mut alice, &mut bob);
    deliver(&mut bob, &mut alice);
    assert_eq!(alice.text(), ">>> hello there!");
    assert_eq!(alice.text(), bob.text());
    assert!(!alice.take_needs_sync());
}

#[test]
fn undo_leaves_other_peoples_edits_alone() {
    let (mut alice, mut bob) = pair("base\n");
    alice.feed("Amine<Esc>");
    deliver(&mut alice, &mut bob);
    bob.feed("Otheirs<Esc>");
    deliver(&mut bob, &mut alice);
    assert_eq!(alice.text(), "theirs\nbasemine\n");

    alice.feed("u");
    assert_eq!(alice.text(), "theirs\nbase\n");
    deliver(&mut alice, &mut bob);
    assert_eq!(bob.text(), "theirs\nbase\n");

    // Bob's edit is not Alice's to undo.
    alice.feed("u");
    assert_eq!(alice.text(), "theirs\nbase\n");
}

#[test]
fn a_selection_survives_remote_edits() {
    let (mut alice, mut bob) = pair("one two three");
    alice.feed("wviw");
    assert_eq!(alice.selection(), Some((4, 7)));

    bob.feed("Izero <Esc>");
    deliver(&mut bob, &mut alice);
    assert_eq!(alice.selection(), Some((9, 12)));
    alice.feed("d");
    assert_eq!(alice.text(), "zero one  three");
}

#[test]
fn a_word_is_taken_off_a_prompt_whatever_the_space_before_it() {
    use folio_editor::before_last_word;
    assert_eq!(before_last_word("foo bar"), 4);
    assert_eq!(before_last_word("foo bar  "), 4);
    assert_eq!(before_last_word("bar"), 0);
    assert_eq!(before_last_word(""), 0);
    // A space that is more than one byte: the wide one of a Chinese or
    // Japanese keyboard, and the one that does not break.
    assert_eq!(before_last_word("foo\u{3000}bar"), 6);
    assert_eq!(before_last_word("foo\u{a0}bar "), 5);

    let mut e = editor("some text");
    e.feed("gg/foo\u{3000}bar<C-w>");
    assert_eq!(e.prompt(), Some(('/', "foo\u{3000}")));
    e.feed("<C-w>");
    assert_eq!(e.prompt(), Some(('/', "")));
    e.feed("<Esc>:s/a\u{a0}b<C-w>");
    assert_eq!(e.prompt(), Some((':', "s/a\u{a0}")));
}

#[test]
fn a_note_is_changed_until_it_is_written_or_undone_to_what_was_written() {
    let mut e = editor("one\ntwo\n");
    assert!(!e.is_modified());
    e.feed("jyyggw");
    assert!(!e.is_modified(), "moving and yanking change nothing");
    e.feed("x");
    assert!(e.is_modified());
    e.feed("u");
    assert!(!e.is_modified(), "undone to what it was");
    e.feed("<C-r>");
    assert!(e.is_modified());
    e.mark_written();
    assert!(!e.is_modified());
    e.feed("u");
    assert!(e.is_modified(), "undone to before what was written");
    e.feed("<C-r>");
    assert!(!e.is_modified());

    e.feed("ifoo");
    assert!(e.is_modified(), "while it is being typed");
    e.feed("<Esc>");
    e.mark_written();
    assert!(!e.is_modified());
    e.feed("udd");
    assert!(e.is_modified());
    e.feed("u");
    assert!(e.is_modified());
    e.feed("<C-r>");
    assert!(e.is_modified());
}
