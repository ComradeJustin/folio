//! The picker: type a few characters, choose from what matches.
//!
//! One mechanism serves notes, headings, labels, search results, backlinks
//! and commands. Search results come from the daemon as the query changes;
//! everything else is filtered here with a fuzzy match.

use std::ops::Range;

use folio_core::DocId;

use crate::commands::{Command, Icon};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Notes,
    Search,
    Outline,
    Labels,
    /// Every label in the vault, to see what has it, to give it another
    /// name, or to take it off everything.
    VaultLabels,
    Backlinks,
    Commands,
    /// Other spellings of a word.
    Spelling,
    /// How things are written.
    Reference,
    /// Every note, to open, add to, rename or delete.
    Manage,
    /// What a new note can start from.
    Presets,
    /// The same, to say which of them a new note usually starts from.
    DefaultPreset,
    /// The typefaces there are to show notes in.
    Fonts,
    /// A question to answer before something that cannot be taken back with
    /// undo.
    Confirm,
    /// The folders there are, to put a note in.
    Folders,
    /// What was found wrong with the note's code.
    Problems,
    /// The notes that have been deleted, to bring one back.
    Trash,
    /// The agents there are to talk to.
    Agents,
    /// The colours there are for the window.
    Themes,
    /// The vaults there are, to go to another or to make one.
    Vaults,
    /// What the note was before, a version to a row.
    History,
    /// What an agent lets be chosen about a session.
    AgentSettings,
    /// The values one of those can have: its models, say.
    AgentValues,
    /// The notes that someone else has changed, to look at what they did
    /// or to put it back.
    Changed,
    /// The code that takes the vault to another machine, a few groups of
    /// it to a row; and the way to stop syncing.
    Pairing,
    /// The ways to sync a vault that is not synced: start, or join.
    Sync,
    /// What the vault asks to run, in full, to be allowed or left off.
    Trust,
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
    /// Put a label on the current note, or take it off.
    ToggleLabel(String),
    /// Keep a label in the vault that no note has yet.
    KeepLabel(String),
    Run(Command),
    /// Put text in place of a stretch of the current note, given in
    /// characters.
    Replace {
        start: usize,
        end: usize,
        text: String,
    },
    /// Put text in at the cursor, and leave the cursor this far before its
    /// end.
    Insert {
        text: &'static str,
        back: usize,
    },
    /// Show another list.
    OpenPicker(PickerKind),
    /// Ask what to call a new note that starts from this preset.
    NewNote {
        preset: String,
    },
    /// Open a preset to change it.
    EditPreset(String),
    /// Make a preset the one new notes usually start from.
    SetPreset(String),
    /// Ask what a note should be called.
    RenameNote {
        path: String,
    },
    /// List the labels there are, to put on a note or take off it.
    LabelNote {
        path: String,
    },
    /// List the notes that have a label.
    NotesLabelled(String),
    /// Ask what a label should be called, in every note that has it.
    RenameLabel(String),
    /// Ask whether a label should really be taken off every note that has
    /// it: this many of them.
    DeleteLabel {
        label: String,
        notes: usize,
    },
    /// Take it off them.
    ConfirmDeleteLabel(String),
    /// Leave things as they are, and go back to where this was asked from.
    Back,
    /// Ask whether a note should really be deleted.
    DeleteNote {
        path: String,
    },
    /// Delete it.
    ConfirmDelete {
        path: String,
    },
    SetFont(String),
    /// Show a folder on the page of all notes.
    Browse(String),
    /// Start a note in the folder being shown.
    NewNoteHere,
    /// Ask what to call a new folder.
    NewFolder,
    /// Ask where a folder should move to.
    RenameFolder {
        path: String,
    },
    /// Ask whether a folder and what is in it should really be deleted.
    DeleteFolder {
        path: String,
    },
    ConfirmDeleteFolder {
        path: String,
    },
    /// Ask which folder a note should go in.
    MoveNote {
        path: String,
    },
    /// Put it there.
    MoveTo {
        path: String,
        folder: String,
    },
    /// Take a word as spelled correctly from now on.
    AcceptWord(String),
    /// Bring a deleted note back.
    Restore(DocId),
    /// Choose the agent that is talked to.
    SetAgent(String),
    /// Choose the colours of the window.
    SetTheme(String),
    /// Run one of the vault's own commands, by where it is among them.
    Custom(usize),
    /// Leave this vault for another: the folder it is in.
    OpenVault(std::path::PathBuf),
    /// Take a vault off the list of those there are.
    ForgetVault(std::path::PathBuf),
    /// Ask for the folder of a vault to open, or of a new one to make.
    AskVault {
        new: bool,
    },
    /// Ask for a vault's folder with the system's dialog for choosing one.
    BrowseVault,
    /// Make the note what it was just after one of its changes: the
    /// replica that made the change, and the last of its operations.
    RestoreVersion {
        peer: u64,
        counter: i32,
    },
    /// List the values one of an agent's settings can have.
    AgentSetting(String),
    /// Have one of an agent's settings be a value.
    SetAgentValue {
        id: String,
        value: String,
    },
    /// Open a note that someone else has changed, with what they changed
    /// marked.
    ShowChange {
        path: String,
    },
    /// Put a note back as it was before someone else changed it.
    UndoChange {
        path: String,
    },
    /// Ask where the relay is, to start syncing the vault through it.
    AskRelay,
    /// Ask for the pairing code of a vault to join: in the vault that is
    /// open, or in a folder, which is asked for next.
    AskCode {
        folder: bool,
    },
    /// Ask what this machine is to be called on the others.
    AskDevice,
    /// Put the vault's pairing code where it can be pasted from.
    CopyCode,
    /// Ask whether to stop syncing the vault on this machine.
    StopSync,
    /// Stop it.
    ConfirmStopSync,
    /// Leave it syncing, and go back to where stopping was asked for.
    KeepSyncing,
    /// Allow what the vault asks to run, or leave it off: what was listed
    /// when this was chosen, by its fingerprint.
    Trust {
        allow: bool,
        asked: String,
    },
    /// Nothing: a row that is there to be read, and the list stays up.
    Read,
}

/// When a row is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum When {
    #[default]
    Always,
    /// Only while nothing has been typed: the rows of a place being looked
    /// round.
    Browsing,
    /// Only once something has been typed: what is everywhere, to be found.
    Searching,
}

/// Something more that can be done with a row than choosing it.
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
    /// Characters of `detail` to emphasise: where, in a line that a search
    /// found, what was searched for is.
    pub found: Range<usize>,
    /// For things that are on or off: which it is.
    pub checked: Option<bool>,
    /// What else can be done with it, for a pointer to press.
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

    /// What the row is a picture of, going by what choosing it does.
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
            Action::AskRelay => Icon::Sync,
            Action::AskCode { .. } => Icon::Link,
            Action::AskDevice => Icon::Rename,
            Action::CopyCode => Icon::Key,
            Action::StopSync | Action::ConfirmStopSync => Icon::Stop,
            Action::KeepSyncing => Icon::Back,
            Action::Trust { .. } | Action::Read => Icon::Terminal,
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
    /// How far back from the end of what is typed the cursor is, in
    /// characters.
    pub back: usize,
    /// What is listed now, best match first.
    pub items: Vec<Item>,
    pub selected: usize,
    /// True while a search is on its way.
    pub loading: bool,
    /// Where in the vault the list is of, when it is of one place: the
    /// folder being looked round.
    pub place: String,
    /// What the list is of, where that is not always the same thing.
    pub named: Option<String>,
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

    /// Where in what is typed the cursor is, in bytes.
    pub fn caret(&self) -> usize {
        crate::field::caret(&self.query, self.back)
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            // (A list is called what the command that brings it up is
            // called: one name for one thing.)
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

    /// The title, and where in the vault the list is of.
    pub fn heading(&self) -> String {
        match (&self.named, self.place.as_str()) {
            (Some(named), _) => named.clone(),
            (None, "") => self.title().to_owned(),
            (None, place) => format!("{}  in {place}/", self.title()),
        }
    }

    /// How many things the list is of: its rows, without those that are
    /// ways to make another, or to go somewhere else. Nothing, where its
    /// rows are not things to be counted: the answers to a question.
    pub fn count(&self) -> Option<usize> {
        if self.kind == PickerKind::Confirm {
            return None;
        }
        let thing = |item: &&Item| match &item.action {
            // (What a vault asks to run is set out over as many rows as it
            // takes: the row that says what kind of thing it is is the
            // thing. Not all of them may be in sight, and the number says
            // how many there are to read.)
            Action::Trust { .. } => false,
            Action::Read => !item.detail.is_empty(),
            Action::Create { .. }
            | Action::NewNoteHere
            | Action::NewFolder
            | Action::OpenPicker(_)
            | Action::AskVault { .. }
            | Action::BrowseVault
            | Action::AcceptWord(_)
            | Action::KeepLabel(_)
            | Action::Back => false,
            // (Nor the rows of a code, which is one thing; nor what is done
            // about syncing.)
            Action::AskRelay
            | Action::AskCode { .. }
            | Action::AskDevice
            | Action::CopyCode
            | Action::StopSync => false,
            // (The way back up out of a folder; a label yet to be made.)
            Action::Browse(_) => item.label != "..",
            Action::ToggleLabel(_) => item.checked.is_some(),
            _ => true,
        };
        Some(self.items.iter().filter(thing).count())
    }

    /// What can be done here beyond choosing a row, to say under the list.
    pub fn hint(&self) -> &'static str {
        // (What can be done to a row is said while a row it can be done to
        // is the one chosen.)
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

    /// What to show when there is nothing to list.
    pub fn empty_text(&self) -> &'static str {
        match (self.kind, self.loading, self.query.trim().chars().count()) {
            (PickerKind::Search, true, _) => "Searching...",
            (PickerKind::Search, _, 0..=1) => "Type at least two characters",
            (PickerKind::Labels, _, 0) => "Type a name to make one",
            (PickerKind::Problems, _, 0) => "Nothing was found wrong",
            (PickerKind::Trash, _, 0) => "Nothing has been deleted",
            (PickerKind::VaultLabels, _, 0) => "Type a name to make one",
            (PickerKind::Changed, _, 0) => "Nobody else has changed anything",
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

    /// Swap in a new list to choose from, keeping what was typed and, as far
    /// as possible, which row was selected.
    pub(crate) fn replace_source(&mut self, source: Vec<Item>) {
        let selected = self.selected;
        self.source = source;
        self.refilter();
        self.selected = selected.min(self.items.len().saturating_sub(1));
    }

    /// Recompute the list from the query. Search results are not filtered
    /// here; they are replaced when the daemon answers.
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
                    // Context lines, labels and key hints can be matched too,
                    // but count for less and are not emphasised.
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
        // Best first; equal scores keep their original order. With nothing
        // typed, that is simply the order they were given in.
        ranked
            .sort_by_key(|(score, _)| std::cmp::Reverse(if query.is_empty() { 0 } else { *score }));
        self.items = ranked.into_iter().map(|(_, item)| item).collect();

        // Offer to make what was typed, if it does not exist yet.
        if !query.is_empty() {
            match self.kind {
                // (Not when looking notes up by `#label`.)
                PickerKind::Notes if !query.starts_with('#') => {
                    // (What cannot be a note's path is offered as typed,
                    // and making it says why it cannot.)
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
                // A label that is not in the vault is offered to be kept
                // there, for the notes that are to have it.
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

/// What was typed, as a label: no `#`, no spaces.
pub(crate) fn label_name(typed: &str) -> String {
    typed
        .trim()
        .trim_start_matches('#')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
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
        // A note that could be made is not one that is there.
        let mut notes = Picker::new(PickerKind::Notes, vec![Item::new("a.md", "", open("a.md"))]);
        notes.query = "zzz".to_owned();
        notes.refilter();
        assert_eq!(notes.items.len(), 1, "the way to make it");
        assert_eq!(notes.count(), Some(0));
        // Nor is a label that could be.
        let labels = vec![
            Item::new("work", "", Action::ToggleLabel("work".to_owned())).checked(true),
            Item::new("New label: x", "", Action::ToggleLabel("x".to_owned())),
        ];
        assert_eq!(Picker::new(PickerKind::Labels, labels).count(), Some(1));
        // The answers to a question are not counted at all.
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
