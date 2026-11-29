//! The things the application can be asked to do, with the names and keys
//! they are shown under.

use std::collections::BTreeMap;

use crate::extend::Custom;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    FindNote,
    ManageNotes,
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
    TogglePanel,
    ToggleRendered,
    TogglePreview,
    ToggleNumbers,
    ToggleSpelling,
    ToggleSuggestions,
    Reference,
    /// What was found wrong with the note's code, to go to.
    Problems,
    ToggleChecking,
    ToggleAutocorrect,
    /// Whether what code prints is written into the note, for every block
    /// that does not say for itself.
    ToggleKeepOutput,
    /// The same for the block the cursor is in, which then says so.
    ToggleBlockOutput,
    ToggleRunOnOpen,
    ToggleSmoothScroll,
    /// The vaults there are: open another, or make one.
    Vaults,
    /// Put the note being shown in another folder.
    MoveNote,
    /// The notes that have been deleted, to bring one back.
    Trash,
    /// Talk to an agent, in a panel beside the note.
    Agent,
    /// Say which agent is talked to.
    ChooseAgent,
    /// Put back what another writer (an agent, say) last changed here.
    UndoOthers,
    /// Put the agent's panel out of sight, or bring it back.
    HideAgent,
    /// End the agent's session.
    StopAgent,
    FollowLink,
    Back,
    Forward,
    NextTab,
    PrevTab,
    CloseTab,
    Save,
    ClearHighlight,
    AllCommands,
    Settings,
    Quit,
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

/// The menu key of a command that is not on the Space menu.
pub const NO_KEY: &str = "";

/// The groups of the Space menu: the key that opens each, and what it is
/// called. What is done less often is in a group, a second key away, so
/// that no key needs Shift held and the keys of a kind are found together.
pub const GROUPS: &[(char, &str)] = &[
    ('a', "Agent"),
    ('n', "Notes"),
    ('r', "Run code"),
    ('t', "Switch on or off"),
    ('w', "Window and tabs"),
];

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
    info(Command::FindNote, "f", "Find or create a note", "Ctrl-P"),
    info(Command::SearchNotes, "s", "Search in all notes", ""),
    info(Command::ManageNotes, "g", "All notes and folders", ""),
    info(Command::Outline, "h", "Go to a heading", ""),
    info(Command::Backlinks, "b", "Notes that link here", ""),
    info(
        Command::FollowLink,
        "l",
        "Follow link under cursor",
        "Enter, gd",
    ),
    info(Command::Back, "o", "Go back", "Ctrl-O"),
    info(Command::Forward, "i", "Go forward", "Ctrl-I"),
    info(Command::DailyNote, "d", "Open today's note", ""),
    info(Command::Capture, "c", "Capture a thought to the inbox", ""),
    info(
        Command::ToggleCheckbox,
        "x",
        "Tick or untick a checkbox",
        "",
    ),
    info(Command::TogglePanel, "e", "Show or hide the side panel", ""),
    info(
        Command::Vaults,
        "v",
        "Vaults: open another, or make one",
        "",
    ),
    info(Command::CloseTab, "q", "Close this tab", ":q"),
    info(
        Command::ClearHighlight,
        "/",
        "Clear search highlight",
        ":noh",
    ),
    info(
        Command::Reference,
        "?",
        "How to write formatting and math",
        "",
    ),
    info(Command::AllCommands, "p", "All commands", ""),
    info(Command::Settings, ",", "Settings", ""),
    // An agent.
    info(Command::Agent, "aa", "Talk to an agent", ""),
    info(
        Command::HideAgent,
        "ah",
        "Hide the agent's panel, or show it",
        "",
    ),
    info(Command::StopAgent, "ae", "End the agent's session", ""),
    info(
        Command::UndoOthers,
        "au",
        "Undo what another writer just changed here",
        "",
    ),
    info(Command::ChooseAgent, "ac", "Choose which agent", ""),
    // Notes.
    info(Command::NewNote, "nn", "New note from a preset", ""),
    info(Command::MoveNote, "nm", "Move this note to a folder", ""),
    info(Command::Labels, "nl", "Labels on this note", ""),
    info(Command::Trash, "nt", "Deleted notes: bring one back", ""),
    // Code.
    info(Command::RunBlock, "rr", "Run the code block here", ""),
    info(
        Command::RunAll,
        "ra",
        "Run every code block in the note",
        "",
    ),
    info(Command::StopRun, "rs", "Stop the code that is running", ""),
    info(
        Command::ToggleBlockOutput,
        "rk",
        "Keep this block's output in the note, or not",
        "",
    ),
    info(
        Command::Problems,
        "rp",
        "Problems found in the code",
        "]d [d",
    ),
    // What can be switched on and off.
    info(
        Command::ToggleRendered,
        "tm",
        "Rendered Markdown on or off",
        "",
    ),
    info(Command::TogglePreview, "tv", "Typst preview on or off", ""),
    info(
        Command::ToggleNumbers,
        "tn",
        "Line numbers on, relative or off",
        "",
    ),
    info(
        Command::ToggleSpelling,
        "ts",
        "Spell check on or off",
        "z= ]s zg",
    ),
    info(
        Command::ToggleSuggestions,
        "ta",
        "Typing suggestions on or off",
        "",
    ),
    info(
        Command::ToggleChecking,
        "tc",
        "Checking of code on or off",
        "",
    ),
    info(
        Command::ToggleAutocorrect,
        "to",
        "Correcting spelling while typing on or off",
        "",
    ),
    info(
        Command::ToggleKeepOutput,
        "tk",
        "Output kept in the note, or only shown",
        "",
    ),
    info(
        Command::ToggleRunOnOpen,
        "tr",
        "Running code when a note opens on or off",
        "",
    ),
    info(
        Command::ToggleSmoothScroll,
        "tg",
        "Gliding to where the view is going, or jumping",
        "",
    ),
    // The window.
    info(Command::NextTab, "wn", "Next tab", "gt, Ctrl-Tab"),
    info(Command::PrevTab, "wp", "Previous tab", "gT, Ctrl-Shift-Tab"),
    info(Command::Save, "ww", "Write to disk now", ":w"),
    info(Command::Quit, "wq", "Quit", ":qa"),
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
        };
        menu.list();
        menu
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
        let entry = |key: char, label: &str| MenuEntry {
            key: key.to_string(),
            label: label.to_owned(),
            group: false,
        };
        let mut entries = Vec::new();
        for info in COMMANDS {
            for key in keys_of(Bound::Command(info.command)) {
                entries.push(entry(key, info.name));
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
                    });
                }
            }
        }
        for (index, name) in self.custom.iter().enumerate() {
            for key in keys_of(Bound::Custom(index)) {
                entries.push(entry(key, name));
            }
        }
        if group.is_none() {
            entries.push(MenuEntry {
                key: "1-9".to_owned(),
                label: "Go to tab".to_owned(),
                group: false,
            });
        }
        self.title = match group {
            Some(group) => {
                let named = GROUPS.iter().find(|(key, _)| *key == group);
                named.map_or(String::new(), |(_, name)| (*name).to_owned())
            }
            None => "Quick actions".to_owned(),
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
        assert!(listed.contains(&("x", "Find or create a note")));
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
        assert!(
            !shown(&menu)
                .iter()
                .any(|(_, label)| label.starts_with("Agent"))
        );
        assert_eq!(spoken("au"), "Space a u");
    }

    #[test]
    fn a_group_is_gone_into_by_its_key() {
        let mut menu = Menu::new();
        assert!(menu.at_root() && menu.title == "Quick actions");
        let listed = shown(&menu);
        assert!(listed.contains(&("f", "Find or create a note")));
        assert!(listed.contains(&("a", "Agent \u{2026}")));
        assert!(
            !listed.iter().any(|(_, label)| *label == "Talk to an agent"),
            "what is in a group is not on the menu itself"
        );

        assert_eq!(menu.press('a'), Some(Pressed::Opened));
        assert!(!menu.at_root());
        assert_eq!(menu.title, "Agent");
        let listed = shown(&menu);
        assert_eq!(listed[0], ("a", "Talk to an agent"));
        assert!(listed.contains(&("e", "End the agent's session")));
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
