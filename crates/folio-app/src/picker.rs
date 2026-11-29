//! The picker: type a few characters, choose from what matches.
//!
//! One mechanism serves notes, search results, backlinks and commands. Notes,
//! backlinks and commands are filtered here with a fuzzy match; search results
//! come from the daemon as the query changes.

use crate::commands::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Notes,
    Search,
    Backlinks,
    Commands,
}

/// What choosing an item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Open a note, optionally at a zero-based line and column.
    Open {
        path: String,
        at: Option<(usize, usize)>,
    },
    Create {
        path: String,
    },
    Run(Command),
}

#[derive(Debug, Clone)]
pub struct Item {
    pub label: String,
    /// Secondary text: a line of context, or a key hint.
    pub detail: String,
    /// Characters of `label` that matched the query, for emphasis.
    pub matched: Vec<usize>,
    pub(crate) action: Action,
}

impl Item {
    pub(crate) fn new(label: impl Into<String>, detail: impl Into<String>, action: Action) -> Self {
        Item {
            label: label.into(),
            detail: detail.into(),
            matched: Vec::new(),
            action,
        }
    }
}

pub struct Picker {
    pub kind: PickerKind,
    pub query: String,
    /// What is listed now, best match first.
    pub items: Vec<Item>,
    pub selected: usize,
    /// True while a search is on its way.
    pub loading: bool,
    /// Everything that could be listed, before filtering.
    source: Vec<Item>,
    /// Identifies the latest search, so that a slower, older one is ignored.
    pub(crate) generation: u64,
}

impl Picker {
    pub(crate) fn new(kind: PickerKind, source: Vec<Item>) -> Self {
        let mut picker = Picker {
            kind,
            query: String::new(),
            items: Vec::new(),
            selected: 0,
            loading: false,
            source,
            generation: 0,
        };
        picker.refilter();
        picker
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            PickerKind::Notes => "Notes",
            PickerKind::Search => "Search in notes",
            PickerKind::Backlinks => "Links to this note",
            PickerKind::Commands => "Commands",
        }
    }

    /// What to show when there is nothing to list.
    pub fn empty_text(&self) -> &'static str {
        match (self.kind, self.loading, self.query.trim().chars().count()) {
            (PickerKind::Search, true, _) => "Searching...",
            (PickerKind::Search, _, 0..=1) => "Type at least two characters",
            _ => "No matches",
        }
    }

    pub(crate) fn selected_action(&self) -> Option<&Action> {
        self.items.get(self.selected).map(|item| &item.action)
    }

    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let count = self.items.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(count) as usize;
    }

    pub(crate) fn set_items(&mut self, items: Vec<Item>) {
        self.items = items;
        self.selected = 0;
    }

    /// Recompute the list from the query. Search results are not filtered
    /// here; they are replaced when the daemon answers.
    pub(crate) fn refilter(&mut self) {
        if self.kind == PickerKind::Search {
            return;
        }
        let query = self.query.trim();
        let mut ranked: Vec<(i32, Item)> = self
            .source
            .iter()
            .filter_map(|item| {
                let (score, matched) = fuzzy(query, &item.label).or_else(|| {
                    // Context lines and key hints can be matched too, but
                    // count for less and are not emphasised.
                    fuzzy(query, &item.detail).map(|(score, _)| (score - 50, Vec::new()))
                })?;
                Some((
                    score,
                    Item {
                        matched,
                        ..item.clone()
                    },
                ))
            })
            .collect();
        // Best first; equal scores keep their original order.
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        self.items = ranked.into_iter().map(|(_, item)| item).collect();

        // Offer to create a note that does not exist yet.
        if self.kind == PickerKind::Notes && !query.is_empty() {
            let path = if query.contains('.') {
                query.to_owned()
            } else {
                format!("{query}.md")
            };
            if !self
                .source
                .iter()
                .any(|item| item.label.eq_ignore_ascii_case(&path))
            {
                self.items.push(Item::new(
                    format!("Create {path}"),
                    "new note",
                    Action::Create { path },
                ));
            }
        }
        self.selected = 0;
    }
}

/// Match `query` against `candidate` as a sequence of characters that appear
/// in order, not necessarily together. Words of the query are matched
/// separately and must all be present. Returns a score (higher is better) and
/// the matched character positions.
pub(crate) fn fuzzy(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let text: Vec<char> = candidate.chars().collect();
    let lowered: Vec<char> = text.iter().flat_map(|c| c.to_lowercase().next()).collect();
    let mut total = 0;
    let mut positions = Vec::new();
    for word in query.split_whitespace() {
        let wanted: Vec<char> = word.chars().flat_map(|c| c.to_lowercase().next()).collect();
        // Try once preferring the starts of words, once taking the first
        // occurrence of each character, and keep the better.
        let (score, found) = [true, false]
            .into_iter()
            .filter_map(|prefer_starts| match_word(&wanted, &text, &lowered, prefer_starts))
            .max_by_key(|(score, _)| *score)?;
        total += score;
        positions.extend(found);
    }
    positions.sort_unstable();
    positions.dedup();
    // Among equal matches, shorter candidates first.
    Some((total - text.len() as i32 / 8, positions))
}

fn is_word_start(text: &[char], index: usize) -> bool {
    index == 0 || {
        let (before, here) = (text[index - 1], text[index]);
        !before.is_alphanumeric() || (before.is_lowercase() && here.is_uppercase())
    }
}

fn match_word(
    wanted: &[char],
    text: &[char],
    lowered: &[char],
    prefer_starts: bool,
) -> Option<(i32, Vec<usize>)> {
    let mut score = 0;
    let mut positions = Vec::with_capacity(wanted.len());
    let mut from = 0;
    for &c in wanted {
        let candidates = || (from..lowered.len()).filter(|&i| lowered[i] == c);
        let at = if prefer_starts
            && positions
                .last()
                .is_none_or(|&last| last + 1 != from || lowered.get(from) != Some(&c))
        {
            candidates()
                .find(|&i| is_word_start(text, i))
                .or_else(|| candidates().next())?
        } else {
            candidates().next()?
        };
        score += 10;
        if is_word_start(text, at) {
            score += 12;
        }
        if positions.last() == Some(&at.wrapping_sub(1)) {
            score += 14;
        }
        // Characters skipped over cost a little.
        score -= (at - from).min(6) as i32;
        positions.push(at);
        from = at + 1;
    }
    Some((score, positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank(query: &str, candidates: &[&str]) -> Vec<String> {
        let mut scored: Vec<(i32, &str)> = candidates
            .iter()
            .filter_map(|c| fuzzy(query, c).map(|(score, _)| (score, *c)))
            .collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        scored.into_iter().map(|(_, c)| c.to_owned()).collect()
    }

    #[test]
    fn matches_characters_in_order() {
        assert!(fuzzy("pln", "work/plan.md").is_some());
        assert!(fuzzy("npl", "work/plan.md").is_none());
        assert!(fuzzy("", "anything").is_some());
        assert!(fuzzy("PLAN", "work/plan.md").is_some(), "case is ignored");
        assert_eq!(fuzzy("wp", "work/plan.md").unwrap().1, [0, 5]);
        assert_eq!(fuzzy("plan", "work/plan.md").unwrap().1, [5, 6, 7, 8]);
    }

    #[test]
    fn ranks_the_obvious_match_first() {
        // Whole-word and start-of-word matches beat scattered letters.
        assert_eq!(
            rank(
                "plan",
                &["a/people-language.md", "work/plan.md", "explain.md"]
            )[0],
            "work/plan.md"
        );
        assert_eq!(
            rank("ml", &["email.md", "meeting-log.md"])[0],
            "meeting-log.md"
        );
        // Shorter wins when otherwise equal.
        assert_eq!(
            rank("note", &["notes/archive/note.md", "note.md"])[0],
            "note.md"
        );
        // Every word of the query must match.
        assert_eq!(
            rank(
                "work plan",
                &["work/plan.md", "work/log.md", "home/plan.md"]
            ),
            ["work/plan.md"]
        );
    }

    #[test]
    fn the_notes_picker_offers_to_create() {
        let source = vec![
            Item::new(
                "inbox.md",
                "",
                Action::Open {
                    path: "inbox.md".into(),
                    at: None,
                },
            ),
            Item::new(
                "work/plan.md",
                "",
                Action::Open {
                    path: "work/plan.md".into(),
                    at: None,
                },
            ),
        ];
        let mut picker = Picker::new(PickerKind::Notes, source);
        assert_eq!(picker.items.len(), 2, "everything is listed before typing");

        picker.query = "pl".into();
        picker.refilter();
        let labels: Vec<&str> = picker
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(labels, ["work/plan.md", "Create pl.md"]);

        picker.query = "inbox".into();
        picker.refilter();
        assert_eq!(
            picker.items.len(),
            1,
            "no offer to create what already exists"
        );

        picker.move_selection(-1);
        assert_eq!(picker.selected, 0);
    }
}
