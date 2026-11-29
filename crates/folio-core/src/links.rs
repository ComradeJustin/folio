//! Links between notes.
//!
//! Two forms are recognised:
//!
//! - wiki links, `[[Name]]`, `[[Name|label]]`, `[[folder/Name#Heading]]`,
//!   which name a note and are found wherever it lives in the vault;
//! - Markdown links, `[label](../folder/name.md)`, which are paths relative to
//!   the note that contains them.
//!
//! Links are stored as written and resolved when asked, against the notes that
//! exist at that moment. Renaming or moving a note therefore never leaves a
//! stale entry behind: a link either finds its note or it does not.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{DocId, NOTE_EXTENSIONS, NotePath};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkKind {
    /// `[[Name]]`: a note's name, looked up across the vault.
    Wiki,
    /// `[label](path)`: a path relative to the linking note.
    Path,
}

/// A link as written in a line of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    /// The note name or path, without any `|label`, `#heading` or title.
    pub target: String,
    /// Where the whole link sits in its line, as a half-open range of
    /// characters.
    pub start: usize,
    pub end: usize,
}

/// A note that links to another, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backlink {
    pub doc: DocId,
    pub path: NotePath,
    /// Zero-based line of the link in the linking note.
    pub line: usize,
    /// That line's text, trimmed.
    pub context: String,
}

/// True for a line that opens or closes a fenced code block.
pub fn is_fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

/// Every link in a note, with the zero-based line it is on. Text inside
/// fenced code blocks and inline code is not searched.
pub fn links_in_text(text: &str) -> Vec<(usize, Link)> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for (number, line) in text.lines().enumerate() {
        if is_fence(line) {
            in_fence = !in_fence;
        } else if !in_fence {
            out.extend(links_in_line(line).into_iter().map(|link| (number, link)));
        }
    }
    out
}

/// The links in one line of text.
pub fn links_in_line(line: &str) -> Vec<Link> {
    let chars: Vec<char> = line.chars().collect();
    let text = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let find = |from: usize, wanted: char| (from..chars.len()).find(|&i| chars[i] == wanted);

    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            // Inline code: skip to the closing backtick.
            '`' => i = find(i + 1, '`').map_or(chars.len(), |close| close + 1),
            '[' if chars.get(i + 1) == Some(&'[') => {
                let close = (i + 2..chars.len().saturating_sub(1))
                    .find(|&j| chars[j] == ']' && chars[j + 1] == ']');
                match close {
                    Some(close) => {
                        let inner = text(i + 2, close);
                        if !inner.contains('[')
                            && let Some(target) = wiki_target(&inner)
                        {
                            out.push(Link {
                                kind: LinkKind::Wiki,
                                target,
                                start: i,
                                end: close + 2,
                            });
                        }
                        i = close + 2;
                    }
                    None => i += 2,
                }
            }
            '[' => {
                let end = find(i + 1, ']')
                    .filter(|&close| chars.get(close + 1) == Some(&'('))
                    .and_then(|close| find(close + 2, ')').map(|end| (close, end)));
                match end {
                    Some((close, end)) => {
                        if let Some(target) = path_target(&text(close + 2, end)) {
                            out.push(Link {
                                kind: LinkKind::Path,
                                target,
                                start: i,
                                end: end + 1,
                            });
                        }
                        i = end + 1;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// The link under a character position in a line, if any.
pub fn link_at(line: &str, column: usize) -> Option<Link> {
    links_in_line(line)
        .into_iter()
        .find(|link| (link.start..link.end).contains(&column))
}

fn wiki_target(inner: &str) -> Option<String> {
    let target = inner.split('|').next()?.split('#').next()?.trim();
    (!target.is_empty()).then(|| target.to_owned())
}

fn path_target(destination: &str) -> Option<String> {
    let destination = destination.trim();
    let destination = match destination.strip_prefix('<') {
        Some(rest) => rest.split('>').next()?,
        // A title may follow the path: `(note.md "Title")`.
        None => destination.split_whitespace().next()?,
    };
    if destination.starts_with('#') || destination.starts_with("//") || has_scheme(destination) {
        return None;
    }
    let path = destination.split(['#', '?']).next()?;
    let decoded = percent_decode(path);
    (!decoded.is_empty()).then_some(decoded)
}

/// `https:`, `mailto:` and the like: not a note.
fn has_scheme(destination: &str) -> bool {
    let Some((scheme, _)) = destination.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_note_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if NOTE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext)) =>
        {
            stem
        }
        _ => name,
    }
}

/// Join a `/`-separated relative path onto a directory, resolving `.` and
/// `..`. `None` if it would climb out of the vault.
fn join(directory: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Where a link points if no note exists for it yet, so that following it
/// can create one: next to the linking note for a bare name, or at the path
/// it spells out.
pub fn default_path(kind: LinkKind, target: &str, from: &NotePath) -> Option<NotePath> {
    let path = match (kind, target.strip_prefix('/')) {
        (LinkKind::Path, Some(from_root)) => join("", from_root),
        (LinkKind::Wiki, _) if target.contains('/') => join("", target),
        _ => join(from.parent(), target),
    }?;
    let named = if strip_note_extension(&path).len() == path.len() {
        format!("{path}.md")
    } else {
        path
    };
    NotePath::parse(&named).ok()
}

/// Looks links up against a fixed set of notes.
pub struct Resolver<'a> {
    notes: &'a [NotePath],
    by_path: HashMap<String, usize>,
    by_name: HashMap<String, Vec<usize>>,
}

impl<'a> Resolver<'a> {
    pub fn new(notes: &'a [NotePath]) -> Self {
        let mut by_path = HashMap::new();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, note) in notes.iter().enumerate() {
            by_path.insert(note.as_str().to_lowercase(), index);
            by_name
                .entry(note.stem().to_lowercase())
                .or_default()
                .push(index);
        }
        Resolver {
            notes,
            by_path,
            by_name,
        }
    }

    /// The note a link written in `from` points at. Names and paths match
    /// without regard to case.
    pub fn resolve(&self, kind: LinkKind, target: &str, from: &NotePath) -> Option<&'a NotePath> {
        match (kind, target.strip_prefix('/')) {
            (LinkKind::Path, Some(from_root)) => self.by_full_path(&join("", from_root)?),
            (LinkKind::Path, None) => self.by_full_path(&join(from.parent(), target)?),
            (LinkKind::Wiki, _) if target.contains('/') => self.by_full_path(&join("", target)?),
            (LinkKind::Wiki, _) => {
                let name = strip_note_extension(target).to_lowercase();
                let candidates = self.by_name.get(&name)?;
                // Several notes may share a name: prefer one beside the
                // linking note, then the one nearest the vault root.
                candidates
                    .iter()
                    .map(|&index| &self.notes[index])
                    .min_by_key(|note| {
                        (
                            note.parent() != from.parent(),
                            note.as_str().matches('/').count(),
                            note.as_str(),
                        )
                    })
            }
        }
    }

    fn by_full_path(&self, path: &str) -> Option<&'a NotePath> {
        let path = path.to_lowercase();
        let index = self.by_path.get(&path).copied().or_else(|| {
            // The extension may be left off.
            NOTE_EXTENSIONS
                .iter()
                .find_map(|ext| self.by_path.get(&format!("{path}.{ext}")).copied())
        })?;
        Some(&self.notes[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(line: &str) -> Vec<(LinkKind, String)> {
        links_in_line(line)
            .into_iter()
            .map(|link| (link.kind, link.target))
            .collect()
    }

    fn wiki(name: &str) -> (LinkKind, String) {
        (LinkKind::Wiki, name.to_owned())
    }

    fn path(name: &str) -> (LinkKind, String) {
        (LinkKind::Path, name.to_owned())
    }

    fn note(path: &str) -> NotePath {
        NotePath::parse(path).unwrap()
    }

    #[test]
    fn finds_both_kinds_of_link() {
        assert_eq!(
            targets("see [[Alpha]] and [[beta/Gamma|the label]]"),
            [wiki("Alpha"), wiki("beta/Gamma")]
        );
        assert_eq!(
            targets("[[Note#Heading]] [[ spaced ]]"),
            [wiki("Note"), wiki("spaced")]
        );
        assert_eq!(
            targets("[a](one.md) [b](../two.md \"Title\") [c](<has space.md>)"),
            [path("one.md"), path("../two.md"), path("has space.md")]
        );
        assert_eq!(targets("[d](My%20Note.md#part)"), [path("My Note.md")]);
    }

    #[test]
    fn ignores_what_is_not_a_note_link() {
        assert_eq!(
            targets("[site](https://example.com) [mail](mailto:a@b.c) [top](#heading)"),
            []
        );
        assert_eq!(
            targets("code `[[Not]]` and \\[[escaped]] and [[]] and [[#only-heading]]"),
            []
        );
        assert_eq!(targets("unclosed [[link and [text](path"), []);
        assert_eq!(targets("a checkbox - [ ] and an index a[0]"), []);
    }

    #[test]
    fn reports_where_links_are() {
        let links = links_in_line("é [[A]] [b](c.md)");
        assert_eq!((links[0].start, links[0].end), (2, 7));
        assert_eq!((links[1].start, links[1].end), (8, 17));
        assert_eq!(
            link_at("é [[A]] x", 2).map(|l| l.target),
            Some("A".to_owned())
        );
        assert_eq!(
            link_at("é [[A]] x", 6).map(|l| l.target),
            Some("A".to_owned())
        );
        assert_eq!(link_at("é [[A]] x", 7), None);
    }

    #[test]
    fn code_blocks_are_skipped() {
        let text = "[[One]]\n```\n[[InCode]]\n```\n  [[Two]]";
        let found: Vec<_> = links_in_text(text)
            .into_iter()
            .map(|(line, link)| (line, link.target))
            .collect();
        assert_eq!(found, [(0, "One".to_owned()), (4, "Two".to_owned())]);
    }

    #[test]
    fn resolves_names_and_paths() {
        let notes = [
            note("index.md"),
            note("work/Plan.md"),
            note("work/notes/plan.md"),
            note("home/plan.typ"),
            note("a b.md"),
        ];
        let resolver = Resolver::new(&notes);
        let resolve = |kind, target: &str, from: &str| {
            resolver
                .resolve(kind, target, &note(from))
                .map(NotePath::as_str)
        };

        // A bare name is found anywhere, whatever its case or extension.
        assert_eq!(
            resolve(LinkKind::Wiki, "INDEX", "work/Plan.md"),
            Some("index.md")
        );
        assert_eq!(
            resolve(LinkKind::Wiki, "index.md", "work/Plan.md"),
            Some("index.md")
        );
        // A shared name goes to the note beside the linking one, else the
        // one nearest the root.
        assert_eq!(
            resolve(LinkKind::Wiki, "plan", "home/x.md"),
            Some("home/plan.typ")
        );
        assert_eq!(
            resolve(LinkKind::Wiki, "plan", "index.md"),
            Some("home/plan.typ")
        );
        assert_eq!(
            resolve(LinkKind::Wiki, "plan", "work/notes/x.md"),
            Some("work/notes/plan.md")
        );
        assert_eq!(
            resolve(LinkKind::Wiki, "work/plan", "index.md"),
            Some("work/Plan.md")
        );
        assert_eq!(resolve(LinkKind::Wiki, "missing", "index.md"), None);

        // A Markdown path is relative to the linking note.
        assert_eq!(
            resolve(LinkKind::Path, "notes/plan.md", "work/Plan.md"),
            Some("work/notes/plan.md")
        );
        assert_eq!(
            resolve(LinkKind::Path, "../index", "work/Plan.md"),
            Some("index.md")
        );
        assert_eq!(
            resolve(LinkKind::Path, "/a b.md", "work/notes/plan.md"),
            Some("a b.md")
        );
        assert_eq!(
            resolve(LinkKind::Path, "../../../escape.md", "work/Plan.md"),
            None
        );
        assert_eq!(resolve(LinkKind::Path, "plan.md", "index.md"), None);
    }

    #[test]
    fn new_notes_go_beside_the_linking_note() {
        let from = note("work/Plan.md");
        let made = |kind, target: &str| default_path(kind, target, &from).map(|p| p.to_string());
        assert_eq!(
            made(LinkKind::Wiki, "Ideas"),
            Some("work/Ideas.md".to_owned())
        );
        assert_eq!(
            made(LinkKind::Wiki, "archive/Old"),
            Some("archive/Old.md".to_owned())
        );
        assert_eq!(
            made(LinkKind::Path, "../draft.typ"),
            Some("draft.typ".to_owned())
        );
        assert_eq!(made(LinkKind::Path, "../../out.md"), None);
        assert_eq!(made(LinkKind::Wiki, ".hidden"), None);
    }
}
