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
    assert_eq!(run("a b c d e", "dw2."), s("d e", 0));
    assert_eq!(run("a b c d e f", "2dw."), s("e f", 0));
    assert_eq!(run("a b c", "xwyiwu."), s(" b c", 0));
    assert_eq!(run("abc", "."), s("abc", 0));
    assert_eq!(run("one two three", "cwX<Esc>w.u"), s("X two three", 2));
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
    assert_eq!(e.line_col().0, 3, "of four lines, the second");
}

#[test]
fn the_window_s_lines_are_the_ones_it_shows() {
    let mut e = editor("1\n2\n3\n4\n5");
    e.set_view(0, 30);
    e.feed("M");
    assert_eq!(e.line_col().0, 2);
    e.feed("L");
    assert_eq!(e.line_col().0, 4);
    e.feed("2L");
    assert_eq!(e.line_col().0, 3);
    e.feed("3H");
    assert_eq!(e.line_col().0, 2);
    let mut e = editor("1\n2\n3\n4");
    e.set_view(0, 30);
    e.feed("M");
    assert_eq!(e.line_col().0, 1);
    let mut e = editor("ab\n  cd\nefg\nhi");
    e.set_view(0, 10);
    e.feed("lM");
    assert_eq!(e.line_col(), (1, 1));
    e.feed("L");
    assert_eq!(e.line_col(), (3, 1));
}

#[test]
fn cw_changes_to_the_end_of_the_word_and_no_further() {
    assert_eq!(run("a b c", "cwX<Esc>"), s("X b c", 0));
    assert_eq!(run("ab\ncd", "lcwX<Esc>"), s("aX\ncd", 1));
    assert_eq!(run("a b c", "c2wX<Esc>"), s("X c", 0));
    assert_eq!(run("ab cd", "lc2wX<Esc>"), s("aX", 1));
    assert_eq!(run("foo.bar baz", "cWX<Esc>"), s("X baz", 0));
    assert_eq!(run("a  b c", "lcwX<Esc>"), s("aXb c", 1));
}

#[test]
fn a_selection_can_take_in_a_line_break() {
    assert_eq!(run("ab\ncd", "v$d"), s("cd", 0));
    assert_eq!(run("a\n\nb", "vjd"), s("b", 0));
    assert_eq!(run("a\n\nb", "jvd"), s("a\nb", 2));
    assert_eq!(run("ab\ncd", "$vld"), s("acd", 1));
    assert_eq!(run("abcdef\nab\nxyz", "4lvjd"), s("abcdxyz", 4));
    assert_eq!(run("ab\ncd", "v$hd"), s("\ncd", 0));
    assert_eq!(run("ab\ncd", "v$y$p"), s("abab\n\ncd", 2));
    assert_eq!(run("ab\ncd\n", "jv$d"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "v$<Esc>").1, 1);

    let mut e = editor("ab\ncd");
    e.feed("v$");
    assert_eq!(e.selection(), Some((0, 3)));
}

#[test]
fn the_last_selection_stays_with_its_text() {
    assert_eq!(run("a\nb\nc", "Vj>gvd"), s("c", 0));
    assert_eq!(run("one two", "wviw<Esc>0iXX <Esc>gvd"), s("XX one ", 6));
    assert_eq!(
        run("a\nb\nc", "jV<Esc>ggOx<Esc>:'<,'>d<CR>"),
        s("x\na\nc", 4)
    );
}

#[test]
fn pasting_over_a_selection() {
    assert_eq!(run("X\na\nb\nc", "yljjVp"), s("X\na\nX\nc", 4));
    assert_eq!(run("a\nb\nc", "yyGVp"), s("a\nb\na", 4));
    assert_eq!(run("a\nb\nc", "yyjVp"), s("a\na\nc", 2));
    assert_eq!(run("ab\ncd\nef", "ylGV2p"), s("ab\ncd\na\na", 6));
    assert_eq!(run("abc def\nX", "jyykllvllp"), s("ab\nX\nef\nX", 3));
    assert_eq!(run("abc def", "yiwwvep"), s("abc abc", 6));
}

#[test]
fn going_to_a_line_keeps_the_column() {
    assert_eq!(run("abc def\nxyz uvw", "5lG").1, 13);
    assert_eq!(run("abc def\nxyz uvw", "j5lgg").1, 5);
    assert_eq!(run("hello\nworld\nagain", "3l:2<CR>").1, 9);
    assert_eq!(run("abcdef\nab\nabcdef", "4ljG").1, 14);
    assert_eq!(run("hello\nworld\nagain", "3ldd"), s("world\nagain", 3));
    assert_eq!(run("hello\nworld\nagain", "3ldj"), s("again", 3));
    assert_eq!(run("hello\nworld\nagain", "G3ldk"), s("hello", 3));
    assert_eq!(run("hello\nworld\nagain", "3lVjd"), s("again", 3));
    assert_eq!(
        run("hello\nworld\nagain", "3l>>"),
        s("    hello\nworld\nagain", 3)
    );
    assert_eq!(run("    hello\nworld", "6l<<"), s("hello\nworld", 4));
    assert_eq!(run("hello\n  world\nagain", "G3lyk").1, 9);
    assert_eq!(
        run("  hello\n  world\nagain", "4lg~~"),
        s("  HELLO\n  world\nagain", 2)
    );
    assert_eq!(
        run("hello\n  world\nagain", "3l:d<CR>"),
        s("  world\nagain", 2)
    );
    assert_eq!(run("abc def\nghi", "w2gUU"), s("ABC DEF\nGHI", 4));
    assert_eq!(run("abc\nd\nefg", "G$vkkd"), s("abc", 2));
}

#[test]
fn dollar_and_caret_are_ordinary_inside_a_pattern() {
    assert_eq!(run("cost $100", "/$100<CR>").1, 5);
    assert_eq!(run("a^b ab", "$/a^b<CR>").1, 0);
    assert_eq!(run("x ab\nab", "/^ab<CR>").1, 5);
    assert_eq!(run("ab x\nx ab", "/ab$<CR>").1, 7);
    assert_eq!(run("cost $5", ":s/$5/x/<CR>"), s("cost x", 0));
}

#[test]
fn a_search_can_say_where_to_land() {
    assert_eq!(run("a foo b foo", "/foo/e<CR>").1, 4);
    assert_eq!(run("a foo b foo", "/foo/<CR>").1, 2);
    assert_eq!(run("a foo b foo", "$?foo?<CR>").1, 8);
    assert_eq!(run("a foo b foo", "/foo/s-1<CR>").1, 1);
    assert_eq!(run("a foo b foo", "/foo/e+1<CR>").1, 5);
    assert_eq!(run("a foo b foo", "/foo/b+1<CR>").1, 3);
    assert_eq!(run("ab\nfoo x", "/foo/e+2<CR>").1, 7);
    assert_eq!(run("a\nfoo\nb\nfoo\nc", "/foo/+1<CR>").1, 6);
    assert_eq!(run("a foo b foo", "/foo/e<CR>n").1, 10);
    assert_eq!(run("a foo b foo", "/foo/s-1<CR>n").1, 7);
    assert_eq!(run("a\nfoo\nb\nfoo\nc", "/foo/+1<CR>n").1, 12);
    assert_eq!(run("a foo b foo", "/foo<CR>//e<CR>").1, 4);
    assert_eq!(run("a foo b foo", "/foo/e<CR>//<CR>").1, 8);
    assert_eq!(run("a foo b foo", "/foo/e<CR>/<CR>").1, 10);
    assert_eq!(run("a foo b foo", "d/foo/e<CR>"), s(" b foo", 0));
    assert_eq!(run("a\nfoo\nb\nfoo\nc", "d/foo/+1<CR>"), s("foo\nc", 0));
    assert_eq!(run("a/b a/b", "/a\\/b<CR>").1, 4);
}

#[test]
fn a_search_can_be_followed_by_another() {
    assert_eq!(run("x a b a b", "/a/;/b<CR>").1, 4);
    assert_eq!(run("b1 a b2 b3", "/a/;?b<CR>").1, 0);
    assert_eq!(run("b1 a b2 b3 a", "$?a?;/b<CR>").1, 5);
    assert_eq!(run("foo bar foo bar", "/foo/e;/bar/e<CR>").1, 6);
    assert_eq!(run("foo bar foo bar", "/bar/e;/foo<CR>").1, 8);
    assert_eq!(run("x\na\nb\nc\nb", "/a/+1;/b<CR>").1, 8);
    assert_eq!(run("x a b a b c", "/a/;/b/;/c<CR>").1, 10);
    assert_eq!(run("x a b a b", "/a/;/b<CR>n").1, 8);
    assert_eq!(run("b1 a b2 b3", "/a/;?b<CR>n").1, 5);
    assert_eq!(run("b1 a b2 b3", "/a/;?b<CR>N").1, 8);
    assert_eq!(run("b1 a b2 b3 a", "$?a?;/b<CR>n").1, 0);
    assert_eq!(run("foo bar foo bar", "/foo/e;/bar/e<CR>n").1, 14);
    assert_eq!(run("foo bar foo bar", "/bar/;/foo/e<CR>n").1, 2);
    assert_eq!(run("x a b a b", "d/a/;/b<CR>"), s("b a b", 0));
    assert_eq!(run("x a b a b", "d/a/;/b/e<CR>"), s(" a b", 0));
    assert_eq!(run("x a b a b", "d/a/e;/b<CR>"), s(" a b", 0));
    assert_eq!(run("x\na\nb\nc\nb", "d/a/;/b/+1<CR>"), s("b", 0));
    assert_eq!(run("a x a x b", "v/a/;/x<CR>d"), s(" b", 0));
    assert_eq!(run("x a b a b a b", "2/a/;/b<CR>").1, 12);
    assert_eq!(run("x a b a b c", "/b<CR>0/a/;//<CR>").1, 6);
    assert_eq!(run("x a b a b c", "/a/;/b<CR>/<Up><CR>").1, 8);
    assert_eq!(run("x a b a b c", "/a/ ;/b<CR>").1, 2);
    assert_eq!(run("x a;b a b c", "/a;b<CR>").1, 2);

    let mut e = editor("x a b a b");
    e.feed("/a/;/zzz<CR>");
    assert_eq!(e.cursor(), 0);
    assert_eq!(e.message(), Some("E486: Pattern not found: zzz"));
    e.feed("d/zzz/;/b<CR>");
    assert_eq!((e.text().as_str(), e.cursor()), ("x a b a b", 0));
    e.feed("/a/;b<CR>");
    assert_eq!(e.cursor(), 0);
    assert_eq!(e.message(), Some("E386: Expected '?' or '/' after ';'"));
}

#[test]
fn a_motion_to_the_start_of_a_line_leaves_the_line_break() {
    assert_eq!(run("foo bar\nbaz\n\nqux", "wd}"), s("foo \n\nqux", 3));
    assert_eq!(run("one two\nfoo", "wd/foo<CR>"), s("one \nfoo", 3));
    assert_eq!(run("x foo\nbar", "jdb"), s("x \nbar", 1));
    assert_eq!(
        run("foo bar\nbaz\n\nqux", "wc}X<Esc>"),
        s("foo X\n\nqux", 4)
    );
    assert_eq!(run("a\n\nb\nc", "Gd{"), s("a\nc", 2));
    assert_eq!(run("  foo\nbar\n\nx", "wd}"), s("\nx", 0));
    assert_eq!(run("foo\nbar", "jdb"), s("bar", 0));
    assert_eq!(run("a\n\nb", "d2w"), s("b", 0));
    assert_eq!(run("foo \nbar", "dw"), s("\nbar", 0));
    assert_eq!(run("ab\n\n\ncd", "jdw"), s("ab\n\ncd", 3));
    assert_eq!(run("foo\nbar", "jd<BS>"), s("foobar", 3));
}

#[test]
fn joining_puts_a_space_only_where_one_is_wanted() {
    assert_eq!(run("a \nb", "J"), s("a b", 2));
    assert_eq!(run("foo(\n)", "J"), s("foo()", 4));
    assert_eq!(run("a\n   b", "J"), s("a b", 1));
    assert_eq!(run("a\t\nb", "J"), s("a\tb", 2));
    assert_eq!(run("\nb", "J"), s("b", 0));
    assert_eq!(run("a\n\nb", "3J"), s("a b", 1));
    assert_eq!(run("a \n  b", "gJ"), s("a   b", 2));
    assert_eq!(run("a\nb\nc", "GJ"), s("a\nb\nc", 4));
    assert_eq!(run("a\nb\nc", "j3J"), s("a\nb c", 3));
}

#[test]
fn indentation_nothing_was_typed_after_is_taken_back() {
    assert_eq!(run("  a", "o<Esc>"), s("  a\n\n", 4));
    assert_eq!(run("  a\n", "o<Esc>"), s("  a\n\n", 4));
    assert_eq!(run("a", "o<Esc>ix<Esc>"), s("a\nx\n", 2));
    assert_eq!(run("  x", "A<CR><CR>y<Esc>"), s("  x\n\n  y", 7));
    assert_eq!(run("  a", "O<Esc>"), s("\n  a", 0));
    assert_eq!(run("  foo", "cc<Esc>"), s("", 0));
    assert_eq!(run("  foo\n", "o<BS><Esc>"), s("  foo\n\n", 6));
    assert_eq!(run("  foo\n", "ox<BS><Esc>"), s("  foo\n  \n", 7));
    assert_eq!(run("  foo\nbar", "o<Up>x<Esc>"), s("  xfoo\n\nbar", 2));
    assert_eq!(run("  a\n", "o<Esc>u"), s("  a\n", 0));
    assert_eq!(run("  foo bar", "ea<CR><Esc>"), s("  foo\n  bar", 7));
    assert_eq!(run("foo bar", "ea<CR>x<Esc>"), s("foo\nxbar", 4));
    assert_eq!(
        run("  foo bar\nx", "wwi<CR><CR>y<Esc>"),
        s("  foo \n\n  ybar\nx", 10)
    );
    assert_eq!(run("    foo", "lli<CR><Esc>"), s("  \n  foo", 4));
}

#[test]
fn an_emptied_last_line_is_still_a_line() {
    assert_eq!(run("ab\ncd", "jD"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jd$"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "j0d$"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jdw"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jdiw"), s("ab\n\n", 3));
    assert_eq!(run("ab\nc", "jx"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jvld"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jv$d"), s("ab\n\n", 3));
    assert_eq!(run("ab\n    ", "j<<"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "j:s/cd//<CR>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jcc<Esc>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jS<Esc>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jC<Esc>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jcw<Esc>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jVc<Esc>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "jcc<Up>x<Esc>"), s("xab\n\n", 0));
    assert_eq!(run("ab\n\ncd", "Gdd"), s("ab\n\n", 3));
    assert_eq!(run("ab\n\ncd\nef", "jj2dd"), s("ab\n\n", 3));
    assert_eq!(run("ab\n\ncd", "GVd"), s("ab\n\n", 3));
    assert_eq!(run("ab\n\ncd", ":3d<CR>"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd", "j$r<CR>"), s("ab\nc\n\n", 5));
    assert_eq!(run("ab\ncd", "j:s/d/\\r/<CR>"), s("ab\nc\n\n", 5));
    assert_eq!(run("ab\ncd", "yyjlvp"), s("ab\nc\nab\n\n", 5));
    assert_eq!(run("ab", "yyddP"), s("ab\n\n", 0));
    assert_eq!(run("a\nb", ":%s/.//<CR>"), s("\n\n", 1));
    assert_eq!(run("ab\ncd\nef", "GDk."), s("ab\n\n\n", 3));
    assert_eq!(run("ab\ncd", "jDu"), s("ab\ncd", 3));
    assert_eq!(run("ab\ncd", "jlD"), s("ab\nc", 3));
    assert_eq!(run("ab\ncd", "jdd"), s("ab", 0));
    assert_eq!(run("ab", "D"), s("", 0));
    assert_eq!(run("ab\ncd\n", "jD"), s("ab\n\n", 3));
    assert_eq!(run("ab\ncd\n", "jdd"), s("ab\n", 0));
    assert_eq!(run("ab\ncd\n", "i<C-End>x<Esc>"), s("ab\ncdx\n", 5));

    let mut e = editor("ab\ncd");
    e.replace_range(3, 5, "");
    assert_eq!(e.text(), "ab\n");
    let mut e = editor("ab");
    e.append_line("cd");
    assert_eq!(e.text(), "ab\ncd\n");
}

#[test]
fn leaving_a_table_cell_leaves_the_cursor_where_it_was() {
    let table = "| a   | b   |\n| --- | --- |\n| 1   | 2   |";
    assert_eq!(run(table, "8li<Esc>"), s(table, 7));
    assert_eq!(run(table, "j3li<Esc>"), s(table, 16));
    assert_eq!(run(table, "A<Esc>"), s(table, 12));
    assert_eq!(
        run("| a | b |\n|---|---|\n| 1 | 2 |", "Gf2i<Esc>"),
        s(table, 35)
    );
}

#[test]
fn what_the_host_does_is_part_of_the_typing_it_is_done_in() {
    let mut e = editor("");
    e.start_typing_at_end();
    e.feed("hello<Esc>.");
    assert_eq!(e.text(), "hellohello");
    e.feed("u");
    assert_eq!(e.text(), "hello");

    let mut e = editor("abcdefgh");
    e.select(0, 2);
    e.feed("d.");
    assert_eq!(e.text(), "efgh");
    assert_eq!(run("one twotwo x", "viwdw."), s(" two x", 1));

    let mut e = editor("");
    e.feed("ihel");
    e.put(0, "hello", 0);
    e.feed(" there<Esc>");
    assert_eq!(e.text(), "hello there");
    e.feed("u");
    assert_eq!(e.text(), "");
    e.feed(".");
    assert_eq!(e.text(), "hello there");

    let mut e = editor("");
    e.feed("iteh ");
    e.replace_range(0, 3, "the");
    e.feed("cat<Esc>");
    assert_eq!(e.text(), "the cat");
    e.feed("u");
    assert_eq!(e.text(), "");
    e.feed(".");
    assert_eq!(e.text(), "the cat");
}

#[test]
fn paragraphs_end_at_empty_lines_only() {
    assert_eq!(run("a\n  \nb\n\nc", "}").1, 7);
    assert_eq!(run("a\n  \nb\n\nc", "G{").1, 7);
    assert_eq!(run("a\nb", "}").1, 2);
    assert_eq!(run("a\nb", "5}").1, 0);
    assert_eq!(run("foo\n\nbar", "Gge").1, 4);
    assert_eq!(run("foo\n  \nbar", "Gge").1, 2);
}

#[test]
fn commands_can_be_cut_short_as_in_vim() {
    let mut e = editor("a\nb\nc");
    assert_eq!(
        e.feed(":tabprev<CR>:bprev<CR>:tabnex<CR>"),
        [Request::PrevTab, Request::PrevTab, Request::NextTab]
    );
    assert_eq!(
        e.feed(":wri<CR>:clos<CR>:quita<CR>"),
        [Request::Save, Request::ClosePane, Request::Quit]
    );
    e.feed("/a<CR>:nohl<CR>");
    assert_eq!(e.highlights(0, 2), []);
    e.feed("n:nohls<CR>");
    assert_eq!(e.highlights(0, 2), []);
    e.feed(":2del<CR>");
    assert_eq!(e.text(), "a\nc");
    e.feed(":1sub/a/x/<CR>");
    assert_eq!(e.text(), "x\nc");
    e.feed(":no<CR>");
    assert_eq!(e.message(), Some("E492: Not an editor command: no"));
}

#[test]
fn substitute_flags() {
    let mut e = editor("a a\na\nb");
    e.feed(":%s/a/x/gn<CR>");
    assert_eq!(e.message(), Some("3 matches on 2 lines"));
    e.feed(":%s/a/x/n<CR>");
    assert_eq!(e.message(), Some("2 matches on 2 lines"));
    e.feed(":2s/a/x/n<CR>");
    assert_eq!(e.message(), Some("1 match on 1 line"));
    assert_eq!(e.text(), "a a\na\nb", "counting changes nothing");
    e.feed(":%s/a/x/gc<CR>");
    assert_eq!(e.text(), "a a\na\nb");
    assert!(e.message().is_some_and(|m| m.contains("does not support")));
    e.feed(":s/zzz/y/e<CR>");
    assert_eq!(e.message(), None);

    assert_eq!(
        run("foo bar", ":s/\\(foo\\) \\(bar\\)/\\u\\1 \\U\\2/<CR>").0,
        "Foo BAR"
    );
    assert_eq!(
        run("FOO BAR", ":s/\\(FOO\\) \\(BAR\\)/\\L\\1\\E \\l\\2/<CR>").0,
        "foo bAR"
    );
    assert_eq!(run("foo bar", ":s/\\w\\+/\\u&/g<CR>").0, "Foo Bar");
    assert_eq!(
        run("foo bar\nfoo", ":%s/foo/a\\rb/<CR>"),
        s("a\nb bar\na\nb", 10)
    );
}

#[test]
fn undo_puts_the_cursor_where_the_change_was_made() {
    assert_eq!(run("the the cat", "dwu"), s("the the cat", 0));
    assert_eq!(run("foo\nfoo\nfoo", "ddu"), s("foo\nfoo\nfoo", 0));
    assert_eq!(run("abc def", "wdwu").1, 4);
    assert_eq!(run("abc def ghi", "$dbu").1, 8);
    assert_eq!(run("abc def", "wcwxyz<Esc>0u").1, 4);
    assert_eq!(run("abc\nabc\nabc", "jlo<Esc>u").1, 5);
    assert_eq!(run("abc\nabc\nabc\nabc", "jjddggu").1, 8);
    assert_eq!(run("abc\ndef\nghi", "jlddggu<C-r>"), s("abc\nghi", 5));
}

#[test]
fn undo_puts_the_cursor_where_it_was_among_the_lines_changed() {
    assert_eq!(run("abc\n  def\nghi", "jll>>ggu").1, 6);
    assert_eq!(run("abc\n\n\n  def", "j3>>Gu").1, 4);
    assert_eq!(run("abc\ndef\nghi", "lJGu").1, 1);
    assert_eq!(run("abc\ndef\nghi", "lyyjpggu").1, 5);
    assert_eq!(run("abc\ndef\nghi", "lyyjPGu").1, 5);
    assert_eq!(run("abc", "$Xu").1, 1);
    assert_eq!(run("abc\ndef\nghi", "lvjJGu").1, 1);
    assert_eq!(run("abc\ndef\nghi", "lVjJGu").1, 0);
    assert_eq!(run("abc\ndef\nghi", "jlvkJGu").1, 1);
    assert_eq!(run("xa\nb\nxa\nxa", "Gl:%s/a/c/<CR>u").1, 0);
    assert_eq!(run("b\nxa\nxa", "$:2,3s/a/c/<CR>ggu").1, 2);
    assert_eq!(run("abc\ndef\nghi", "l:3d<CR>u").1, 9);
    assert_eq!(run("abcdef\nab\nxyz", "$:2d<CR>u").1, 8);
    assert_eq!(run("abc\ndef\nghi", "l2ccx<Esc>u").1, 5);
    assert_eq!(run("abc\ndef\nghi", "jlckx<Esc>u").1, 5);
    assert_eq!(run("abc\ndef\nghi", "lVjcx<Esc>u").1, 4);
    assert_eq!(run("abc\ndef\nghi", "jldGu<C-r>"), s("abc", 1));
    assert_eq!(
        run("abc\ndef\nghi", "jl>>u<C-r>"),
        s("abc\n    def\nghi", 5)
    );
    assert_eq!(run("abcdef\nab\nxyz", "j$dku<C-r>"), s("xyz", 2));
    assert_eq!(
        run("abcdef\nabcdefgh\nxyz", "j$Vk>u<C-r>"),
        s("    abcdef\n    abcdefgh\nxyz", 6)
    );
    assert_eq!(run("abc\ndef\nghi", "l2ccx<Esc>u<C-r>"), s("x\nghi", 3));
    assert_eq!(run("ab\ncdef\nghij", "j$2ccx<Esc>u<C-r>"), s("ab\nx", 3));
    assert_eq!(run("abc\ndef\nghi", "lxjdduu"), s("abc\ndef\nghi", 1));
    assert_eq!(run("abc\ndef\nghi", "lxjdd2u"), s("abc\ndef\nghi", 1));
    assert_eq!(run("abc\ndef\nghi", "lxjdd2u2<C-r>"), s("ac\nghi", 4));
    assert_eq!(run("abc\n\nghi", "jix<Esc>kdd2u"), s("abc\n\nghi", 4));
    assert_eq!(run("abc\ndef\nghi\njkl", "lxjddG$2u").1, 1);
}

#[test]
fn the_column_kept_to() {
    assert_eq!(run("abcdef\nab\nabcdef", "j5|j").1, 14);
    assert_eq!(
        run("abcdef\nab\nabcdef", "j9|kx"),
        s("abcde\nab\nabcdef", 4)
    );
    assert_eq!(run("abcdef\nab\nabcdef", "j5|dd"), s("abcdef\nabcdef", 11));
    assert_eq!(run("abcdefgh\ncd\nef gh ij kl", "8|jrxj").1, 13);
    assert_eq!(run("abcdefgh\ncd\nef gh ij kl", "8|jv<Esc>j").1, 13);
    assert_eq!(run("abcdefgh\ncd\nef gh ij kl", "8|jvj<Esc>").1, 19);
    assert_eq!(
        run("abcdefgh\n\ncd\nef gh ij kl", "8|j2D"),
        s("abcdefgh\nef gh ij kl", 16)
    );
    assert_eq!(
        run("abcdefgh\n\ncd\nef gh ij kl", "8|jd2w"),
        s("abcdefgh\nef gh ij kl", 16)
    );
    assert_eq!(
        run("abcdefgh\n\ncd ef gh ij", "8|jdw"),
        s("abcdefgh\ncd ef gh ij", 9)
    );
    assert_eq!(run("ab cd\n\nef gh ij\nkl", "$dap"), s("ef gh ij\nkl", 7));
    assert_eq!(
        run("ab cd\n\nef gh ij\nkl", "$>ap"),
        s("    ab cd\n\nef gh ij\nkl", 8)
    );
    assert_eq!(run("  alpha beta", "r<CR>"), s("\nalpha beta", 1));
    assert_eq!(run("  alpha beta", "lr<CR>"), s(" \n alpha beta", 2));
    assert_eq!(run("    ab cd", "llr<CR>"), s("  \n  ab cd", 4));
    assert_eq!(run("one\ntwo\nthree", "G$J").1, 12);
    assert_eq!(run("one\ntwo\nthree", "G$3J").1, 8);
}

#[test]
fn word_objects_go_on_over_the_ends_of_lines() {
    assert_eq!(run("one two\nthree four", "wdaw"), s("one\nthree four", 2));
    assert_eq!(run("one two\nthree four", "d3aw"), s("four", 0));
    assert_eq!(run("one two\nthree four", "wd2aw"), s("one four", 4));
    assert_eq!(run("one two\nthree four", "wd3aw"), s("one", 2));
    assert_eq!(run("one two\nthree four", "d4iw"), s(" four", 0));
    assert_eq!(run("one two\nthree four", "wc2aw!<Esc>"), s("one !four", 4));
    assert_eq!(
        run("one two\nthree four", "wy2awP"),
        s("one two\nthree two\nthree four", 4)
    );
    assert_eq!(run("one two\nthree four", "wv3awd"), s("one", 2));
    assert_eq!(run("one two\nthree four", "wvawawd"), s("onefour", 3));
    assert_eq!(run("one two\nthree four", "v5iwd"), s("four", 0));
    assert_eq!(run("one two\nthree four", "jwvh3iwd"), s("oneour", 3));
    assert_eq!(
        run("one two  \n  three four", "d2aw"),
        s("\n  three four", 0)
    );
    assert_eq!(run("one two  \n  three four", "d3aw"), s(" four", 0));
    assert_eq!(run("foo  \nbar", "d2iw"), s("\nbar", 0));
    assert_eq!(run("foo  \nbar", "d3iw"), s("", 0));
    assert_eq!(run("foo  \nbar", "$diw"), s("foo\nbar", 2));
    assert_eq!(run("foo  \nbar", "$yiw0P"), s("  foo  \nbar", 1));
    assert_eq!(run("foo  \nbar", "$daw"), s("foo", 2));
    assert_eq!(run("foo  \nbar", "$yaw0P"), s("  \nbarfoo  \nbar", 0));
    assert_eq!(run("foo  \nbar", "$vawd"), s("foo", 2));
    assert_eq!(run("ab\n\ncd", "jdiw"), s("ab\n\ncd", 3));
    assert_eq!(run("ab\n\ncd", "jviwd"), s("ab\ncd", 3));
    assert_eq!(run("ab\n\ncd", "jdaw"), s("ab", 0));
    assert_eq!(run("ab\n\ncd", "jd2iw"), s("ab", 0));
    assert_eq!(run("ab\n\ncd", "jyawggP"), s("\ncdab\n\ncd", 0));
    assert_eq!(run("ab\n\ncd", "jvawd"), s("ab\n\n", 3));
    assert_eq!(run("ab\n\ncd", "jcaw!<Esc>"), s("ab\n!", 3));
    assert_eq!(run("a\n\n\nb", "jdaw"), s("a\nb", 2));
    assert_eq!(run("a\n\n\nb", "jd2aw"), s("a", 0));
    assert_eq!(run("one two", "wd2aw"), s("one two", 6));
    assert_eq!(run("one two", "wd3iw"), s("one two", 6));
    assert_eq!(run("ab  ", "$daw"), s("ab  ", 3));
    assert_eq!(run("a\n\n\nb", "jd3iw"), s("a\n\n\nb", 4));
    assert_eq!(run("one two", "wv2aw<Esc>gvd"), s("one ", 3));
}

#[test]
fn text_objects_take_what_vim_takes() {
    assert_eq!(run("foo   bar baz", "3ldaw"), s("foo baz", 3));
    assert_eq!(run("  foo", "wdaw"), s("  ", 1));
    assert_eq!(run("one two three", "d2aw"), s("three", 0));
    assert_eq!(run("foo \"bar\" baz", "5lda\""), s("foo baz", 4));
    assert_eq!(run("foo \"bar\"", "5lda\""), s("foo", 2));
    assert_eq!(run("a\n\nb", "Gdap"), s("a", 0));
    assert_eq!(run("{\n    foo\n}", "jdi{"), s("{\n}", 2));
    assert_eq!(run("f(a,\n  b\n)", "ldi("), s("f(\n)", 1));
    assert_eq!(run("foo(bar)", "di("), s("foo()", 4));
    assert_eq!(run("ab\n\n\ncd", "jciwx<Esc>"), s("ab\nx\n\ncd", 3));
    assert_eq!(run("one two three", "vawawd"), s("three", 0));
    assert_eq!(run("one two three", "wviwiwd"), s("one three", 4));
    assert_eq!(run("a\nb\n\nc\nd", "vipipd"), s("c\nd", 0));
    assert_eq!(run("f(a, (b), c)", "6lva(a(d"), s("f", 0));
}

#[test]
fn star_looks_for_the_next_word_or_for_what_is_selected() {
    assert_eq!(run("foo(bar) bar", "3l*").1, 9);
    assert_eq!(run("a -> b -> c", "2l*").1, 5);
    let mut e = editor("foo.bar x foo.bar");
    e.feed("v6l*");
    assert_eq!((e.cursor(), e.mode()), (10, Mode::Normal));
    assert_eq!(run("ab ab ab", "$vh#").1, 3);
    let mut e = editor("foo bar foo");
    e.feed("*/<Up>");
    assert_eq!(e.prompt(), Some(('/', "\\<foo\\>")));
}

#[test]
fn operators_fail_at_the_edges_of_the_note() {
    assert_eq!(run("a\nb", "jdj"), s("a\nb", 2));
    assert_eq!(run("a\nb", "dk"), s("a\nb", 0));
    assert_eq!(run("a\nb", "j2dd"), s("a\nb", 2));
    assert_eq!(run("a\nb", "jJ"), s("a\nb", 2));
    assert_eq!(run("a\n  b", "j+").1, 2);
    assert_eq!(run("a\nb\nc", "j3dd"), s("a", 0));
    assert_eq!(run("a\nb\nc", "j5dj"), s("a", 0));
}

#[test]
fn counts_mean_what_they_mean_in_vim() {
    let ten = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10";
    assert_eq!(run(ten, "50%").1, 8);
    assert_eq!(run(ten, "33%").1, 6);
    assert_eq!(run(ten, "101%").1, 0);
    assert_eq!(run("a b\nc\nd\ne", "w3D"), s("a \ne", 1));
    assert_eq!(run("a b\nc\nd\ne", "w3C!<Esc>"), s("a !\ne", 2));
    assert_eq!(run("a b\nc\nd\ne", "w3YP"), s("a b\nc\ndb\nc\nd\ne", 2));
    assert_eq!(run("a\n b\n  c\nd", "3_").1, 7);
    assert_eq!(run("a\n b\n  c\nd", "d_"), s(" b\n  c\nd", 0));
    assert_eq!(run("a\n b\n  c\nd", "2d_"), s("  c\nd", 0));
    assert_eq!(run("a b c d e f g h", "d2w3."), s("f g h", 0));
    assert_eq!(run("a b c d e f g h", "2d2w3."), s("h", 0));
    assert_eq!(run("a b c d e f g h", "dw3.."), s("h", 0));
    assert_eq!(run("abcdefgh", "\"a2x3."), s("fgh", 0));
}

#[test]
fn deleting_back_while_typing_stops_where_the_typing_started() {
    assert_eq!(run("foo bar", "Abaz<C-w><Esc>"), s("foo bar", 6));
    assert_eq!(run("foo bar", "Abaz<C-w><C-w><Esc>"), s("foo ", 3));
    assert_eq!(run("    foo bar", "A<C-u><Esc>"), s("    ", 3));
    assert_eq!(run("    foo bar", "Abaz<C-u><Esc>"), s("    foo bar", 10));
    assert_eq!(run("    foo bar", "Abaz<C-u><C-u><C-u><Esc>"), s("", 0));
    assert_eq!(run("a\nfoo", "jI<C-u><Esc>"), s("afoo", 0));
    assert_eq!(run("  ab", "A<C-t><Esc>"), s("    ab", 5));
    assert_eq!(run("      ab", "A<C-d><Esc>"), s("    ab", 5));
}

#[test]
fn smaller_things() {
    assert_eq!(run("one two", "yiww\"ayiw\"0P"), s("one onetwo", 6));
    assert_eq!(run("ab", "\"ayll\"AylP"), s("aabb", 2));
    assert_eq!(
        run("a b\nc d\ne f", "\"ayiwj\"Ayy\"ap"),
        s("a b\nc d\na\nc d\ne f", 8)
    );
    assert_eq!(run("ab cd", "lr<CR>"), s("a\ncd", 2));
    assert_eq!(run("  abcd", "3l2r<CR>"), s("  a\n  d", 5));
    assert_eq!(run("abcd", "l5r<CR>"), s("abcd", 1));
    assert_eq!(run("a\nb\nc", "VjgJ"), s("ab\nc", 1));
    let mut e = editor("a\nb\nc\nd");
    e.feed("vjjgJ");
    assert_eq!((e.text().as_str(), e.mode()), ("abc\nd", Mode::Normal));
}

#[test]
fn searching_for_the_word_under_the_cursor() {
    assert_eq!(run("foo bar foo baz foo", "*").1, 8);
    assert_eq!(run("foo bar foo baz foo", "**").1, 16);
    assert_eq!(run("foo bar foo baz foo", "*#").1, 0);
    assert_eq!(run("foo bar foo", "wl*").1, 4);
    assert_eq!(run("food foo", "*").1, 0);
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
    assert_eq!(run("a\nb\nc", "G''").1, 0);
    assert_eq!(run("a b\nc\nd", "wG``").1, 2);
    let mut e = editor("a");
    e.feed("'z");
    assert_eq!(e.message(), Some("E20: Mark not set"));
}

#[test]
fn registers() {
    assert_eq!(run("one two", "\"ayiww\"byiw\"aP"), s("one onetwo", 6));
    assert_eq!(run("one two", "yiww\"_diwp"), s("one one", 6));
    assert_eq!(run("ab", "\"_xP"), s("b", 0));
    assert_eq!(run("one two", "yiwwdiw\"0p"), s("one one", 6));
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
fn the_last_substitution_can_be_done_again() {
    assert_eq!(run("a a\na a", ":s/a/b/<CR>j&"), s("b a\nb a", 4));
    assert_eq!(run("a a\na a", ":s/a/b/g<CR>j&"), s("b b\nb a", 4));
    assert_eq!(run("a a\na a", ":s/a/b/g<CR>j:s<CR>"), s("b b\nb a", 4));
    assert_eq!(run("a a\na a", ":s/a/b/g<CR>j:&<CR>"), s("b b\nb a", 4));
    assert_eq!(run("a a\na a", ":s/a/b/g<CR>j:&&<CR>"), s("b b\nb b", 4));
    assert_eq!(
        run("a a\na a\na a", ":s/a/b/g<CR>jg&"),
        s("b b\nb b\nb b", 8)
    );
    assert_eq!(run("a a\na a\na a", ":s/a/b/<CR>g&"), s("b b\nb a\nb a", 8));
    assert_eq!(
        run("a a\na a\na a", ":s/a/b/g<CR>:%&&<CR>"),
        s("b b\nb b\nb b", 8)
    );
    assert_eq!(run("a a\na a", ":s/a/b/<CR>j:s g<CR>"), s("b a\nb b", 4));
    assert_eq!(run("a a\na a", ":s/a/b/<CR>j:sg<CR>"), s("b a\nb b", 4));
    assert_eq!(run("a a\na a", ":s/a/b/<CR>j:&g<CR>"), s("b a\nb b", 4));
    assert_eq!(run("a a\na a", ":s/a/b/g<CR>j:&&g<CR>"), s("b b\nb a", 4));
    assert_eq!(
        run("a a\na a", ":s/a/b/g<CR>j:s/a/c/&<CR>"),
        s("b b\nc c", 4)
    );
    assert_eq!(run("a a", ":s/a/b/gg<CR>"), s("b a", 0));
    assert_eq!(
        run("a a\na a\na a", ":s/a/b/<CR>:s g 2<CR>"),
        s("b b\nb b\na a", 4)
    );
    assert_eq!(
        run("a a\na a\na a", ":s/a/b/<CR>:s2<CR>"),
        s("b b\nb a\na a", 4)
    );
    assert_eq!(
        run("a a\na a\na a", ":2s/a/b/g 5<CR>"),
        s("a a\nb b\nb b", 8)
    );
    assert_eq!(run("a a\na a\na a", ":s/a/b/<CR>2&"), s("b b\nb a\na a", 4));
    assert_eq!(
        run("a a\na a\na a", ":s/a/b/<CR>j3&"),
        s("b a\na a\na a", 4)
    );
    assert_eq!(run("a a\na a\na a", "j2:s/a/b/<CR>"), s("a a\nb a\nb a", 8));
    assert_eq!(
        run("a a\na a\na a", ":s/a/b/<CR>j$&"),
        s("b a\nb a\na a", 6)
    );
    assert_eq!(
        run("a a\na a\nc a", ":s/a/b/<CR>/c<CR>&"),
        s("b a\na a\nc b", 8)
    );
    assert_eq!(
        run("a a\nc a\nc a", ":s/a/b/<CR>/c<CR>g&"),
        s("b a\nb a\nb a", 8)
    );
    assert_eq!(
        run("a a\nc a\nc a", ":s/a/b/<CR>/c<CR>:~<CR>"),
        s("b a\nb a\nc a", 4)
    );
    assert_eq!(
        run("a a\nc a\nc a", ":s/a/b/<CR>/c<CR>:sr<CR>"),
        s("b a\nb a\nc a", 4)
    );
    assert_eq!(
        run("ab x ab x ab x", ":s/ab/cd/<CR>/x<CR>:s//ef/<CR>"),
        s("cd ef ab x ab x", 0)
    );
    assert_eq!(
        run("a a\na a", ":s/a/b/<CR>j:s/a/~c/<CR>"),
        s("b a\nbc a", 4)
    );
    assert_eq!(
        run("a a\na a", ":s/a/b/<CR>j:s/a/\\~c/<CR>"),
        s("b a\n~c a", 4)
    );
    assert_eq!(
        run("ab x ab x ab x", "$?x<CR>:s/ab/cd/<CR>4|n"),
        s("cd x ab x ab x", 10)
    );
    assert_eq!(
        run("ab xy ab xy ab xy", "/xy/e<CR>:s/ab/cd/<CR>0n"),
        s("cd xy ab xy ab xy", 7)
    );
    assert_eq!(run("a a\na a", ":s/a/b/gn<CR>j:&&<CR>"), s("a a\na a", 4));
    assert_eq!(run("a a\na a", ":s/a/b/gn<CR>j&"), s("a a\nb a", 4));
    assert_eq!(run("a a\na a", ":s/a/b/<CR>j&u"), s("b a\na a", 4));

    let mut e = editor("a a\na a");
    e.feed("&");
    assert_eq!(e.message(), Some("E35: No previous regular expression"));
    e.feed(":s/a/b/x<CR>");
    assert_eq!(e.message(), Some("E488: Trailing characters: x"));
    e.feed(":s x<CR>");
    assert_eq!(
        e.message(),
        Some("E146: Regular expressions can't be delimited by letters")
    );
    assert_eq!(e.text(), "a a\na a");
    e.feed(":s/a/b/<CR>:s 0<CR>");
    assert_eq!(e.message(), Some("E939: Positive count required"));
    e.feed("j2&");
    assert_eq!(e.message(), Some("E16: Invalid range"));
    assert_eq!(e.text(), "b a\na a");
    e.feed("Vk&<Esc>");
    assert_eq!(e.text(), "b a\na a");
}

#[test]
fn moving_the_cursor_while_typing_starts_another_insert() {
    assert_eq!(run("abc", "liab<Left>c<Esc>"), s("aacbbc", 2));
    assert_eq!(run("abc", "liab<Left>c<Esc>u"), s("aabbc", 2));
    assert_eq!(run("abc", "liab<Left>c<Esc>uu"), s("abc", 1));
    assert_eq!(run("abc", "liab<Left>c<Esc>$."), s("aacbbcc", 5));
    assert_eq!(run("abc", "liab<Left>c<Right>d<Esc>uu"), s("aabbc", 2));
    assert_eq!(run("abc\ndef", "Aab<Left>c<Esc>j."), s("abcacb\ndecf", 9));
    assert_eq!(run("abc def", "cwab<Left>c<Esc>w."), s("acb cdef", 4));
    assert_eq!(run("abc", "liab<Left><Esc>$."), s("aabbabc", 5));
    assert_eq!(run("abc def", "cwab<Left><Esc>w."), s("ab ab", 4));
    assert_eq!(run("abc\ndef", "Aab<Down>c<Esc>u"), s("abcab\ndef", 8));
    assert_eq!(run("abc\ndef", "oab<Up>c<Esc>u"), s("abc\nab\ndef", 2));
    assert_eq!(run("abc def", "Aab<Home>c<Esc>u"), s("abc defab", 0));
    assert_eq!(run("abc def", "Aab<End>c<Esc>u"), s("abc defab", 8));
    assert_eq!(run("abc def", "Aab<C-Left>c<Esc>u"), s("abc defab", 4));
    assert_eq!(run("abc def", "Aab<Left><Right>c<Esc>u"), s("abc defab", 8));
    assert_eq!(run("abc def", "Aab<Right>c<Esc>u"), s("abc def", 6));
    assert_eq!(run("abc def", "Aab<BS>c<Esc>u"), s("abc def", 6));
    assert_eq!(run("abc def", "Aab<Del>c<Esc>u"), s("abc def", 6));

    let mut e = editor("abc def");
    e.feed("iab");
    e.set_cursor(8);
    e.feed("xy<Esc>");
    assert_eq!((e.text().as_str(), e.cursor()), ("ababc dexyf", 9));
    e.feed("0.");
    assert_eq!(e.text(), "xyababc dexyf");
    e.feed("uu");
    assert_eq!(e.text(), "ababc def");
    e.feed("u");
    assert_eq!(e.text(), "abc def");
    let mut e = editor("abc def");
    e.feed("iab");
    e.jump_to(0, 5);
    e.feed("<Esc>.");
    assert_eq!(e.text(), "abababc def");
    let mut e = editor("abc");
    e.feed("iab");
    e.set_cursor(2);
    e.feed("cd<Esc>u");
    assert_eq!(e.text(), "abc");
    let mut e = editor("abc def");
    e.feed("iab");
    e.select(6, 9);
    e.feed("<Esc>0.");
    assert_eq!(e.text(), "abababc def");
    e.feed("uu");
    assert_eq!(e.text(), "abc def");
    let mut e = editor("  ab\ncd");
    e.feed("o");
    e.set_cursor(8);
    e.feed("x<Esc>");
    assert_eq!(e.text(), "  ab\n\nxcd");
    e.feed("u");
    assert_eq!(e.text(), "  ab\n\ncd");
    e.feed("u");
    assert_eq!(e.text(), "  ab\ncd");
    let mut e = editor("- [ ] a\nb");
    e.feed("jAxy");
    let cursor = e.cursor();
    e.set_cursor(0);
    e.toggle_checkbox();
    e.set_cursor(cursor);
    e.feed("<Esc>.");
    assert_eq!(e.text(), "- [x] a\nbxyxy");
}

#[test]
fn a_count_on_an_insert_types_it_that_many_times() {
    assert_eq!(run("abc", "l3ix<Esc>"), s("axxxbc", 3));
    assert_eq!(run("abc", "l3ax<Esc>"), s("abxxxc", 4));
    assert_eq!(run("abc", "l3Ax<Esc>"), s("abcxxx", 5));
    assert_eq!(run("  abc", "$3Ix<Esc>"), s("  xxxabc", 4));
    assert_eq!(run("abc\ndef", "l3ox<Esc>"), s("abc\nx\nx\nx\ndef", 8));
    assert_eq!(run("abc\ndef", "jl3Ox<Esc>"), s("abc\nx\nx\nx\ndef", 8));
    assert_eq!(
        run("  abc\ndef", "3ox<Esc>"),
        s("  abc\n  x\n  x\n  x\ndef", 16)
    );
    assert_eq!(run("abc\ndef", "3o<Esc>"), s("abc\n\n\n\ndef", 6));
    assert_eq!(run("abc\n", "2ox<Esc>"), s("abc\nx\nx\n", 6));
    assert_eq!(run("abc", "l2ia<CR>b<Esc>"), s("aa\nba\nbbc", 6));
    assert_eq!(run("  abc", "$2ia<CR>b<Esc>"), s("  aba\n  ba\n  bc", 13));
    assert_eq!(run("abc", "2ox<CR>y<Esc>"), s("abc\nx\ny\nx\ny", 10));
    assert_eq!(run("abc", "l3iab<BS><Esc>"), s("aaaabc", 3));
    assert_eq!(run("abc", "l2ifoo bar<C-w><Esc>"), s("afoo foo bc", 8));
    assert_eq!(run("abc", "l3i<Esc>"), s("abc", 0));
    assert_eq!(run("abc", "l3ix<Esc>u"), s("abc", 1));
    assert_eq!(run("abc", "l3ix<Esc>."), s("axxxxxxbc", 5));
    assert_eq!(run("abc", "l3ix<Esc>2.."), s("axxxxxxxbc", 5));
    assert_eq!(run("abc", "lix<Esc>3.."), s("axxxxxxxbc", 5));
    assert_eq!(run("abc", "l3ix<Esc>.u"), s("axxxbc", 3));
    assert_eq!(
        run("abc\ndef\nghi", "2ox<Esc>j3."),
        s("abc\nx\nx\ndef\nx\nx\nx\nghi", 16)
    );
    assert_eq!(run("abc\ndef", "3Ax<Esc>j."), s("abcxxx\ndefxxx", 12));
    assert_eq!(run("abc", "l3ix<Left>y<Esc>"), s("ayxbc", 1));
    assert_eq!(run("abc", "l3ixy<Left><Esc>"), s("axybc", 1));
    assert_eq!(
        run("abc\ndef", "3ix<Esc>jix<Left>y<Esc>."),
        s("xxxabc\ndeyyxf", 9)
    );
    let mut e = editor("");
    e.feed("2ihel");
    e.put(0, "hello", 0);
    e.feed(" <Esc>");
    assert_eq!(e.text(), "hello hello ");
    e.feed("u");
    assert_eq!(e.text(), "");
}

#[test]
fn replace_mode_types_over_what_is_there() {
    assert_eq!(run("abcdef", "lRxy<Esc>"), s("axydef", 2));
    assert_eq!(run("abc", "lRwxyz<Esc>"), s("awxyz", 4));
    assert_eq!(run("ab\ncd", "Rwxyz<Esc>"), s("wxyz\ncd", 3));
    assert_eq!(run("a\n\nb", "jRxy<Esc>"), s("a\nxy\nb", 3));
    assert_eq!(run("abcdef", "lRxy<BS><Esc>"), s("axcdef", 1));
    assert_eq!(run("abcdef", "lRxy<BS><BS><BS>z<Esc>"), s("zbcdef", 0));
    assert_eq!(run("abc", "lRwxyz<BS><BS><Esc>"), s("awx", 2));
    assert_eq!(run("ab\ncd", "jR<BS>x<Esc>"), s("abx\ncd", 2));
    assert_eq!(run("abcdef", "lRxy<Esc>R<BS>z<Esc>"), s("azydef", 1));
    assert_eq!(run("abc def gh", "lRx y<C-w><Esc>"), s("ax  def gh", 2));
    assert_eq!(
        run("abc def gh", "lRx y<C-w><C-w><Esc>"),
        s("abc def gh", 0)
    );
    assert_eq!(run("abcdef", "3lRxy<C-w><C-w>z<Esc>"), s("zbcdef", 0));
    assert_eq!(run("abc def", "$Rxy<C-u>z<Esc>"), s("abc dez", 6));
    assert_eq!(run("abcdef", "lRx<CR>y<Esc>"), s("ax\nydef", 3));
    assert_eq!(run("  abcdef", "3lRx<CR>y<Esc>"), s("  ax\n  ydef", 7));
    assert_eq!(run("abcdef", "lRx<CR>y<BS><BS><Esc>"), s("axcdef", 1));
    assert_eq!(run("ab   cd", "lR<CR><BS><Esc>"), s("ab   cd", 0));
    assert_eq!(run("abcdef", "lRx<Del>y<Esc>"), s("axyef", 2));
    assert_eq!(run("abcdefgh", "yllRx<C-r>\"y<Esc>"), s("axayefgh", 3));
    assert_eq!(run("abcdefgh", "l3Rxy<Esc>"), s("axyxyxyh", 6));
    assert_eq!(run("abc", "l5Rx<Esc>"), s("axxxxx", 5));
    assert_eq!(run("abcdefgh", "l2Rx<CR><Esc>"), s("ax\nx\ndefgh", 5));
    assert_eq!(run("abcdefgh", "l3Rxy<Esc>u"), s("abcdefgh", 1));
    assert_eq!(run("abcdefgh", "lRxy<Esc>ll."), s("axydxygh", 5));
    assert_eq!(run("abcdefgh", "lRxy<Esc>ll3."), s("axydxyxyxy", 9));
    assert_eq!(run("abc def", "Rxy<Esc>w."), s("xyc xyf", 5));
    assert_eq!(run("abcdef", "R<Esc>"), s("abcdef", 0));
    assert_eq!(run("abcdef", "lRx<Left>y<Esc>"), s("aycdef", 1));
    assert_eq!(run("abcdef", "lRx<Left>y<Esc>u"), s("axcdef", 1));
    assert_eq!(run("abcdef", "lRxy<Left><BS>z<Esc>"), s("azydef", 1));
    assert_eq!(run("abcdefgh", "l3Rx<Left>y<Esc>"), s("aycdefgh", 1));
    assert_eq!(run("abcdef", "lRx<Left>y<Esc>$."), s("aycdeyf", 5));
    assert_eq!(run("abcdef", "lRxy<Left><Esc>$."), s("axydexy", 6));
    assert_eq!(run("abcdefgh", "VRxy<Esc>"), s("xy", 1));

    let mut e = editor("abc");
    e.feed("R");
    assert_eq!((e.mode(), e.replacing()), (Mode::Insert, true));
    e.insert_text("xy");
    assert_eq!(e.text(), "xyc");
    e.feed("<BS><Esc>");
    assert_eq!((e.text().as_str(), e.replacing()), ("xbc", false));
    e.feed("i");
    assert_eq!((e.mode(), e.replacing()), (Mode::Insert, false));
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
    assert_eq!(e.feed("ZZ"), [Request::UpdateClose]);
    assert_eq!(e.feed("ZQ"), [Request::CloseAnyway]);
    assert_eq!(e.feed("gd"), [Request::FollowLink]);

    assert_eq!(e.link_under_cursor(), None);
    assert_eq!(e.feed("<CR>"), []);
    e.feed("f[");
    assert_eq!(
        e.link_under_cursor().map(|link| link.target),
        Some("Note".to_owned())
    );
    assert_eq!(e.feed("<CR>"), [Request::FollowLink]);
    e.feed("0d<Space>");
    assert_eq!(e.text(), "ee [[Note]] here");
}

#[test]
fn keys_for_the_panes_of_the_window_are_handed_to_the_host() {
    use folio_editor::Focus::{Left, Other, Right};
    let mut e = editor("one two\nthree");
    let split = || Request::Split(None);
    assert_eq!(
        e.feed("<C-w>v<C-w>s<C-w><C-v>"),
        [split(), split(), split()]
    );
    assert_eq!(
        e.feed(":vs<CR>:vsplit<CR>:sp<CR>:split<CR>"),
        [split(), split(), split(), split()]
    );
    assert_eq!(
        e.feed(":vs other<CR>:spl work/plan.md<CR>"),
        [
            Request::Split(Some("other".into())),
            Request::Split(Some("work/plan.md".into()))
        ]
    );
    assert_eq!(
        e.feed("<C-w>w<C-w><C-w><C-w>p<C-w>W"),
        vec![Request::Pane(Other); 4]
    );
    assert_eq!(
        e.feed("<C-w>h<C-w><Left><C-w>t<C-w><C-h>"),
        vec![Request::Pane(Left); 4]
    );
    assert_eq!(
        e.feed("<C-w>l<C-w><Right><C-w>b<C-w><C-l>"),
        vec![Request::Pane(Right); 4]
    );
    assert_eq!(
        e.feed("1<C-w>w2<C-w>w"),
        [Request::Pane(Left), Request::Pane(Right)]
    );
    assert_eq!(
        e.feed("<C-w>c:clo<CR>:close<CR>"),
        vec![Request::ClosePane; 3]
    );
    assert_eq!(e.feed("<C-w>q:q<CR>"), vec![Request::Close; 2]);
    assert_eq!(
        e.feed("<C-w>o<C-w><C-o>:on<CR>:only<CR>"),
        vec![Request::OnlyPane; 4]
    );
    assert_eq!(e.feed(":bd<CR>:tabc<CR>"), vec![Request::CloseTab; 2]);
    assert_eq!(e.feed("v<C-w>w<Esc>"), [Request::Pane(Other)]);
    assert_eq!((e.text().as_str(), e.cursor()), ("one two\nthree", 0));

    e.feed("<C-w>");
    assert_eq!(e.pending_keys(), "^W");
    assert_eq!(e.feed("<Esc>"), []);
    assert_eq!(e.pending_keys(), "");
    assert_eq!(e.feed("<C-w><C-c><C-w>jx"), []);
    assert_eq!(e.text(), "ne two\nthree");
    assert_eq!(e.feed("d<C-w>w"), []);
    assert_eq!((e.text().as_str(), e.cursor()), ("ne two\nthree", 3));

    assert_eq!(e.feed("A four five<C-w>"), []);
    assert_eq!(e.text(), "ne two four \nthree");
    assert_eq!(
        e.feed("<Esc>:vs one two<C-w><CR>"),
        [Request::Split(Some("one".into()))]
    );

    let mut plain = Editor::new(
        Arc::new(NoteDoc::with_text("one two", "setup")),
        "me",
        Keymap::Plain,
    );
    assert_eq!(plain.feed("<C-w>v"), [Request::CloseTab]);
    assert_eq!(plain.text(), "vone two");
}

#[test]
fn a_second_view_of_a_note_has_its_own_place_in_the_one_text() {
    let mut e = editor("one\ntwo\nthree\n");
    e.feed("j");
    let mut aside = e.aside();
    e.feed("ggOzero<Esc>");
    assert_eq!(e.line_col(), (0, 3));
    e.swap_view(&mut aside);
    assert_eq!((e.line_col(), e.mode()), ((2, 0), Mode::Normal));
    e.feed("x");
    e.swap_view(&mut aside);
    assert_eq!(e.line_col(), (0, 3));
    assert_eq!(e.text(), "zero\none\nwo\nthree\n");

    e.feed("A typed");
    e.swap_view(&mut aside);
    assert_eq!((e.line_col(), e.mode()), ((2, 0), Mode::Normal));
    e.swap_view(&mut aside);
    assert_eq!((e.line_col(), e.mode()), ((0, 10), Mode::Insert));
    e.feed(" more<Esc>");
    assert_eq!(e.text(), "zero typed more\none\nwo\nthree\n");
    e.feed("j.");
    assert_eq!(e.text(), "zero typed more\none typed more\nwo\nthree\n");
    e.feed("uu");
    assert_eq!(e.text(), "zero\none\nwo\nthree\n");

    e.feed("ggvj");
    let selected = e.selection();
    assert!(selected.is_some());
    e.swap_view(&mut aside);
    assert_eq!((e.selection(), e.line_col()), (None, (2, 0)));
    e.swap_view(&mut aside);
    assert_eq!(e.selection(), selected);
    e.feed("<Esc>/thr");
    assert_eq!((e.prompt(), e.line_col()), (Some(('/', "thr")), (3, 0)));
    e.swap_view(&mut aside);
    assert_eq!((e.prompt(), e.line_col()), (None, (2, 0)));
    e.swap_view(&mut aside);
    assert_eq!(e.prompt(), Some(('/', "thr")));

    e.settle();
    assert_eq!((e.prompt(), e.mode()), (None, Mode::Normal));
    e.feed("Vd");
    e.settle();
    assert_eq!(e.pending_keys(), "");
    e.feed("ihalf");
    e.settle();
    assert_eq!(e.mode(), Mode::Normal);
    e.feed("ggdG");
    e.swap_view(&mut aside);
    assert_eq!((e.text().as_str(), e.cursor()), ("", 0));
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
