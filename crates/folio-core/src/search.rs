//! Text search across all notes. The search reads the note files directly, so
//! no index needs updates. It needs only the note list from the vault and runs
//! on any thread. The main type is [`SearchHit`].

use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::{DocId, NoteInfo, NotePath};

/// One line of one note that matches a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub doc: DocId,
    pub path: NotePath,
    /// Line of the match, zero-based.
    pub line: usize,
    /// Character column of the match in that line, zero-based.
    pub column: usize,
    /// Text of the line with the match, trimmed, or the part of it around the
    /// match.
    pub context: String,
}

/// Maximum length of the context of a hit, in characters.
const CONTEXT_CHARS: usize = 160;

/// Finds `query` as literal text in `notes`, with at most one hit per line and
/// `limit` hits in total. The search ignores letter case unless `query`
/// contains an uppercase letter.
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

/// Returns the trimmed line, or for a long line a part of it that contains the
/// match.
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
