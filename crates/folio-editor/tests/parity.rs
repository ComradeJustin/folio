//! Behaving like Neovim: the commands and motions a Vim user reaches for
//! without thinking, and searching.

use std::sync::Arc;

use folio_core::NoteDoc;
use folio_editor::{Editor, Keymap, Mode, Request, Scroll};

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
fn dot_repeats_the_last_change() {
    assert_eq!(run("a b c d", "dw."), s("c d", 0));
    assert_eq!(run("abc", "x.."), s("", 0));
    assert_eq!(run("a\nb\nc\nd", "dd."), s("c\nd", 0));
    assert_eq!(run("one two three", "cwX<Esc>w."), s("X X three", 2));
    assert_eq!(run("x", "A!<Esc>.."), s("x!!!", 3));
    assert_eq!(run("a\nb", "ohello<Esc>j."), s("a\nhello\nb\nhello", 14));
    // A count replaces the one the change was made with.
    assert_eq!(run("a b c d e", "dw2."), s("d e", 0));
    assert_eq!(run("a b c d e f", "2dw."), s("e f", 0));
    // Moving, yanking and undoing are not changes.
    assert_eq!(run("a b c", "xwyiwu."), s(" b c", 0));
    assert_eq!(run("abc", "."), s("abc", 0));
    // A repeat is undone as one step.
    assert_eq!(run("one two three", "cwX<Esc>w.u"), s("X two three", 2));
    // Changes made from Visual mode and the command line repeat too.
    assert_eq!(run("abcdef", "vld."), s("ef", 0));
    assert_eq!(run("a a\na a", ":s/a/b/<CR>j."), s("b a\nb a", 4));
}

#[test]
fn more_motions() {
    assert_eq!(run("a,b,c,d", "f,;").1, 3);
    assert_eq!(run("a,b,c,d", "f,;,").1, 1);
    assert_eq!(run("a,b,c", "t,;").1, 2);
    assert_eq!(run("a,b,c", "$F,,").1, 3);
    assert_eq!(run("f(a[b]c)", "%").1, 7);
    assert_eq!(run("f(a[b]c)", "%%").1, 1);
    assert_eq!(run("x = (1 + 2) * 3", "d%"), s(" * 3", 0));
    assert_eq!(run("foo bar", "$ge").1, 2);
    assert_eq!(run("ab  ", "g_").1, 1);
    assert_eq!(run("a\n  b\nc", "+").1, 4);
    assert_eq!(run("a\n  b\nc", "+-").1, 0);
    assert_eq!(run("a\n  b\nc", "<CR>").1, 4);
    assert_eq!(run("abcdef", "4|").1, 3);
    assert_eq!(run("ab\ncd", "j<BS>").1, 1);
    assert_eq!(run("ab\ncd", "gj").1, 3);

    let mut e = editor("1\n2\n3\n4\n5\n6\n7\n8");
    e.set_view(2, 4);
    e.feed("H");
    assert_eq!(e.line_col().0, 2);
    e.feed("L");
    assert_eq!(e.line_col().0, 5);
    e.feed("M");
    assert_eq!(e.line_col().0, 4);
}

#[test]
fn searching_for_the_word_under_the_cursor() {
    assert_eq!(run("foo bar foo baz foo", "*").1, 8);
    assert_eq!(run("foo bar foo baz foo", "**").1, 16);
    assert_eq!(run("foo bar foo baz foo", "*#").1, 0);
    assert_eq!(run("foo bar foo", "wl*").1, 4); // only one "bar": back to its start
    assert_eq!(run("food foo", "*").1, 0); // whole words only
    assert_eq!(run("foo bar foo", "*n").1, 0);
}

#[test]
fn case_commands() {
    assert_eq!(run("abc", "~~"), s("ABc", 2));
    assert_eq!(run("abc", "3~"), s("ABC", 2));
    assert_eq!(run("Hello World", "guw"), s("hello World", 0));
    assert_eq!(run("Hello World", "gUU"), s("HELLO WORLD", 0));
    assert_eq!(run("Hello World", "g~~"), s("hELLO wORLD", 0));
    assert_eq!(run("abc", "vlU"), s("ABc", 0));
    assert_eq!(run("ABC", "vlu"), s("abC", 0));
    assert_eq!(run("aBc", "v$~"), s("AbC", 0));
}

#[test]
fn more_commands() {
    assert_eq!(run("one two", "wYP"), s("one twotwo", 6));
    assert_eq!(run("one two", "viw<Esc>wgvd"), s(" two", 0));
    assert_eq!(run("a\n  b\nc", "gJ"), s("a  b\nc", 1));
    assert_eq!(run("a\nb\nc", "3J"), s("a b c", 3));
    assert_eq!(run("ab\ncd", "A<Del><Esc>"), s("abcd", 1));
}

#[test]
fn more_visual_commands() {
    assert_eq!(run("a b\nc\nd", "vjJ"), s("a b c\nd", 3));
    assert_eq!(run("abc", "vlrx"), s("xxc", 0));
    assert_eq!(run("ab\ncd\nef", "jvD"), s("ab\nef", 3));
    assert_eq!(run("one two", "wvs!<Esc>"), s("one !wo", 4));
    assert_eq!(run("ab\ncd", "vYjp"), s("ab\ncd\nab", 6));
    assert_eq!(run("  ab\ncd", "vCx<Esc>"), s("  x\ncd", 2));
}

#[test]
fn marks() {
    assert_eq!(run("a\nb\nc\nd", "jmaGdd'a"), s("a\nb\nc", 2));
    assert_eq!(run("a\n  bcd", "jlllmbgg`b").1, 5);
    assert_eq!(run("a\n  bcd", "jlllmbgg'b").1, 4);
    // `''` goes back to where the last jump started.
    assert_eq!(run("a\nb\nc", "G''").1, 0);
    assert_eq!(run("a b\nc\nd", "wG``").1, 2);
    let mut e = editor("a");
    e.feed("'z");
    assert_eq!(e.message(), Some("E20: Mark not set"));
}

#[test]
fn registers() {
    assert_eq!(run("one two", "\"ayiww\"byiw\"aP"), s("one onetwo", 6));
    // The black hole register keeps a delete from replacing what was yanked.
    assert_eq!(run("one two", "yiww\"_diwp"), s("one one", 6));
    assert_eq!(run("ab", "\"_xP"), s("b", 0));
    // `"0` still holds the last yank after a delete.
    assert_eq!(run("one two", "yiwwdiw\"0p"), s("one one", 6));
    // An uppercase name appends.
    assert_eq!(run("ab", "\"ayll\"Ayl\"ap"), s("abab", 3));
}

#[test]
fn more_insert_mode_keys() {
    assert_eq!(run("foo bar", "A<C-u>x<Esc>"), s("x", 0));
    assert_eq!(run("abc", "A<C-h><Esc>"), s("ab", 1));
    assert_eq!(run("ab", "i<C-t><Esc>"), s("    ab", 3));
    assert_eq!(run("    ab", "A<C-d><Esc>"), s("ab", 1));
    assert_eq!(run("one", "yiwA <C-r>\"<Esc>"), s("one one", 6));
    assert_eq!(run("a", "A<C-j>b<Esc>"), s("a\nb", 2));

    // Ctrl-[ and Ctrl-C leave Insert mode like Escape.
    let mut e = editor("");
    e.feed("ia<C-[>");
    assert_eq!(e.mode(), Mode::Normal);
    e.feed("ab<C-c>");
    assert_eq!((e.mode(), e.text()), (Mode::Normal, "ab".to_owned()));
}

#[test]
fn a_search_shows_its_match_while_being_typed() {
    let mut e = editor("a foo b foo");
    e.feed("/fo");
    assert_eq!((e.cursor(), e.prompt()), (2, Some(('/', "fo"))));
    assert_eq!(e.highlights(0, 0), [(2, 4), (8, 10)]);
    e.feed("x");
    assert_eq!(e.cursor(), 0, "no match: back where the search started");
    e.feed("<BS><Esc>");
    assert_eq!((e.cursor(), e.prompt()), (0, None));
    assert_eq!(e.highlights(0, 0), []);

    e.feed("/foo<CR>");
    assert_eq!(e.cursor(), 2);
    assert_eq!(
        e.highlights(0, 0),
        [(2, 5), (8, 11)],
        "matches stay highlighted"
    );
    e.feed(":noh<CR>");
    assert_eq!(e.highlights(0, 0), []);
    e.feed("n");
    assert_eq!(
        (e.cursor(), e.highlights(0, 0).len()),
        (8, 2),
        "searching again highlights again"
    );
}

#[test]
fn searching_backward_and_with_patterns() {
    assert_eq!(run("foo a foo", "$?foo<CR>").1, 6);
    assert_eq!(run("foo a foo", "$?foo<CR>n").1, 0);
    assert_eq!(run("foo a foo", "$?foo<CR>nN").1, 6);
    assert_eq!(run("a1 b22 c333", "/\\d\\{2}<CR>").1, 4);
    assert_eq!(run("cat dog", "/dog\\|bird<CR>").1, 4);
    assert_eq!(run("the other the", "/\\<the\\><CR>").1, 10);
    assert_eq!(run("a.b axb", "/a.b<CR>").1, 4);
    assert_eq!(run("x c++ y", "/c++<CR>").1, 2);
    // An empty search repeats the last one; Up recalls earlier searches.
    assert_eq!(run("foo a foo b foo", "/foo<CR>/<CR>").1, 12);
    assert_eq!(run("ab ab cd cd", "/ab<CR>/cd<CR>/<Up><Up><CR>").1, 0);

    let mut e = editor("foo a foo");
    e.feed("n");
    assert_eq!(e.message(), Some("E35: No previous regular expression"));
    e.feed("/foo<CR>n");
    assert_eq!(e.message(), Some("search hit BOTTOM, continuing at TOP"));
}

#[test]
fn substituting() {
    assert_eq!(run("foo bar foo", ":s/foo/X/<CR>"), s("X bar foo", 0));
    assert_eq!(run("foo bar foo", ":s/foo/X/g<CR>"), s("X bar X", 0));
    assert_eq!(run("a\na\na", ":%s/a/b/<CR>"), s("b\nb\nb", 4));
    assert_eq!(
        run("a1 a2\na3", ":2s/a\\(\\d\\)/[\\1]/<CR>"),
        s("a1 a2\n[3]", 6)
    );
    assert_eq!(run("x\nx\nx", "Vj:s/x/y/<CR>"), s("y\ny\nx", 2));
    assert_eq!(run("a/b", ":s#/#-#<CR>"), s("a-b", 0));
    assert_eq!(run("Foo foo", ":s/foo/x/gi<CR>"), s("x x", 0));
    assert_eq!(run("a b", ":s/a/&&/<CR>"), s("aa b", 0));
    assert_eq!(run("a\nb\nc\nd", ":2,3d<CR>"), s("a\nd", 2));
    assert_eq!(run("a\nb\nc", ":.,$s/./x/<CR>u"), s("a\nb\nc", 0));

    let mut e = editor("a\na\na");
    e.feed(":%s/a/b/<CR>");
    assert_eq!(e.message(), Some("3 substitutions on 3 lines"));
    e.feed(":s/zzz/y/<CR>");
    assert_eq!(e.message(), Some("E486: Pattern not found: zzz"));
}

#[test]
fn keys_that_ask_the_host_for_something() {
    let mut e = editor("see [[Note]] here");
    assert_eq!(e.feed("<Space>"), [Request::Leader]);
    assert_eq!(e.feed("gt"), [Request::NextTab]);
    assert_eq!(e.feed("3gt"), [Request::GotoTab(3)]);
    assert_eq!(e.feed("gT"), [Request::PrevTab]);
    assert_eq!(
        e.feed("<C-Tab><C-S-Tab>"),
        [Request::NextTab, Request::PrevTab]
    );
    assert_eq!(
        e.feed("<C-o><C-i><Tab>"),
        [Request::Back, Request::Forward, Request::Forward]
    );
    assert_eq!(e.feed("<C-p>"), [Request::FindNote]);
    assert_eq!(
        e.feed(":e<CR>:tabnew x.md<CR>"),
        [Request::FindNote, Request::Open("x.md".into())]
    );
    assert_eq!(
        e.feed("zzzt"),
        [
            Request::Scroll(Scroll::Center),
            Request::Scroll(Scroll::Top)
        ]
    );
    assert_eq!(e.feed("<C-e>"), [Request::Scroll(Scroll::Lines(1))]);
    assert_eq!(e.feed("ZZ"), [Request::Close]);
    assert_eq!(e.feed("gd"), [Request::FollowLink]);

    // Enter follows a link when on one, and otherwise moves down.
    assert_eq!(e.link_under_cursor(), None);
    assert_eq!(e.feed("<CR>"), []);
    e.feed("f[");
    assert_eq!(
        e.link_under_cursor().map(|link| link.target),
        Some("Note".to_owned())
    );
    assert_eq!(e.feed("<CR>"), [Request::FollowLink]);
    // After an operator, Space is still a motion.
    e.feed("0d<Space>");
    assert_eq!(e.text(), "ee [[Note]] here");
}

#[test]
fn jumps_are_reported_to_the_host() {
    let mut e = editor("a\nb\nc\nd");
    e.feed("j");
    assert_eq!(e.take_jump(), None, "small moves are not jumps");
    e.feed("G");
    assert_eq!(e.take_jump(), Some(2));
    assert_eq!(e.take_jump(), None);
    e.jump_to(1, 0);
    assert_eq!((e.cursor(), e.take_jump()), (2, Some(6)));
    e.feed(":4<CR>");
    assert_eq!((e.cursor(), e.take_jump()), (6, Some(2)));
}
