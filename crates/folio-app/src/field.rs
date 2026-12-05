//! Single-line text input for the picker query, name prompts and the agent
//! input. The owner stores the text and the cursor position as a character
//! count from the end. Zero is the end, and the cursor returns there when the
//! owner replaces the whole text.

use folio_editor::{Key, KeyPress, before_last_word};

/// Effect of a key on a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Did {
    /// Key that the line does not use. The owner of the line can use it.
    Nothing,
    /// Cursor move, also a blocked move at either end of the line.
    Moved,
    /// Change to the text.
    Changed,
}

/// Returns the cursor position in `text`, in bytes.
pub fn caret(text: &str, back: usize) -> usize {
    match back {
        0 => text.len(),
        back => (text.char_indices().rev())
            .nth(back - 1)
            .map_or(0, |(at, _)| at),
    }
}

/// Returns the distance in characters from byte offset `at` to the end of
/// `text`.
fn back_of(text: &str, at: usize) -> usize {
    text[at..].chars().count()
}

/// Inserts `more` at the cursor.
pub(crate) fn insert(text: &mut String, back: &mut usize, more: &str) {
    let at = caret(text, *back);
    text.insert_str(at, more);
    // The cursor keeps its distance from the end, after the inserted text.
    *back = back_of(text, at + more.len());
}

/// Converts pasted text to one line. A line break between lines becomes a
/// space, and a final break is removed.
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

/// Applies a key press to a line of input and returns its effect.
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
        // At the line end, Delete has nothing to remove, so the owner can use
        // the key.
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
        // Ctrl moves by words, as in other text fields.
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
        assert_eq!(typed("ab", 0, "c"), ("abc".to_owned(), 3));
        assert_eq!(typed("abc", 0, "<Left><Left>X"), ("aXbc".to_owned(), 2));
        assert_eq!(typed("abc", 0, "<Home>X<End>Y"), ("XabcY".to_owned(), 5));
        assert_eq!(typed("abc", 1, "<BS>"), ("ac".to_owned(), 1));
        assert_eq!(typed("abc", 2, "<Del>"), ("ac".to_owned(), 1));
        assert_eq!(typed("abc", 3, "<BS><Left>"), ("abc".to_owned(), 0));
        assert_eq!(
            typed("one two three", 6, "<C-w>"),
            ("one  three".to_owned(), 4)
        );
        assert_eq!(typed("one two three", 6, "<C-u>"), (" three".to_owned(), 0));
        assert_eq!(typed("one two three", 0, "<C-Left><C-Left>").1, 4);
        assert_eq!(typed("one two three", 13, "<C-Right>").1, 3);
        assert_eq!(typed("one two three", 10, "<C-Right><C-Right>").1, 13);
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
        assert_eq!(key(&mut text, &mut back, press("<Right>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<Del>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<Up>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<C-d>")), Did::Nothing);
        assert_eq!(key(&mut text, &mut back, press("<Left>")), Did::Moved);
        assert_eq!(key(&mut text, &mut back, press("<Right>")), Did::Moved);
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
