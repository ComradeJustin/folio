//! The things the application can be asked to do, with the names and keys
//! they are shown under.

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
    info(Command::SearchNotes, 's', "Search in all notes", ""),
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
            .filter(|info| info.menu_key != NO_KEY)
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
            .find(|info| info.menu_key == key && key != NO_KEY)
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
