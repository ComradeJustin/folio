//! Links between notes, as wiki links and Markdown links. A wiki link such as
//! `[[Name]]`, `[[Name|label]]` or `[[folder/Name#Heading]]` names a note
//! anywhere in the vault. A Markdown link such as `[label](../folder/name.md)`
//! is a path relative to its note. Links are stored as written and resolved
//! against the current notes, and [`edits_for_move`] rewrites links that a move
//! breaks.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{DocId, NOTE_EXTENSIONS, NotePath};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkKind {
    /// `[[Name]]`: a note name, resolved across the whole vault.
    Wiki,
    /// `[label](path)`: a path relative to the note that contains the link.
    Path,
}

/// A link as written in a line of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    /// The note name or path, without any `|label`, `#heading` or title.
    pub target: String,
    /// Heading in the target note, if the link names one.
    pub heading: Option<String>,
    /// Position of the whole link in its line, as a half-open character range.
    pub start: usize,
    pub end: usize,
}

/// A note that links to another note, with the place of the link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backlink {
    pub doc: DocId,
    pub path: NotePath,
    /// Line of the link in the note that contains it, zero-based.
    pub line: usize,
    /// Text of that line, trimmed.
    pub context: String,
}

/// Returns true if the line opens or closes a fenced code block.
pub fn is_fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

/// Returns each link in a note with its line, zero-based. The search skips
/// fenced code blocks and inline code.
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

/// Returns the links in one line of text.
pub fn links_in_line(line: &str) -> Vec<Link> {
    let chars: Vec<char> = line.chars().collect();
    let text = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let find = |from: usize, wanted: char| (from..chars.len()).find(|&i| chars[i] == wanted);

    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            // Links in inline code do not count: skip to the closing backtick.
            '`' => i = find(i + 1, '`').map_or(chars.len(), |close| close + 1),
            '[' if chars.get(i + 1) == Some(&'[') => {
                let close = (i + 2..chars.len().saturating_sub(1))
                    .find(|&j| chars[j] == ']' && chars[j + 1] == ']');
                match close {
                    Some(close) => {
                        let inner = text(i + 2, close);
                        if !inner.contains('[')
                            && let Some((target, heading)) = wiki_target(&inner)
                        {
                            out.push(Link {
                                kind: LinkKind::Wiki,
                                target,
                                heading,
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
                        if let Some((target, heading)) = path_target(&text(close + 2, end)) {
                            out.push(Link {
                                kind: LinkKind::Path,
                                target,
                                heading,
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

/// Returns the non-note files that a note names, as written in the note.
/// Sources are the targets of Markdown links and images, and quoted names such
/// as `image("chart.png")`.
pub fn files_in_text(text: &str) -> Vec<String> {
    let mut out: Vec<String> = links_in_text(text)
        .into_iter()
        .filter(|(_, link)| link.kind == LinkKind::Path && names_a_file(&link.target))
        .map(|(_, link)| link.target)
        .collect();
    for line in text.lines() {
        let mut rest = line;
        while let Some(open) = rest.find('"') {
            let Some(length) = rest[open + 1..].find('"') else {
                break;
            };
            let quoted = &rest[open + 1..open + 1 + length];
            if names_a_file(quoted) {
                out.push(quoted.to_owned());
            }
            rest = &rest[open + length + 2..];
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Returns true if `written` has a non-note file extension and is not an
/// address.
fn names_a_file(written: &str) -> bool {
    let name = written.rsplit(['/', '\\']).next().unwrap_or("");
    let ends_as_one = name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && (1..=10).contains(&extension.len())
            && extension.chars().all(|c| c.is_ascii_alphanumeric())
    });
    ends_as_one
        && written.len() <= 260
        && strip_note_extension(written).len() == written.len()
        && !has_scheme(written)
        && !written.starts_with(['#', '@'])
        && !written.contains(['<', '>', '|', '*', '?', '"', '\n', '\t'])
}

/// Returns the vault path that `written` names, relative to the note `from`, or
/// to the root after an initial `/`. Returns `None` for a path outside the
/// vault.
pub fn file_path(from: &NotePath, written: &str) -> Option<String> {
    let written = written.replace('\\', "/");
    match written.strip_prefix('/') {
        Some(from_root) => join("", from_root),
        None => join(from.parent(), &written),
    }
}

/// Returns the link at a character position in a line, if any.
pub fn link_at(line: &str, column: usize) -> Option<Link> {
    links_in_line(line)
        .into_iter()
        .find(|link| (link.start..link.end).contains(&column))
}

/// Returns the trimmed text after a `#`, the heading of a link, if it is not
/// empty.
fn heading_of(named: Option<&str>) -> Option<String> {
    let heading = named?.trim();
    (!heading.is_empty()).then(|| heading.to_owned())
}

fn wiki_target(inner: &str) -> Option<(String, Option<String>)> {
    let mut parts = inner.split('|').next()?.splitn(2, '#');
    let target = parts.next()?.trim();
    (!target.is_empty()).then(|| (target.to_owned(), heading_of(parts.next())))
}

fn path_target(destination: &str) -> Option<(String, Option<String>)> {
    let destination = destination.trim();
    let destination = match destination.strip_prefix('<') {
        Some(rest) => rest.split('>').next()?,
        // A title can follow the path, as in `(note.md "Title")`.
        None => destination.split_whitespace().next()?,
    };
    if destination.starts_with('#') || destination.starts_with("//") || has_scheme(destination) {
        return None;
    }
    let path = destination.split(['#', '?']).next()?;
    let heading = destination
        .split_once('#')
        .map(|(_, heading)| percent_decode(heading));
    let decoded = percent_decode(path);
    (!decoded.is_empty()).then(|| (decoded, heading_of(heading.as_deref())))
}

/// Returns true if the destination starts with a URL scheme such as `https:` or
/// `mailto:`.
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

/// Joins a `/`-separated relative path to a directory and resolves `.` and
/// `..`. Returns `None` if the path leaves the vault.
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

/// Returns the relative path from `directory` to `path`, both relative to the
/// vault root.
fn relative(directory: &str, path: &str) -> String {
    let from: Vec<&str> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let to: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    // The shared part excludes the file name of `path`.
    let shared = shared.min(to.len().saturating_sub(1));
    let mut parts = vec![".."; from.len() - shared];
    parts.extend(&to[shared..]);
    parts.join("/")
}

/// Returns the text edits that keep the links of a note on their targets after
/// vault paths move. Each edit is a character range and its replacement, last
/// in the text first, so edits apply in order.
pub fn edits_for_move(
    text: &str,
    here: (&NotePath, &NotePath),
    moved: &dyn Fn(&str) -> Option<String>,
    before: &Resolver,
    after: &Resolver,
) -> Vec<(usize, usize, String)> {
    let mut edits = Vec::new();
    let mut in_fence = false;
    let mut offset = 0;
    for raw in text.split('\n') {
        let line_start = offset;
        offset += raw.chars().count() + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if is_fence(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        for link in links_in_line(line) {
            let target = target_after_move(link.kind, &link.target, here, moved, before, after);
            let Some(target) = target else {
                continue;
            };
            let written: String = chars[link.start..link.end].iter().collect();
            if let Some(rewritten) = with_target(&written, link.kind, &target) {
                edits.push((line_start + link.start, line_start + link.end, rewritten));
            }
        }
    }
    edits.reverse();
    edits
}

/// Returns true if a link needs a rewrite to keep its target after the move.
pub(crate) fn link_changes(
    kind: LinkKind,
    target: &str,
    here: (&NotePath, &NotePath),
    moved: &dyn Fn(&str) -> Option<String>,
    before: &Resolver,
    after: &Resolver,
) -> bool {
    target_after_move(kind, target, here, moved, before, after).is_some()
}

/// Returns the link target that keeps the original destination, or `None` if
/// the current target still leads there.
fn target_after_move(
    kind: LinkKind,
    target: &str,
    here: (&NotePath, &NotePath),
    moved: &dyn Fn(&str) -> Option<String>,
    before: &Resolver,
    after: &Resolver,
) -> Option<String> {
    let rooted = target.starts_with('/');
    match before.resolve(kind, target, here.0) {
        Some(found) => {
            let gone = moved(found.as_str()).and_then(|path| NotePath::parse(&path).ok());
            let now = gone.as_ref().unwrap_or(found);
            if after.resolve(kind, target, here.1) == Some(now) {
                return None;
            }
            Some(match kind {
                LinkKind::Path if rooted => format!("/{now}"),
                LinkKind::Path => relative(here.1.parent(), now.as_str()),
                LinkKind::Wiki => {
                    // The new link keeps the old form: the extension or none,
                    // and a bare name if it still resolves.
                    let extension = strip_note_extension(target).len() != target.len();
                    let (name, full) = match extension {
                        true => (now.file_name(), now.as_str()),
                        false => (now.stem(), strip_note_extension(now.as_str())),
                    };
                    let by_name = !target.contains('/')
                        && after.resolve(LinkKind::Wiki, name, here.1) == Some(now);
                    let chosen = if by_name { name } else { full };
                    chosen.to_owned()
                }
            })
        }
        // No note matches: the target is an image or another file, relative to
        // the note.
        None => {
            if kind != LinkKind::Path || rooted {
                return None;
            }
            let file = join(here.0.parent(), target)?;
            let now = moved(&file).unwrap_or(file);
            // The link stays as written if it still leads to the file.
            if join(here.1.parent(), target).as_deref() == Some(now.as_str()) {
                return None;
            }
            Some(relative(here.1.parent(), &now))
        }
    }
}

/// Returns the written link with `target` in place of its target. The label,
/// heading and title stay.
fn with_target(written: &str, kind: LinkKind, target: &str) -> Option<String> {
    match kind {
        LinkKind::Wiki => {
            let inner = written.strip_prefix("[[")?.strip_suffix("]]")?;
            let rest = inner.find(['|', '#']).map_or("", |at| &inner[at..]);
            Some(format!("[[{target}{rest}]]"))
        }
        LinkKind::Path => {
            let (label, destination) = written.split_at(written.find("](")? + 2);
            let destination = destination.strip_suffix(')')?;
            let rest = destination.trim_start();
            let space = &destination[..destination.len() - rest.len()];
            // The path is in angle brackets or ends at the first space, and a
            // title can follow it.
            let (token, after, bracketed) = match rest.strip_prefix('<') {
                Some(inside) => {
                    let close = inside.find('>')?;
                    (&inside[..close], &inside[close + 1..], true)
                }
                None => {
                    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    (&rest[..end], &rest[end..], false)
                }
            };
            let suffix = token.find(['#', '?']).map_or("", |at| &token[at..]);
            let path = match bracketed {
                true => format!("<{target}{suffix}>"),
                false => format!("{}{suffix}", target.replace(' ', "%20")),
            };
            Some(format!("{label}{space}{path}{after})"))
        }
    }
}

/// Returns the path where an unresolved link creates its note, relative to
/// `from` unless the target starts at the vault root.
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

/// Link resolver for a fixed set of notes.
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

    /// Returns the note that a link in `from` points to, with a
    /// case-insensitive match of names and paths.
    pub fn resolve(&self, kind: LinkKind, target: &str, from: &NotePath) -> Option<&'a NotePath> {
        match (kind, target.strip_prefix('/')) {
            (LinkKind::Path, Some(from_root)) => self.by_full_path(&join("", from_root)?),
            (LinkKind::Path, None) => self.by_full_path(&join(from.parent(), target)?),
            (LinkKind::Wiki, _) if target.contains('/') => self.by_full_path(&join("", target)?),
            (LinkKind::Wiki, _) => {
                let name = strip_note_extension(target).to_lowercase();
                let candidates = self.by_name.get(&name)?;
                // Several notes can share a name: prefer one beside the source
                // note, else the one nearest the vault root.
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
            // A path without an extension also matches a note.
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

        assert_eq!(
            resolve(LinkKind::Wiki, "INDEX", "work/Plan.md"),
            Some("index.md")
        );
        assert_eq!(
            resolve(LinkKind::Wiki, "index.md", "work/Plan.md"),
            Some("index.md")
        );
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

    #[test]
    fn a_link_can_name_a_heading() {
        let found =
            links_in_line("[[Plan#Next steps|soon]] and [x](a/b.md#Part%20two) and [[Plan]]");
        let headings: Vec<Option<&str>> = found.iter().map(|l| l.heading.as_deref()).collect();
        assert_eq!(headings, [Some("Next steps"), Some("Part two"), None]);
        assert_eq!(found[0].target, "Plan");
        assert_eq!(found[1].target, "a/b.md");
    }

    fn after_move(text: &str, here: &str, from: &str, to: &str, notes: &[&str]) -> String {
        let moved = |path: &str| (path == from).then(|| to.to_owned());
        let now =
            |path: &NotePath| moved(path.as_str()).map_or_else(|| path.clone(), |to| note(&to));
        let were: Vec<NotePath> = notes.iter().map(|path| note(path)).collect();
        let are: Vec<NotePath> = were.iter().map(now).collect();
        let was_here = note(here);
        let is_here = now(&was_here);
        let edits = edits_for_move(
            text,
            (&was_here, &is_here),
            &moved,
            &Resolver::new(&were),
            &Resolver::new(&are),
        );
        let mut chars: Vec<char> = text.chars().collect();
        for (start, end, with) in edits {
            chars.splice(start..end, with.chars());
        }
        chars.into_iter().collect()
    }

    #[test]
    fn links_to_a_note_that_moves_are_written_again() {
        let notes = ["index.md", "work/Plan.md", "work/Ideas.md", "home/Plan.md"];
        let text = "See [[Ideas]], [[Ideas|some]], [[ideas#Later]] and [them](work/Ideas.md \"t\").\n\
                    ```\n[[Ideas]] in code is left\n```\r\nAnd [[Plan]] is another note.\n";
        assert_eq!(
            after_move(
                text,
                "index.md",
                "work/Ideas.md",
                "work/Thoughts.md",
                &notes
            ),
            "See [[Thoughts]], [[Thoughts|some]], [[Thoughts#Later]] and [them](work/Thoughts.md \"t\").\n\
             ```\n[[Ideas]] in code is left\n```\r\nAnd [[Plan]] is another note.\n"
        );
        let text = "[[Ideas]] and [it](work/Ideas.md#Later) and [[work/Ideas]]";
        assert_eq!(
            after_move(
                text,
                "index.md",
                "work/Ideas.md",
                "archive/2026/Ideas.md",
                &notes
            ),
            "[[Ideas]] and [it](archive/2026/Ideas.md#Later) and [[archive/2026/Ideas]]"
        );
        let two = ["home/Plan.md", "work/Ideas.md"];
        assert_eq!(
            after_move(
                "[[Ideas]]",
                "home/Plan.md",
                "work/Ideas.md",
                "work/Plan.md",
                &two
            ),
            "[[work/Plan]]"
        );
        let others = "[[Nothing]] [web](https://example.com/Ideas.md)";
        assert_eq!(
            after_move(others, "index.md", "work/Ideas.md", "x.md", &notes),
            others
        );
    }

    #[test]
    fn a_note_that_moves_keeps_its_own_links_leading_where_they_did() {
        let notes = ["index.md", "work/Plan.md", "work/Ideas.md"];
        let text = "[ideas](Ideas.md), [[Ideas]], ![chart](pics/chart.png), ![logo](<../my assets/logo.png>),\n\
                    [top](/index.md), [site](https://example.com) and [gone](missing/file.pdf)\n";
        assert_eq!(
            after_move(
                text,
                "work/Plan.md",
                "work/Plan.md",
                "archive/old/Plan.md",
                &notes
            ),
            "[ideas](../../work/Ideas.md), [[Ideas]], ![chart](../../work/pics/chart.png), ![logo](<../../my assets/logo.png>),\n\
             [top](/index.md), [site](https://example.com) and [gone](../../work/missing/file.pdf)\n"
        );
        assert_eq!(
            after_move(
                text,
                "work/Plan.md",
                "work/Plan.md",
                "work/The plan.md",
                &notes
            ),
            text
        );
        assert_eq!(
            after_move(
                "[p](work/Plan.md)",
                "index.md",
                "work/Plan.md",
                "work/The plan.md",
                &notes
            ),
            "[p](work/The%20plan.md)"
        );
    }
}
