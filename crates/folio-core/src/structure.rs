//! What a note's text says about the note: its labels, its title and its
//! headings.
//!
//! Labels live in the note itself, so that they travel with the file and any
//! other tool can read or write them:
//!
//! - in front matter, the block between `---` lines at the very top, under
//!   `tags:` (as `tags: [a, b]`, `tags: a, b` or a `- a` list); and
//! - inline, as `#label` anywhere in the text.
//!
//! Adding or removing a label through folio edits the front matter.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::{DocId, NotePath, links::is_fence};

/// A note as it appears in lists: where it is, what it is called and how it
/// is labelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSummary {
    pub id: DocId,
    pub path: NotePath,
    /// The first heading, if there is one.
    pub title: Option<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// 1 for the largest.
    pub level: u8,
    pub text: String,
    /// Zero-based line.
    pub line: usize,
}

/// The lines of the front matter block: the opening `---` is line 0 and
/// `closing` is the line of the closing `---`.
struct FrontMatter<'a> {
    lines: Vec<&'a str>,
    closing: usize,
}

fn front_matter(text: &str) -> Option<FrontMatter<'_>> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut block = vec!["---"];
    for line in lines {
        block.push(line);
        if matches!(line.trim_end(), "---" | "...") {
            let closing = block.len() - 1;
            return Some(FrontMatter {
                lines: block,
                closing,
            });
        }
    }
    None
}

/// Which lines of the front matter hold the labels: the `tags:` line and any
/// `- item` lines under it.
fn tags_entry(front: &FrontMatter<'_>) -> Option<Range<usize>> {
    let start = (1..front.closing).find(|&i| {
        let line = front.lines[i];
        ["tags:", "tag:", "labels:"]
            .iter()
            .any(|key| line.starts_with(key))
    })?;
    let mut end = start + 1;
    while end < front.closing
        && front.lines[end].trim_start().starts_with('-')
        && front.lines[end].starts_with(' ')
    {
        end += 1;
    }
    // A list may also be written flush left under the key.
    if end == start + 1
        && front.lines[start]
            .split_once(':')
            .is_some_and(|(_, value)| value.trim().is_empty())
    {
        while end < front.closing && front.lines[end].starts_with('-') {
            end += 1;
        }
    }
    Some(start..end)
}

fn clean_label(raw: &str) -> Option<String> {
    let label = raw
        .trim()
        .trim_matches(['"', '\''])
        .trim()
        .trim_start_matches('#');
    let label: String = label.split_whitespace().collect::<Vec<_>>().join("-");
    (!label.is_empty()).then_some(label)
}

fn front_matter_labels(front: &FrontMatter<'_>) -> Vec<String> {
    let Some(entry) = tags_entry(front) else {
        return Vec::new();
    };
    let value = front.lines[entry.start]
        .split_once(':')
        .map_or("", |(_, value)| value.trim());
    let listed = front.lines[entry.start + 1..entry.end]
        .iter()
        .map(|line| line.trim_start().trim_start_matches('-'));
    let inline = value
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',');
    inline.chain(listed).filter_map(clean_label).collect()
}

/// Whether a character can be part of a label's name.
pub fn is_label_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/')
}

/// `#label`s in one line of text, outside inline code.
fn inline_labels(line: &str, out: &mut Vec<String>) {
    out.extend(
        inline_spans(line)
            .into_iter()
            .map(|name| line[name].to_owned()),
    );
}

/// Where the `#label`s in one line of text are, outside inline code: the
/// bytes of each one's name, which is what comes after its mark.
fn inline_spans(line: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut in_code = false;
    let mut previous = ' ';
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '`' {
            in_code = !in_code;
        } else if c == '#'
            && !in_code
            && (previous.is_whitespace() || matches!(previous, '(' | '[' | ','))
        {
            let rest = &line[at + 1..];
            let len = rest.find(|c: char| !is_label_char(c)).unwrap_or(rest.len());
            let label = &rest[..len];
            // `#1` is a number, not a label; `# Title` is a heading.
            if label.chars().any(|c| !c.is_ascii_digit() && c != '-') {
                out.push(at + 1..at + 1 + len);
            }
            while chars.peek().is_some_and(|(next, _)| *next <= at + len) {
                chars.next();
            }
        }
        previous = c;
    }
    out
}

/// The edits that give a label another name wherever a note has it; or,
/// with no name to give it, that take it off the note. Each is a range of
/// characters and what to put there, and they are in the order to make them
/// in: the last in the note first, so that making one does not move the
/// next. Labels that differ only in letter case are the same label.
///
/// In the front matter the label is put by its new name, once (so that a
/// label given the name of another the note has becomes that one); in the
/// text each `#label` is written again. A label that is taken off is taken
/// out of the front matter, and in the text it loses its mark: the word is
/// part of a sentence, and stays.
pub fn relabel(text: &str, label: &str, to: Option<&str>) -> Vec<(Range<usize>, String)> {
    let same = |one: &str, other: &str| one.to_lowercase() == other.to_lowercase();
    let front = front_matter(text);
    let body_start = front.as_ref().map_or(0, |front| front.closing + 1);
    let mut edits = Vec::new();
    let (mut in_fence, mut before) = (false, 0);
    for (index, whole) in text.split_inclusive('\n').enumerate() {
        let line = whole.trim_end_matches(['\n', '\r']);
        if index >= body_start && is_fence(line) {
            in_fence = !in_fence;
        } else if index >= body_start && !in_fence {
            for name in inline_spans(line) {
                if !same(&line[name.clone()], label) {
                    continue;
                }
                let start = before + line[..name.start].chars().count();
                let end = start + line[name].chars().count();
                edits.push(match to {
                    Some(to) => (start..end, to.to_owned()),
                    None => (start - 1..start, String::new()),
                });
            }
        }
        before += whole.chars().count();
    }
    edits.reverse();
    if let Some(front) = &front {
        let had = front_matter_labels(front);
        if had.iter().any(|one| same(one, label)) {
            let mut now: Vec<String> = Vec::new();
            for one in had {
                let one = match (same(&one, label), to) {
                    (true, Some(to)) => to.to_owned(),
                    (true, None) => continue,
                    (false, _) => one,
                };
                if !now.iter().any(|kept| same(kept, &one)) {
                    now.push(one);
                }
            }
            edits.push(set_front_matter_labels(text, &now));
        }
    }
    edits
}

/// Every label on a note, front matter first, without repeats. Labels that
/// differ only in letter case are the same label.
pub fn labels_in_text(text: &str) -> Vec<String> {
    let front = front_matter(text);
    let mut found = front.as_ref().map(front_matter_labels).unwrap_or_default();
    let body_start = front.as_ref().map_or(0, |front| front.closing + 1);
    let mut in_fence = false;
    for line in text.lines().skip(body_start) {
        if is_fence(line) {
            in_fence = !in_fence;
        } else if !in_fence {
            inline_labels(line, &mut found);
        }
    }
    let mut seen: Vec<String> = Vec::new();
    found.retain(|label| {
        let key = label.to_lowercase();
        !seen.contains(&key) && {
            seen.push(key);
            true
        }
    });
    found
}

/// The labels written in a note's front matter (as opposed to inline).
pub fn front_matter_labels_in_text(text: &str) -> Vec<String> {
    front_matter(text)
        .as_ref()
        .map(front_matter_labels)
        .unwrap_or_default()
}

/// The edit that makes a note's front matter carry exactly `labels`: the
/// range of characters to replace, and what to put there. Everything else in
/// the front matter is left as it is; front matter is created if there was
/// none and removed again if nothing is left in it.
pub fn set_front_matter_labels(text: &str, labels: &[String]) -> (Range<usize>, String) {
    let entry_line = (!labels.is_empty()).then(|| format!("tags: [{}]\n", labels.join(", ")));
    let chars_before = |line: usize| {
        text.split_inclusive('\n')
            .take(line)
            .map(|l| l.chars().count())
            .sum::<usize>()
    };

    let Some(front) = front_matter(text) else {
        // No front matter yet: put one at the top.
        return match entry_line {
            Some(entry) => {
                let gap = if text.is_empty() || text.starts_with('\n') {
                    ""
                } else {
                    "\n"
                };
                (0..0, format!("---\n{entry}---\n{gap}"))
            }
            None => (0..0, String::new()),
        };
    };
    let entry = tags_entry(&front);
    let other_keys = (1..front.closing)
        .filter(|line| entry.as_ref().is_none_or(|entry| !entry.contains(line)))
        .any(|line| !front.lines[line].trim().is_empty());

    match (entry, entry_line) {
        (Some(lines), Some(new)) => (chars_before(lines.start)..chars_before(lines.end), new),
        (None, Some(new)) => (
            chars_before(front.closing)..chars_before(front.closing),
            new,
        ),
        (Some(lines), None) if other_keys => (
            chars_before(lines.start)..chars_before(lines.end),
            String::new(),
        ),
        // Nothing else was in there: the whole block goes, with the blank
        // line that separated it from the text.
        (Some(_), None) => {
            let mut end = chars_before(front.closing + 1);
            if text
                .lines()
                .nth(front.closing + 1)
                .is_some_and(|line| line.trim().is_empty())
            {
                end = chars_before(front.closing + 2);
            }
            (0..end.min(text.chars().count()), String::new())
        }
        (None, None) => (0..0, String::new()),
    }
}

/// The headings of a note, outside code blocks and front matter. Markdown
/// headings start with `#`, Typst headings with `=`.
pub fn headings(text: &str, typst: bool) -> Vec<Heading> {
    let mark = if typst { '=' } else { '#' };
    let body_start = front_matter(text).map_or(0, |front| front.closing + 1);
    let mut in_fence = false;
    let mut found = Vec::new();
    for (number, line) in text.lines().enumerate().skip(body_start) {
        if is_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let level = line.chars().take_while(|&c| c == mark).count();
        if (1..=6).contains(&level)
            && let Some(title) = line[level..].strip_prefix(' ')
        {
            let title = title.trim().trim_end_matches(mark).trim();
            found.push(Heading {
                level: level as u8,
                text: title.to_owned(),
                line: number,
            });
        }
    }
    found
}

/// How many lines of a note its front matter takes up, including both `---`
/// lines; zero if it has none.
pub fn front_matter_line_count(text: &str) -> usize {
    front_matter(text).map_or(0, |front| front.closing + 1)
}

/// What a note's front matter says for a key, such as `typst` where it has
/// `math: typst`. Only values written on the key's own line are read.
pub fn front_matter_value(text: &str, key: &str) -> Option<String> {
    let front = front_matter(text)?;
    front.lines[1..front.closing].iter().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix(':')?;
        Some(value.trim().trim_matches(['"', '\'']).to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        labels_in_text(text)
    }

    #[test]
    fn front_matter_values_are_read_by_key() {
        let text = "---\ntags: [a]\nmath: typst\ntitle: \"A note\"\n---\nmath: latex\n";
        assert_eq!(front_matter_value(text, "math").as_deref(), Some("typst"));
        assert_eq!(front_matter_value(text, "title").as_deref(), Some("A note"));
        assert_eq!(front_matter_value(text, "mat"), None);
        assert_eq!(
            front_matter_value("math: typst\n", "math"),
            None,
            "only in front matter"
        );
    }

    /// A note's text with a label given another name, or taken off.
    fn relabelled(text: &str, label: &str, to: Option<&str>) -> String {
        let mut chars: Vec<char> = text.chars().collect();
        for (range, with) in relabel(text, label, to) {
            chars.splice(range, with.chars());
        }
        chars.into_iter().collect()
    }

    #[test]
    fn a_label_is_given_another_name_wherever_a_note_has_it() {
        let text = "---\ntags: [work, Plan]\ntitle: T\n---\n# Plan\n\nDo #plan today, \
                    and #planning.\n`#plan` in code\n```\n#plan in a block\n```\nlast #PLAN\n";
        // In the front matter and in the text, whatever its capitals; not
        // in code, in a heading, or where it is part of a longer label.
        assert_eq!(
            relabelled(text, "plan", Some("roadmap")),
            "---\ntags: [work, roadmap]\ntitle: T\n---\n# Plan\n\nDo #roadmap today, \
             and #planning.\n`#plan` in code\n```\n#plan in a block\n```\nlast #roadmap\n"
        );
        // Given the name of a label the note has already, it is that one.
        assert_eq!(
            relabelled(
                "---\ntags: [work, plan]\n---\n#plan and #work\n",
                "plan",
                Some("work")
            ),
            "---\ntags: [work]\n---\n#work and #work\n"
        );
        // Taken off: out of the front matter, and in the text the word
        // stays without its mark.
        assert_eq!(
            relabelled(text, "plan", None),
            "---\ntags: [work]\ntitle: T\n---\n# Plan\n\nDo plan today, \
             and #planning.\n`#plan` in code\n```\n#plan in a block\n```\nlast PLAN\n"
        );
        // (The last label of a note takes the front matter with it.)
        assert_eq!(
            relabelled("---\ntags: [plan]\n---\n\ntext\n", "plan", None),
            "text\n"
        );
        // A note without it is left alone; and so is one with other
        // characters than letters of one byte before the label.
        assert!(relabel("---\ntags: [work]\n---\n#working\n", "plan", Some("x")).is_empty());
        assert_eq!(
            relabelled(
                "\u{65e5}\u{672c}\u{8a9e} #plan \u{2014} #plan\n",
                "plan",
                Some("p")
            ),
            "\u{65e5}\u{672c}\u{8a9e} #p \u{2014} #p\n"
        );
        // Only its capitals changed.
        assert_eq!(
            relabelled("---\ntags: [Plan]\n---\n#PLAN\n", "plan", Some("plan")),
            "---\ntags: [plan]\n---\n#plan\n"
        );
    }

    fn apply(text: &str, wanted: &[&str]) -> String {
        let wanted: Vec<String> = wanted.iter().map(|label| (*label).to_owned()).collect();
        let (range, replacement) = set_front_matter_labels(text, &wanted);
        let chars: Vec<char> = text.chars().collect();
        let before: String = chars[..range.start].iter().collect();
        let after: String = chars[range.end..].iter().collect();
        let result = format!("{before}{replacement}{after}");
        assert_eq!(
            front_matter_labels_in_text(&result),
            wanted,
            "the edit did what it was asked"
        );
        result
    }

    #[test]
    fn reads_front_matter_in_its_usual_forms() {
        assert_eq!(
            labels("---\ntags: [work, idea]\n---\ntext"),
            ["work", "idea"]
        );
        assert_eq!(
            labels("---\ntitle: X\ntags: work, \"two words\"\n---\n"),
            ["work", "two-words"]
        );
        assert_eq!(
            labels("---\ntags:\n  - a\n  - '#b'\nother: 1\n---\n"),
            ["a", "b"]
        );
        assert_eq!(labels("---\ntags:\n- a\n- b\n---\n"), ["a", "b"]);
        assert_eq!(labels("---\ntags: solo\n---\n"), ["solo"]);
        assert_eq!(labels("---\ntags: []\n---\n"), Vec::<String>::new());
        // Not front matter unless it is at the very top and closed.
        assert_eq!(labels("text\n---\ntags: [a]\n---\n"), Vec::<String>::new());
        assert_eq!(labels("---\ntags: [a]\nnever closed"), Vec::<String>::new());
    }

    #[test]
    fn reads_inline_labels() {
        assert_eq!(
            labels("a #todo and #work/q4, (#x)\n#last"),
            ["todo", "work/q4", "x", "last"]
        );
        // Headings, numbers, code and anchors are not labels.
        assert_eq!(
            labels("# Title\nissue #12 `#code` a#b url#frag\n```\n#fenced\n```"),
            Vec::<String>::new()
        );
        // Front matter first; the same label twice counts once, whatever its case.
        assert_eq!(
            labels("---\ntags: [Work]\n---\n#idea #work"),
            ["Work", "idea"]
        );
    }

    #[test]
    fn writes_labels_into_front_matter() {
        // Creating it.
        assert_eq!(
            apply("# Note\n", &["a", "b"]),
            "---\ntags: [a, b]\n---\n\n# Note\n"
        );
        assert_eq!(apply("", &["a"]), "---\ntags: [a]\n---\n");
        // Changing it, in whatever form it was written.
        assert_eq!(
            apply("---\ntags: [a]\n---\nx", &["a", "b"]),
            "---\ntags: [a, b]\n---\nx"
        );
        assert_eq!(
            apply(
                "---\ntitle: T\ntags:\n  - a\n  - b\ndate: d\n---\nx",
                &["c"]
            ),
            "---\ntitle: T\ntags: [c]\ndate: d\n---\nx"
        );
        // Adding to front matter that had no labels.
        assert_eq!(
            apply("---\ntitle: T\n---\nx", &["a"]),
            "---\ntitle: T\ntags: [a]\n---\nx"
        );
        // Removing the last label removes the entry, and the block if empty.
        assert_eq!(
            apply("---\ntitle: T\ntags: [a]\n---\nx", &[]),
            "---\ntitle: T\n---\nx"
        );
        assert_eq!(apply("---\ntags: [a]\n---\n\n# Note\n", &[]), "# Note\n");
        assert_eq!(apply("plain", &[]), "plain");
    }

    #[test]
    fn finds_headings() {
        let text = "---\ntags: [a]\n---\n# One\ntext\n## Two ##\n```\n# not\n```\n#nospace\n####### seven\n";
        let all = headings(text, false);
        let found: Vec<(u8, &str, usize)> = all
            .iter()
            .map(|h| (h.level, h.text.as_str(), h.line))
            .collect();
        assert_eq!(found, [(1, "One", 3), (2, "Two", 5)]);
        assert_eq!(headings("= Top\n== Sub", true).len(), 2);
        assert_eq!(front_matter_line_count(text), 3);
        assert_eq!(front_matter_line_count("no front matter"), 0);
    }
}
