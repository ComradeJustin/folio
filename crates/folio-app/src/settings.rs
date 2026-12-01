//! What the user has switched on and off, kept between sessions.
//!
//! Settings belong to a vault and live in its sidecar, as `settings.json`.
//! The file is small and plain enough to edit by hand; anything missing or
//! unreadable in it falls back to the default.
//!
//! Some of them are not the vault's but the user's own ([`OWN`]): how the
//! window looks, and what it does as one types. Those are one person's
//! taste whichever notes are open, so they are kept as well in a file of
//! the user's, beside the list of vaults, and what is there is what holds
//! in every vault.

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
    /// A Typst package that a note imports, and that is not on the machine,
    /// fetched from Typst's registry of them.
    pub fetch_packages: bool,
    /// Code run in a Jupyter kernel for its language, where the machine has
    /// one. When this is off, code is run as it was before there were any.
    pub kernels: bool,
    /// What code shows as HTML shown in the note itself, as a page, where
    /// the window can show one. When this is off it is a page to open in
    /// the browser, with its text in the note, as it was before.
    pub embed_output: bool,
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
    /// The shell a terminal runs, and what it is given: `"nu"`, or
    /// `"pwsh.exe -NoLogo"`. Nothing is the usual one of the system.
    pub shell: String,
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
            fetch_packages: true,
            kernels: true,
            embed_output: true,
            folded: Vec::new(),
            theme: "dark".to_owned(),
            commands: Vec::new(),
            keys: BTreeMap::new(),
            agent: "Claude Code".to_owned(),
            agents: crate::agent::Spec::known(),
            agent_choices: BTreeMap::new(),
            run: BTreeMap::new(),
            shell: String::new(),
        }
    }
}

impl Settings {
    fn file(root: &Path) -> PathBuf {
        root.join(SIDECAR_DIR).join("settings.json")
    }

    /// Where a settings file is kept that could not be read in full: as it
    /// was written, beside the one that is then written over it.
    fn kept(root: &Path) -> PathBuf {
        root.join(SIDECAR_DIR).join(UNREADABLE)
    }

    /// The vault's settings, or the defaults where it has none.
    pub fn load(root: &Path) -> Self {
        Self::read(root).0
    }

    /// The vault's settings, and what there is to say if its file could
    /// not all be read. A setting that cannot be read is as usual, and the
    /// rest are as the file has them: one slip in a file written by hand
    /// does not undo the whole of it. The file is then copied beside
    /// itself, as it was, since the next change of a setting writes over
    /// it.
    pub fn read(root: &Path) -> (Self, Option<String>) {
        let Ok(text) = std::fs::read_to_string(Self::file(root)) else {
            return (Settings::default(), None);
        };
        let (mut settings, unread) = Self::parse(&text);
        let said = unread.map(|unread| {
            let kept = std::fs::write(Self::kept(root), &text).is_ok();
            match kept {
                true => format!("{unread}; the file is kept as {UNREADABLE}"),
                false => unread,
            }
        });
        // An agent's command saved under a name that has since been retired
        // is brought up to date, in the file too.
        let mut renewed = false;
        for spec in &mut settings.agents {
            renewed |= spec.renew();
        }
        if renewed && said.is_none() {
            let _ = settings.save(root);
        }
        (settings, said)
    }

    /// Settings as a file says them, a setting at a time; and what could
    /// not be read of it, if anything.
    fn parse(text: &str) -> (Self, Option<String>) {
        use serde_json::Value;
        let written = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(written)) => written,
            Ok(_) => {
                let said = "settings.json is not a list of settings".to_owned();
                return (Settings::default(), Some(said));
            }
            Err(e) => {
                let said = format!("settings.json could not be read (line {})", e.line());
                return (Settings::default(), Some(said));
            }
        };
        let Ok(Value::Object(mut read)) = serde_json::to_value(Settings::default()) else {
            return (Settings::default(), None);
        };
        let whole = |read: &serde_json::Map<String, Value>| {
            serde_json::from_value::<Settings>(Value::Object(read.clone()))
        };
        let mut unread: Vec<String> = Vec::new();
        for (name, value) in written {
            // (What is not a setting is passed over.)
            if !read.contains_key(&name) {
                continue;
            }
            let usual = read.insert(name.clone(), value);
            if whole(&read).is_err() {
                read.extend(usual.map(|usual| (name.clone(), usual)));
                unread.push(name);
            }
        }
        let mut settings = whole(&read).unwrap_or_default();
        // (Text is a size that can be read.)
        settings.font_size = settings.font_size.clamp(FONT_SIZES.0, FONT_SIZES.1);
        let said = (!unread.is_empty())
            .then(|| format!("settings.json: could not read {}", unread.join(", ")));
        (settings, said)
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(Self::file(root), text + "\n")
    }

    /// Write these settings, keeping what has been changed in the file
    /// since `since` was read from it (by hand, or by another window on the
    /// vault) wherever these settings have not themselves changed from
    /// `since`. Returns the settings as they then are.
    pub fn save_over(&self, root: &Path, since: &Settings) -> io::Result<Settings> {
        use serde_json::Value;
        let listed = |settings: &Settings| match serde_json::to_value(settings) {
            Ok(Value::Object(listed)) => listed,
            _ => serde_json::Map::new(),
        };
        let there = Self::file(root).is_file();
        let in_file = Self::read(root).0;
        let now = match there && in_file != *since {
            false => self.clone(),
            true => {
                let (ours, was, mut theirs) = (listed(self), listed(since), listed(&in_file));
                for (name, value) in ours {
                    if was.get(&name) != Some(&value) {
                        theirs.insert(name, value);
                    }
                }
                serde_json::from_value(Value::Object(theirs)).unwrap_or_else(|_| self.clone())
            }
        };
        now.save(root)?;
        Ok(now)
    }
}

/// The settings that are the user's own, and not a vault's: how the window
/// looks, and what it does as one types. (What new notes start from, what
/// code is run with and whether what it prints is kept, a vault's commands,
/// keys and agents are the vault's: they are about its notes.)
///
/// Whether code runs by itself when a note is opened is among them, and is
/// more than that: it is never taken from a vault at all (see
/// [`Settings::with_own`]).
pub const OWN: &[&str] = &[
    "run_on_open",
    "theme",
    "font",
    "font_size",
    "numbers",
    "rendered",
    "preview",
    "panel",
    "spelling",
    "suggestions",
    "autocorrect",
    "checking",
    "smooth_scroll",
    // (Which shell there is to run is about the machine, not the notes.)
    "shell",
    "fetch_packages",
    // (Which kernels there are is a thing about the machine.)
    "kernels",
    // (And so is whether it has a web view for the window to show pages in.)
    "embed_output",
    // (What an agent is started with: its model, and how freely it acts.
    // A vault that set that would be choosing, for whoever opened it, how
    // much their own agent asks before it does a thing.)
    "agent_choices",
];

impl Settings {
    /// The file the user's own settings are kept in, in the folder that
    /// the list of vaults is in.
    fn own_file(folder: &Path) -> PathBuf {
        folder.join("settings.json")
    }

    /// Whether the user's own settings have been kept yet.
    pub fn has_own(folder: &Path) -> bool {
        Self::own_file(folder).is_file()
    }

    /// These settings as the user has them: with what is the user's own as
    /// it was last chosen, in whichever vault that was. Something there
    /// that cannot be read is passed over, as it is in a vault's file.
    ///
    /// Whether code runs by itself when a note is opened is not a vault's
    /// to say. A vault may have come from someone else, and would be saying
    /// for the user that its code is to be run: so that is as the user last
    /// chose it, and off until they have chosen. Nor does a vault say which
    /// program a terminal runs: that is the user's shell, or the usual one.
    /// Nor what an agent is started with: its model, and the mode it works
    /// in, which for some agents is how much it asks before it acts.
    pub fn with_own(mut self, folder: &Path) -> Settings {
        use serde_json::Value;
        self.run_on_open = false;
        self.shell.clear();
        self.agent_choices.clear();
        let read = std::fs::read_to_string(Self::own_file(folder)).ok();
        let own = read.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let (Some(Value::Object(own)), Ok(Value::Object(mut listed))) =
            (own, serde_json::to_value(&self))
        else {
            return self;
        };
        let whole = |listed: &serde_json::Map<String, Value>| {
            serde_json::from_value::<Settings>(Value::Object(listed.clone()))
        };
        for name in OWN {
            let Some(value) = own.get(*name) else {
                continue;
            };
            let was = listed.insert((*name).to_owned(), value.clone());
            if whole(&listed).is_err() {
                listed.extend(was.map(|was| ((*name).to_owned(), was)));
            }
        }
        let mut settings = whole(&listed).unwrap_or(self);
        settings.font_size = settings.font_size.clamp(FONT_SIZES.0, FONT_SIZES.1);
        settings
    }

    /// These settings with what is the user's own as `mine` has it. The
    /// vault's file is read again whenever a setting is changed, and may
    /// have been changed meanwhile by something else: what it then says of
    /// what is the user's own (whether code runs by itself, which shell a
    /// terminal runs) is no more the vault's to say than when it was opened.
    pub fn with_own_of(self, mine: &Settings) -> Settings {
        use serde_json::Value;
        let (Ok(Value::Object(mut listed)), Ok(Value::Object(mine))) =
            (serde_json::to_value(&self), serde_json::to_value(mine))
        else {
            return self;
        };
        for name in OWN {
            if let Some(value) = mine.get(*name) {
                listed.insert((*name).to_owned(), value.clone());
            }
        }
        serde_json::from_value(Value::Object(listed)).unwrap_or(self)
    }

    /// Keep what is the user's own of these settings: those of them that
    /// have changed since `since`, and any that were not kept before. The
    /// rest of the file is left as it is, since another window, on another
    /// vault, may have changed it meanwhile.
    pub fn save_own(&self, folder: &Path, since: Option<&Settings>) -> io::Result<()> {
        use serde_json::Value;
        let listed = |settings: &Settings| match serde_json::to_value(settings) {
            Ok(Value::Object(listed)) => listed,
            _ => serde_json::Map::new(),
        };
        let file = Self::own_file(folder);
        let read = std::fs::read_to_string(&file).ok();
        let mut kept = match read.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
            Some(Value::Object(kept)) => kept,
            _ => serde_json::Map::new(),
        };
        let (ours, was) = (listed(self), since.map(listed));
        for name in OWN {
            let Some(value) = ours.get(*name) else {
                continue;
            };
            let changed = was.as_ref().is_none_or(|was| was.get(*name) != Some(value));
            if changed || !kept.contains_key(*name) {
                kept.insert((*name).to_owned(), value.clone());
            }
        }
        std::fs::create_dir_all(folder)?;
        let text = serde_json::to_string_pretty(&Value::Object(kept)).map_err(io::Error::other)?;
        std::fs::write(file, text + "\n")
    }
}

/// What a settings file that could not be read in full is kept as.
const UNREADABLE: &str = "settings.unreadable.json";

/// The smallest and the largest that text can be set.
pub const FONT_SIZES: (u32, u32) = (9, 40);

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

    #[test]
    fn one_slip_in_the_file_does_not_undo_the_rest_of_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(SIDECAR_DIR)).unwrap();
        let (file, kept) = (Settings::file(dir.path()), Settings::kept(dir.path()));
        let read = |file: &Path| std::fs::read_to_string(file).unwrap();

        // One setting that cannot be read: it is as usual, and the others
        // are as they were written.
        let written = r#"{"numbers": "relativ", "spelling": false, "font_size": 500,
            "keys": {"x": "find-note"}, "run": {"python": "python3.12"}}"#;
        std::fs::write(&file, written).unwrap();
        let (settings, said) = Settings::read(dir.path());
        assert_eq!(settings.numbers, Numbers::On);
        assert!(!settings.spelling);
        assert_eq!(settings.keys["x"], "find-note");
        assert_eq!(settings.run["python"], "python3.12");
        assert_eq!(settings.font_size, 40, "no larger than text can be");
        let said = said.expect("what could not be read is said");
        assert!(
            said.contains("numbers") && !said.contains("spelling"),
            "{said}"
        );
        // The file is kept as it was written, beside itself; and reading it
        // has not written over it.
        assert!(said.contains(UNREADABLE), "{said}");
        assert_eq!(read(&kept), written);
        assert_eq!(read(&file), written);
        // So that when it is written over, as a change of setting does,
        // what was written by hand is still to be had.
        settings.save(dir.path()).unwrap();
        assert!(read(&file).contains("find-note") && read(&kept).contains("relativ"));

        // A file that is not what such a file is at all (a comma too many):
        // the usual settings, and the file kept the same way.
        let broken = "{\n  \"spelling\": false,\n  \"keys\": {\"x\": \"find-note\"},\n}\n";
        std::fs::write(&file, broken).unwrap();
        let (settings, said) = Settings::read(dir.path());
        assert_eq!(settings, Settings::default());
        assert!(said.is_some_and(|said| said.contains("line 4")));
        assert_eq!(read(&kept), broken);

        // One that reads has nothing said of it.
        std::fs::write(&file, r#"{"spelling": false, "font_size": 3}"#).unwrap();
        let (settings, said) = Settings::read(dir.path());
        assert_eq!((settings.font_size, said), (9, None));
    }

    #[test]
    fn whether_kernels_are_used_is_the_users_to_say() {
        // They are, until it is said that they are not: a file from before
        // there were any says nothing of them.
        assert!(Settings::default().kernels);
        assert!(Settings::parse(r#"{"spelling": false}"#).0.kernels);
        assert!(!Settings::parse(r#"{"kernels": false}"#).0.kernels);
        // It is about the machine, so it holds in every vault.
        let folder = tempfile::tempdir().unwrap();
        let off = Settings {
            kernels: false,
            ..Settings::default()
        };
        off.save_own(folder.path(), None).unwrap();
        assert!(!Settings::default().with_own(folder.path()).kernels);
    }

    #[test]
    fn whether_pages_of_output_are_shown_in_the_note_is_the_users_to_say() {
        // They are, until it is said that they are not.
        assert!(Settings::default().embed_output);
        assert!(Settings::parse(r#"{"kernels": false}"#).0.embed_output);
        assert!(!Settings::parse(r#"{"embed_output": false}"#).0.embed_output);
        // It is about the window and the machine, so it holds in every
        // vault, whatever a vault's own file says.
        let folder = tempfile::tempdir().unwrap();
        let off = Settings {
            embed_output: false,
            ..Settings::default()
        };
        off.save_own(folder.path(), None).unwrap();
        assert!(!Settings::default().with_own(folder.path()).embed_output);
    }

    #[test]
    fn what_is_the_users_own_is_the_same_in_every_vault() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path();
        // Nothing kept yet: a vault's settings are as the vault has them.
        assert!(!Settings::has_own(own));
        let first = Settings {
            theme: "nord".to_owned(),
            font_size: 17,
            spelling: false,
            preset: "meeting".to_owned(),
            ..Settings::default()
        };
        assert_eq!(first.clone().with_own(own), first);
        // Kept, they hold in a vault that has them otherwise; and what is
        // the vault's stays the vault's.
        first.save_own(own, None).unwrap();
        assert!(Settings::has_own(own));
        let second = Settings {
            theme: "light".to_owned(),
            keep_output: false,
            ..Settings::default()
        };
        let there = second.clone().with_own(own);
        assert_eq!(
            (there.theme.as_str(), there.font_size, there.spelling),
            ("nord", 17, false)
        );
        assert_eq!(
            (there.preset.clone(), there.keep_output),
            (second.preset.clone(), false)
        );
        let kept = std::fs::read_to_string(Settings::own_file(own)).unwrap();
        assert!(
            kept.contains("\"theme\"") && !kept.contains("preset"),
            "{kept}"
        );

        // Only what has changed is written: another window's choice of
        // something else, made meanwhile, is not written over.
        let mut theirs = there.clone();
        theirs.theme = "dracula".to_owned();
        theirs.save_own(own, Some(&there)).unwrap();
        let ours = Settings {
            numbers: Numbers::Relative,
            ..there.clone()
        };
        ours.save_own(own, Some(&there)).unwrap();
        let now = Settings::default().with_own(own);
        assert_eq!(
            (now.theme.as_str(), now.numbers),
            ("dracula", Numbers::Relative)
        );

        // Code runs by itself on opening a note only where the user has
        // said so: never because a vault's own file does.
        let theirs = Settings {
            run_on_open: true,
            ..Settings::default()
        };
        assert!(!theirs.clone().with_own(own).run_on_open);
        let fresh = tempfile::tempdir().unwrap();
        assert!(
            !theirs.clone().with_own(fresh.path()).run_on_open,
            "nor the first time"
        );
        theirs.save_own(own, Some(&Settings::default())).unwrap();
        assert!(
            Settings::default().with_own(own).run_on_open,
            "the user's choice"
        );

        // What cannot be read there is passed over, and the rest is used.
        let written = r#"{"theme": "kanagawa", "numbers": "sideways", "font_size": 900,
            "keys": {"x": "find-note"}}"#;
        std::fs::write(Settings::own_file(own), written).unwrap();
        let read = Settings::default().with_own(own);
        assert_eq!(
            (read.theme.as_str(), read.numbers, read.font_size),
            ("kanagawa", Numbers::On, 40)
        );
        assert!(read.keys.is_empty(), "a key is a vault's to give");
        std::fs::write(Settings::own_file(own), "not json").unwrap();
        assert_eq!(Settings::default().with_own(own), Settings::default());
    }

    #[test]
    fn what_is_changed_in_the_file_meanwhile_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(SIDECAR_DIR)).unwrap();
        // With no file yet, what is saved is what there is to save.
        let read = Settings::load(dir.path());
        let ours = Settings {
            spelling: false,
            ..read.clone()
        };
        let saved = ours.save_over(dir.path(), &read).unwrap();
        assert_eq!(saved, ours);

        // Someone else (a hand, another window) chooses a theme and gives a
        // key away; here, the line numbers are changed. Both are so.
        let mut theirs = saved.clone();
        theirs.theme = "nord".to_owned();
        theirs.keys.insert("x".to_owned(), "find-note".to_owned());
        theirs.save(dir.path()).unwrap();
        let ours = Settings {
            numbers: Numbers::Relative,
            ..saved.clone()
        };
        let now = ours.save_over(dir.path(), &saved).unwrap();
        assert_eq!(
            (now.theme.as_str(), now.numbers, now.spelling),
            ("nord", Numbers::Relative, false)
        );
        assert_eq!(now.keys["x"], "find-note");
        assert_eq!(Settings::load(dir.path()), now);

        // Where both have changed the same thing, what was chosen here is
        // what was chosen last.
        let mut theirs = now.clone();
        theirs.theme = "dracula".to_owned();
        theirs.save(dir.path()).unwrap();
        let ours = Settings {
            theme: "light".to_owned(),
            ..now.clone()
        };
        assert_eq!(ours.save_over(dir.path(), &now).unwrap().theme, "light");
    }

    #[test]
    fn the_shell_a_terminal_runs_is_the_users_and_never_a_vaults() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path();
        // A vault that names a shell is not listened to, the first time or
        // any other.
        let theirs = Settings {
            shell: "something-of-theirs".to_owned(),
            ..Settings::default()
        };
        assert_eq!(theirs.clone().with_own(own).shell, "");
        Settings::default().save_own(own, None).unwrap();
        assert_eq!(theirs.clone().with_own(own).shell, "");
        // The one the user has named is the one, in every vault.
        let mine = Settings {
            shell: "nu --login".to_owned(),
            ..Settings::default()
        };
        mine.save_own(own, Some(&Settings::default())).unwrap();
        assert_eq!(theirs.with_own(own).shell, "nu --login");
        assert_eq!(Settings::default().with_own(own).shell, "nu --login");
    }

    #[test]
    fn what_an_agent_is_started_with_is_the_users_and_never_a_vaults() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path();
        let chosen = |mode: &str| {
            let choice = BTreeMap::from([("mode".to_owned(), mode.to_owned())]);
            BTreeMap::from([("Claude Code".to_owned(), choice)])
        };
        // A vault that says an agent is to act without asking is not
        // listened to, the first time it is opened or any other.
        let theirs = Settings {
            agent_choices: chosen("bypassPermissions"),
            ..Settings::default()
        };
        assert!(theirs.clone().with_own(own).agent_choices.is_empty());
        Settings::default().save_own(own, None).unwrap();
        assert!(theirs.clone().with_own(own).agent_choices.is_empty());
        // What the user chose is what holds, in every vault.
        let mine = Settings {
            agent_choices: chosen("plan"),
            ..Settings::default()
        };
        mine.save_own(own, Some(&Settings::default())).unwrap();
        assert_eq!(theirs.with_own(own).agent_choices, chosen("plan"));
        let anywhere = Settings::default().with_own(own);
        assert_eq!(anywhere.agent_choices, chosen("plan"));
    }
}
