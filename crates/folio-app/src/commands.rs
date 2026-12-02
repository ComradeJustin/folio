//! The things the application can be asked to do, with the names and keys
//! they are shown under.

use std::collections::BTreeMap;

use crate::extend::Custom;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    FindNote,
    ManageNotes,
    /// Every label in the vault, to look after them.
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
    /// End what the note's code is running in, so that the next block
    /// starts afresh, with nothing defined.
    RestartKernel,
    /// Show what the block the cursor is in showed that can only be shown
    /// as HTML, in the system's browser.
    OpenOutput,
    /// Give the keys to what the block the cursor is in showed as HTML,
    /// where that is shown in the note as a page.
    IntoOutput,
    TogglePanel,
    ToggleRendered,
    TogglePreview,
    /// Whether a Typst package that is not on the machine is fetched.
    ToggleFetchPackages,
    ToggleNumbers,
    ToggleSpelling,
    ToggleSuggestions,
    Reference,
    /// What was found wrong with the note's code, to go to.
    Problems,
    ToggleChecking,
    ToggleAutocorrect,
    ToggleAutosave,
    /// Whether what code prints is written into the note, for every block
    /// that does not say for itself.
    ToggleKeepOutput,
    /// The same for the block the cursor is in, which then says so.
    ToggleBlockOutput,
    /// Take away what the block the cursor is in printed.
    ClearOutput,
    /// Take away what every block of the note printed.
    ClearAllOutput,
    ToggleRunOnOpen,
    ToggleSmoothScroll,
    /// The vaults there are: open another, or make one.
    Vaults,
    /// Put the note being shown in another folder.
    MoveNote,
    /// Give the note being shown another name.
    RenameNote,
    /// Delete the note being shown. It is kept in the trash.
    DeleteNote,
    /// The notes that have been deleted, to bring one back.
    Trash,
    /// What the note being shown was before, to bring that back.
    History,
    /// Write the PDF of the Typst note being shown, beside it.
    ExportPdf,
    /// Talk to an agent, in a panel beside the note.
    Agent,
    /// Say which agent is talked to.
    ChooseAgent,
    /// Say which model the agent answers with.
    ChooseModel,
    /// What else the agent lets be chosen about a session.
    AgentOptions,
    /// Put back what another writer (an agent, say) last changed here.
    UndoOthers,
    /// The notes that other writers have changed, wherever they are.
    TheirChanges,
    /// Put the agent's panel out of sight, or bring it back.
    HideAgent,
    /// End the agent's session.
    StopAgent,
    /// Put away what has been said with the agent, and start afresh.
    NewConversation,
    FollowLink,
    Back,
    Forward,
    NextTab,
    PrevTab,
    CloseTab,
    /// Show two notes side by side: the note being shown, twice, to begin
    /// with.
    SplitPane,
    /// Give the keys to the other of two panes.
    OtherPane,
    /// Close the pane that has the keys, where there are two.
    ClosePane,
    Save,
    ClearHighlight,
    AllCommands,
    Settings,
    /// The window over the whole screen, or back as it was.
    ToggleFullscreen,
    /// A shell in a pane of the window: open it, give it the keys, or put
    /// it out of sight.
    Terminal,
    /// Start syncing the vault with other machines, through a relay.
    SyncStart,
    /// Start syncing it with them without one: whenever they are on the
    /// same network, where they find each other.
    SyncStartNear,
    /// Join a vault from another machine, by its pairing code: in the vault
    /// that is open, which keeps what it has.
    SyncJoin,
    /// The same in a folder that is asked for, which is then gone to.
    SyncJoinFolder,
    /// The code that takes the vault to another machine; or, for a vault
    /// that is not synced, the ways to sync it.
    SyncCode,
    /// Stop syncing the vault on this machine. The notes stay.
    SyncStop,
    Quit,
}

/// What a thing is a picture of: a frontend that has small pictures for
/// things (a typeface of icons, say) shows one beside the name, so that a
/// list can be read at a glance. What picture, and whether any, is the
/// frontend's affair.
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
    /// How else to reach it, shown beside the name.
    pub keys: &'static str,
    /// The keys that run it from the Space menu: one key for what is on the
    /// menu itself, a group's key and then its own for what is in a group,
    /// and [`NO_KEY`] for one that is reached from the list of all commands
    /// and from the settings.
    pub menu_key: &'static str,
}

pub const NO_KEY: &str = "";

/// The groups of the Space menu: the key that opens each, and what it is
/// called. What is done less often is in a group, a second key away, so
/// that no key needs Shift held and the keys of a kind are found together.
pub const GROUPS: &[(char, &str)] = &[
    ('a', "Agent"),
    ('n', "Note"),
    ('r', "Run"),
    ('t', "Toggle"),
    ('w', "Window"),
    ('y', "Sync"),
];

/// What a command is called where it is listed in a group: its name
/// without the group's, which is said once, over the list.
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

/// Every command, in the order the Space menu and the palette list them.
pub const COMMANDS: &[CommandInfo] = &[
    info(Command::FindNote, "f", "Find note", "Ctrl-P"),
    info(Command::SearchNotes, "s", "Search notes", ""),
    info(Command::ManageNotes, "g", "Notes and folders", ""),
    // (A label is written with this mark.)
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
    // An agent.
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
    // Notes.
    // (What is done to a note has the same letter here, for the note being
    // shown, as it has with Ctrl in the list of notes, for any of them.)
    info(Command::NewNote, "nn", "Note: new", ""),
    info(Command::RenameNote, "nr", "Note: rename", ""),
    info(Command::MoveNote, "nm", "Note: move", ""),
    info(Command::Labels, "nl", "Note: labels", ""),
    info(Command::DeleteNote, "nd", "Note: delete", ""),
    info(Command::History, "nh", "Note: history", ""),
    info(Command::ExportPdf, "ne", "Note: export PDF", ""),
    // (Not "trash", which beside "delete" reads as something done to the
    // note.)
    info(Command::Trash, "nt", "Note: deleted notes", ""),
    // Code.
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
    // What can be switched on and off.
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
    // The window.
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
    // Other machines.
    info(Command::SyncStartNear, "yn", "Sync: start nearby", ""),
    info(Command::SyncStart, "ys", "Sync: start with a relay", ""),
    info(Command::SyncJoin, "yj", "Sync: join", ""),
    info(Command::SyncJoinFolder, "yf", "Sync: join in a folder", ""),
    info(Command::SyncCode, "yc", "Sync: pairing code", ""),
    info(Command::SyncStop, "yx", "Sync: stop", ""),
];

impl Command {
    /// A name for it that can be written down, in the settings: the
    /// command to find a note is `find-note`.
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

    /// The command of a name written that way.
    pub fn named(id: &str) -> Option<Command> {
        let known = COMMANDS.iter().map(|info| info.command);
        known.into_iter().find(|command| command.id() == id)
    }
}

/// What a key of the Space menu does: something that comes with folio, or
/// one of the vault's own commands, by where it is among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    Command(Command),
    Custom(usize),
}

/// One line of the Space menu.
pub struct MenuEntry {
    /// What to press, as shown.
    pub key: String,
    pub label: String,
    /// Whether it opens a group rather than doing something.
    pub group: bool,
    pub icon: Icon,
    /// For what switches something on and off: which it is now.
    pub on: Option<bool>,
}

/// What pressing a key of the menu came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    /// A group was gone into: the menu now shows what is in it.
    Opened,
    Does(Bound),
}

/// The menu that Space opens: quick actions, each a key or two away.
pub struct Menu {
    /// What is being shown: the menu, or the group that was gone into.
    pub title: String,
    pub entries: Vec<MenuEntry>,
    /// The keys, in full, and what each does.
    bound: Vec<(String, Bound)>,
    /// What the vault's own commands are called.
    custom: Vec<String>,
    group: Option<char>,
    /// What each thing that can be switched on and off is now.
    states: Vec<(Command, bool)>,
}

/// Whether one of two keys would be pressed on the way to the other: the
/// same key, or the key of a group and a key in it.
fn clash(one: &str, other: &str) -> bool {
    one.starts_with(other) || other.starts_with(one)
}

/// A key of the menu as it is said: `Space a u`.
pub fn spoken(keys: &str) -> String {
    let mut said = "Space".to_owned();
    for key in keys.chars() {
        said.push(' ');
        said.push(key);
    }
    said
}

impl Menu {
    /// The menu as it comes.
    pub fn new() -> Self {
        Self::with(&BTreeMap::new(), &[])
    }

    /// The menu for a vault: with its own commands, and with the keys it
    /// has changed. `keys` says what a key does, by the command's name (as
    /// [`Command::id`] gives it, or as one of `custom` is called); a key
    /// given to something else is taken from what had it, and a command
    /// given another key has that one only. A key is one character, or the
    /// key of a group and then one character.
    pub fn with(keys: &BTreeMap<String, String>, custom: &[Custom]) -> Self {
        let typed = |key: char| !key.is_control() && !key.is_whitespace();
        let valid = |key: &str| {
            let mut chars = key.chars();
            match (chars.next(), chars.next(), chars.next()) {
                // (Digits go to tabs.)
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
        // What comes with folio keeps its key unless that was given away.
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

    /// The same menu, saying of each thing that can be switched on and off
    /// which it is now.
    pub fn showing(mut self, states: Vec<(Command, bool)>) -> Self {
        self.states = states;
        self.list();
        self
    }

    /// List what there is to press where the menu now is: on the menu
    /// itself, or in the group that was gone into. Listed as the commands
    /// are: those that come with folio, then the groups, then the vault's
    /// own.
    fn list(&mut self) {
        let group = self.group;
        // The key to show for a key in full, if it is one of those here.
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
            // (What Space opens needs no name.)
            None => String::new(),
        };
        self.entries = entries;
    }

    /// Whether the menu is showing what it opened with, not a group.
    pub fn at_root(&self) -> bool {
        self.group.is_none()
    }

    /// Press a key where the menu now is. A group's key goes into the
    /// group; a key that means nothing here gives nothing.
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

    /// Come out of a group, to the menu as it opened.
    pub fn back(&mut self) {
        self.group = None;
        self.list();
    }

    /// What keys do in this menu: the keys in full, from Space on.
    pub fn bound(&self, keys: &str) -> Option<Bound> {
        let found = self.bound.iter().find(|(has, _)| has == keys);
        found.map(|(_, does)| *does)
    }

    /// The command that comes with folio that keys run from this menu.
    pub fn command_for(&self, keys: &str) -> Option<Command> {
        match self.bound(keys)? {
            Bound::Command(command) => Some(command),
            Bound::Custom(_) => None,
        }
    }

    /// The keys that run a command from this menu, if it has any.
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
        // Every command has a name of its own.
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
            // `x` finds a note; what had `x` has no key, and `f` is free.
            ("x".to_owned(), "find-note".to_owned()),
            // A command can be put in a group, or taken out of one.
            ("rt".to_owned(), "trash".to_owned()),
            ("u".to_owned(), "undo-others".to_owned()),
            ("Z".to_owned(), "count words".to_owned()),
            // What means nothing changes nothing.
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
        // The vault's own: one moved, one on the key it asked for (which
        // was free), one without, and one in a group.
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
        // A command that asks for a key that is taken does without; so
        // does one that asks for the key of a group.
        let clash = [own("Mine", "s"), own("Other", "a")];
        let menu = Menu::with(&BTreeMap::new(), &clash);
        assert_eq!(menu.bound("s"), Some(Bound::Command(Command::SearchNotes)));
        assert_eq!(menu.bound("a"), None);
        assert_eq!(menu.bound("aa"), Some(Bound::Command(Command::Agent)));
        // But the settings can give a group's key away, and what was in the
        // group is then reached by name.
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
        // A key that is not in the group is not one of the menu's either.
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
        // Every command that comes with folio can be reached by a key.
        assert_eq!(keys.len(), COMMANDS.len());
    }
}
