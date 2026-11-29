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
    /// Put the note being shown in another folder.
    MoveNote,
    /// The notes that have been deleted, to bring one back.
    Trash,
    /// Talk to an agent, in a panel beside the note.
    Agent,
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
    /// The key that runs it from the Space menu; [`NO_KEY`] for one that is
    /// reached from the list of all commands and from the settings.
    pub menu_key: char,
}

/// The menu key of a command that is not on the Space menu.
pub const NO_KEY: char = '\0';

const fn info(
    command: Command,
    menu_key: char,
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
    info(Command::FindNote, 'f', "Find or create a note", "Ctrl-P"),
    info(Command::NewNote, '+', "New note from a preset", ""),
    info(Command::ManageNotes, 'g', "All notes and folders", ""),
    info(Command::MoveNote, 'M', "Move this note to a folder", ""),
    info(Command::Trash, NO_KEY, "Deleted notes: bring one back", ""),
    info(Command::SearchNotes, 's', "Search in all notes", ""),
    info(Command::Agent, 'A', "Talk to an agent", ""),
    info(
        Command::UndoOthers,
        'u',
        "Undo what another writer just changed here",
        "",
    ),
    info(
        Command::HideAgent,
        NO_KEY,
        "Hide the agent's panel, or show it",
        "",
    ),
    info(Command::StopAgent, NO_KEY, "End the agent's session", ""),
    info(Command::Outline, 'h', "Go to a heading", ""),
    info(Command::Labels, 't', "Labels on this note", ""),
    info(Command::Backlinks, 'b', "Notes that link here", ""),
    info(Command::DailyNote, 'd', "Open today's note", ""),
    info(Command::Capture, 'c', "Capture a thought to the inbox", ""),
    info(
        Command::ToggleCheckbox,
        'x',
        "Tick or untick a checkbox",
        "",
    ),
    info(Command::RunBlock, 'r', "Run the code block here", ""),
    info(Command::RunAll, 'R', "Run every code block in the note", ""),
    info(Command::StopRun, 'k', "Stop the code that is running", ""),
    info(
        Command::ToggleBlockOutput,
        'K',
        "Keep this block's output in the note, or not",
        "",
    ),
    info(
        Command::Problems,
        '!',
        "Problems found in the code",
        "]d [d",
    ),
    info(Command::TogglePanel, 'e', "Show or hide the side panel", ""),
    info(
        Command::ToggleRendered,
        'm',
        "Rendered Markdown on or off",
        "",
    ),
    info(Command::TogglePreview, 'v', "Typst preview on or off", ""),
    info(
        Command::ToggleNumbers,
        '#',
        "Line numbers on, relative or off",
        "",
    ),
    info(
        Command::ToggleSpelling,
        'z',
        "Spell check on or off",
        "z= ]s zg",
    ),
    info(
        Command::ToggleSuggestions,
        'a',
        "Typing suggestions on or off",
        "",
    ),
    info(
        Command::Reference,
        '?',
        "How to write formatting and math",
        "",
    ),
    info(
        Command::ToggleChecking,
        NO_KEY,
        "Checking of code on or off",
        "",
    ),
    info(
        Command::ToggleAutocorrect,
        NO_KEY,
        "Correcting spelling while typing on or off",
        "",
    ),
    info(
        Command::ToggleKeepOutput,
        NO_KEY,
        "Output kept in the note, or only shown",
        "",
    ),
    info(
        Command::ToggleRunOnOpen,
        NO_KEY,
        "Running code when a note opens on or off",
        "",
    ),
    info(
        Command::FollowLink,
        'l',
        "Follow link under cursor",
        "Enter, gd",
    ),
    info(Command::Back, 'o', "Go back", "Ctrl-O"),
    info(Command::Forward, 'i', "Go forward", "Ctrl-I"),
    info(Command::NextTab, 'n', "Next tab", "gt, Ctrl-Tab"),
    info(Command::PrevTab, 'N', "Previous tab", "gT, Ctrl-Shift-Tab"),
    info(Command::CloseTab, 'q', "Close this tab", ":q"),
    info(Command::Save, 'w', "Write to disk now", ":w"),
    info(
        Command::ClearHighlight,
        '/',
        "Clear search highlight",
        ":noh",
    ),
    info(Command::AllCommands, 'p', "All commands", ""),
    info(Command::Settings, ',', "Settings", ""),
    info(Command::Quit, 'Q', "Quit", ":qa"),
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
}

/// The menu that Space opens: quick actions, each one key away.
pub struct Menu {
    pub entries: Vec<MenuEntry>,
    bound: Vec<(char, Bound)>,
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
    /// given another key has that one only.
    pub fn with(keys: &BTreeMap<String, String>, custom: &[Custom]) -> Self {
        let one = |key: &str| {
            let mut chars = key.chars();
            chars
                .next()
                .filter(|key| chars.next().is_none() && !key.is_ascii_digit())
        };
        let mut bound: Vec<(char, Bound)> = Vec::new();
        for (key, name) in keys {
            let named = Command::named(name).map(Bound::Command).or_else(|| {
                let own = custom
                    .iter()
                    .position(|own| own.name.eq_ignore_ascii_case(name));
                own.map(Bound::Custom)
            });
            if let (Some(key), Some(does)) = (one(key), named) {
                bound.push((key, does));
            }
        }
        let moved =
            |does: Bound, bound: &[(char, Bound)]| bound.iter().any(|(_, has)| *has == does);
        let taken = |key: char, bound: &[(char, Bound)]| bound.iter().any(|(has, _)| *has == key);
        // What comes with folio keeps its key unless that was given away.
        for info in COMMANDS.iter().filter(|info| info.menu_key != NO_KEY) {
            let does = Bound::Command(info.command);
            if !moved(does, &bound) && !taken(info.menu_key, &bound) {
                bound.push((info.menu_key, does));
            }
        }
        for (index, own) in custom.iter().enumerate() {
            let does = Bound::Custom(index);
            if let Some(key) =
                one(&own.key).filter(|key| !moved(does, &bound) && !taken(*key, &bound))
            {
                bound.push((key, does));
            }
        }
        // Listed as the commands are: those that come with folio, then the
        // vault's own.
        let key_of = |does: Bound| {
            bound
                .iter()
                .find(|(_, has)| *has == does)
                .map(|(key, _)| *key)
        };
        let mut entries = Vec::new();
        for info in COMMANDS {
            if let Some(key) = key_of(Bound::Command(info.command)) {
                entries.push(MenuEntry {
                    key: key.to_string(),
                    label: info.name.to_owned(),
                });
            }
        }
        for (index, own) in custom.iter().enumerate() {
            if let Some(key) = key_of(Bound::Custom(index)) {
                entries.push(MenuEntry {
                    key: key.to_string(),
                    label: own.name.clone(),
                });
            }
        }
        entries.push(MenuEntry {
            key: "1-9".to_owned(),
            label: "Go to tab".to_owned(),
        });
        Menu { entries, bound }
    }

    /// What a key does in this menu.
    pub fn bound(&self, key: char) -> Option<Bound> {
        let found = self.bound.iter().find(|(has, _)| *has == key);
        found.map(|(_, does)| *does)
    }

    /// The command that comes with folio that a key runs from this menu.
    pub fn command_for(&self, key: char) -> Option<Command> {
        match self.bound(key)? {
            Bound::Command(command) => Some(command),
            Bound::Custom(_) => None,
        }
    }

    /// The key that runs a command from this menu, if it has one.
    pub fn key_of(&self, does: Bound) -> Option<char> {
        let found = self.bound.iter().find(|(_, has)| *has == does);
        found.map(|(key, _)| *key)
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
        let custom = [own("Count words", "W"), own("Tidy", "f"), own("No key", "")];
        let keys = BTreeMap::from([
            // `x` finds a note; what had `x` has no key, and `f` is free.
            ("x".to_owned(), "find-note".to_owned()),
            // A command without a key in the menu can be given one.
            ("T".to_owned(), "trash".to_owned()),
            ("Z".to_owned(), "count words".to_owned()),
            // What means nothing changes nothing.
            ("y".to_owned(), "no-such-command".to_owned()),
            ("too long".to_owned(), "quit".to_owned()),
        ]);
        let menu = Menu::with(&keys, &custom);
        assert_eq!(menu.bound('x'), Some(Bound::Command(Command::FindNote)));
        assert_eq!(menu.key_of(Bound::Command(Command::ToggleCheckbox)), None);
        assert_eq!(menu.bound('T'), Some(Bound::Command(Command::Trash)));
        // The vault's own: one moved, one on the key it asked for (which
        // was free), one without.
        assert_eq!(menu.bound('Z'), Some(Bound::Custom(0)));
        assert_eq!(menu.bound('W'), None);
        assert_eq!(menu.bound('f'), Some(Bound::Custom(1)));
        assert_eq!(menu.key_of(Bound::Custom(2)), None);
        assert_eq!(menu.bound('Q'), Some(Bound::Command(Command::Quit)));
        let shown: Vec<(&str, &str)> = menu
            .entries
            .iter()
            .map(|entry| (entry.key.as_str(), entry.label.as_str()))
            .collect();
        assert!(shown.contains(&("x", "Find or create a note")));
        assert!(shown.contains(&("Z", "Count words")) && shown.contains(&("f", "Tidy")));
        assert!(!shown.iter().any(|(_, label)| *label == "No key"));
        // A command that asks for a key that is taken does without.
        let clash = [own("Mine", "s")];
        assert_eq!(
            Menu::with(&BTreeMap::new(), &clash).bound('s'),
            Some(Bound::Command(Command::SearchNotes))
        );
    }

    #[test]
    fn menu_keys_are_unique() {
        let mut keys: Vec<char> = COMMANDS
            .iter()
            .map(|info| info.menu_key)
            .filter(|key| *key != NO_KEY)
            .collect();
        assert!(Menu::new().command_for(NO_KEY).is_none());
        keys.sort_unstable();
        let total = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), total);
        assert!(
            keys.iter().all(|key| !key.is_ascii_digit()),
            "digits pick tabs"
        );
    }
}
