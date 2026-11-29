//! Search patterns, written the way Vim writes them.
//!
//! A pattern is translated from Vim's default ("magic") syntax into a regular
//! expression: `.`, `*`, `[...]`, `^` and `$` are special as they stand;
//! grouping, alternation and counts need a backslash (`\(`, `\|`, `\+`, `\?`,
//! `\{n,m}`); `\<` and `\>` are word boundaries. A pattern starting with `\v`
//! is taken as a regular expression already.
//!
//! Letter case is ignored unless the pattern contains an uppercase letter
//! (Vim's `smartcase`); `\c` and `\C` force it either way.

use regex::Regex;
use ropey::Rope;

use crate::text::{line_of, line_start, line_string};

pub(crate) struct Search {
    /// The pattern as typed.
    pub pattern: String,
    regex: Regex,
    /// True for a search started with `?`.
    pub backward: bool,
}

impl Search {
    pub fn new(pattern: &str, backward: bool) -> Self {
        Search {
            pattern: pattern.to_owned(),
            regex: compile(pattern),
            backward,
        }
    }

    /// The start of the nearest match strictly after `from` (or strictly
    /// before it, going backward), and whether the search wrapped around the
    /// end of the text to find it.
    pub fn find(&self, rope: &Rope, from: usize, forward: bool) -> Option<(usize, bool)> {
        let lines = rope.len_lines();
        let start_line = line_of(rope, from);
        for step in 0..=lines {
            let line = if forward {
                (start_line + step) % lines
            } else {
                (start_line + lines - step % lines) % lines
            };
            let full_circle = step == lines;
            let mut found = self
                .matches_in_line(rope, line)
                .into_iter()
                .map(|(start, _)| start);
            let pick = if forward {
                found.find(|&pos| match (step, full_circle) {
                    (0, _) => pos > from,
                    (_, true) => pos <= from,
                    _ => true,
                })
            } else {
                found.rfind(|&pos| match (step, full_circle) {
                    (0, _) => pos < from,
                    (_, true) => pos >= from,
                    _ => true,
                })
            };
            if let Some(pos) = pick {
                let wrapped = full_circle
                    || if forward {
                        line < start_line
                    } else {
                        line > start_line
                    };
                return Some((pos, wrapped));
            }
        }
        None
    }

    /// Every match on a line, as half-open ranges of text positions.
    /// Matches of nothing (as `^` alone would give) count once per place.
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

    /// The visible parts of matches on the given lines, for highlighting.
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

    /// Replace matches in `text`: the first one, or all of them.
    pub fn substitute(&self, text: &str, replacement: &str, all: bool) -> (String, usize) {
        let count = if all {
            self.regex.find_iter(text).count()
        } else {
            usize::from(self.regex.is_match(text))
        };
        let limit = if all { 0 } else { 1 };
        (
            self.regex.replacen(text, limit, replacement).into_owned(),
            count,
        )
    }
}

/// A pattern that matches exactly `text`, whatever characters it contains.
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

/// A pattern that matches `word` as a whole word, for `*` and `#`.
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

/// Translate a Vim replacement string (`\1`, `&`, `\r`) into the form the
/// regex engine expects (`${1}`, `${0}`, a line break).
pub(crate) fn replacement(vim: &str) -> String {
    let mut out = String::new();
    let mut chars = vim.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(digit @ '0'..='9') => out.push_str(&format!("${{{digit}}}")),
                Some('r') | Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('&') => out.push('&'),
                Some('$') => out.push_str("$$"),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            '&' => out.push_str("${0}"),
            '$' => out.push_str("$$"),
            other => out.push(other),
        }
    }
    out
}

fn compile(pattern: &str) -> Regex {
    let (body, forced_case) = translate(pattern);
    let ignore_case = forced_case.unwrap_or_else(|| !has_uppercase(pattern));
    let flags = if ignore_case { "(?i)" } else { "" };
    Regex::new(&format!("{flags}{body}"))
        // Not a valid pattern: search for the text as typed instead.
        .or_else(|_| Regex::new(&format!("{flags}{}", regex::escape(pattern))))
        .unwrap_or_else(|_| Regex::new("$^").expect("a pattern that never matches"))
}

/// True if the pattern has an uppercase letter that is not part of an escape
/// such as `\S`.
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

/// Vim "magic" syntax to regex syntax, and any case flag found on the way.
fn translate(pattern: &str) -> (String, Option<bool>) {
    let mut ignore_case = None;
    let (very_magic, pattern) = match pattern.strip_prefix("\\v") {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('c') => ignore_case = Some(true),
                Some('C') => ignore_case = Some(false),
                Some('<') | Some('>') => out.push_str("\\b"),
                // A count, `\{n,m}`: everything up to its closing brace
                // (which may or may not have a backslash of its own).
                Some('{') if !very_magic => {
                    out.push('{');
                    for inner in chars.by_ref() {
                        match inner {
                            '}' => break,
                            '\\' => {}
                            other => out.push(other),
                        }
                    }
                    out.push('}');
                }
                Some(c @ ('(' | ')' | '|' | '+' | '}')) if !very_magic => out.push(c),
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
                // Anything else escaped is that character itself.
                Some(other) => out.push_str(&regex::escape(&other.to_string())),
                None => out.push_str("\\\\"),
            },
            // A bracket expression passes through whole.
            '[' => {
                out.push('[');
                if chars.peek() == Some(&'^') {
                    out.push(chars.next().unwrap());
                }
                if chars.peek() == Some(&']') {
                    out.push_str("\\]");
                    chars.next();
                }
                let mut closed = false;
                for inner in chars.by_ref() {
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
                    // No closing bracket: it was a literal `[` after all.
                    return (regex::escape(pattern), ignore_case);
                }
            }
            '<' | '>' if very_magic => out.push_str("\\b"),
            '=' if very_magic => out.push('?'),
            // Without a backslash these are ordinary characters in Vim.
            '(' | ')' | '|' | '+' | '?' | '{' | '}' if !very_magic => {
                out.push('\\');
                out.push(c);
            }
            '~' => out.push_str("\\~"),
            other => out.push(other),
        }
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
        // Special without a backslash.
        assert_eq!(starts("a.c", "abc a.c"), [0, 4]);
        assert_eq!(starts("ab*", "a ab abb"), [0, 2, 5]);
        assert_eq!(starts("^b", "ab\nba"), [3]);
        assert_eq!(starts("[0-9]$", "a1\nb2x"), [1]);
        // Ordinary without a backslash.
        assert_eq!(starts("c++", "c++ c"), [0]);
        assert_eq!(starts("f(x)", "f(x) fx"), [0]);
        assert_eq!(starts("a|b", "a|b a b"), [0]);
        // Special with one.
        assert_eq!(starts("\\(ab\\)\\+", "abab ab"), [0, 5]);
        assert_eq!(starts("cat\\|dog", "cat dog"), [0, 4]);
        assert_eq!(starts("\\<the\\>", "the other the"), [0, 10]);
        assert_eq!(starts("colou\\?r", "color colour"), [0, 6]);
        assert_eq!(starts("\\d\\{2}", "1 22 333"), [2, 5]);
        assert_eq!(starts("a\\.c", "abc a.c"), [4]);
        // Very magic.
        assert_eq!(starts("\\v(ab)+|<x>", "abab x ax"), [0, 5]);
        // Broken patterns search for themselves.
        assert_eq!(starts("a[b", "a[b"), [0]);
        assert_eq!(starts("\\(a", "\\(a"), [0]);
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
        // The only match is where we already are.
        let rope = Rope::from_str("x one");
        assert_eq!(search.find(&rope, 2, true), Some((2, true)));
        assert_eq!(search.find(&rope, 2, false), Some((2, true)));
        assert_eq!(Search::new("absent", false).find(&rope, 0, true), None);
    }

    #[test]
    fn whole_words_and_replacements() {
        assert_eq!(whole_word("foo_1"), "\\<foo_1\\>");
        assert_eq!(whole_word("a.b"), "\\<a\\.b\\>");
        assert_eq!(whole_word("->"), "->");
        assert_eq!(replacement("[\\1] & \\& $1 \\r"), "[${1}] ${0} & $$1 \n");

        let search = Search::new("\\(\\w\\+\\)@", false);
        assert_eq!(
            search.substitute("bob@ amy@", &replacement("<\\1>"), true),
            ("<bob> <amy>".to_owned(), 2)
        );
        assert_eq!(
            search.substitute("bob@ amy@", &replacement("<\\1>"), false),
            ("<bob> amy@".to_owned(), 1)
        );
    }
}
