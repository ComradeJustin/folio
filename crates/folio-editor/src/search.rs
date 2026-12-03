//! Converts Vim search patterns to regular expressions. The default magic
//! syntax applies, and a `\v` prefix marks a regular expression. Case is
//! ignored unless the pattern contains an uppercase letter, as with
//! `smartcase`, and `\c` and `\C` override it.

use regex::{Captures, Regex};
use ropey::Rope;

use crate::text::{line_of, line_start, line_string, next_place, prev_place};

/// The cursor position relative to a match, from the text after the pattern, as
/// in `/word/e` or `/word/+1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Offset {
    /// On the first character of the match.
    #[default]
    None,
    /// Number of lines below the match, negative for above, at the line start.
    /// An operator on it is linewise.
    Lines(isize),
    /// This many characters right of the start of the match.
    Start(isize),
    /// Number of characters right of the match end. An operator also includes
    /// the character at the cursor.
    End(isize),
}

impl Offset {
    /// Parses the text after the closing delimiter and returns the offset and
    /// the rest. Text that is not an offset gives `Offset::None`.
    pub fn parse(text: &str) -> (Offset, &str) {
        let (kind, number) = match text.chars().next() {
            Some(kind @ ('e' | 's' | 'b')) => (kind, &text[1..]),
            Some('+' | '-' | '0'..='9') => ('l', text),
            _ => return (Offset::None, text),
        };
        let (sign, digits) = match number.chars().next() {
            Some('+') => (1, &number[1..]),
            Some('-') => (-1, &number[1..]),
            _ => (0, number),
        };
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        // A sign alone counts as one, and an absent number counts as zero.
        let amount = match (digits[..end].parse::<isize>(), sign) {
            (Ok(amount), -1) => -amount,
            (Ok(amount), _) => amount,
            (Err(_), sign) => sign,
        };
        let offset = match kind {
            'e' => Offset::End(amount),
            'l' => Offset::Lines(amount),
            _ => Offset::Start(amount),
        };
        (offset, &digits[end..])
    }
}

pub(crate) struct Search {
    /// The pattern as typed.
    pub pattern: String,
    regex: Regex,
    /// True for a search started with `?`.
    pub backward: bool,
    pub offset: Offset,
}

impl Search {
    pub fn new(pattern: &str, backward: bool) -> Self {
        Search {
            pattern: pattern.to_owned(),
            regex: compile(pattern),
            backward,
            offset: Offset::None,
        }
    }

    /// Returns the start of the nearest match strictly after `from`, or before
    /// it backward, and true on a wrap.
    pub fn find(&self, rope: &Rope, from: usize, forward: bool) -> Option<(usize, bool)> {
        self.find_match(rope, from as isize, forward, false)
            .map(|(start, _, wrapped)| (start, wrapped))
    }

    /// Returns the nearest match after `from`, or before it backward, and true
    /// on a wrap. With `by_end`, the last character of a match sets its side.
    fn find_match(
        &self,
        rope: &Rope,
        from: isize,
        forward: bool,
        by_end: bool,
    ) -> Option<(usize, usize, bool)> {
        let lines = rope.len_lines();
        let start_line = line_of(rope, from.clamp(0, rope.len_chars() as isize) as usize);
        let place = |found: &(usize, usize)| {
            let (start, end) = *found;
            if by_end {
                last_of(start, end) as isize
            } else {
                start as isize
            }
        };
        for step in 0..=lines {
            let line = if forward {
                (start_line + step) % lines
            } else {
                (start_line + lines - step % lines) % lines
            };
            let full_circle = step == lines;
            let mut found = self.matches_in_line(rope, line).into_iter();
            let pick = if forward {
                found.find(|found| match (step, full_circle) {
                    (0, _) => place(found) > from,
                    (_, true) => place(found) <= from,
                    _ => true,
                })
            } else {
                found.rfind(|found| match (step, full_circle) {
                    (0, _) => place(found) < from,
                    (_, true) => place(found) >= from,
                    _ => true,
                })
            };
            if let Some((start, end)) = pick {
                let wrapped = full_circle
                    || if forward {
                        line < start_line
                    } else {
                        line > start_line
                    };
                return Some((start, end, wrapped));
            }
        }
        None
    }

    /// Returns the cursor position after the search and its offset from
    /// `cursor`, and true on a wrap. `last_line` is the last cursor line.
    pub fn land(
        &self,
        rope: &Rope,
        cursor: usize,
        forward: bool,
        last_line: usize,
    ) -> Option<(usize, bool)> {
        let (by_end, chars) = match self.offset {
            Offset::End(chars) => (true, chars),
            Offset::Start(chars) => (false, chars),
            Offset::None | Offset::Lines(_) => (false, 0),
        };
        // Search from the position without the offset, or a search that lands
        // beside its match finds the same match again.
        let mut from = cursor as isize;
        for _ in 0..chars.unsigned_abs() {
            let stepped = if chars > 0 {
                prev_place(rope, from as usize)
            } else {
                next_place(rope, from as usize, last_line)
            };
            match stepped {
                Some(place) => from = place as isize,
                None => {
                    from = if chars > 0 { -1 } else { isize::MAX };
                    break;
                }
            }
        }
        let (start, end, wrapped) = self.find_match(rope, from, forward, by_end)?;
        let walk = |from: usize, chars: isize| {
            (0..chars.unsigned_abs()).fold(from, |place, _| {
                if chars > 0 {
                    next_place(rope, place, last_line)
                } else {
                    prev_place(rope, place)
                }
                .unwrap_or(place)
            })
        };
        let place = match self.offset {
            Offset::None => start,
            Offset::Lines(lines) => {
                let line = line_of(rope, start) as isize + lines;
                line_start(rope, line.clamp(0, last_line as isize) as usize)
            }
            Offset::Start(chars) => walk(start, chars),
            Offset::End(chars) => walk(last_of(start, end), chars),
        };
        Some((place, wrapped))
    }

    /// Returns every match on a line as half-open ranges of text positions.
    /// Each empty match counts once per position.
    pub fn matches_in_line(&self, rope: &Rope, line: usize) -> Vec<(usize, usize)> {
        let text = line_string(rope, line);
        let base = line_start(rope, line);
        // Convert byte offsets to character offsets in one pass.
        let mut out = Vec::new();
        let (mut byte, mut chars) = (0, 0);
        let mut char_at = |target: usize| {
            chars += text[byte..target].chars().count();
            byte = target;
            chars
        };
        for found in self.regex.find_iter(&text) {
            let start = char_at(found.start());
            let end = char_at(found.end());
            out.push((base + start, base + end));
        }
        out
    }

    /// Returns the visible parts of matches on the given lines, for the
    /// highlight.
    pub fn highlights(
        &self,
        rope: &Rope,
        first_line: usize,
        last_line: usize,
    ) -> Vec<(usize, usize)> {
        let last = last_line.min(rope.len_lines().saturating_sub(1));
        (first_line..=last)
            .flat_map(|line| self.matches_in_line(rope, line))
            .filter(|(start, end)| end > start)
            .collect()
    }

    /// Returns the number of matches in `text`: all, or at most one, as `:s`
    /// without `g` replaces.
    pub fn count(&self, text: &str, all: bool) -> usize {
        if all {
            self.regex.find_iter(text).count()
        } else {
            usize::from(self.regex.is_match(text))
        }
    }

    /// Replaces the first match in `text`, or all matches. Returns the new text
    /// and the number of replacements.
    pub fn substitute(&self, text: &str, with: &Replacement, all: bool) -> (String, usize) {
        let mut out = String::new();
        let (mut done, mut count) = (0, 0);
        for found in self.regex.captures_iter(text) {
            let Some(whole) = found.get(0) else {
                continue;
            };
            out.push_str(&text[done..whole.start()]);
            with.write(&found, &mut out);
            done = whole.end();
            count += 1;
            if !all {
                break;
            }
        }
        out.push_str(&text[done..]);
        (out, count)
    }
}

/// Returns the last character of a match, or the position of an empty match.
fn last_of(start: usize, end: usize) -> usize {
    end.max(start + 1) - 1
}

/// Returns a pattern that matches exactly `text`, for any characters.
pub(crate) fn literal(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if "\\.*[]^$~/".contains(c) {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect()
}

/// Returns a pattern that matches `word` as a whole word, for `*` and `#`.
pub(crate) fn whole_word(word: &str) -> String {
    let word_like = |c: char| c.is_alphanumeric() || c == '_';
    let escaped = literal(word);
    match (
        word.chars().next().is_some_and(word_like),
        word.chars().last().is_some_and(word_like),
    ) {
        (true, true) => format!("\\<{escaped}\\>"),
        _ => escaped,
    }
}

/// A case change from `\u`, `\U`, `\l`, `\L` or `\e` in a replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recase {
    /// The next character only.
    UpperNext,
    LowerNext,
    /// All characters from here until `\e` or `\E`.
    UpperOn,
    LowerOn,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    /// Text that a pattern group matched. Group 0 is the whole match.
    Group(usize),
    Recase(Recase),
}

/// The parsed Vim replacement string of `:s`. `&` and `\0` give the whole
/// match, `\1` to `\9` its groups, `\r` a line break and `\t` a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Replacement(Vec<Piece>);

impl Replacement {
    pub fn parse(vim: &str) -> Self {
        let mut pieces = Vec::new();
        let mut text = String::new();
        let mut chars = vim.chars();
        let push = |pieces: &mut Vec<Piece>, text: &mut String, piece: Piece| {
            if !text.is_empty() {
                pieces.push(Piece::Text(std::mem::take(text)));
            }
            pieces.push(piece);
        };
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some(digit @ '0'..='9') => {
                        let group = digit as usize - '0' as usize;
                        push(&mut pieces, &mut text, Piece::Group(group));
                    }
                    Some('r') | Some('n') => text.push('\n'),
                    Some('t') => text.push('\t'),
                    Some('u') => push(&mut pieces, &mut text, Piece::Recase(Recase::UpperNext)),
                    Some('l') => push(&mut pieces, &mut text, Piece::Recase(Recase::LowerNext)),
                    Some('U') => push(&mut pieces, &mut text, Piece::Recase(Recase::UpperOn)),
                    Some('L') => push(&mut pieces, &mut text, Piece::Recase(Recase::LowerOn)),
                    Some('e' | 'E') => push(&mut pieces, &mut text, Piece::Recase(Recase::Off)),
                    Some(other) => text.push(other),
                    None => text.push('\\'),
                },
                '&' => push(&mut pieces, &mut text, Piece::Group(0)),
                other => text.push(other),
            }
        }
        if !text.is_empty() {
            pieces.push(Piece::Text(text));
        }
        Replacement(pieces)
    }

    /// Writes the replacement for one match to `out`.
    fn write(&self, found: &Captures, out: &mut String) {
        // Track the case for all characters and for the next character, which
        // has priority.
        let (mut all, mut next) = (None, None);
        let mut put = |text: &str, all: Option<bool>, next: &mut Option<bool>| {
            for c in text.chars() {
                match next.take().or(all) {
                    Some(true) => out.extend(c.to_uppercase()),
                    Some(false) => out.extend(c.to_lowercase()),
                    None => out.push(c),
                }
            }
        };
        for piece in &self.0 {
            match piece {
                Piece::Text(text) => put(text, all, &mut next),
                Piece::Group(group) => {
                    let text = found.get(*group).map_or("", |group| group.as_str());
                    put(text, all, &mut next);
                }
                Piece::Recase(Recase::UpperNext) => next = Some(true),
                Piece::Recase(Recase::LowerNext) => next = Some(false),
                Piece::Recase(Recase::UpperOn) => all = Some(true),
                Piece::Recase(Recase::LowerOn) => all = Some(false),
                Piece::Recase(Recase::Off) => (all, next) = (None, None),
            }
        }
    }
}

fn compile(pattern: &str) -> Regex {
    let (body, forced_case) = translate(pattern);
    let ignore_case = forced_case.unwrap_or_else(|| !has_uppercase(pattern));
    let flags = if ignore_case { "(?i)" } else { "" };
    Regex::new(&format!("{flags}{body}"))
        // For an invalid pattern, search for the typed text literally.
        .or_else(|_| Regex::new(&format!("{flags}{}", regex::escape(pattern))))
        .unwrap_or_else(|_| Regex::new("$^").expect("a pattern that never matches"))
}

/// Returns true if the pattern has an uppercase letter outside an escape such
/// as `\S`.
fn has_uppercase(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c.is_uppercase() {
            return true;
        }
    }
    false
}

/// Returns true if a `$` before `rest` is a line end, not a dollar sign. This
/// holds at the end of a pattern, an alternative or a group.
fn ends_a_branch(mut rest: &[char], very_magic: bool) -> bool {
    while let [first, second, after @ ..] = rest
        && *first == '\\'
        && matches!(second, 'c' | 'C')
    {
        rest = after;
    }
    very_magic || matches!(rest, [] | ['\\', '|' | ')' | '&' | 'n', ..])
}

/// Converts Vim magic syntax to regex syntax, and returns any case flag in the
/// pattern.
fn translate(pattern: &str) -> (String, Option<bool>) {
    let mut ignore_case = None;
    let (very_magic, pattern) = match pattern.strip_prefix("\\v") {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    // True at the start of a pattern, alternative or group, where `^` is a line
    // start and `*` is literal.
    let mut at_start = true;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        let mut starts = false;
        match c {
            '\\' => {
                let escaped = chars.get(i).copied();
                i += usize::from(escaped.is_some());
                match escaped {
                    Some('c') => {
                        ignore_case = Some(true);
                        starts = at_start;
                    }
                    Some('C') => {
                        ignore_case = Some(false);
                        starts = at_start;
                    }
                    Some('<') | Some('>') => out.push_str("\\b"),
                    // Copy a `\{n,m}` count up to its closing brace, with or
                    // without a backslash.
                    Some('{') if !very_magic => {
                        out.push('{');
                        while let Some(&inner) = chars.get(i) {
                            i += 1;
                            match inner {
                                '}' => break,
                                '\\' => {}
                                other => out.push(other),
                            }
                        }
                        out.push('}');
                    }
                    Some(c @ ('(' | '|')) if !very_magic => {
                        out.push(c);
                        starts = true;
                    }
                    Some(c @ (')' | '+' | '}')) if !very_magic => out.push(c),
                    Some('?') | Some('=') if !very_magic => out.push('?'),
                    Some('a') => out.push_str("[A-Za-z]"),
                    Some('l') => out.push_str("[a-z]"),
                    Some('u') => out.push_str("[A-Z]"),
                    Some('x') => out.push_str("[0-9A-Fa-f]"),
                    Some('h') => out.push_str("[A-Za-z_]"),
                    Some(c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S' | 'n' | 't' | 'b' | 'B')) => {
                        out.push('\\');
                        out.push(c);
                    }
                    // Any other escaped character is literal.
                    Some(other) => out.push_str(&regex::escape(&other.to_string())),
                    None => out.push_str("\\\\"),
                }
            }
            // Copy a bracket expression without change.
            '[' => {
                out.push('[');
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                if chars.get(i) == Some(&']') {
                    out.push_str("\\]");
                    i += 1;
                }
                let mut closed = false;
                while let Some(&inner) = chars.get(i) {
                    i += 1;
                    match inner {
                        ']' => {
                            out.push(']');
                            closed = true;
                            break;
                        }
                        '[' => out.push_str("\\["),
                        other => out.push(other),
                    }
                }
                if !closed {
                    // Without a closing bracket, the `[` is literal.
                    return (regex::escape(pattern), ignore_case);
                }
            }
            '^' if very_magic || at_start => {
                out.push('^');
                starts = true;
            }
            '^' => out.push_str("\\^"),
            '$' if ends_a_branch(&chars[i..], very_magic) => out.push('$'),
            '$' => out.push_str("\\$"),
            '*' if at_start => out.push_str("\\*"),
            '<' | '>' if very_magic => out.push_str("\\b"),
            '=' if very_magic => out.push('?'),
            '(' | '|' if very_magic => {
                out.push(c);
                starts = true;
            }
            // These characters are literal without a backslash, as in Vim.
            '(' | ')' | '|' | '+' | '?' | '{' | '}' if !very_magic => {
                out.push('\\');
                out.push(c);
            }
            '~' => out.push_str("\\~"),
            other => out.push(other),
        }
        at_start = starts;
    }
    (out, ignore_case)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(pattern: &str, text: &str) -> Vec<usize> {
        let rope = Rope::from_str(text);
        let search = Search::new(pattern, false);
        (0..rope.len_lines())
            .flat_map(|line| search.matches_in_line(&rope, line))
            .map(|(start, _)| start)
            .collect()
    }

    #[test]
    fn plain_text_and_smartcase() {
        assert_eq!(starts("foo", "foo Foo\nFOO"), [0, 4, 8]);
        assert_eq!(starts("Foo", "foo Foo\nFOO"), [4]);
        assert_eq!(starts("foo\\C", "foo Foo"), [0]);
        assert_eq!(starts("\\cFoo", "foo Foo"), [0, 4]);
    }

    #[test]
    fn vim_syntax() {
        assert_eq!(starts("a.c", "abc a.c"), [0, 4]);
        assert_eq!(starts("ab*", "a ab abb"), [0, 2, 5]);
        assert_eq!(starts("^b", "ab\nba"), [3]);
        assert_eq!(starts("[0-9]$", "a1\nb2x"), [1]);
        assert_eq!(starts("c++", "c++ c"), [0]);
        assert_eq!(starts("f(x)", "f(x) fx"), [0]);
        assert_eq!(starts("a|b", "a|b a b"), [0]);
        assert_eq!(starts("\\(ab\\)\\+", "abab ab"), [0, 5]);
        assert_eq!(starts("cat\\|dog", "cat dog"), [0, 4]);
        assert_eq!(starts("\\<the\\>", "the other the"), [0, 10]);
        assert_eq!(starts("colou\\?r", "color colour"), [0, 6]);
        assert_eq!(starts("\\d\\{2}", "1 22 333"), [2, 5]);
        assert_eq!(starts("a\\.c", "abc a.c"), [4]);
        assert_eq!(starts("\\v(ab)+|<x>", "abab x ax"), [0, 5]);
        assert_eq!(starts("a[b", "a[b"), [0]);
        assert_eq!(starts("\\(a", "\\(a"), [0]);
    }

    #[test]
    fn line_ends_are_special_only_where_a_pattern_starts_or_ends() {
        assert_eq!(starts("$100", "cost $100"), [5]);
        assert_eq!(starts("a^b", "a^b ab"), [0]);
        assert_eq!(starts("^ab", "x ab\nab"), [5]);
        assert_eq!(starts("ab$", "ab x\nx ab"), [7]);
        assert_eq!(starts("a$\\|b", "a$ b\na"), [3, 5]);
        assert_eq!(starts("\\(a$\\)", "xa$ a\nxa"), [4, 7]);
        assert_eq!(starts("x$\\c", "x$ y\nX"), [5]);
        assert_eq!(starts("b\\|^a", "a ab"), [0, 3]);
        assert_eq!(starts("b\\$", "a b$"), [2]);
        assert_eq!(starts("\\va$", "x a$b\nxa"), [7]);
        assert_eq!(starts("*a", "x *a"), [2]);
    }

    #[test]
    fn positions_are_in_characters() {
        assert_eq!(starts("x", "é x 日本 x"), [2, 7]);
    }

    #[test]
    fn finds_forward_and_backward_with_wrapping() {
        let rope = Rope::from_str("one two\nthree one\none");
        let search = Search::new("one", false);
        assert_eq!(search.find(&rope, 0, true), Some((14, false)));
        assert_eq!(search.find(&rope, 14, true), Some((18, false)));
        assert_eq!(search.find(&rope, 18, true), Some((0, true)));
        assert_eq!(search.find(&rope, 18, false), Some((14, false)));
        assert_eq!(search.find(&rope, 0, false), Some((18, true)));
        let rope = Rope::from_str("x one");
        assert_eq!(search.find(&rope, 2, true), Some((2, true)));
        assert_eq!(search.find(&rope, 2, false), Some((2, true)));
        assert_eq!(Search::new("absent", false).find(&rope, 0, true), None);
    }

    #[test]
    fn offsets_are_read_as_vim_reads_them() {
        assert_eq!(Offset::parse(""), (Offset::None, ""));
        assert_eq!(Offset::parse("e"), (Offset::End(0), ""));
        assert_eq!(Offset::parse("e+1"), (Offset::End(1), ""));
        assert_eq!(Offset::parse("e-"), (Offset::End(-1), ""));
        assert_eq!(Offset::parse("s-2"), (Offset::Start(-2), ""));
        assert_eq!(Offset::parse("b+1"), (Offset::Start(1), ""));
        assert_eq!(Offset::parse("+1"), (Offset::Lines(1), ""));
        assert_eq!(Offset::parse("-"), (Offset::Lines(-1), ""));
        assert_eq!(Offset::parse("2"), (Offset::Lines(2), ""));
        assert_eq!(Offset::parse("x"), (Offset::None, "x"));
        assert_eq!(Offset::parse("e;/b"), (Offset::End(0), ";/b"));
        assert_eq!(Offset::parse(";?b?e"), (Offset::None, ";?b?e"));
        assert_eq!(Offset::parse("+2 ;/b"), (Offset::Lines(2), " ;/b"));
    }

    #[test]
    fn whole_words_and_replacements() {
        assert_eq!(whole_word("foo_1"), "\\<foo_1\\>");
        assert_eq!(whole_word("a.b"), "\\<a\\.b\\>");
        assert_eq!(whole_word("->"), "->");

        let search = Search::new("\\(\\w\\+\\)@", false);
        let with = |vim: &str, all| search.substitute("bob@ amy@", &Replacement::parse(vim), all);
        assert_eq!(with("<\\1>", true), ("<bob> <amy>".to_owned(), 2));
        assert_eq!(with("<\\1>", false), ("<bob> amy@".to_owned(), 1));
        assert_eq!(with("[&] \\& $1\\t", false).0, "[bob@] & $1\t amy@");
        assert_eq!(with("\\u\\1", true).0, "Bob Amy");
        assert_eq!(with("\\U\\1\\ex", true).0, "BOBx AMYx");
        assert_eq!(with("\\u\\L\\1X", false).0, "Bobx amy@");
        assert_eq!(search.count("bob@ amy@", true), 2);
        assert_eq!(search.count("bob@ amy@", false), 1);
    }
}
