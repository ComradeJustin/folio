//! A line that is typed in: the line a list is searched by, a name that is
//! asked for, what is said to an agent.
//!
//! The text is its owner's, and so is how far back from the end of it the
//! cursor is, counted in characters. Nought is the end: which is where the
//! cursor is until it is moved, and where it is again whenever the text is
//! put there whole.

use folio_editor::{Key, KeyPress, before_last_word};

/// What a key did to a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Did {
    /// It is not a key for the line: whoever has the line may have a use
    /// for it.
    Nothing,
    /// The cursor moved, or could go no further.
    Moved,
    /// The text changed.
    Changed,
}

/// Where in the text the cursor is, in bytes.
pub fn caret(text: &str, back: usize) -> usize {
    match back {
        0 => text.len(),
        back => (text.char_indices().rev())
            .nth(back - 1)
            .map_or(0, |(at, _)| at),
    }
}

/// How far back from the end of the text a place in it is.
fn back_of(text: &str, at: usize) -> usize {
    text[at..].chars().count()
}

/// Put something in where the cursor is.
pub(crate) fn insert(text: &mut String, back: &mut usize, more: &str) {
    let at = caret(text, *back);
    text.insert_str(at, more);
    // (The cursor is as far from the end as it was: after what went in.)
    *back = back_of(text, at + more.len());
}

/// What arrives whole, made fit for one line: a break between two lines of
/// it is a space, and one at its end is nothing.
pub(crate) fn one_line(text: &str) -> String {
    let lines = text.trim_end_matches(['\r', '\n']).chars();
    lines
        .filter_map(|c| match c {
            '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// Do what a key does to a line that is typed in.
pub(crate) fn key(text: &mut String, back: &mut usize, press: KeyPress) -> Did {
    let at = caret(text, *back);
    *back = back_of(text, at);
    let moved = |text: &str, back: &mut usize, to: usize| {
        *back = back_of(text, to);
        Did::Moved
    };
    match (press.key, press.ctrl) {
        (Key::Backspace, _) | (Key::Char('h'), true) => match text[..at].chars().next_back() {
            Some(gone) => {
                text.replace_range(at - gone.len_utf8()..at, "");
                Did::Changed
            }
            None => Did::Moved,
        },
        // (At the end of the line there is nothing for it to take, and it
        // may mean something else to whoever has the line.)
        (Key::Delete, _) => match text[at..].chars().next() {
            Some(gone) => {
                text.replace_range(at..at + gone.len_utf8(), "");
                *back -= 1;
                Did::Changed
            }
            None => Did::Nothing,
        },
        (Key::Char('u'), true) if at > 0 => {
            text.replace_range(..at, "");
            Did::Changed
        }
        (Key::Char('w'), true) if at > 0 => {
            let kept = before_last_word(&text[..at]);
            text.replace_range(kept..at, "");
            Did::Changed
        }
        (Key::Char('u' | 'w'), true) => Did::Moved,
        // By words with Ctrl held, as everywhere.
        (Key::Left, true) => {
            let to = before_last_word(&text[..at]);
            moved(text, back, to)
        }
        (Key::Right, true) => {
            let rest = &text[at..];
            let blanks = rest.len() - rest.trim_start().len();
            let word = rest[blanks..].find(char::is_whitespace);
            let to = at + word.map_or(rest.len(), |word| blanks + word);
            moved(text, back, to)
        }
        (Key::Left, false) => {
            let to = text[..at]
                .char_indices()
                .next_back()
                .map_or(0, |(to, _)| to);
            moved(text, back, to)
        }
        (Key::Right, false) if *back > 0 => {
            *back -= 1;
            Did::Moved
        }
        (Key::Home, _) => moved(text, back, 0),
        (Key::End, _) => moved(text, back, text.len()),
        (Key::Char(typed), false) if !press.alt => {
            insert(text, back, typed.encode_utf8(&mut [0; 4]));
            Did::Changed
        }
        _ => Did::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(start: &str, back: usize, keys: &str) -> (String, usize) {
        let (mut text, mut back) = (start.to_owned(), back);
        for press in folio_editor::parse_keys(keys) {
            key(&mut text, &mut back, press);
        }
        let at = caret(&text, back);
        (text, at)
    }

    #[test]
    fn a_line_is_typed_in_where_its_cursor_is() {
        // At the end, until the cursor is moved.
        assert_eq!(typed("ab", 0, "c"), ("abc".to_owned(), 3));
        assert_eq!(typed("abc", 0, "<Left><Left>X"), ("aXbc".to_owned(), 2));
        assert_eq!(typed("abc", 0, "<Home>X<End>Y"), ("XabcY".to_owned(), 5));
        // Backspace takes what is before it, and Delete what is after.
        assert_eq!(typed("abc", 1, "<BS>"), ("ac".to_owned(), 1));
        assert_eq!(typed("abc", 2, "<Del>"), ("ac".to_owned(), 1));
        assert_eq!(typed("abc", 3, "<BS><Left>"), ("abc".to_owned(), 0));
        // Ctrl-W and Ctrl-U take what is before it and leave what is after.
        assert_eq!(
            typed("one two three", 6, "<C-w>"),
            ("one  three".to_owned(), 4)
        );
        assert_eq!(typed("one two three", 6, "<C-u>"), (" three".to_owned(), 0));
        // By words with Ctrl held.
        assert_eq!(typed("one two three", 0, "<C-Left><C-Left>").1, 4);
        assert_eq!(typed("one two three", 13, "<C-Right>").1, 3);
        assert_eq!(typed("one two three", 10, "<C-Right><C-Right>").1, 13);
        // Characters of more than one byte are one step each.
        assert_eq!(
            typed("h\u{e9}llo", 0, "<Left><Left><Left><BS>"),
            ("hllo".to_owned(), 1)
        );
        assert_eq!(
            typed("\u{65e5}\u{672c}", 0, "<Left>x"),
            ("\u{65e5}x\u{672c}".to_owned(), 4)
        );
    }

    #[test]
    fn what_a_line_has_no_use_for_is_left_to_its_owner() {
        let (mut text, mut back) = ("abc".to_owned(), 0);
        let press = |notation: &str| folio_editor::parse_keys(notation)[0];
        // Right and Delete at the end; and what is no key of a line's.
        assert_eq!(key(&mut text, &mut back, press("<Right>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<Del>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<Up>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<C-d>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<Left>")), Did::Moved);
        assert_eq!(key(&mut text, &mut back, press("<Right>")), Did::Moved);
        // A cursor further back than there is text is at the start of it.
        assert_eq!(caret("ab", 9), 0);
    }

    #[test]
    fn what_arrives_whole_is_made_one_line() {
        assert_eq!(one_line("one\r\ntwo\n"), "one two");
        assert_eq!(one_line("a\tb\u{7}c"), "a bc");
        let (mut text, mut back) = ("ad".to_owned(), 1);
        insert(&mut text, &mut back, "bc");
        assert_eq!((text.as_str(), back), ("abcd", 1));
    }
}
