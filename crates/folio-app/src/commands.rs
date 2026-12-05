//! Commands of the application, with their names and keys. `Command` lists the
//! commands, and `COMMANDS` gives the name and keys of each. `Menu` is the
//! Space menu.

use std::collections::BTreeMap;

use crate::extend::Custom;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    FindNote,
    ManageNotes,
    /// All labels in the vault, for management.
    AllLabels,
    NewNote,
    SearchNotes,
    Outline,
    Labels,
    Backlinks,
    DailyNote,
    Capture,
    ToggleCheckbox,
    RunBlock,
    RunAll,
    StopRun,
    /// Command that stops the process of the note's code. The next block starts
    /// with nothing defined.
    RestartKernel,
    /// Command that shows the HTML output of the block at the cursor in the
    /// system browser.
    OpenOutput,
    /// Command that gives the keys to the HTML output of the cursor block, if
    /// the note shows it as a page.
    IntoOutput,
    TogglePanel,
    ToggleRendered,
    TogglePreview,
    /// Switch for the download of Typst packages that are not on the device.
    ToggleFetchPackages,
    ToggleNumbers,
    ToggleSpelling,
    ToggleSuggestions,
    Reference,
    /// List of problems in the note's code. The user can go to each problem.
    Problems,
    ToggleChecking,
    ToggleAutocorrect,
    ToggleAutosave,
    /// Switch for the write of code output into the note, for each block
    /// without its own setting.
    ToggleKeepOutput,
    /// The same switch for the block at the cursor, which then stores its own
    /// setting.
    ToggleBlockOutput,
    /// Command that deletes the output of the block at the cursor.
    ClearOutput,
    /// Command that deletes the output of all blocks of the note.
    ClearAllOutput,
    ToggleRunOnOpen,
    ToggleSmoothScroll,
    /// List of vaults, to open another vault or create a new one.
    Vaults,
    /// Command that moves the open note to another folder.
    MoveNote,
    /// Command that renames the open note.
    RenameNote,
    /// Command that deletes the open note. The trash keeps the note.
    DeleteNote,
    /// List of deleted notes, to restore one.
    Trash,
    /// List of earlier versions of the open note, to restore one.
    History,
    /// Command that writes the PDF of the open Typst note beside the note.
    ExportPdf,
    /// Conversation with an agent, in a panel beside the note.
    Agent,
    /// Choice of the agent that the user talks to.
    ChooseAgent,
    /// Choice of the model that the agent uses.
    ChooseModel,
    /// Other session options that the agent offers.
    AgentOptions,
    /// Undo of the last change that another writer, for example an agent, made
    /// in this note.
    UndoOthers,
    /// List of notes that other writers changed, in all folders.
    TheirChanges,
    /// Command that hides or shows the agent panel.
    HideAgent,
    /// Command that ends the agent session.
    StopAgent,
    /// Command that closes the agent conversation and starts a new one.
    NewConversation,
    FollowLink,
    Back,
    Forward,
    NextTab,
    PrevTab,
    CloseTab,
    /// Two panes side by side. At first, both panes show the open note.
    SplitPane,
    /// Command that gives the keys to the other of two panes.
    OtherPane,
    /// Command that closes the pane with the keys, if there are two panes.
    ClosePane,
    Save,
    ClearHighlight,
    AllCommands,
    Settings,
    /// Switch between full screen and the earlier window size.
    ToggleFullscreen,
    /// Shell pane of the window: open it, give it the keys, or hide it.
    Terminal,
    /// Start of vault sync with other devices through a relay.
    SyncStart,
    SyncStartNear,
    /// Command that joins the open vault to a vault on another device by its
    /// pairing code. The vault keeps its content.
    SyncJoin,
    /// The same join in a folder that the user chooses, which the application
    /// opens.
    SyncJoinFolder,
    /// Pairing code of the vault for another device, or the sync methods if the
    /// vault does not sync.
    SyncCode,
    /// Command that stops the sync of the vault on this device. The notes stay.
    SyncStop,
    Quit,
}

/// Icon of an item, shown beside its name by a frontend with icons. The
/// frontend selects the icon, or no icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    None,
    Note,
    Folder,
    FolderOpen,
    Search,
    Heading,
    Link,
    Back,
    Forward,
    Calendar,
    Inbox,
    Check,
    Panel,
    Vault,
    Close,
    Eraser,
    Book,
    List,
    Gear,
    Agent,
    Hide,
    Stop,
    Undo,
    Model,
    Options,
    New,
    Move,
    Rename,
    Tag,
    History,
    Trash,
    Play,
    PlayAll,
    Keep,
    Problem,
    Toggle,
    Markdown,
    Eye,
    Numbers,
    Spell,
    Suggest,
    Code,
    Magic,
    Open,
    Scroll,
    Window,
    Next,
    Previous,
    Save,
    Quit,
    Tabs,
    Theme,
    Font,
    Size,
    Terminal,
    Clock,
    Menu,
    Sync,
    Key,
}

impl Command {
    pub fn icon(self) -> Icon {
        match self {
            Command::FindNote => Icon::Note,
            Command::ManageNotes => Icon::Folder,
            Command::AllLabels => Icon::Tag,
            Command::NewNote => Icon::New,
            Command::SearchNotes => Icon::Search,
            Command::Outline => Icon::Heading,
            Command::Labels => Icon::Tag,
            Command::Backlinks => Icon::Link,
            Command::DailyNote => Icon::Calendar,
            Command::Capture => Icon::Inbox,
            Command::ToggleCheckbox => Icon::Check,
            Command::RunBlock => Icon::Play,
            Command::RunAll => Icon::PlayAll,
            Command::StopRun => Icon::Stop,
            Command::RestartKernel => Icon::Undo,
            Command::OpenOutput => Icon::Open,
            Command::IntoOutput => Icon::Window,
            Command::TogglePanel => Icon::Panel,
            Command::ToggleRendered => Icon::Markdown,
            Command::TogglePreview => Icon::Eye,
            Command::ToggleFetchPackages => Icon::Inbox,
            Command::ToggleNumbers => Icon::Numbers,
            Command::ToggleSpelling => Icon::Spell,
            Command::ToggleSuggestions => Icon::Suggest,
            Command::Reference => Icon::Book,
            Command::Problems => Icon::Problem,
            Command::ToggleChecking => Icon::Code,
            Command::ToggleAutocorrect => Icon::Magic,
            Command::ToggleAutosave => Icon::Save,
            Command::ToggleKeepOutput | Command::ToggleBlockOutput => Icon::Keep,
            Command::ToggleRunOnOpen => Icon::Open,
            Command::ToggleSmoothScroll => Icon::Scroll,
            Command::Vaults => Icon::Vault,
            Command::MoveNote => Icon::Move,
            Command::RenameNote => Icon::Rename,
            Command::DeleteNote => Icon::Trash,
            Command::Trash => Icon::Trash,
            Command::History => Icon::History,
            Command::ExportPdf => Icon::Save,
            Command::Agent => Icon::Agent,
            Command::ChooseAgent => Icon::Agent,
            Command::ChooseModel => Icon::Model,
            Command::AgentOptions => Icon::Options,
            Command::UndoOthers => Icon::Undo,
            Command::TheirChanges => Icon::History,
            Command::HideAgent => Icon::Hide,
            Command::StopAgent => Icon::Stop,
            Command::NewConversation => Icon::New,
            Command::FollowLink => Icon::Link,
            Command::Back => Icon::Back,
            Command::Forward => Icon::Forward,
            Command::NextTab => Icon::Next,
            Command::PrevTab => Icon::Previous,
            Command::CloseTab | Command::ClosePane => Icon::Close,
            Command::SplitPane => Icon::Panel,
            Command::OtherPane => Icon::Next,
            Command::Save => Icon::Save,
            Command::ClearHighlight | Command::ClearOutput | Command::ClearAllOutput => {
                Icon::Eraser
            }
            Command::AllCommands => Icon::List,
            Command::Settings => Icon::Gear,
            Command::ToggleFullscreen => Icon::Window,
            Command::Terminal => Icon::Terminal,
            Command::SyncStart | Command::SyncStartNear => Icon::Sync,
            Command::SyncJoin => Icon::Link,
            Command::SyncJoinFolder => Icon::FolderOpen,
            Command::SyncCode => Icon::Key,
            Command::SyncStop => Icon::Stop,
            Command::Quit => Icon::Quit,
        }
    }
}

fn group_icon(group: char) -> Icon {
    match group {
        'a' => Icon::Agent,
        'n' => Icon::Note,
        'r' => Icon::Play,
        't' => Icon::Toggle,
        'w' => Icon::Window,
        'y' => Icon::Sync,
        _ => Icon::None,
    }
}

pub struct CommandInfo {
    pub command: Command,
    pub name: &'static str,
    /// Other keys that run the command, shown beside the name.
    pub keys: &'static str,
    /// Space menu keys of the command: one key, or a group key and one key.
    /// [`NO_KEY`] marks a command that only the command list and the settings
    /// reach.
    pub menu_key: &'static str,
}

pub const NO_KEY: &str = "";

/// Space menu groups, each as its key and name. Less frequent actions go in a
/// group, so no key needs Shift.
pub const GROUPS: &[(char, &str)] = &[
    ('a', "Agent"),
    ('n', "Note"),
    ('r', "Run"),
    ('t', "Toggle"),
    ('w', "Window"),
    ('y', "Sync"),
];

/// Returns the command name without its group prefix, for a list under the
/// group title.
fn short(name: &str) -> String {
    let Some((_, rest)) = name.split_once(": ") else {
        return name.to_owned();
    };
    let mut letters = rest.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => name.to_owned(),
    }
}

const fn info(
    command: Command,
    menu_key: &'static str,
    name: &'static str,
    keys: &'static str,
) -> CommandInfo {
    CommandInfo {
        command,
        name,
        keys,
        menu_key,
    }
}

/// All commands, in the order of the Space menu and the command palette.
pub const COMMANDS: &[CommandInfo] = &[
    info(Command::FindNote, "f", "Find note", "Ctrl-P"),
    info(Command::SearchNotes, "s", "Search notes", ""),
    info(Command::ManageNotes, "g", "Notes and folders", ""),
    // The user writes a label with this mark.
    info(Command::AllLabels, "#", "Labels", ""),
    info(Command::Outline, "h", "Headings", ""),
    info(Command::Backlinks, "b", "Backlinks", ""),
    info(Command::FollowLink, "l", "Follow link", "Enter, gd"),
    info(Command::Back, "o", "Back", "Ctrl-O"),
    info(Command::Forward, "i", "Forward", "Ctrl-I"),
    info(Command::DailyNote, "d", "Today's note", ""),
    info(Command::Capture, "c", "Capture to inbox", ""),
    info(Command::ToggleCheckbox, "x", "Tick checkbox", ""),
    info(Command::TogglePanel, "e", "Side panel", ""),
    info(Command::Vaults, "v", "Vaults", ""),
    info(Command::CloseTab, "q", "Close tab", ":q"),
    info(Command::ClearHighlight, "/", "Clear highlight", ":noh"),
    info(Command::Reference, "?", "Writing reference", ""),
    info(Command::AllCommands, "p", "Commands", ""),
    info(Command::Settings, ",", "Settings", ""),
    info(Command::Agent, "aa", "Agent: talk", ""),
    info(Command::HideAgent, "ah", "Agent: hide panel", ""),
    info(Command::StopAgent, "ae", "Agent: end session", ""),
    info(
        Command::NewConversation,
        "an",
        "Agent: new conversation",
        "",
    ),
    info(Command::UndoOthers, "au", "Agent: undo their change", ""),
    info(Command::TheirChanges, "aw", "Agent: what they changed", ""),
    info(Command::ChooseAgent, "ac", "Agent: choose agent", ""),
    info(Command::ChooseModel, "am", "Agent: model", ""),
    info(Command::AgentOptions, "ao", "Agent: options", ""),
    // Note actions use the same letters as the Ctrl keys of the note list.
    info(Command::NewNote, "nn", "Note: new", ""),
    info(Command::RenameNote, "nr", "Note: rename", ""),
    info(Command::MoveNote, "nm", "Note: move", ""),
    info(Command::Labels, "nl", "Note: labels", ""),
    info(Command::DeleteNote, "nd", "Note: delete", ""),
    info(Command::History, "nh", "Note: history", ""),
    info(Command::ExportPdf, "ne", "Note: export PDF", ""),
    // Not "trash", because beside "delete" it reads as an action on the note.
    info(Command::Trash, "nt", "Note: deleted notes", ""),
    info(Command::RunBlock, "rr", "Run: block", ""),
    info(Command::RunAll, "ra", "Run: all blocks", ""),
    info(Command::StopRun, "rs", "Run: stop", ""),
    info(Command::RestartKernel, "rt", "Run: restart", ""),
    info(Command::OpenOutput, "ro", "Run: open output in browser", ""),
    info(Command::IntoOutput, "ri", "Run: into output", ""),
    info(
        Command::ToggleBlockOutput,
        "rk",
        "Run: keep this output",
        "",
    ),
    info(Command::ClearOutput, "rc", "Run: clear output", ""),
    info(Command::ClearAllOutput, "rx", "Run: clear all output", ""),
    info(Command::Problems, "rp", "Run: problems", "]d [d"),
    info(
        Command::ToggleRendered,
        "tm",
        "Toggle: rendered Markdown",
        "",
    ),
    info(Command::TogglePreview, "tv", "Toggle: Typst preview", ""),
    info(
        Command::ToggleFetchPackages,
        "tp",
        "Toggle: fetch Typst packages",
        "",
    ),
    info(Command::ToggleNumbers, "tn", "Toggle: line numbers", ""),
    info(
        Command::ToggleSpelling,
        "ts",
        "Toggle: spell check",
        "z= ]s zg",
    ),
    info(Command::ToggleSuggestions, "ta", "Toggle: suggestions", ""),
    info(Command::ToggleChecking, "tc", "Toggle: code checking", ""),
    info(Command::ToggleAutocorrect, "to", "Toggle: autocorrect", ""),
    info(Command::ToggleAutosave, "tw", "Toggle: autosave", ""),
    info(Command::ToggleKeepOutput, "tk", "Toggle: keep output", ""),
    info(Command::ToggleRunOnOpen, "tr", "Toggle: run on open", ""),
    info(
        Command::ToggleSmoothScroll,
        "tg",
        "Toggle: smooth scrolling",
        "",
    ),
    info(Command::NextTab, "wn", "Window: next tab", "gt, Ctrl-Tab"),
    info(
        Command::PrevTab,
        "wp",
        "Window: previous tab",
        "gT, Ctrl-Shift-Tab",
    ),
    info(
        Command::ToggleFullscreen,
        "wf",
        "Window: full screen",
        "F11",
    ),
    info(Command::SplitPane, "ws", "Window: split", "Ctrl-W v"),
    info(Command::OtherPane, "wo", "Window: other pane", "Ctrl-W w"),
    info(Command::ClosePane, "wc", "Window: close pane", "Ctrl-W c"),
    info(Command::Terminal, "wt", "Window: terminal", ""),
    info(Command::Save, "ww", "Window: save", ":w"),
    info(Command::Quit, "wq", "Window: quit", ":qa"),
    info(Command::SyncStartNear, "yn", "Sync: start nearby", ""),
    info(Command::SyncStart, "ys", "Sync: start with a relay", ""),
    info(Command::SyncJoin, "yj", "Sync: join", ""),
    info(Command::SyncJoinFolder, "yf", "Sync: join in a folder", ""),
    info(Command::SyncCode, "yc", "Sync: pairing code", ""),
    info(Command::SyncStop, "yx", "Sync: stop", ""),
];

impl Command {
    /// Returns the kebab-case id of the command for the settings, for example
    /// `find-note`.
    pub fn id(self) -> String {
        let mut id = String::new();
        for c in format!("{self:?}").chars() {
            if c.is_uppercase() && !id.is_empty() {
                id.push('-');
            }
            id.extend(c.to_lowercase());
        }
        id
    }

    /// Returns the command whose [`Command::id`] is `id`.
    pub fn named(id: &str) -> Option<Command> {
        let known = COMMANDS.iter().map(|info| info.command);
        known.into_iter().find(|command| command.id() == id)
    }
}

/// Action of a Space menu key: a built-in command, or a vault command by its
/// index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    Command(Command),
    Custom(usize),
}

/// One line of the Space menu.
pub struct MenuEntry {
    /// Keys to press, as the menu shows them.
    pub key: String,
    pub label: String,
    /// True if the entry opens a group and does no action.
    pub group: bool,
    pub icon: Icon,
    /// Current state of an on/off item, or `None` for other items.
    pub on: Option<bool>,
}

/// Result of a key press on the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    /// Group opened by the key. The menu shows the items of the group.
    Opened,
    Does(Bound),
}

/// The Space menu: quick actions on one or two keys.
pub struct Menu {
    /// Title of the current view: the menu or the open group.
    pub title: String,
    pub entries: Vec<MenuEntry>,
    /// Full keys, each with its action.
    bound: Vec<(String, Bound)>,
    /// Names of the vault commands.
    custom: Vec<String>,
    group: Option<char>,
    /// Current state of each on/off item.
    states: Vec<(Command, bool)>,
}

/// Returns true if one key sequence is a prefix of the other.
fn clash(one: &str, other: &str) -> bool {
    one.starts_with(other) || other.starts_with(one)
}

/// Returns the display text of menu keys, for example `Space a u`.
pub fn spoken(keys: &str) -> String {
    let mut said = "Space".to_owned();
    for key in keys.chars() {
        said.push(' ');
        said.push(key);
    }
    said
}

impl Menu {
    /// Returns the default menu.
    pub fn new() -> Self {
        Self::with(&BTreeMap::new(), &[])
    }

    /// Returns the menu for a vault, with `custom` commands and the key changes
    /// in `keys`, by command name. A key given to another command leaves its
    /// old command, and each command has at most one key.
    pub fn with(keys: &BTreeMap<String, String>, custom: &[Custom]) -> Self {
        let typed = |key: char| !key.is_control() && !key.is_whitespace();
        let valid = |key: &str| {
            let mut chars = key.chars();
            match (chars.next(), chars.next(), chars.next()) {
                // Digit keys are for tabs.
                (Some(one), None, _) => typed(one) && !one.is_ascii_digit(),
                (Some(group), Some(one), None) => {
                    GROUPS.iter().any(|(has, _)| *has == group) && typed(one)
                }
                _ => false,
            }
        };
        let taken =
            |key: &str, bound: &[(String, Bound)]| bound.iter().any(|(has, _)| clash(has, key));
        let moved =
            |does: Bound, bound: &[(String, Bound)]| bound.iter().any(|(_, has)| *has == does);
        let mut bound: Vec<(String, Bound)> = Vec::new();
        for (key, name) in keys {
            let named = Command::named(name).map(Bound::Command).or_else(|| {
                let own = custom
                    .iter()
                    .position(|own| own.name.eq_ignore_ascii_case(name));
                own.map(Bound::Custom)
            });
            if let Some(does) = named.filter(|_| valid(key) && !taken(key, &bound)) {
                bound.push((key.clone(), does));
            }
        }
        // A built-in command keeps its default key unless `keys` reassigns that
        // key or the command.
        for info in COMMANDS.iter().filter(|info| info.menu_key != NO_KEY) {
            let does = Bound::Command(info.command);
            if !moved(does, &bound) && !taken(info.menu_key, &bound) {
                bound.push((info.menu_key.to_owned(), does));
            }
        }
        for (index, own) in custom.iter().enumerate() {
            let does = Bound::Custom(index);
            if valid(&own.key) && !moved(does, &bound) && !taken(&own.key, &bound) {
                bound.push((own.key.clone(), does));
            }
        }
        let mut menu = Menu {
            title: String::new(),
            entries: Vec::new(),
            bound,
            custom: custom.iter().map(|own| own.name.clone()).collect(),
            group: None,
            states: Vec::new(),
        };
        menu.list();
        menu
    }

    /// Returns the menu with the current state of each on/off item.
    pub fn showing(mut self, states: Vec<(Command, bool)>) -> Self {
        self.states = states;
        self.list();
        self
    }

    /// Lists the keys at the current menu level, the menu or the open group.
    /// Built-in commands come first, groups next, vault commands last.
    fn list(&mut self) {
        let group = self.group;
        // The key to show for a full key, if that key is at this level.
        let here = |keys: &str| {
            let mut chars = keys.chars();
            match (group, chars.next(), chars.next()) {
                (None, Some(one), None) => Some(one),
                (Some(group), Some(first), Some(one)) if first == group => Some(one),
                _ => None,
            }
        };
        let keys_of = |does: Bound| {
            let has = self.bound.iter().filter(move |(_, has)| *has == does);
            has.filter_map(|(keys, _)| here(keys))
                .collect::<Vec<char>>()
        };
        let entry = |key: char, label: &str, icon: Icon| MenuEntry {
            key: key.to_string(),
            label: label.to_owned(),
            group: false,
            icon,
            on: None,
        };
        let mut entries = Vec::new();
        for info in COMMANDS {
            let now = self
                .states
                .iter()
                .find(|(command, _)| *command == info.command);
            let on = now.map(|(_, on)| *on);
            for key in keys_of(Bound::Command(info.command)) {
                let icon = info.command.icon();
                let listed = match group {
                    Some(_) => entry(key, &short(info.name), icon),
                    None => entry(key, info.name, icon),
                };
                entries.push(MenuEntry { on, ..listed });
            }
        }
        if group.is_none() {
            for (key, name) in GROUPS {
                let inside = |(keys, _): &(String, Bound)| {
                    keys.chars().count() == 2 && keys.starts_with(*key)
                };
                if self.bound.iter().any(inside) {
                    entries.push(MenuEntry {
                        key: key.to_string(),
                        label: format!("{name} \u{2026}"),
                        group: true,
                        icon: group_icon(*key),
                        on: None,
                    });
                }
            }
        }
        for (index, name) in self.custom.iter().enumerate() {
            for key in keys_of(Bound::Custom(index)) {
                entries.push(entry(key, name, Icon::Terminal));
            }
        }
        if group.is_none() {
            entries.push(MenuEntry {
                key: "1-9".to_owned(),
                label: "Go to tab".to_owned(),
                group: false,
                icon: Icon::Tabs,
                on: None,
            });
        }
        self.title = match group {
            Some(group) => {
                let named = GROUPS.iter().find(|(key, _)| *key == group);
                named.map_or(String::new(), |(_, name)| (*name).to_owned())
            }
            // The root menu has no title.
            None => String::new(),
        };
        self.entries = entries;
    }

    /// Returns true if the menu shows its root items, not a group.
    pub fn at_root(&self) -> bool {
        self.group.is_none()
    }

    /// Presses a key at the current menu level. A group key opens the group,
    /// and an unbound key returns `None`.
    pub fn press(&mut self, key: char) -> Option<Pressed> {
        match self.group {
            Some(group) => self.bound(&format!("{group}{key}")).map(Pressed::Does),
            None => {
                if let Some(does) = self.bound(&key.to_string()) {
                    return Some(Pressed::Does(does));
                }
                let inside = self
                    .entries
                    .iter()
                    .any(|entry| entry.group && entry.key.chars().eq([key]));
                inside.then(|| {
                    self.group = Some(key);
                    self.list();
                    Pressed::Opened
                })
            }
        }
    }

    /// Returns from a group to the root menu.
    pub fn back(&mut self) {
        self.group = None;
        self.list();
    }

    /// Returns the action of the full keys `keys` in this menu.
    pub fn bound(&self, keys: &str) -> Option<Bound> {
        let found = self.bound.iter().find(|(has, _)| has == keys);
        found.map(|(_, does)| *does)
    }

    /// Returns the built-in command that `keys` runs from this menu.
    pub fn command_for(&self, keys: &str) -> Option<Command> {
        match self.bound(keys)? {
            Bound::Command(command) => Some(command),
            Bound::Custom(_) => None,
        }
    }

    /// Returns the keys that run `does` from this menu, if any.
    pub fn key_of(&self, does: Bound) -> Option<&str> {
        let found = self.bound.iter().find(|(_, has)| *has == does);
        found.map(|(keys, _)| keys.as_str())
    }
}

impl Default for Menu {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(menu: &Menu) -> Vec<(&str, &str)> {
        menu.entries
            .iter()
            .map(|entry| (entry.key.as_str(), entry.label.as_str()))
            .collect()
    }

    #[test]
    fn keys_can_be_changed_and_given_to_a_vaults_own_commands() {
        assert_eq!(Command::FindNote.id(), "find-note");
        assert_eq!(Command::ToggleBlockOutput.id(), "toggle-block-output");
        assert_eq!(Command::named("run-all"), Some(Command::RunAll));
        assert_eq!(Command::named("no-such"), None);
        let mut ids: Vec<String> = COMMANDS.iter().map(|info| info.command.id()).collect();
        let total = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), total);

        let own = |name: &str, key: &str| Custom {
            name: name.to_owned(),
            key: key.to_owned(),
            run: "true".to_owned(),
            ..Custom::default()
        };
        let custom = [
            own("Count words", "W"),
            own("Tidy", "f"),
            own("No key", ""),
            own("Ask", "ak"),
        ];
        let keys = BTreeMap::from([
            ("x".to_owned(), "find-note".to_owned()),
            ("rt".to_owned(), "trash".to_owned()),
            ("u".to_owned(), "undo-others".to_owned()),
            ("Z".to_owned(), "count words".to_owned()),
            ("y".to_owned(), "no-such-command".to_owned()),
            ("too long".to_owned(), "quit".to_owned()),
            ("zz".to_owned(), "quit".to_owned()),
            ("7".to_owned(), "quit".to_owned()),
        ]);
        let menu = Menu::with(&keys, &custom);
        assert_eq!(menu.bound("x"), Some(Bound::Command(Command::FindNote)));
        assert_eq!(menu.key_of(Bound::Command(Command::ToggleCheckbox)), None);
        assert_eq!(menu.bound("rt"), Some(Bound::Command(Command::Trash)));
        assert_eq!(menu.bound("nt"), None, "it has the key it was given only");
        assert_eq!(menu.key_of(Bound::Command(Command::UndoOthers)), Some("u"));
        assert_eq!(menu.key_of(Bound::Command(Command::Quit)), Some("wq"));
        assert_eq!(menu.bound("Z"), Some(Bound::Custom(0)));
        assert_eq!(menu.bound("W"), None);
        assert_eq!(menu.bound("f"), Some(Bound::Custom(1)));
        assert_eq!(menu.key_of(Bound::Custom(2)), None);
        assert_eq!(menu.bound("ak"), Some(Bound::Custom(3)));
        let listed = shown(&menu);
        assert!(listed.contains(&("x", "Find note")));
        assert!(listed.contains(&("Z", "Count words")) && listed.contains(&("f", "Tidy")));
        assert!(!listed.iter().any(|(_, label)| *label == "No key"));
        assert!(
            !listed.iter().any(|(_, label)| *label == "Ask"),
            "in a group"
        );
        let clash = [own("Mine", "s"), own("Other", "a")];
        let menu = Menu::with(&BTreeMap::new(), &clash);
        assert_eq!(menu.bound("s"), Some(Bound::Command(Command::SearchNotes)));
        assert_eq!(menu.bound("a"), None);
        assert_eq!(menu.bound("aa"), Some(Bound::Command(Command::Agent)));
        let given = BTreeMap::from([("a".to_owned(), "agent".to_owned())]);
        let menu = Menu::with(&given, &[]);
        assert_eq!(menu.bound("a"), Some(Bound::Command(Command::Agent)));
        assert_eq!(menu.key_of(Bound::Command(Command::HideAgent)), None);
        let listed = shown(&menu);
        assert!(listed.contains(&("a", "Agent: talk")), "by its whole name");
        assert!(!listed.iter().any(|(_, label)| *label == "Agent \u{2026}"));
        assert_eq!(spoken("au"), "Space a u");
    }

    #[test]
    fn a_group_is_gone_into_by_its_key() {
        let mut menu = Menu::new();
        assert!(menu.at_root() && menu.title.is_empty());
        let listed = shown(&menu);
        assert!(listed.contains(&("f", "Find note")));
        assert!(listed.contains(&("a", "Agent \u{2026}")));
        assert!(
            !listed.iter().any(|(_, label)| *label == "Agent: talk"),
            "what is in a group is not on the menu itself"
        );

        assert_eq!(menu.press('a'), Some(Pressed::Opened));
        assert!(!menu.at_root());
        assert_eq!(menu.title, "Agent");
        let listed = shown(&menu);
        assert_eq!(listed[0], ("a", "Talk"));
        assert!(listed.contains(&("e", "End session")));
        assert!(!listed.iter().any(|(key, _)| *key == "1-9"));
        assert_eq!(
            menu.press('u'),
            Some(Pressed::Does(Bound::Command(Command::UndoOthers)))
        );
        assert_eq!(menu.press('f'), None);
        menu.back();
        assert_eq!(
            menu.press('f'),
            Some(Pressed::Does(Bound::Command(Command::FindNote)))
        );
        assert_eq!(menu.press('Z'), None);
    }

    #[test]
    fn menu_keys_are_unique_and_need_no_shift() {
        let keys: Vec<&str> = COMMANDS
            .iter()
            .map(|info| info.menu_key)
            .filter(|key| *key != NO_KEY)
            .collect();
        assert!(Menu::new().command_for(NO_KEY).is_none());
        for (at, key) in keys.iter().enumerate() {
            assert!(
                !keys[..at].iter().any(|other| clash(other, key)),
                "{key} is on the way to another key, or the same"
            );
            assert!(
                !key.chars().any(|c| c.is_uppercase() || c.is_ascii_digit()),
                "{key}: no capitals, and digits pick tabs"
            );
            let group = key.chars().count() == 2;
            assert!(
                !group || GROUPS.iter().any(|(has, _)| key.starts_with(*has)),
                "{key} is in no group"
            );
        }
        assert_eq!(keys.len(), COMMANDS.len());
    }
}
