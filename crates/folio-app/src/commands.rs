//! The things the application can be asked to do, with the names and keys
//! they are shown under.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    FindNote,
    SearchNotes,
    Backlinks,
    AllCommands,
    FollowLink,
    Back,
    Forward,
    NextTab,
    PrevTab,
    CloseTab,
    Save,
    ClearHighlight,
    Quit,
}

pub struct CommandInfo {
    pub command: Command,
    pub name: &'static str,
    /// How else to reach it, shown beside the name.
    pub keys: &'static str,
    /// The key that runs it from the Space menu.
    pub menu_key: char,
}

/// Every command, in the order the Space menu and the palette list them.
pub const COMMANDS: &[CommandInfo] = &[
    CommandInfo {
        command: Command::FindNote,
        name: "Find or create a note",
        keys: "Ctrl-P",
        menu_key: 'f',
    },
    CommandInfo {
        command: Command::SearchNotes,
        name: "Search in all notes",
        keys: ":grep",
        menu_key: 's',
    },
    CommandInfo {
        command: Command::Backlinks,
        name: "Notes that link here",
        keys: "",
        menu_key: 'b',
    },
    CommandInfo {
        command: Command::FollowLink,
        name: "Follow link under cursor",
        keys: "Enter, gd",
        menu_key: 'l',
    },
    CommandInfo {
        command: Command::Back,
        name: "Go back",
        keys: "Ctrl-O",
        menu_key: 'o',
    },
    CommandInfo {
        command: Command::Forward,
        name: "Go forward",
        keys: "Ctrl-I",
        menu_key: 'i',
    },
    CommandInfo {
        command: Command::NextTab,
        name: "Next tab",
        keys: "gt, Ctrl-Tab",
        menu_key: 'n',
    },
    CommandInfo {
        command: Command::PrevTab,
        name: "Previous tab",
        keys: "gT, Ctrl-Shift-Tab",
        menu_key: 'N',
    },
    CommandInfo {
        command: Command::CloseTab,
        name: "Close this tab",
        keys: ":q",
        menu_key: 'q',
    },
    CommandInfo {
        command: Command::Save,
        name: "Write to disk now",
        keys: ":w",
        menu_key: 'w',
    },
    CommandInfo {
        command: Command::ClearHighlight,
        name: "Clear search highlight",
        keys: ":noh",
        menu_key: 'h',
    },
    CommandInfo {
        command: Command::AllCommands,
        name: "All commands",
        keys: "",
        menu_key: 'p',
    },
    CommandInfo {
        command: Command::Quit,
        name: "Quit",
        keys: ":qa",
        menu_key: 'Q',
    },
];

/// One line of the Space menu.
pub struct MenuEntry {
    /// What to press, as shown.
    pub key: String,
    pub label: &'static str,
}

/// The menu that Space opens: quick actions, each one key away.
pub struct Menu {
    pub entries: Vec<MenuEntry>,
}

impl Menu {
    pub fn new() -> Self {
        let mut entries: Vec<MenuEntry> = COMMANDS
            .iter()
            .map(|info| MenuEntry {
                key: info.menu_key.to_string(),
                label: info.name,
            })
            .collect();
        entries.push(MenuEntry {
            key: "1-9".to_owned(),
            label: "Go to tab",
        });
        Menu { entries }
    }

    /// The command a key runs from this menu.
    pub fn command_for(&self, key: char) -> Option<Command> {
        COMMANDS
            .iter()
            .find(|info| info.menu_key == key)
            .map(|info| info.command)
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
    fn menu_keys_are_unique() {
        let mut keys: Vec<char> = COMMANDS.iter().map(|info| info.menu_key).collect();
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
