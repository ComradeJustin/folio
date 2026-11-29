use std::{
    fmt,
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// File extensions that are treated as notes.
pub const NOTE_EXTENSIONS: &[&str] = &["md", "markdown", "typ"];

/// A note's location inside a vault: relative, `/`-separated, never hidden,
/// always with a note extension. The same string on every platform.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NotePath(String);

impl NotePath {
    /// Parse a user-supplied path. Accepts `\` as a separator on Windows.
    pub fn parse(input: &str) -> Result<Self> {
        let normalized = if cfg!(windows) {
            input.replace('\\', "/")
        } else {
            input.to_owned()
        };
        let trimmed = normalized.strip_prefix("./").unwrap_or(&normalized);
        validate(trimmed).map_err(|reason| Error::InvalidPath {
            path: input.to_owned(),
            reason,
        })?;
        Ok(NotePath(trimmed.to_owned()))
    }

    /// The note path for a file on disk, or `None` if the file is outside the
    /// vault, hidden, or not a note.
    pub fn from_fs(root: &Path, file: &Path) -> Option<Self> {
        let rel = relative_slash_path(root, file)?;
        validate(&rel).ok()?;
        Some(NotePath(rel))
    }

    pub fn to_fs(&self, root: &Path) -> PathBuf {
        let mut out = root.to_path_buf();
        out.extend(self.0.split('/'));
        out
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The directory part, without a trailing `/`; empty for a note at the
    /// vault root.
    pub fn parent(&self) -> &str {
        self.0
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory)
    }

    /// The file name, extension included.
    pub fn file_name(&self) -> &str {
        self.0.rsplit_once('/').map_or(&self.0, |(_, name)| name)
    }

    /// The file name without its extension: the note's name.
    pub fn stem(&self) -> &str {
        let name = self.file_name();
        name.rsplit_once('.').map_or(name, |(stem, _)| stem)
    }

    /// True if this path is `prefix` itself or lies below it. An empty prefix
    /// means the vault root and matches everything.
    pub fn is_at_or_under(&self, prefix: &str) -> bool {
        prefix.is_empty()
            || self.0 == prefix
            || (self.0.starts_with(prefix) && self.0.as_bytes().get(prefix.len()) == Some(&b'/'))
    }
}

impl fmt::Display for NotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for NotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NotePath({})", self.0)
    }
}

/// Hidden entries (`.git`, `.folio`, `.obsidian`, ...) are never notes and are
/// never descended into.
pub(crate) fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// `file` relative to `root` with `/` separators. `Some("")` for the root
/// itself. `None` if it is outside the root, not UTF-8, or passes through a
/// hidden entry.
pub(crate) fn relative_slash_path(root: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(root).ok()?;
    let mut out = String::new();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if is_hidden(part) {
            return None;
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(part);
    }
    Some(out)
}

fn validate(path: &str) -> std::result::Result<(), &'static str> {
    if path.is_empty() {
        return Err("empty");
    }
    if path.starts_with('/') || path.contains('\0') {
        return Err("must be relative to the vault root");
    }
    if cfg!(windows) && path.contains(':') {
        return Err("must be relative to the vault root");
    }
    for part in path.split('/') {
        match part {
            "" => return Err("contains an empty component"),
            "." | ".." => return Err("must not contain . or .. components"),
            p if is_hidden(p) => return Err("hidden files and directories are not notes"),
            _ => {}
        }
    }
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext);
    match ext {
        Some(ext)
            if NOTE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ext)) =>
        {
            Ok(())
        }
        _ => Err("not a note file (expected .md, .markdown or .typ)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_and_normalizes() {
        assert_eq!(NotePath::parse("a/b.md").unwrap().as_str(), "a/b.md");
        assert_eq!(NotePath::parse("./a.typ").unwrap().as_str(), "a.typ");
        assert_eq!(NotePath::parse("A.MD").unwrap().as_str(), "A.MD");
    }

    #[test]
    fn rejects_escapes_hidden_and_non_notes() {
        for bad in [
            "",
            "/abs.md",
            "../up.md",
            "a/../b.md",
            ".folio/x.md",
            "a/.hidden.md",
            "a.txt",
            "noext",
            "a//b.md",
        ] {
            assert!(NotePath::parse(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn splits_into_directory_and_name() {
        let nested = NotePath::parse("work/2026/plan.v2.md").unwrap();
        assert_eq!(
            (nested.parent(), nested.file_name(), nested.stem()),
            ("work/2026", "plan.v2.md", "plan.v2")
        );
        let top = NotePath::parse("inbox.md").unwrap();
        assert_eq!(
            (top.parent(), top.file_name(), top.stem()),
            ("", "inbox.md", "inbox")
        );
    }

    #[test]
    fn prefix_matching_respects_component_boundaries() {
        let p = NotePath::parse("work/log.md").unwrap();
        assert!(p.is_at_or_under(""));
        assert!(p.is_at_or_under("work"));
        assert!(p.is_at_or_under("work/log.md"));
        assert!(!p.is_at_or_under("wor"));
        assert!(!p.is_at_or_under("work/log"));
    }
}
