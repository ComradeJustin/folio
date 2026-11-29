//! What the user has switched on and off, kept between sessions.
//!
//! Settings belong to a vault and live in its sidecar, as `settings.json`.
//! The file is small and plain enough to edit by hand; anything missing or
//! unreadable in it falls back to the default.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};

/// Whether lines are numbered down the side, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Numbers {
    Off,
    /// Each line's own number.
    #[default]
    On,
    /// The cursor's line by its number, the others by how far they are from
    /// it: what a count before `j` or `k` wants.
    Relative,
}

impl Numbers {
    /// The setting after this one, going round.
    pub fn next(self) -> Self {
        match self {
            Numbers::Off => Numbers::On,
            Numbers::On => Numbers::Relative,
            Numbers::Relative => Numbers::Off,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Numbers::Off => "Line numbers off",
            Numbers::On => "Line numbers on",
            Numbers::Relative => "Line numbers relative to the cursor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Markdown shown rendered rather than as source.
    pub rendered: bool,
    /// A Typst note shown with its pages beside it.
    pub preview: bool,
    /// The side panel showing.
    pub panel: bool,
    pub numbers: Numbers,
    /// Misspelled words marked.
    pub spelling: bool,
    /// Suggestions offered while typing: commands in math, names of notes
    /// in links, labels.
    pub suggestions: bool,
    /// The typeface the note is shown in: the name of an installed one, or
    /// nothing for the one that comes with the program.
    pub font: String,
    /// The size of text, before the display's own scaling.
    pub font_size: u32,
    /// The preset that new notes start from.
    pub preset: String,
    /// Slips in spelling put right as they are typed, where it is clear
    /// what was meant.
    pub autocorrect: bool,
    /// Code looked over for mistakes as it is written.
    pub checking: bool,
    /// What code prints written into the note under it. When this is off it
    /// is only shown, and the note holds nothing that was not typed into it.
    pub keep_output: bool,
    /// Code whose output is only shown run again when its note is opened,
    /// so that there is something to show.
    pub run_on_open: bool,
    /// The view glides to where it is going, rather than jumping there.
    pub smooth_scroll: bool,
    /// The folders shown closed in the side panel.
    pub folded: Vec<String>,
    /// The colours of the window: `dark`, `light`, or the name of a theme
    /// of the vault's own, kept in `.folio/themes`.
    pub theme: String,
    /// Commands of the vault's own: programs to run on the note, each with
    /// what it is called and what is done with what it prints.
    pub commands: Vec<crate::extend::Custom>,
    /// Which key of the Space menu does what, where that is not as it
    /// comes: `"x": "toggle-checkbox"`, `"W": "Count words"`.
    pub keys: BTreeMap<String, String>,
    /// The agent that is talked to, by its name among `agents`.
    pub agent: String,
    /// The agents there are to talk to: what each is called, and the
    /// command that starts it speaking the Agent Client Protocol.
    pub agents: Vec<crate::agent::Spec>,
    /// What was last chosen for each agent, by its name: its model, and
    /// whatever else it lets be chosen, each by the name the agent has for
    /// it. Chosen again when the agent is next started.
    pub agent_choices: BTreeMap<String, BTreeMap<String, String>>,
    /// Commands to run code blocks with, by language, in place of the
    /// built-in ones: `"python": "python3.12"`. The code is passed as a file
    /// after the command.
    pub run: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            rendered: true,
            preview: true,
            panel: false,
            numbers: Numbers::On,
            spelling: true,
            suggestions: true,
            font: String::new(),
            font_size: 15,
            preset: crate::presets::DEFAULT.to_owned(),
            autocorrect: false,
            checking: true,
            keep_output: true,
            run_on_open: false,
            smooth_scroll: true,
            folded: Vec::new(),
            theme: "dark".to_owned(),
            commands: Vec::new(),
            keys: BTreeMap::new(),
            agent: "Claude Code".to_owned(),
            agents: crate::agent::Spec::known(),
            agent_choices: BTreeMap::new(),
            run: BTreeMap::new(),
        }
    }
}

impl Settings {
    fn file(root: &Path) -> PathBuf {
        root.join(SIDECAR_DIR).join("settings.json")
    }

    /// The vault's settings, or the defaults where it has none.
    pub fn load(root: &Path) -> Self {
        let mut settings: Settings = std::fs::read_to_string(Self::file(root))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // An agent's command saved under a name that has since been retired
        // is brought up to date, in the file too.
        let mut renewed = false;
        for spec in &mut settings.agents {
            renewed |= spec.renew();
        }
        if renewed {
            let _ = settings.save(root);
        }
        settings
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(Self::file(root), text + "\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_being_saved_and_tolerate_what_they_find() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(SIDECAR_DIR)).unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());

        let mut settings = Settings {
            numbers: Numbers::Relative,
            spelling: false,
            ..Settings::default()
        };
        settings
            .run
            .insert("python".to_owned(), "python3.12".to_owned());
        settings.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()), settings);

        // A file from another version: what it has is used, the rest is as
        // usual, and what it should not have is ignored.
        std::fs::write(
            Settings::file(dir.path()),
            r#"{"numbers": "off", "colour": "blue"}"#,
        )
        .unwrap();
        let loaded = Settings::load(dir.path());
        assert_eq!((loaded.numbers, loaded.spelling), (Numbers::Off, true));

        // An agent saved under a name its program no longer goes by is
        // brought up to date, in the file as well as in what is loaded.
        std::fs::write(
            Settings::file(dir.path()),
            r#"{"agents": [{"name": "Claude Code", "command": "npx",
                "args": ["-y", "@zed-industries/claude-code-acp"]}]}"#,
        )
        .unwrap();
        let loaded = Settings::load(dir.path());
        assert_eq!(loaded.agents, crate::agent::Spec::known()[..1]);
        let saved = std::fs::read_to_string(Settings::file(dir.path())).unwrap();
        assert!(!saved.contains("zed-industries"), "{saved}");

        std::fs::write(Settings::file(dir.path()), "not json").unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());
        assert_eq!(Numbers::Off.next().next().next(), Numbers::Off);
    }
}
