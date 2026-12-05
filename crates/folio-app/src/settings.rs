//! Vault settings in `.folio/settings.json`, with `Settings` as the main type.
//! The personal settings named in [`OWN`] apply to all vaults and take
//! precedence.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Numbers {
    Off,
    #[default]
    On,
    /// Cursor line by number, other lines by distance from it, for a count
    /// before `j` or `k`.
    Relative,
}

impl Numbers {
    pub fn next(self) -> Self {
        match self {
            Numbers::Off => Numbers::On,
            Numbers::On => Numbers::Relative,
            Numbers::Relative => Numbers::Off,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Numbers::Off => "Line numbers are off",
            Numbers::On => "Line numbers are on",
            Numbers::Relative => "Line numbers are relative to the cursor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub rendered: bool,
    pub preview: bool,
    pub panel: bool,
    pub numbers: Numbers,
    pub spelling: bool,
    /// True if suggestions appear during input: math commands, note names in
    /// links, and labels.
    pub suggestions: bool,
    /// Name of an installed typeface for notes, or empty for the built-in
    /// typeface.
    pub font: String,
    /// Text size, before the display scale factor.
    pub font_size: u32,
    pub preset: String,
    pub autocorrect: bool,
    pub autosave: bool,
    pub checking: bool,
    /// True if code output is written into the note under the code. If false,
    /// output only shows, and the note holds only typed text.
    pub keep_output: bool,
    /// True if code with shown-only output runs again when its note opens.
    pub run_on_open: bool,
    pub smooth_scroll: bool,
    /// True if Typst packages that a note imports and the device does not have
    /// are downloaded from the Typst registry.
    pub fetch_packages: bool,
    /// True if a code block uses an installed Jupyter kernel for its language.
    pub kernels: bool,
    /// True if HTML output shows in a webview when the frontend can embed it.
    pub embed_output: bool,
    pub folded: Vec<String>,
    /// Window colours: `dark`, `light`, or the name of a vault theme in
    /// `.folio/themes`.
    pub theme: String,
    pub commands: Vec<crate::extend::Custom>,
    /// Space menu keys that differ from the default, for example `"x":
    /// "toggle-checkbox"` and `"W": "Count words"`.
    pub keys: BTreeMap<String, String>,
    pub agent: String,
    pub agents: Vec<crate::agent::Spec>,
    /// Last selected options, by agent name and option id.
    pub agent_choices: BTreeMap<String, BTreeMap<String, String>>,
    /// Commands that run code blocks, by language, in place of the built-in
    /// commands, for example `"python": "python3.12"`. The code file follows
    /// the command.
    pub run: BTreeMap<String, String>,
    /// Terminal shell command with its arguments, for example `"nu"` or
    /// `"pwsh.exe -NoLogo"`. Empty for the system default shell.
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
            autosave: true,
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

    fn kept(root: &Path) -> PathBuf {
        root.join(SIDECAR_DIR).join(UNREADABLE)
    }

    pub fn load(root: &Path) -> Self {
        Self::read(root).0
    }

    /// Reads the valid settings fields, and keeps malformed input beside the
    /// settings file. Returns a warning if part of the file is not valid.
    pub fn read(root: &Path) -> (Self, Option<String>) {
        let (settings, warning, migrate) = match Self::read_current(root) {
            Ok(result) => result,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => {
                return (
                    Self::default(),
                    Some(format!("folio cannot read the settings: {e}")),
                );
            }
        };
        if !migrate {
            return (settings, warning);
        }
        // Read the file again under the lock, because another process can
        // change it after the first read.
        let migrated = (|| -> io::Result<_> {
            let _lock = crate::config::lock(&Self::file(root))?;
            let (latest, warning, migrate) = Self::read_current(root)?;
            if migrate {
                latest.write(root)?;
            }
            Ok((latest, warning))
        })();
        migrated.unwrap_or_else(|e| {
            (
                settings,
                Some(format!("folio cannot migrate the settings: {e}")),
            )
        })
    }

    fn read_current(root: &Path) -> io::Result<(Self, Option<String>, bool)> {
        let text = std::fs::read_to_string(Self::file(root))?;
        let (mut settings, unread) = Self::parse(&text);
        let said = unread.map(|unread| {
            let kept = folio_core::atomic_write_sibling(&Self::kept(root), text.as_bytes()).is_ok();
            match kept {
                true => format!("{unread}. folio keeps the file as {UNREADABLE}."),
                false => unread,
            }
        });
        let mut renewed = false;
        for spec in &mut settings.agents {
            renewed |= spec.renew();
        }
        let migrate = renewed && said.is_none();
        Ok((settings, said, migrate))
    }

    /// Parses settings one field at a time. Returns a warning for the parts
    /// that are not valid.
    fn parse(text: &str) -> (Self, Option<String>) {
        use serde_json::Value;
        let written = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(written)) => written,
            Ok(_) => {
                let said = "settings.json is not a list of settings".to_owned();
                return (Settings::default(), Some(said));
            }
            Err(e) => {
                let said = format!("folio cannot read settings.json (line {})", e.line());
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
        settings.font_size = settings.font_size.clamp(FONT_SIZES.0, FONT_SIZES.1);
        let said = (!unread.is_empty())
            .then(|| format!("folio cannot read {} in settings.json", unread.join(", ")));
        (settings, said)
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let _lock = crate::config::lock(&Self::file(root))?;
        self.write(root)
    }

    fn write(&self, root: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        folio_core::atomic_write_sibling(&Self::file(root), (text + "\n").as_bytes())
    }

    /// Writes these settings, and keeps file changes after `since` for each
    /// setting that is unchanged from `since`. Returns the settings after the
    /// write.
    pub fn save_over(&self, root: &Path, since: &Settings) -> io::Result<Settings> {
        use serde_json::Value;
        let listed = |settings: &Settings| match serde_json::to_value(settings) {
            Ok(Value::Object(listed)) => listed,
            _ => serde_json::Map::new(),
        };
        let _lock = crate::config::lock(&Self::file(root))?;
        let now = match Self::read_current(root) {
            Ok((in_file, _, _)) if in_file != *since => {
                let (ours, was, mut theirs) = (listed(self), listed(since), listed(&in_file));
                for (name, value) in ours {
                    if was.get(&name) != Some(&value) {
                        theirs.insert(name, value);
                    }
                }
                serde_json::from_value(Value::Object(theirs)).unwrap_or_else(|_| self.clone())
            }
            Ok(_) => self.clone(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.clone(),
            Err(e) => return Err(e),
        };
        now.write(root)?;
        Ok(now)
    }
}

/// Personal settings, shared across the vaults of the user.
/// [`Settings::with_own`] covers the settings that can run code.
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
    "autosave",
    "checking",
    "smooth_scroll",
    "shell",
    "fetch_packages",
    "kernels",
    "embed_output",
    "agent_choices",
];

impl Settings {
    /// Returns the personal settings file in `folder`, the folder of the vault
    /// list.
    fn own_file(folder: &Path) -> PathBuf {
        folder.join("settings.json")
    }

    /// Returns true if the personal settings file exists.
    pub fn has_own(folder: &Path) -> bool {
        Self::own_file(folder).is_file()
    }

    /// Applies the personal settings from `folder`. Only personal settings can
    /// enable autorun, select a shell, or set agent permissions.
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

    /// Returns these settings with the personal values of `mine`. A reread
    /// vault file cannot set personal values, for example autorun or the
    /// terminal shell.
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

    /// Writes the personal settings that changed since `since` or that the file
    /// does not have yet. Other values in the file stay, because another window
    /// can change them.
    pub fn save_own(&self, folder: &Path, since: Option<&Settings>) -> io::Result<bool> {
        use serde_json::Value;
        let listed = |settings: &Settings| match serde_json::to_value(settings) {
            Ok(Value::Object(listed)) => listed,
            _ => serde_json::Map::new(),
        };
        let file = Self::own_file(folder);
        let (ours, was) = (listed(self), since.map(listed));
        let aside = folder.join(UNREADABLE);
        let keep = |kept: &mut serde_json::Map<String, Value>| {
            for name in OWN {
                let Some(value) = ours.get(*name) else {
                    continue;
                };
                let changed = was.as_ref().is_none_or(|was| was.get(*name) != Some(value));
                if changed || !kept.contains_key(*name) {
                    kept.insert((*name).to_owned(), value.clone());
                }
            }
        };
        crate::config::update_or_replace(&file, &aside, keep)
    }
}

/// File name for a settings file that is not fully readable.
const UNREADABLE: &str = "settings.unreadable.json";

/// Minimum and maximum text size.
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

        std::fs::write(
            Settings::file(dir.path()),
            r#"{"numbers": "off", "colour": "blue"}"#,
        )
        .unwrap();
        let loaded = Settings::load(dir.path());
        assert_eq!((loaded.numbers, loaded.spelling), (Numbers::Off, true));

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

        let written = r#"{"numbers": "relativ", "spelling": false, "font_size": 500,
            "keys": {"x": "find-note"}, "run": {"python": "python3.12"}}"#;
        std::fs::write(&file, written).unwrap();
        let (settings, said) = Settings::read(dir.path());
        assert_eq!(settings.numbers, Numbers::On);
        assert!(!settings.spelling);
        assert_eq!(settings.keys["x"], "find-note");
        assert_eq!(settings.run["python"], "python3.12");
        assert_eq!(settings.font_size, 40, "no larger than text can be");
        let said = said.expect("what has text that folio cannot read is said");
        assert!(
            said.contains("numbers") && !said.contains("spelling"),
            "{said}"
        );
        assert!(said.contains(UNREADABLE), "{said}");
        assert_eq!(read(&kept), written);
        assert_eq!(read(&file), written);
        settings.save(dir.path()).unwrap();
        assert!(read(&file).contains("find-note") && read(&kept).contains("relativ"));

        let broken = "{\n  \"spelling\": false,\n  \"keys\": {\"x\": \"find-note\"},\n}\n";
        std::fs::write(&file, broken).unwrap();
        let (settings, said) = Settings::read(dir.path());
        assert_eq!(settings, Settings::default());
        assert!(said.is_some_and(|said| said.contains("line 4")));
        assert_eq!(read(&kept), broken);

        std::fs::write(&file, r#"{"spelling": false, "font_size": 3}"#).unwrap();
        let (settings, said) = Settings::read(dir.path());
        assert_eq!((settings.font_size, said), (9, None));
    }

    #[test]
    fn whether_kernels_are_used_is_the_users_to_say() {
        assert!(Settings::default().kernels);
        assert!(Settings::parse(r#"{"spelling": false}"#).0.kernels);
        assert!(!Settings::parse(r#"{"kernels": false}"#).0.kernels);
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
        assert!(Settings::default().embed_output);
        assert!(Settings::parse(r#"{"kernels": false}"#).0.embed_output);
        assert!(!Settings::parse(r#"{"embed_output": false}"#).0.embed_output);
        let folder = tempfile::tempdir().unwrap();
        let off = Settings {
            embed_output: false,
            ..Settings::default()
        };
        off.save_own(folder.path(), None).unwrap();
        assert!(!Settings::default().with_own(folder.path()).embed_output);
    }

    #[test]
    fn own_settings_that_cannot_be_read_are_kept_aside_and_begun_again() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.json");
        let nord = Settings {
            theme: "nord".to_owned(),
            ..Settings::default()
        };
        for broken in ["{\"theme\": \"li", "", "null", "[]"] {
            std::fs::write(&file, broken).unwrap();
            assert!(nord.save_own(folder.path(), None).unwrap(), "{broken:?}");
            let kept = std::fs::read_to_string(folder.path().join(UNREADABLE)).unwrap();
            assert_eq!(kept, broken);
            assert_eq!(Settings::default().with_own(folder.path()).theme, "nord");
        }
        assert!(!nord.save_own(folder.path(), None).unwrap());
    }

    #[test]
    fn what_is_the_users_own_is_the_same_in_every_vault() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path();
        assert!(!Settings::has_own(own));
        let first = Settings {
            theme: "nord".to_owned(),
            font_size: 17,
            spelling: false,
            preset: "meeting".to_owned(),
            ..Settings::default()
        };
        assert_eq!(first.clone().with_own(own), first);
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
        let read = Settings::load(dir.path());
        let ours = Settings {
            spelling: false,
            ..read.clone()
        };
        let saved = ours.save_over(dir.path(), &read).unwrap();
        assert_eq!(saved, ours);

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
        let theirs = Settings {
            shell: "something-of-theirs".to_owned(),
            ..Settings::default()
        };
        assert_eq!(theirs.clone().with_own(own).shell, "");
        Settings::default().save_own(own, None).unwrap();
        assert_eq!(theirs.clone().with_own(own).shell, "");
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
        let theirs = Settings {
            agent_choices: chosen("bypassPermissions"),
            ..Settings::default()
        };
        assert!(theirs.clone().with_own(own).agent_choices.is_empty());
        Settings::default().save_own(own, None).unwrap();
        assert!(theirs.clone().with_own(own).agent_choices.is_empty());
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
