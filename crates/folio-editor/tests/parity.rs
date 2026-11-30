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
    assert_eq!(e.line_col().0, 3, "of four lines, the second");
}

#[test]
fn the_window_s_lines_are_the_ones_it_shows() {
    // A note shorter than the window: the middle of the lines there are.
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
    // They keep the column, as going to any line does.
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
    // A count takes in the words after.
    assert_eq!(run("a b c", "c2wX<Esc>"), s("X c", 0));
    assert_eq!(run("ab cd", "lc2wX<Esc>"), s("aX", 1));
    assert_eq!(run("foo.bar baz", "cWX<Esc>"), s("X baz", 0));
    // On blanks it is the blanks that are changed.
    assert_eq!(run("a  b c", "lcwX<Esc>"), s("aXb c", 1));
}

#[test]
fn a_selection_can_take_in_a_line_break() {
    assert_eq!(run("ab\ncd", "v$d"), s("cd", 0));
    assert_eq!(run("a\n\nb", "vjd"), s("b", 0));
    assert_eq!(run("a\n\nb", "jvd"), s("a\nb", 2));
    // `l` goes on to the break, and so does `j` to a shorter line.
    assert_eq!(run("ab\ncd", "$vld"), s("acd", 1));
    assert_eq!(run("abcdef\nab\nxyz", "4lvjd"), s("abcdxyz", 4));
    assert_eq!(run("ab\ncd", "v$hd"), s("\ncd", 0));
    assert_eq!(run("ab\ncd", "v$y$p"), s("abab\n\ncd", 2));
    // The last line has no break to give.
    assert_eq!(run("ab\ncd\n", "jv$d"), s("ab\n\n", 3));
    // Out of Visual mode the cursor is on a character again.
    assert_eq!(run("ab\ncd", "v$<Esc>").1, 1);

    let mut e = editor("ab\ncd");
    e.feed("v$");
    assert_eq!(e.selection(), Some((0, 3)));
}

#[test]
fn the_last_selection_stays_with_its_text() {
    assert_eq!(run("a\nb\nc", "Vj>gvd"), s("c", 0));
    assert_eq!(run("one two", "wviw<Esc>0iXX <Esc>gvd"), s("XX one ", 6));
    // `'<` and `'>` are its ends, wherever they are now.
    assert_eq!(
        run("a\nb\nc", "jV<Esc>ggOx<Esc>:'<,'>d<CR>"),
        s("x\na\nc", 4)
    );
}

#[test]
fn pasting_over_a_selection() {
    // Characters over lines become a line; lines stay lines, on the last
    // line as on any other.
    assert_eq!(run("X\na\nb\nc", "yljjVp"), s("X\na\nX\nc", 4));
    assert_eq!(run("a\nb\nc", "yyGVp"), s("a\nb\na", 4));
    assert_eq!(run("a\nb\nc", "yyjVp"), s("a\na\nc", 2));
    assert_eq!(run("ab\ncd\nef", "ylGV2p"), s("ab\ncd\na\na", 6));
    // Lines over part of a line split it.
    assert_eq!(run("abc def\nX", "jyykllvllp"), s("ab\nX\nef\nX", 3));
    assert_eq!(run("abc def", "yiwwvep"), s("abc abc", 6));
}

#[test]
fn going_to_a_line_keeps_the_column() {
    assert_eq!(run("abc def\nxyz uvw", "5lG").1, 13);
    assert_eq!(run("abc def\nxyz uvw", "j5lgg").1, 5);
    assert_eq!(run("hello\nworld\nagain", "3l:2<CR>").1, 9);
    // The column wanted is remembered across a shorter line.
    assert_eq!(run("abcdef\nab\nabcdef", "4ljG").1, 14);
    // Deleting and shifting lines keep it too.
    assert_eq!(run("hello\nworld\nagain", "3ldd"), s("world\nagain", 3));
    assert_eq!(run("hello\nworld\nagain", "3ldj"), s("again", 3));
    assert_eq!(run("hello\nworld\nagain", "G3ldk"), s("hello", 3));
    assert_eq!(run("hello\nworld\nagain", "3lVjd"), s("again", 3));
    assert_eq!(
        run("hello\nworld\nagain", "3l>>"),
        s("    hello\nworld\nagain", 3)
    );
    assert_eq!(run("    hello\nworld", "6l<<"), s("hello\nworld", 4));
    // Yanking upwards goes to where the motion went; the doubled case
    // operators and `:d` go to the first non-blank, as in Vim.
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
    // Starting a selection does not forget the column: after `$` it is
    // still the ends of lines that `k` goes to.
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
    // `n` lands the same way, on the next match.
    assert_eq!(run("a foo b foo", "/foo/e<CR>n").1, 10);
    assert_eq!(run("a foo b foo", "/foo/s-1<CR>n").1, 7);
    assert_eq!(run("a\nfoo\nb\nfoo\nc", "/foo/+1<CR>n").1, 12);
    // An empty pattern is the last one: with a new offset, or with none.
    assert_eq!(run("a foo b foo", "/foo<CR>//e<CR>").1, 4);
    assert_eq!(run("a foo b foo", "/foo/e<CR>//<CR>").1, 8);
    assert_eq!(run("a foo b foo", "/foo/e<CR>/<CR>").1, 10);
    // An operator takes the character landed on with `e`, and whole lines
    // with a number of lines.
    assert_eq!(run("a foo b foo", "d/foo/e<CR>"), s(" b foo", 0));
    assert_eq!(run("a\nfoo\nb\nfoo\nc", "d/foo/+1<CR>"), s("foo\nc", 0));
    // A delimiter with a backslash is part of the pattern.
    assert_eq!(run("a/b a/b", "/a\\/b<CR>").1, 4);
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
    // From the start of a line, or its indentation, whole lines go.
    assert_eq!(run("a\n\nb\nc", "Gd{"), s("a\nc", 2));
    assert_eq!(run("  foo\nbar\n\nx", "wd}"), s("\nx", 0));
    assert_eq!(run("foo\nbar", "jdb"), s("bar", 0));
    // And a delete that would leave lines with nothing on them takes them.
    assert_eq!(run("a\n\nb", "d2w"), s("b", 0));
    // `dw` stays on its line; on an empty line it is the line that goes.
    assert_eq!(run("foo \nbar", "dw"), s("\nbar", 0));
    assert_eq!(run("ab\n\n\ncd", "jdw"), s("ab\n\ncd", 3));
    // Deleting back over a line break deletes the break.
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
    // The last line has nothing to join; a count joins what there is.
    assert_eq!(run("a\nb\nc", "GJ"), s("a\nb\nc", 4));
    assert_eq!(run("a\nb\nc", "j3J"), s("a\nb c", 3));
}

#[test]
fn indentation_nothing_was_typed_after_is_taken_back() {
    // (The empty line is a line of the note, with or without a line break
    // at the end of the note before: the cursor stays on it.)
    assert_eq!(run("  a", "o<Esc>"), s("  a\n\n", 4));
    assert_eq!(run("  a\n", "o<Esc>"), s("  a\n\n", 4));
    assert_eq!(run("a", "o<Esc>ix<Esc>"), s("a\nx\n", 2));
    assert_eq!(run("  x", "A<CR><CR>y<Esc>"), s("  x\n\n  y", 7));
    assert_eq!(run("  a", "O<Esc>"), s("\n  a", 0));
    assert_eq!(run("  foo", "cc<Esc>"), s("", 0));
    // Backspace is not typing; a character typed and taken off again is.
    assert_eq!(run("  foo\n", "o<BS><Esc>"), s("  foo\n\n", 6));
    assert_eq!(run("  foo\n", "ox<BS><Esc>"), s("  foo\n  \n", 7));
    // Moving off the line takes it back too.
    assert_eq!(run("  foo\nbar", "o<Up>x<Esc>"), s("  xfoo\n\nbar", 2));
    // It is all one change.
    assert_eq!(run("  a\n", "o<Esc>u"), s("  a\n", 0));
    // Blanks after the cursor do not go down to the new line.
    assert_eq!(run("  foo bar", "ea<CR><Esc>"), s("  foo\n  bar", 7));
    assert_eq!(run("foo bar", "ea<CR>x<Esc>"), s("foo\nxbar", 4));
    // Enter again before anything is typed leaves the line above empty,
    // whatever follows the cursor.
    assert_eq!(
        run("  foo bar\nx", "wwi<CR><CR>y<Esc>"),
        s("  foo \n\n  ybar\nx", 10)
    );
    // The new line is indented as far as the cursor was.
    assert_eq!(run("    foo", "lli<CR><Esc>"), s("  \n  foo", 4));
}

#[test]
fn leaving_a_table_cell_leaves_the_cursor_where_it_was() {
    let table = "| a   | b   |\n| --- | --- |\n| 1   | 2   |";
    // In a cell, on the rule and after the last bar: one to the left, as
    // after any insert.
    assert_eq!(run(table, "8li<Esc>"), s(table, 7));
    assert_eq!(run(table, "j3li<Esc>"), s(table, 16));
    assert_eq!(run(table, "A<Esc>"), s(table, 12));
    // When the table is set out again, the cursor stays on its text.
    assert_eq!(
        run("| a | b |\n|---|---|\n| 1 | 2 |", "Gf2i<Esc>"),
        s(table, 35)
    );
}

#[test]
fn what_the_host_does_is_part_of_the_typing_it_is_done_in() {
    // A note opened ready to type: what is typed is an insert like any.
    let mut e = editor("");
    e.start_typing_at_end();
    e.feed("hello<Esc>.");
    assert_eq!(e.text(), "hellohello");
    e.feed("u");
    assert_eq!(e.text(), "hello");

    // A selection made with the mouse: the command on it repeats on as much
    // text again.
    let mut e = editor("abcdefgh");
    e.select(0, 2);
    e.feed("d.");
    assert_eq!(e.text(), "efgh");
    // So does one on a selection made with keys, as in Vim.
    assert_eq!(run("one twotwo x", "viwdw."), s(" two x", 1));

    // A suggestion taken while typing is typing: one undo step with the
    // rest, and repeated with it.
    let mut e = editor("");
    e.feed("ihel");
    e.put(0, "hello", 0);
    e.feed(" there<Esc>");
    assert_eq!(e.text(), "hello there");
    e.feed("u");
    assert_eq!(e.text(), "");
    e.feed(".");
    assert_eq!(e.text(), "hello there");

    // So is a correction made to what is being typed.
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
    // With fewer paragraphs than the count asks for, nothing moves.
    assert_eq!(run("a\nb", "}").1, 2);
    assert_eq!(run("a\nb", "5}").1, 0);
    // `ge` stops on an empty line, as `w` and `b` do.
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
        [Request::Save, Request::Close, Request::Quit]
    );
    e.feed("/a<CR>:nohl<CR>");
    assert_eq!(e.highlights(0, 2), []);
    e.feed("n:nohls<CR>");
    assert_eq!(e.highlights(0, 2), []);
    e.feed(":2del<CR>");
    assert_eq!(e.text(), "a\nc");
    e.feed(":1sub/a/x/<CR>");
    assert_eq!(e.text(), "x\nc");
    // Less than Vim takes is not a command.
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
    // Asking about each match cannot be done here, so nothing is.
    e.feed(":%s/a/x/gc<CR>");
    assert_eq!(e.text(), "a a\na\nb");
    assert!(e.message().is_some_and(|m| m.contains("not supported")));
    // `e` keeps quiet about finding nothing.
    e.feed(":s/zzz/y/e<CR>");
    assert_eq!(e.message(), None);

    // The case of what is put in.
    assert_eq!(
        run("foo bar", ":s/\\(foo\\) \\(bar\\)/\\u\\1 \\U\\2/<CR>").0,
        "Foo BAR"
    );
    assert_eq!(
        run("FOO BAR", ":s/\\(FOO\\) \\(BAR\\)/\\L\\1\\E \\l\\2/<CR>").0,
        "foo bAR"
    );
    assert_eq!(run("foo bar", ":s/\\w\\+/\\u&/g<CR>").0, "Foo Bar");
    // The cursor ends on the last line replaced on, where that is now.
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
    // After `o`, back on the line it was pressed on.
    assert_eq!(run("abc\nabc\nabc", "jlo<Esc>u").1, 5);
    // Wherever the cursor has gone since.
    assert_eq!(run("abc\nabc\nabc\nabc", "jjddggu").1, 8);
    // Redo leaves it where the change starts.
    assert_eq!(run("abc\ndef\nghi", "jlddggu<C-r>"), s("abc\nghi", 5));
}

#[test]
fn text_objects_take_what_vim_takes() {
    // Around blanks is the blanks and the word after them.
    assert_eq!(run("foo   bar baz", "3ldaw"), s("foo baz", 3));
    // Around a word at the start of a line leaves the indentation.
    assert_eq!(run("  foo", "wdaw"), s("  ", 1));
    assert_eq!(run("one two three", "d2aw"), s("three", 0));
    // Around quotes is the blanks after them, or else before.
    assert_eq!(run("foo \"bar\" baz", "5lda\""), s("foo baz", 4));
    assert_eq!(run("foo \"bar\"", "5lda\""), s("foo", 2));
    // Around the last paragraph is the blank lines before it.
    assert_eq!(run("a\n\nb", "Gdap"), s("a", 0));
    // Inside a block is its lines, and the braces stay where they are.
    assert_eq!(run("{\n    foo\n}", "jdi{"), s("{\n}", 2));
    assert_eq!(run("f(a,\n  b\n)", "ldi("), s("f(\n)", 1));
    // Not in brackets: the next pair on the line.
    assert_eq!(run("foo(bar)", "di("), s("foo()", 4));
    // An empty line has an empty word on it, to change.
    assert_eq!(run("ab\n\n\ncd", "jciwx<Esc>"), s("ab\nx\n\ncd", 3));
    // In Visual mode another object adds to the selection.
    assert_eq!(run("one two three", "vawawd"), s("three", 0));
    assert_eq!(run("one two three", "wviwiwd"), s("one three", 4));
    assert_eq!(run("a\nb\n\nc\nd", "vipipd"), s("c\nd", 0));
    assert_eq!(run("f(a, (b), c)", "6lva(a(d"), s("f", 0));
}

#[test]
fn star_looks_for_the_next_word_or_for_what_is_selected() {
    assert_eq!(run("foo(bar) bar", "3l*").1, 9);
    assert_eq!(run("a -> b -> c", "2l*").1, 5);
    // In Visual mode, the selection as it stands, and out of the mode.
    let mut e = editor("foo.bar x foo.bar");
    e.feed("v6l*");
    assert_eq!((e.cursor(), e.mode()), (10, Mode::Normal));
    assert_eq!(run("ab ab ab", "$vh#").1, 3);
    // What was looked for can be had again from the search line.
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
    // Short of the edge, a count takes the lines there are.
    assert_eq!(run("a\nb\nc", "j3dd"), s("a", 0));
    assert_eq!(run("a\nb\nc", "j5dj"), s("a", 0));
}

#[test]
fn counts_mean_what_they_mean_in_vim() {
    let ten = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10";
    assert_eq!(run(ten, "50%").1, 8);
    assert_eq!(run(ten, "33%").1, 6);
    assert_eq!(run(ten, "101%").1, 0);
    // `D`, `C` and `Y` go on to the end of a line further down.
    assert_eq!(run("a b\nc\nd\ne", "w3D"), s("a \ne", 1));
    assert_eq!(run("a b\nc\nd\ne", "w3C!<Esc>"), s("a !\ne", 2));
    assert_eq!(run("a b\nc\nd\ne", "w3YP"), s("a b\nc\ndb\nc\nd\ne", 2));
    // `_` is a line, and with a count lines.
    assert_eq!(run("a\n b\n  c\nd", "3_").1, 7);
    assert_eq!(run("a\n b\n  c\nd", "d_"), s(" b\n  c\nd", 0));
    assert_eq!(run("a\n b\n  c\nd", "2d_"), s("  c\nd", 0));
    // A count on `.` is the count, wherever the change had its own, and
    // stays the count.
    assert_eq!(run("a b c d e f g h", "d2w3."), s("f g h", 0));
    assert_eq!(run("a b c d e f g h", "2d2w3."), s("h", 0));
    assert_eq!(run("a b c d e f g h", "dw3.."), s("h", 0));
    assert_eq!(run("abcdefgh", "\"a2x3."), s("fgh", 0));
}

#[test]
fn deleting_back_while_typing_stops_where_the_typing_started() {
    assert_eq!(run("foo bar", "Abaz<C-w><Esc>"), s("foo bar", 6));
    assert_eq!(run("foo bar", "Abaz<C-w><C-w><Esc>"), s("foo ", 3));
    // Ctrl-U stops there too, and leaves the indentation until there is
    // nothing else to take.
    assert_eq!(run("    foo bar", "A<C-u><Esc>"), s("    ", 3));
    assert_eq!(run("    foo bar", "Abaz<C-u><Esc>"), s("    foo bar", 10));
    assert_eq!(run("    foo bar", "Abaz<C-u><C-u><C-u><Esc>"), s("", 0));
    assert_eq!(run("a\nfoo", "jI<C-u><Esc>"), s("afoo", 0));
    // Ctrl-T and Ctrl-D go to the next whole indent.
    assert_eq!(run("  ab", "A<C-t><Esc>"), s("    ab", 5));
    assert_eq!(run("      ab", "A<C-d><Esc>"), s("    ab", 5));
}

#[test]
fn smaller_things() {
    // A yank into a named register leaves `"0` alone.
    assert_eq!(run("one two", "yiww\"ayiw\"0P"), s("one onetwo", 6));
    // Appending to a register makes the whole of it what `p` puts.
    assert_eq!(run("ab", "\"ayll\"AylP"), s("aabb", 2));
    assert_eq!(
        run("a b\nc d\ne f", "\"ayiwj\"Ayy\"ap"),
        s("a b\nc d\na\nc d\ne f", 8)
    );
    // `r` and Enter: one line break for the characters, however many.
    assert_eq!(run("ab cd", "lr<CR>"), s("a\ncd", 2));
    assert_eq!(run("  abcd", "3l2r<CR>"), s("  a\n  d", 5));
    assert_eq!(run("abcd", "l5r<CR>"), s("abcd", 1));
    // `gJ` on a selection joins its lines.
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
