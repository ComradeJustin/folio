//! Searching the text of every note.
//!
//! This reads the note files themselves, which is one of the things that
//! keeping notes as plain files buys: no index to build or keep in step. It
//! needs nothing from the vault but the list of notes, so it can run on any
//! thread while the vault carries on.

use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::{DocId, NoteInfo, NotePath};

/// One line of one note that matches a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub doc: DocId,
    pub path: NotePath,
    /// Zero-based line.
    pub line: usize,
    /// Zero-based character column of the match in that line.
    pub column: usize,
    /// The matching line, trimmed, or the part of it around the match.
    pub context: String,
}

/// Longest context returned for a hit, in characters.
const CONTEXT_CHARS: usize = 160;

/// Find `query` as literal text in the given notes, at most one hit per line
/// and `limit` hits in all. Letter case is ignored unless the query contains
/// an uppercase letter.
pub fn search_files(root: &Path, notes: &[NoteInfo], query: &str, limit: usize) -> Vec<SearchHit> {
    let query = query.trim();
    let mut hits = Vec::new();
    if query.is_empty() {
        return hits;
    }
    let exact = query.chars().any(char::is_uppercase);
    let needle = if exact {
        query.to_owned()
    } else {
        query.to_lowercase()
    };

    for note in notes {
        let Ok(text) = fs::read_to_string(note.path.to_fs(root)) else {
            continue;
        };
        for (number, line) in text.lines().enumerate() {
            let found = if exact {
                line.find(&needle).map(|byte| line[..byte].chars().count())
            } else {
                let lowered = line.to_lowercase();
                lowered
                    .find(&needle)
                    .map(|byte| lowered[..byte].chars().count())
            };
            if let Some(column) = found {
                hits.push(SearchHit {
                    doc: note.id,
                    path: note.path.clone(),
                    line: number,
                    column,
                    context: context(line, column),
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
    }
    hits
}

/// The line, or for a long line a window of it that includes the match.
fn context(line: &str, column: usize) -> String {
    let trimmed = line.trim();
    let total = trimmed.chars().count();
    if total <= CONTEXT_CHARS {
        return trimmed.to_owned();
    }
    let indent = line.chars().count() - line.trim_start().chars().count();
    let start = column
        .saturating_sub(indent)
        .saturating_sub(40)
        .min(total - CONTEXT_CHARS);
    let window: String = trimmed.chars().skip(start).take(CONTEXT_CHARS).collect();
    match (start > 0, start + CONTEXT_CHARS < total) {
        (true, true) => format!("…{window}…"),
        (true, false) => format!("…{window}"),
        (false, true) => format!("{window}…"),
        (false, false) => window,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_around_the_match() {
        assert_eq!(context("  short line  ", 4), "short line");

        let long = format!("{}NEEDLE{}", "a".repeat(300), "b".repeat(300));
        let cut = context(&long, 300);
        assert!(cut.contains("NEEDLE"));
        assert!(cut.starts_with('…') && cut.ends_with('…'));
        assert_eq!(cut.chars().count(), CONTEXT_CHARS + 2);

        let at_start = context(&long, 0);
        assert!(at_start.starts_with('a') && at_start.ends_with('…'));
    }
}
