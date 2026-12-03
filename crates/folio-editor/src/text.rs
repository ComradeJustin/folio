//! Text queries for motions and edits. Positions are indices in Unicode scalar
//! values, the same unit as the note replica. Lines end with `\n`, and a `\r`
//! before it is part of the line break, for CRLF files.

use ropey::Rope;
use unicode_segmentation::UnicodeSegmentation;

pub fn line_count(rope: &Rope) -> usize {
    rope.len_lines()
}

pub fn line_of(rope: &Rope, pos: usize) -> usize {
    rope.char_to_line(pos.min(rope.len_chars()))
}

/// Returns the byte length of `text` without its last word, as Ctrl-W removes
/// it. A space can be more than one byte, such as the three-byte CJK space.
pub fn before_last_word(text: &str) -> usize {
    let words = text.trim_end();
    let space = words.char_indices().rev().find(|(_, c)| c.is_whitespace());
    space.map_or(0, |(at, c)| at + c.len_utf8())
}

pub fn line_start(rope: &Rope, line: usize) -> usize {
    rope.line_to_char(line)
}

/// Returns the end of the line content: the position of its line break, or the
/// text end on the last line.
pub fn line_end(rope: &Rope, line: usize) -> usize {
    let slice = rope.line(line);
    let mut len = slice.len_chars();
    if len > 0 && slice.char(len - 1) == '\n' {
        len -= 1;
        if len > 0 && slice.char(len - 1) == '\r' {
            len -= 1;
        }
    }
    rope.line_to_char(line) + len
}

/// Returns the position after a line and its line break.
pub fn line_end_with_break(rope: &Rope, line: usize) -> usize {
    if line + 1 < rope.len_lines() {
        rope.line_to_char(line + 1)
    } else {
        rope.len_chars()
    }
}

pub fn line_string(rope: &Rope, line: usize) -> String {
    rope.slice(line_start(rope, line)..line_end(rope, line))
        .to_string()
}

pub fn is_blank_line(rope: &Rope, line: usize) -> bool {
    (line_start(rope, line)..line_end(rope, line)).all(|i| rope.char(i).is_whitespace())
}

/// Returns true if a line has no characters. A line of spaces is blank but not
/// empty, and only empty lines end paragraphs.
pub fn is_empty_line(rope: &Rope, line: usize) -> bool {
    line_start(rope, line) == line_end(rope, line)
}

/// Returns the next cursor position to the right, or the next line start after
/// the last character of a line. `last_line` is the last available line.
pub fn next_place(rope: &Rope, pos: usize, last_line: usize) -> Option<usize> {
    let line = line_of(rope, pos);
    let next = next_grapheme(rope, pos);
    if next < line_end(rope, line) {
        Some(next)
    } else if line < last_line {
        Some(line_start(rope, line + 1))
    } else {
        None
    }
}

/// Returns the previous cursor position, or the last character of the line
/// above at a line start.
pub fn prev_place(rope: &Rope, pos: usize) -> Option<usize> {
    let line = line_of(rope, pos);
    if pos > line_start(rope, line) {
        Some(prev_grapheme(rope, pos))
    } else if line > 0 {
        Some(last_char_start(rope, line - 1))
    } else {
        None
    }
}

/// Returns the position of the first non-white-space character of a line, or
/// the line end if there is none.
pub fn first_non_blank(rope: &Rope, line: usize) -> usize {
    let end = line_end(rope, line);
    (line_start(rope, line)..end)
        .find(|&i| !rope.char(i).is_whitespace())
        .unwrap_or(end)
}

/// Returns the character offsets of the grapheme boundaries in `text`, from 0
/// to its length inclusive.
fn boundaries(text: &str) -> Vec<usize> {
    let mut out = vec![0];
    let mut chars = 0;
    for grapheme in text.graphemes(true) {
        chars += grapheme.chars().count();
        out.push(chars);
    }
    out
}

/// Returns the position one grapheme to the right, at most the line end.
pub fn next_grapheme(rope: &Rope, pos: usize) -> usize {
    let line = line_of(rope, pos);
    let (start, end) = (line_start(rope, line), line_end(rope, line));
    if pos >= end {
        return end;
    }
    let offset = pos - start;
    let text = line_string(rope, line);
    start
        + boundaries(&text)
            .into_iter()
            .find(|&b| b > offset)
            .unwrap_or(end - start)
}

/// Returns the position one grapheme to the left, at least the line start.
pub fn prev_grapheme(rope: &Rope, pos: usize) -> usize {
    let line = line_of(rope, pos);
    let start = line_start(rope, line);
    if pos <= start {
        return start;
    }
    let offset = pos - start;
    let text = line_string(rope, line);
    start
        + boundaries(&text)
            .into_iter()
            .rev()
            .find(|&b| b < offset)
            .unwrap_or(0)
}

/// Returns the start of the last character of a line, or the line start if it
/// is empty.
pub fn last_char_start(rope: &Rope, line: usize) -> usize {
    prev_grapheme(rope, line_end(rope, line))
}

/// One of the three Vim character classes. With `big`, punctuation is part of a
/// word, as for `W`, `B` and `E`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Space,
    Punct,
    Word,
}

pub fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

fn is_empty_line_at(rope: &Rope, pos: usize) -> bool {
    pos < rope.len_chars() && rope.char(pos) == '\n' && (pos == 0 || rope.char(pos - 1) == '\n')
}

/// Returns the start of the next word, for `w`. An empty line counts as a word.
pub fn word_forward(rope: &Rope, pos: usize, big: bool) -> usize {
    let len = rope.len_chars();
    if pos >= len {
        return len;
    }
    let mut i = pos;
    let here = class(rope.char(i), big);
    if here != Class::Space {
        while i < len && class(rope.char(i), big) == here {
            i += 1;
        }
    }
    while i < len && class(rope.char(i), big) == Class::Space {
        i += 1;
        if is_empty_line_at(rope, i) {
            break;
        }
    }
    i
}

/// Returns the start of the current or previous word, for `b`.
pub fn word_backward(rope: &Rope, pos: usize, big: bool) -> usize {
    if pos == 0 {
        return 0;
    }
    let mut i = pos - 1;
    while i > 0 && class(rope.char(i), big) == Class::Space {
        if is_empty_line_at(rope, i) {
            return i;
        }
        i -= 1;
    }
    let here = class(rope.char(i), big);
    if here == Class::Space {
        return i;
    }
    while i > 0 && class(rope.char(i - 1), big) == here {
        i -= 1;
    }
    i
}

/// Returns the end of the current or next word, for `e`.
pub fn word_end(rope: &Rope, pos: usize, big: bool) -> usize {
    let len = rope.len_chars();
    let mut i = pos + 1;
    while i < len && class(rope.char(i), big) == Class::Space {
        i += 1;
    }
    if i >= len {
        return len.saturating_sub(1).max(pos.min(len));
    }
    let here = class(rope.char(i), big);
    while i + 1 < len && class(rope.char(i + 1), big) == here {
        i += 1;
    }
    i
}

/// Returns the word, space run or punctuation run around `pos` in its line, as
/// a half-open range.
pub fn word_around(rope: &Rope, pos: usize, big: bool) -> (usize, usize) {
    let line = line_of(rope, pos);
    let (start, end) = (line_start(rope, line), line_end(rope, line));
    if pos >= end {
        return (pos.min(end), end);
    }
    let here = class(rope.char(pos), big);
    let mut from = pos;
    while from > start && class(rope.char(from - 1), big) == here {
        from -= 1;
    }
    let mut to = pos + 1;
    while to < end && class(rope.char(to), big) == here {
        to += 1;
    }
    (from, to)
}

/// Returns the position of the first difference between two texts.
pub fn first_difference(a: &Rope, b: &Rope) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

/// Returns the end of the previous word, for `ge`. An empty line counts as a
/// word, as for forward motions.
pub fn word_end_backward(rope: &Rope, pos: usize, big: bool) -> usize {
    let len = rope.len_chars();
    let class_at = |i: usize| {
        if i < len {
            class(rope.char(i), big)
        } else {
            Class::Space
        }
    };
    let mut i = pos.min(len);
    if i == 0 {
        return 0;
    }
    let here = class_at(i);
    i -= 1;
    // Skip the word under the cursor first.
    while here != Class::Space && class_at(i) == here {
        if i == 0 {
            return 0;
        }
        i -= 1;
    }
    while i > 0 && class_at(i) == Class::Space && !is_empty_line_at(rope, i) {
        i -= 1;
    }
    i
}

/// Returns the start of the last non-blank character of a line, for `g_`.
pub fn last_non_blank(rope: &Rope, line: usize) -> usize {
    let start = line_start(rope, line);
    let mut end = line_end(rope, line);
    while end > start && rope.char(end - 1).is_whitespace() {
        end -= 1;
    }
    prev_grapheme(rope, end).max(start)
}

/// Returns the position of the bracket that matches the first bracket at or
/// after `pos` on its line, for `%`.
pub fn matching_bracket(rope: &Rope, pos: usize) -> Option<usize> {
    const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
    let end = line_end(rope, line_of(rope, pos));
    let (at, bracket) = (pos..end)
        .map(|i| (i, rope.char(i)))
        .find(|(_, c)| "()[]{}".contains(*c))?;
    let (open, close) = *PAIRS
        .iter()
        .find(|(open, close)| bracket == *open || bracket == *close)?;

    let mut depth = 0usize;
    if bracket == open {
        (at + 1..rope.len_chars()).find(|&i| {
            let c = rope.char(i);
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })
    } else {
        (0..at).rev().find(|&i| {
            let c = rope.char(i);
            if c == close {
                depth += 1;
            } else if c == open {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })
    }
}

/// The case change that a command applies to each letter.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Lower,
    Upper,
    Toggle,
}

pub fn change_case(text: &str, case: Case) -> String {
    match case {
        Case::Lower => text.to_lowercase(),
        Case::Upper => text.to_uppercase(),
        Case::Toggle => text
            .chars()
            .flat_map(|c| {
                if c.is_uppercase() {
                    c.to_lowercase().collect::<Vec<_>>()
                } else {
                    c.to_uppercase().collect()
                }
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_breaks() {
        let rope = Rope::from_str("ab\r\ncd\n\nlast");
        assert_eq!(line_count(&rope), 4);
        assert_eq!((line_start(&rope, 0), line_end(&rope, 0)), (0, 2));
        assert_eq!((line_start(&rope, 1), line_end(&rope, 1)), (4, 6));
        assert_eq!((line_start(&rope, 2), line_end(&rope, 2)), (7, 7));
        assert_eq!((line_start(&rope, 3), line_end(&rope, 3)), (8, 12));
        assert_eq!(line_end_with_break(&rope, 0), 4);
        assert_eq!(line_end_with_break(&rope, 3), 12);
        assert!(is_blank_line(&rope, 2));
    }

    #[test]
    fn graphemes_move_as_one() {
        // The text is `e` with a combining acute accent, a ZWJ family emoji,
        // and `x`.
        let rope = Rope::from_str("e\u{301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}x");
        assert_eq!(next_grapheme(&rope, 0), 2);
        assert_eq!(next_grapheme(&rope, 2), 7);
        assert_eq!(prev_grapheme(&rope, 7), 2);
        assert_eq!(prev_grapheme(&rope, 2), 0);
        assert_eq!(last_char_start(&rope, 0), 7);
    }

    #[test]
    fn word_motions() {
        let rope = Rope::from_str("foo.bar  baz\n\nqux");
        assert_eq!(word_forward(&rope, 0, false), 3);
        assert_eq!(word_forward(&rope, 3, false), 4);
        assert_eq!(word_forward(&rope, 0, true), 9);
        assert_eq!(word_forward(&rope, 9, false), 13);
        assert_eq!(word_forward(&rope, 13, false), 14);
        assert_eq!(word_backward(&rope, 14, false), 13);
        assert_eq!(word_backward(&rope, 13, false), 9);
        assert_eq!(word_backward(&rope, 9, false), 4);
        assert_eq!(word_end(&rope, 0, false), 2);
        assert_eq!(word_end(&rope, 2, false), 3);
        assert_eq!(word_end(&rope, 4, true), 6);
        assert_eq!(word_end(&rope, 6, true), 11);
        assert_eq!(word_around(&rope, 5, false), (4, 7));
        assert_eq!(word_around(&rope, 5, true), (0, 7));
    }
}
