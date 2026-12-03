//! Picker lists of the application, with `PickerKind` for each kind and `Item`
//! for each row. The daemon supplies full-text search results. Other pickers
//! filter their items locally.

use std::ops::Range;

use folio_core::DocId;

use crate::commands::{Command, Icon};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Notes,
    Search,
    Outline,
    Labels,
    VaultLabels,
    Backlinks,
    Commands,
    Spelling,
    /// Formatting and math reference.
    Reference,
    Manage,
    Presets,
    DefaultPreset,
    Fonts,
    Confirm,
    Folders,
    Problems,
    Trash,
    Agents,
    Themes,
    Vaults,
    History,
    AgentSettings,
    AgentValues,
    Changed,
    Pairing,
    Sync,
    Trust,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Request to open a note, at an optional zero-based line and column.
    Open {
        path: String,
        at: Option<(usize, usize)>,
    },
    Create {
        path: String,
    },
    ToggleLabel(String),
    /// Request to keep a label in the vault that no note has yet.
    KeepLabel(String),
    Run(Command),
    /// Replacement of a character range of the current note with text.
    Replace {
        start: usize,
        end: usize,
        text: String,
    },
    /// Insertion of text at the cursor, with the cursor `back` characters
    /// before the text end.
    Insert {
        text: &'static str,
        back: usize,
    },
    OpenPicker(PickerKind),
    NewNote {
        preset: String,
    },
    EditPreset(String),
    SetPreset(String),
    RenameNote {
        path: String,
    },
    LabelNote {
        path: String,
    },
    NotesLabelled(String),
    RenameLabel(String),
    DeleteLabel {
        label: String,
        notes: usize,
    },
    ConfirmDeleteLabel(String),
    Back,
    DeleteNote {
        path: String,
    },
    ConfirmDelete {
        path: String,
    },
    SetFont(String),
    Browse(String),
    NewNoteHere,
    NewFolder,
    RenameFolder {
        path: String,
    },
    DeleteFolder {
        path: String,
    },
    ConfirmDeleteFolder {
        path: String,
    },
    MoveNote {
        path: String,
    },
    MoveTo {
        path: String,
        folder: String,
    },
    AcceptWord(String),
    Restore(DocId),
    SetAgent(String),
    SetTheme(String),
    /// Run of a vault command, by its index.
    Custom(usize),
    OpenVault(std::path::PathBuf),
    ForgetVault(std::path::PathBuf),
    AskVault {
        new: bool,
    },
    BrowseVault,
    /// Request to restore the note to its state just after one change. `peer`
    /// is the replica that made the change, `counter` its last operation.
    RestoreVersion {
        peer: u64,
        counter: i32,
    },
    AgentSetting(String),
    SetAgentValue {
        id: String,
        value: String,
    },
    ShowChange {
        path: String,
    },
    UndoChange {
        path: String,
    },
    StartNear,
    AskRelay,
    /// Request for a pairing code to join, in the open vault or in a folder
    /// that the user selects next.
    AskCode {
        folder: bool,
    },
    AskDevice,
    CopyCode,
    StopSync,
    ConfirmStopSync,
    KeepSyncing,
    /// Trust answer that applies only to the fingerprint that the user
    /// reviewed.
    Trust {
        allow: bool,
        asked: String,
    },
    /// No action: the row is for display only, and the list stays open.
    Read,
    TrustHeading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum When {
    #[default]
    Always,
    /// Only while the query is empty: rows of the place that the user browses.
    Browsing,
    /// Only after the user types a query: rows from all places, for a search.
    Searching,
}

/// An action on a row, other than the selection of the row.
#[derive(Debug, Clone)]
pub struct Button {
    pub label: &'static str,
    pub(crate) action: Action,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub label: String,
    /// Secondary text: a line of context, a count, or a key hint.
    pub detail: String,
    /// Characters of `label` that matched the query, for emphasis.
    pub matched: Vec<usize>,
    /// Characters of `detail` to emphasise. In a search result line, the
    /// characters of the search text.
    pub found: Range<usize>,
    pub checked: Option<bool>,
    pub buttons: Vec<Button>,
    pub(crate) action: Action,
    pub(crate) when: When,
}

impl Item {
    pub(crate) fn new(label: impl Into<String>, detail: impl Into<String>, action: Action) -> Self {
        Item {
            label: label.into(),
            detail: detail.into(),
            matched: Vec::new(),
            found: 0..0,
            checked: None,
            buttons: Vec::new(),
            action,
            when: When::Always,
        }
    }

    pub fn icon(&self) -> Icon {
        match &self.action {
            Action::Open { .. } => Icon::Note,
            Action::Create { .. } | Action::NewNote { .. } | Action::NewNoteHere => Icon::New,
            Action::ToggleLabel(_) | Action::KeepLabel(_) => Icon::Tag,
            Action::Run(command) => command.icon(),
            Action::Replace { .. } | Action::AcceptWord(_) => Icon::Spell,
            Action::Insert { .. } => Icon::Book,
            Action::OpenPicker(kind) => match kind {
                PickerKind::Themes => Icon::Theme,
                PickerKind::Agents => Icon::Agent,
                PickerKind::Fonts => Icon::Font,
                PickerKind::Presets => Icon::Note,
                PickerKind::Trash => Icon::Trash,
                PickerKind::VaultLabels => Icon::Tag,
                PickerKind::Manage => Icon::Folder,
                _ => Icon::List,
            },
            Action::EditPreset(_) | Action::SetPreset(_) => Icon::Note,
            Action::RenameNote { .. } => Icon::Rename,
            Action::MoveNote { .. } => Icon::Move,
            Action::LabelNote { .. } | Action::NotesLabelled(_) => Icon::Tag,
            Action::RenameLabel(_) => Icon::Rename,
            Action::DeleteLabel { .. } | Action::ConfirmDeleteLabel(_) => Icon::Trash,
            Action::Back => Icon::Back,
            Action::DeleteNote { .. }
            | Action::ConfirmDelete { .. }
            | Action::DeleteFolder { .. }
            | Action::ConfirmDeleteFolder { .. } => Icon::Trash,
            Action::SetFont(_) => Icon::Font,
            Action::Browse(_) | Action::MoveTo { .. } | Action::RenameFolder { .. } => Icon::Folder,
            Action::NewFolder | Action::AskVault { .. } | Action::BrowseVault => Icon::FolderOpen,
            Action::Restore(_) => Icon::Trash,
            Action::RestoreVersion { .. } => Icon::Clock,
            Action::SetAgent(_) => Icon::Agent,
            Action::SetTheme(_) => Icon::Theme,
            Action::Custom(_) => Icon::Terminal,
            Action::OpenVault(_) | Action::ForgetVault(_) => Icon::Vault,
            Action::AgentSetting(_) => Icon::Options,
            Action::SetAgentValue { .. } => Icon::Model,
            Action::ShowChange { .. } => Icon::Note,
            Action::UndoChange { .. } => Icon::Undo,
            Action::StartNear | Action::AskRelay => Icon::Sync,
            Action::AskCode { .. } => Icon::Link,
            Action::AskDevice => Icon::Rename,
            Action::CopyCode => Icon::Key,
            Action::StopSync | Action::ConfirmStopSync => Icon::Stop,
            Action::KeepSyncing => Icon::Back,
            Action::Trust { .. } | Action::Read | Action::TrustHeading => Icon::Terminal,
        }
    }

    pub(crate) fn when(mut self, when: When) -> Self {
        self.when = when;
        self
    }

    pub(crate) fn button(mut self, label: &'static str, action: Action) -> Self {
        self.buttons.push(Button { label, action });
        self
    }

    pub(crate) fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

pub struct Picker {
    pub kind: PickerKind,
    pub query: String,
    /// Cursor distance from the end of the query, in characters.
    pub back: usize,
    /// Current items, best match first.
    pub items: Vec<Item>,
    pub selected: usize,
    pub loading: bool,
    /// Vault folder of the list, if the list is for one place: the folder that
    /// the user browses.
    pub place: String,
    /// Name of the list subject, if it is not fixed.
    pub named: Option<String>,
    /// All items before the filter.
    source: Vec<Item>,
    /// Id of the latest search. An older search that ends later is ignored.
    pub(crate) generation: u64,
}

/// Returns the first visible row that keeps the selected row visible, and keeps
/// the scroll position if possible.
pub fn first_visible_row(previous: usize, selected: usize, visible: usize, total: usize) -> usize {
    let visible = visible.max(1);
    let selected = selected.min(total.saturating_sub(1));
    let first = previous.min(total.saturating_sub(visible));
    first.clamp(selected.saturating_sub(visible - 1), selected)
}

impl Picker {
    pub const MAX_VISIBLE_ROWS: usize = 12;

    pub(crate) fn new(kind: PickerKind, source: Vec<Item>) -> Self {
        let mut picker = Picker {
            kind,
            query: String::new(),
            back: 0,
            items: Vec::new(),
            selected: 0,
            loading: false,
            place: String::new(),
            named: None,
            source,
            generation: 0,
        };
        picker.refilter();
        picker
    }

    /// Returns the cursor position in the query, in bytes.
    pub fn caret(&self) -> usize {
        crate::field::caret(&self.query, self.back)
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            PickerKind::Notes => "Find note",
            PickerKind::Search => "Search notes",
            PickerKind::Outline => "Headings",
            PickerKind::Labels => "Labels on this note",
            PickerKind::VaultLabels => "Labels",
            PickerKind::Backlinks => "Backlinks",
            PickerKind::Commands => "Commands",
            PickerKind::Spelling => "Spelling",
            PickerKind::Reference => "Writing reference",
            PickerKind::Manage => "Notes and folders",
            PickerKind::Presets => "New note",
            PickerKind::DefaultPreset => "New notes start from",
            PickerKind::Fonts => "Font",
            PickerKind::Confirm => "Are you sure?",
            PickerKind::Folders => "Move to",
            PickerKind::Problems => "Problems",
            PickerKind::Trash => "Deleted notes",
            PickerKind::Agents => "Agent",
            PickerKind::Themes => "Theme",
            PickerKind::Vaults => "Vaults",
            PickerKind::History => "History",
            PickerKind::AgentSettings => "Agent options",
            PickerKind::AgentValues => "Agent option",
            PickerKind::Changed => "What they changed",
            PickerKind::Pairing => "Pairing code",
            PickerKind::Sync => "Sync",
            PickerKind::Trust => "This vault asks to run",
        }
    }

    /// Returns the list name, or the title with the vault folder of the list.
    pub fn heading(&self) -> String {
        match (&self.named, self.place.as_str()) {
            (Some(named), _) => named.clone(),
            (None, "") => self.title().to_owned(),
            (None, place) => format!("{}  in {place}/", self.title()),
        }
    }

    /// Returns the number of items, without rows that create an item or go
    /// elsewhere. Returns `None` for a confirmation list.
    pub fn count(&self) -> Option<usize> {
        if self.kind == PickerKind::Confirm {
            return None;
        }
        let thing = |item: &&Item| match &item.action {
            Action::Trust { .. } => false,
            Action::Read => false,
            Action::TrustHeading => true,
            Action::Create { .. }
            | Action::NewNoteHere
            | Action::NewFolder
            | Action::OpenPicker(_)
            | Action::AskVault { .. }
            | Action::BrowseVault
            | Action::AcceptWord(_)
            | Action::KeepLabel(_)
            | Action::Back => false,
            // Sync action rows and pairing code rows are not items.
            Action::StartNear
            | Action::AskRelay
            | Action::AskCode { .. }
            | Action::AskDevice
            | Action::CopyCode
            | Action::StopSync => false,
            // The `..` row and a label that does not exist yet are not items.
            Action::Browse(_) => item.label != "..",
            Action::ToggleLabel(_) => item.checked.is_some(),
            _ => true,
        };
        Some(self.items.iter().filter(thing).count())
    }

    /// Returns the key hint for actions other than row selection, shown under
    /// the list.
    pub fn hint(&self) -> &'static str {
        // Show a row action only while the selected row has that action.
        let can = |wanted: &str| {
            let chosen = self.items.get(self.selected);
            chosen.is_some_and(|item| item.buttons.iter().any(|button| button.label == wanted))
        };
        match self.kind {
            PickerKind::Manage if can("labels") => {
                "Ctrl-R rename   Ctrl-M move   Ctrl-L labels   Del delete"
            }
            PickerKind::Manage if can("move") => "Ctrl-R rename   Ctrl-M move   Del delete",
            PickerKind::Manage if can("rename") => "Ctrl-R rename   Del delete",
            PickerKind::Manage => "",
            PickerKind::Presets => "Ctrl-E edit",
            PickerKind::History => "Enter restore",
            PickerKind::VaultLabels if can("rename") => "Ctrl-R rename   Del delete",
            PickerKind::Vaults if can("forget") => "Del forget",
            PickerKind::Vaults => "",
            PickerKind::Changed if can("undo") => "Ctrl-Z undo",
            PickerKind::Changed if can("delete") => "Del delete",
            PickerKind::Confirm => "y yes   n no",
            _ => "",
        }
    }

    /// Returns the text to show when the list is empty.
    pub fn empty_text(&self) -> &'static str {
        match (self.kind, self.loading, self.query.trim().chars().count()) {
            (PickerKind::Search, true, _) => "Searching...",
            (PickerKind::Search, _, 0..=1) => "Type at least two characters",
            (PickerKind::Labels, _, 0) => "Type a name to make one",
            (PickerKind::Problems, _, 0) => "folio found no problems",
            (PickerKind::Trash, _, 0) => "There are no deleted notes",
            (PickerKind::VaultLabels, _, 0) => "Type a name to make one",
            (PickerKind::Changed, _, 0) => "No other writer changed a note",
            _ => "There are no matches",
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

    /// Replaces the source items, and keeps the query and, if possible, the
    /// selected row.
    pub(crate) fn replace_source(&mut self, source: Vec<Item>) {
        let selected = self.selected;
        self.source = source;
        self.refilter();
        self.selected = selected.min(self.items.len().saturating_sub(1));
    }

    /// Recomputes the list from the query. Search results are not filtered
    /// here, and the daemon answer replaces them.
    pub(crate) fn refilter(&mut self) {
        if self.kind == PickerKind::Search {
            return;
        }
        let query = self.query.trim();
        let listed = |item: &&Item| match item.when {
            When::Always => true,
            When::Browsing => query.is_empty(),
            When::Searching => !query.is_empty(),
        };
        let mut ranked: Vec<(i32, Item)> = self
            .source
            .iter()
            .filter(listed)
            .filter_map(|item| {
                let (score, matched) = fuzzy(query, &item.label).or_else(|| {
                    // Details also match, with a lower score and no emphasis.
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
        // Sort by best score, stable, so an empty query keeps the original
        // order.
        ranked
            .sort_by_key(|(score, _)| std::cmp::Reverse(if query.is_empty() { 0 } else { *score }));
        self.items = ranked.into_iter().map(|(_, item)| item).collect();

        // Offer to create the typed item if it does not exist.
        if !query.is_empty() {
            match self.kind {
                // Not for a note search by `#label`.
                PickerKind::Notes if !query.starts_with('#') => {
                    // Text that is not a valid note path is offered as typed,
                    // and its creation reports the reason.
                    let path = crate::folders::note_path(query, "md")
                        .map_or_else(|_| query.to_owned(), |path| path.to_string());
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
                PickerKind::Labels => {
                    let name = label_name(query);
                    if !name.is_empty()
                        && !self
                            .source
                            .iter()
                            .any(|item| item.label.eq_ignore_ascii_case(&name))
                    {
                        let offer =
                            Item::new(format!("New label: {name}"), "", Action::ToggleLabel(name));
                        self.items.push(offer);
                    }
                }
                // Offer to keep a label that is not in the vault, for later
                // notes.
                PickerKind::VaultLabels => {
                    let name = folio_core::labels::name(&label_name(query));
                    let known = |name: &String| {
                        let same = |item: &Item| item.label.to_lowercase() == name.to_lowercase();
                        self.source.iter().any(same)
                    };
                    if let Some(name) = name.filter(|name| !known(name)) {
                        let offer =
                            Item::new(format!("New label: {name}"), "", Action::KeepLabel(name));
                        self.items.push(offer);
                    }
                }
                _ => {}
            }
        }
        self.selected = 0;
    }
}

/// Returns typed text as a label name, without `#` and with spaces as `-`.
pub(crate) fn label_name(typed: &str) -> String {
    typed
        .trim()
        .trim_start_matches('#')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

/// Matches each word of `query` as an in-order character sequence in
/// `candidate`, and all words must match. Returns a score, where higher is
/// better, and the matched positions.
pub(crate) fn fuzzy(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let text: Vec<char> = candidate.chars().collect();
    let lowered: Vec<char> = text.iter().flat_map(|c| c.to_lowercase().next()).collect();
    let mut total = 0;
    let mut positions = Vec::new();
    for word in query.split_whitespace() {
        let wanted: Vec<char> = word.chars().flat_map(|c| c.to_lowercase().next()).collect();
        // Try with a preference for word starts and without it, and keep the
        // better score.
        let (score, found) = [true, false]
            .into_iter()
            .filter_map(|prefer_starts| match_word(&wanted, &text, &lowered, prefer_starts))
            .max_by_key(|(score, _)| *score)?;
        total += score;
        positions.extend(found);
    }
    positions.sort_unstable();
    positions.dedup();
    // Among equal matches, shorter candidates come first.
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
        let continues =
            positions.last().is_some_and(|&last| last + 1 == from) && lowered.get(from) == Some(&c);
        let at = if prefer_starts && !continues {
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
        // Each skipped character costs one point, to a maximum of six.
        score -= (at - from).min(6) as i32;
        positions.push(at);
        from = at + 1;
    }
    Some((score, positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_stays_where_it_is_while_what_is_selected_is_in_view() {
        assert_eq!(first_visible_row(0, 5, 12, 40), 0);
        assert_eq!(first_visible_row(0, 11, 12, 40), 0);
        assert_eq!(first_visible_row(0, 12, 12, 40), 1);
        assert_eq!(first_visible_row(0, 30, 12, 40), 19);
        assert_eq!(first_visible_row(19, 22, 12, 40), 19);
        assert_eq!(first_visible_row(19, 19, 12, 40), 19);
        assert_eq!(first_visible_row(19, 10, 12, 40), 10);
        assert_eq!(first_visible_row(100, 39, 12, 40), 28);
        assert_eq!(first_visible_row(100, 3, 12, 40), 3);
        assert_eq!(first_visible_row(7, 2, 12, 5), 0);
        assert_eq!(first_visible_row(7, 0, 12, 0), 0);
        assert_eq!(first_visible_row(3, 0, 0, 9), 0);
    }

    #[test]
    fn a_list_counts_what_it_is_of_and_not_the_ways_to_make_more() {
        let open = |path: &str| Action::Open {
            path: path.to_owned(),
            at: None,
        };
        let rows = vec![
            Item::new("New note", "", Action::NewNoteHere),
            Item::new("New folder", "", Action::NewFolder),
            Item::new("Deleted notes", "", Action::OpenPicker(PickerKind::Trash)),
            Item::new("..", "", Action::Browse(String::new())),
            Item::new("work/", "", Action::Browse("work".to_owned())),
            Item::new("a.md", "", open("a.md")),
            Item::new("b.md", "", open("b.md")),
        ];
        assert_eq!(Picker::new(PickerKind::Manage, rows).count(), Some(3));
        let mut notes = Picker::new(PickerKind::Notes, vec![Item::new("a.md", "", open("a.md"))]);
        notes.query = "zzz".to_owned();
        notes.refilter();
        assert_eq!(notes.items.len(), 1, "the way to make it");
        assert_eq!(notes.count(), Some(0));
        let labels = vec![
            Item::new("work", "", Action::ToggleLabel("work".to_owned())).checked(true),
            Item::new("New label: x", "", Action::ToggleLabel("x".to_owned())),
        ];
        assert_eq!(Picker::new(PickerKind::Labels, labels).count(), Some(1));
        let asked = vec![Item::new("Keep it", "", Action::Back)];
        assert_eq!(Picker::new(PickerKind::Confirm, asked).count(), None);
    }

    fn rank(query: &str, candidates: &[&str]) -> Vec<String> {
        let mut scored: Vec<(i32, &str)> = candidates
            .iter()
            .filter_map(|c| fuzzy(query, c).map(|(score, _)| (score, *c)))
            .collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        scored.into_iter().map(|(_, c)| c.to_owned()).collect()
    }

    fn note(path: &str, labels: &str) -> Item {
        Item::new(
            path,
            labels,
            Action::Open {
                path: path.into(),
                at: None,
            },
        )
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
        assert_eq!(
            rank("note", &["notes/archive/note.md", "note.md"])[0],
            "note.md"
        );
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
        let mut picker = Picker::new(
            PickerKind::Notes,
            vec![note("inbox.md", ""), note("work/plan.md", "#q4")],
        );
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

    #[test]
    fn notes_can_be_found_by_label() {
        let mut picker = Picker::new(
            PickerKind::Notes,
            vec![note("a.md", "#idea"), note("b.md", "#work #q4")],
        );
        picker.query = "#q4".into();
        picker.refilter();
        assert_eq!(picker.items[0].label, "b.md");
        assert!(picker.items.iter().all(|item| item.label != "a.md"));
    }

    #[test]
    fn the_label_picker_offers_a_new_label() {
        let existing =
            Item::new("work", "3 notes", Action::ToggleLabel("work".into())).checked(true);
        let mut picker = Picker::new(PickerKind::Labels, vec![existing]);
        picker.query = "#side project".into();
        picker.refilter();
        assert_eq!(picker.items.len(), 1);
        assert_eq!(
            picker.selected_action(),
            Some(&Action::ToggleLabel("side-project".into()))
        );

        picker.query = "Work".into();
        picker.refilter();
        assert_eq!(
            picker.items.len(),
            1,
            "an existing label is not offered again"
        );
        assert_eq!(picker.items[0].checked, Some(true));
    }
}
