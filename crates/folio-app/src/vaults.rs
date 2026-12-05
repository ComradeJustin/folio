//! Selects the vault to open and stores the recent vaults and notes of the
//! user. [`Registry`] stores the list of [`Known`] vaults in [`config_dir`].
//! [`place`] decides which vault and note a frontend opens.

use std::path::{Path, PathBuf};

use anyhow::Context;
use folio_core::{SIDECAR_DIR, Vault};
use serde::{Deserialize, Serialize};

use crate::Session;

/// A vault that the user opened before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub path: PathBuf,
    /// Note shown when the user last left the vault, if any.
    #[serde(default)]
    pub note: Option<String>,
}

impl Known {
    /// Returns the display name: the name of the vault folder.
    pub fn name(&self) -> String {
        name(&self.path)
    }

    /// Returns true if the folder still exists and is still a vault.
    pub fn exists(&self) -> bool {
        self.path.join(SIDECAR_DIR).is_dir()
    }
}

/// Returns the display name of a vault: the name of its folder.
pub fn name(root: &Path) -> String {
    match root.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => root.to_string_lossy().into_owned(),
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    vaults: Vec<Known>,
}

/// The list of vaults and the file that stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    file: PathBuf,
}

impl Registry {
    /// Returns the user's list in [`config_dir`]: `%APPDATA%\folio` on Windows,
    /// `~/.config/folio` on Linux, and `~/Library/Application Support/folio` on
    /// a Mac. `FOLIO_CONFIG_DIR` overrides it.
    pub fn user() -> Option<Registry> {
        Some(Registry::at(config_dir()?.join("vaults.json")))
    }

    /// Returns a list stored in `file`.
    pub fn at(file: impl Into<PathBuf>) -> Registry {
        Registry { file: file.into() }
    }

    /// Returns the default notes folder for a user with no vault yet: `notes`
    /// beside the list file.
    pub fn starter(&self) -> PathBuf {
        let beside = self.file.parent().unwrap_or(Path::new("."));
        beside.join("notes")
    }

    /// Returns the vaults that the user opened, latest first.
    pub fn list(&self) -> Vec<Known> {
        crate::config::read::<Saved>(&self.file)
            .unwrap_or_default()
            .vaults
    }

    /// Returns the most recently opened vault that still exists.
    pub fn latest(&self) -> Option<Known> {
        self.list().into_iter().find(Known::exists)
    }

    /// Returns the stored entry of a vault, if the user opened it before.
    pub fn find(&self, root: &Path) -> Option<Known> {
        let wanted = key(root);
        self.list()
            .into_iter()
            .find(|known| key(&known.path) == wanted)
    }

    /// Moves a vault to the top of the list, with `note` as its shown note. If
    /// `note` is `None`, the stored note stays.
    pub fn remember(&self, root: &Path, note: Option<&str>) {
        let Ok(root) = std::path::absolute(root) else {
            return;
        };
        let wanted = key(&root);
        self.update(|vaults| {
            let before = vaults.iter().position(|known| key(&known.path) == wanted);
            let before = before.map(|at| vaults.remove(at));
            let note = note
                .map(str::to_owned)
                .or(before.and_then(|known| known.note));
            vaults.insert(0, Known { path: root, note });
        });
    }

    /// Removes a vault from the list. The folder stays unchanged.
    pub fn forget(&self, root: &Path) {
        let wanted = key(root);
        self.update(|vaults| vaults.retain(|known| key(&known.path) != wanted));
    }

    fn update(&self, edit: impl FnOnce(&mut Vec<Known>)) {
        let written =
            crate::config::update(&self.file, |saved: &mut Saved| edit(&mut saved.vaults));
        if let Err(error) = written {
            tracing::warn!(path = %self.file.display(), %error, "could not save vault registry");
        }
    }
}

/// Returns the directory for user data outside a vault: the list of vaults and
/// the window state. The default is `%APPDATA%\folio` on Windows,
/// `~/.config/folio` on Linux, `~/Library/Application Support/folio` on a Mac,
/// unless `FOLIO_CONFIG_DIR` is set.
pub fn config_dir() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    Some(match config_override() {
        Some(folder) => folder,
        None if cfg!(windows) => PathBuf::from(set("APPDATA")?).join("folio"),
        None if cfg!(target_os = "macos") => home()?
            .join("Library")
            .join("Application Support")
            .join("folio"),
        None => match set("XDG_CONFIG_HOME") {
            Some(folder) => PathBuf::from(folder).join("folio"),
            None => home()?.join(".config").join("folio"),
        },
    })
}

pub fn config_override() -> Option<PathBuf> {
    std::env::var_os("FOLIO_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// Returns the comparison key of a path: absolute, with no separator at the
/// end, and on Windows lowercase with backslashes.
fn key(path: &Path) -> String {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = full.to_string_lossy().into_owned();
    let text = text.trim_end_matches(['/', '\\']).to_owned();
    match cfg!(windows) {
        true => text.replace('/', "\\").to_lowercase(),
        false => text,
    }
}

/// Returns true if two paths refer to the same folder.
pub fn same(one: &Path, other: &Path) -> bool {
    key(one) == key(other)
}

/// Returns true if a folder can be a vault: not the home folder and not a root.
/// A vault there makes all files below it into notes.
pub fn could_hold_notes(root: &Path, home: Option<&Path>) -> bool {
    let own = home.is_some_and(|home| same(home, root));
    let full = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    !own && full.parent().is_some()
}

/// Returns the home folder of the user, from `USERPROFILE` on Windows, else
/// from `HOME`.
pub fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var_os(name).filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home))
}

/// Returns a folder path for display, from `~` if it is in the home folder.
pub fn shown(path: &Path) -> String {
    let inside = home().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf));
    match inside {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

/// Returns the folder that a typed path means: `~` and relative paths start at
/// the home folder. A window has no current directory that the user knows.
pub fn typed(text: &str) -> Option<PathBuf> {
    let text = text.trim().trim_matches('"');
    if text.is_empty() {
        return None;
    }
    let rest = text
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    let path = match rest {
        Some(rest) => home()?.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(text),
    };
    match path.is_absolute() {
        true => Some(path),
        false => Some(home()?.join(path)),
    }
}

/// Returns the typed path extended to the only folder that matches, or to the
/// common prefix of all matches. Returns `None` if there is nothing to add.
pub fn complete(text: &str) -> Option<String> {
    let split = text.rfind(['/', '\\']).map_or(0, |at| at + 1);
    let (before, started) = text.split_at(split);
    if before.is_empty() && !started.starts_with('~') {
        return None;
    }
    // `~` alone is a folder and gets a separator at the end.
    if before.is_empty() {
        return (started == "~").then(|| format!("~{}", std::path::MAIN_SEPARATOR));
    }
    let inside = typed(before)?;
    let lower = started.to_lowercase();
    let mut names: Vec<String> = std::fs::read_dir(inside)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.to_lowercase().starts_with(&lower))
        // Offer hidden entries only after the user types the dot.
        .filter(|name| !name.starts_with('.') || started.starts_with('.'))
        .collect();
    names.sort();
    let first = names.first()?.clone();
    let stroke = match before.contains('\\') {
        true => '\\',
        false => '/',
    };
    if names.len() == 1 {
        return Some(format!("{before}{first}{stroke}"));
    }
    // Extend to the longest common prefix of all matches, case-insensitive.
    let mut common = first.chars().count();
    for name in &names[1..] {
        let alike = first
            .chars()
            .zip(name.chars())
            .take_while(|(one, other)| one.to_lowercase().eq(other.to_lowercase()));
        common = common.min(alike.count());
    }
    let shared: String = first.chars().take(common).collect();
    (shared.chars().count() > started.chars().count()).then(|| format!("{before}{shared}"))
}

/// Returns the folder chosen in the system folder dialog, or `None` if nothing
/// is chosen or there is no dialog. Blocks until the user answers, so call it
/// on a separate thread.
pub fn browse() -> Option<PathBuf> {
    let asked = if cfg!(windows) {
        // Give the dialog a topmost owner form, or it can open behind the
        // window that opened it.
        let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
            Add-Type -AssemblyName System.Windows.Forms; \
            $over = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }; \
            $ask = New-Object System.Windows.Forms.FolderBrowserDialog; \
            $ask.Description = 'A folder of notes'; \
            $ask.ShowNewFolderButton = $true; \
            if ($ask.ShowDialog($over) -eq 'OK') { [Console]::Out.Write($ask.SelectedPath) }";
        let mut ask = crate::run::quiet("powershell");
        ask.args(["-NoProfile", "-STA", "-Command", script]);
        vec![ask]
    } else if cfg!(target_os = "macos") {
        let mut ask = crate::run::quiet("osascript");
        ask.args([
            "-e",
            "POSIX path of (choose folder with prompt \"A folder of notes\")",
        ]);
        vec![ask]
    } else {
        // Use zenity or kdialog, whichever is installed.
        let mut zenity = crate::run::quiet("zenity");
        zenity.args([
            "--file-selection",
            "--directory",
            "--title=A folder of notes",
        ]);
        let mut kdialog = crate::run::quiet("kdialog");
        kdialog.args(["--getexistingdirectory", "."]);
        vec![zenity, kdialog]
    };
    for mut ask in asked {
        let Ok(answer) = ask.stdin(std::process::Stdio::null()).output() else {
            continue;
        };
        let chosen = String::from_utf8_lossy(&answer.stdout).trim().to_owned();
        // The dialog ran, so stop here even if the user chose nothing.
        return (answer.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen));
    }
    None
}

/// Makes `root` a vault without a change to its notes: creates the folder if
/// needed and adds the folio directory. Returns the absolute vault path.
pub fn prepare(root: &Path) -> anyhow::Result<PathBuf> {
    let root = std::path::absolute(root)?;
    if root.is_file() {
        anyhow::bail!("{} is a file, not a folder", root.display());
    }
    std::fs::create_dir_all(&root)
        .with_context(|| format!("folio cannot make the folder {}", root.display()))?;
    if !root.join(SIDECAR_DIR).is_dir() {
        Vault::init(&root)?;
    }
    Ok(root)
}

/// Returns the note to open: the remembered note, else the inbox, else the last
/// written note, else a new inbox. The remembered note counts only if it still
/// exists.
pub fn first_note(session: &Session, remembered: Option<&str>) -> String {
    let notes = session.overview().unwrap_or_default();
    let has = |path: &str| notes.iter().any(|note| note.path.as_str() == path);
    if let Some(path) = remembered.filter(|path| has(path)) {
        return path.to_owned();
    }
    if has(crate::workspace::INBOX) {
        return crate::workspace::INBOX.to_owned();
    }
    let written = |path: &str| {
        let file = session.root().join(path);
        std::fs::metadata(file)
            .and_then(|about| about.modified())
            .ok()
    };
    let latest = notes
        .iter()
        .map(|note| note.path.as_str())
        // Exclude the template folder, whose files are also notes.
        .filter(|path| !path.starts_with(&format!("{}/", crate::presets::FOLDER)))
        .max_by_key(|path| written(path));
    latest.map_or_else(|| crate::workspace::INBOX.to_owned(), str::to_owned)
}

/// The place that a frontend opens: the vault, the requested note if any, and a
/// first-run flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub vault: PathBuf,
    pub note: Option<String>,
    pub first_time: bool,
}

/// Returns the vault and note to open from the frontend arguments: a note or
/// folder, a vault, or neither. The window and the terminal frontends use the
/// same rules.
pub fn place(
    note: Option<&Path>,
    vault: Option<&Path>,
    registry: Option<&Registry>,
) -> anyhow::Result<Place> {
    let at = |vault: PathBuf| Place {
        vault,
        note: None,
        first_time: false,
    };
    match (note, vault) {
        // A folder argument opens that folder as a vault, and makes it a vault
        // first if needed.
        (Some(folder), None) if folder.is_dir() => Ok(at(prepare(folder)?)),
        (None, Some(folder)) => Ok(at(prepare(folder)?)),
        // Default vault: the vault that contains the start directory, else the
        // last open vault, else the first-run chooser.
        (None, None) => {
            let here = std::env::current_dir().ok();
            if let Some(root) = here.and_then(|here| Vault::find_root(&here)) {
                return Ok(at(root));
            }
            if let Some(known) = registry.and_then(Registry::latest) {
                return Ok(at(known.path));
            }
            let starter = registry
                .context("folio has no folder for the notes. Use --vault to give a folder.")?
                .starter();
            Ok(Place {
                first_time: true,
                ..at(prepare(&starter)?)
            })
        }
        _ => {
            let (root, path) = crate::locate(note, vault)?;
            Ok(Place {
                note: Some(path),
                ..at(root)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_remembers_what_was_opened_latest_first() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::at(dir.path().join("settings/vaults.json"));
        assert!(registry.list().is_empty() && registry.latest().is_none());
        assert_eq!(registry.starter(), dir.path().join("settings/notes"));

        let (work, home) = (dir.path().join("Work"), dir.path().join("home notes"));
        for root in [&work, &home] {
            prepare(root).unwrap();
        }
        registry.remember(&work, Some("plan.md"));
        registry.remember(&home, None);
        let names = |registry: &Registry| -> Vec<String> {
            registry.list().iter().map(Known::name).collect()
        };
        assert_eq!(names(&registry), ["home notes", "Work"]);

        registry.remember(&work, None);
        assert_eq!(names(&registry), ["Work", "home notes"]);
        assert_eq!(registry.list()[0].note.as_deref(), Some("plan.md"));
        registry.remember(&work, Some("ideas.md"));
        assert_eq!(
            registry.find(&work).unwrap().note.as_deref(),
            Some("ideas.md")
        );
        assert_eq!(registry.list().len(), 2, "each vault once");
        let other = format!("{}/", work.display());
        assert!(same(Path::new(&other), &work));
        assert!(registry.find(Path::new(&other)).is_some());

        std::fs::remove_dir_all(&work).unwrap();
        assert_eq!(registry.latest().unwrap().name(), "home notes");
        assert!(!registry.list()[0].exists());
        registry.forget(&work);
        assert_eq!(names(&registry), ["home notes"]);
        assert!(
            home.join(SIDECAR_DIR).is_dir(),
            "forgetting deletes nothing"
        );

        std::fs::write(dir.path().join("settings/vaults.json"), "not json").unwrap();
        assert!(registry.list().is_empty());
        registry.remember(&home, None);
        assert_eq!(std::fs::read_to_string(&registry.file).unwrap(), "not json");
    }

    #[test]
    fn concurrent_registrations_keep_every_vault() {
        let dir = tempfile::tempdir().unwrap();
        let entries = 8;
        let start = std::sync::Barrier::new(entries);
        let file = dir.path().join("vaults.json");
        std::thread::scope(|threads| {
            for n in 0..entries {
                let registry = Registry::at(&file);
                let vault = dir.path().join(n.to_string());
                let start = &start;
                threads.spawn(move || {
                    start.wait();
                    registry.remember(&vault, None);
                });
            }
        });
        assert_eq!(Registry::at(file).list().len(), entries);
    }

    #[test]
    fn a_folder_becomes_a_vault_and_keeps_what_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("deep/in/notes");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("mine.md"), "kept\n").unwrap();
        let made = prepare(&root).unwrap();
        assert!(made.is_absolute() && made.join(SIDECAR_DIR).is_dir());
        assert_eq!(
            std::fs::read_to_string(root.join("mine.md")).unwrap(),
            "kept\n"
        );
        prepare(&root).unwrap();
        assert!(
            prepare(&dir.path().join("new"))
                .unwrap()
                .join(SIDECAR_DIR)
                .is_dir()
        );
        assert!(prepare(&root.join("mine.md")).is_err());
    }

    #[test]
    fn a_typed_path_is_carried_on_as_far_as_the_folders_allow() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["Notes", "notebook", "Work", ".hidden"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        std::fs::write(dir.path().join("words.txt"), "").unwrap();
        let stroke = std::path::MAIN_SEPARATOR;
        let base = format!("{}{stroke}", dir.path().display());
        let typed_in = |typed: &str| complete(&format!("{base}{typed}"));
        let done = |rest: &str| Some(format!("{base}{}", rest.replace('/', &stroke.to_string())));

        assert_eq!(typed_in("W"), done("Work/"));
        assert_eq!(typed_in("wo"), done("Work/"), "capitals aside");
        assert_eq!(typed_in("n"), done("Note"), "as much as they share");
        assert_eq!(typed_in("Note"), None, "nothing to add");
        assert_eq!(typed_in("words"), None, "a file is not a folder");
        assert_eq!(typed_in("zz"), None);
        assert_eq!(typed_in(".h"), done(".hidden/"));
        assert_eq!(complete("relative"), None);

        if let Some(home) = home() {
            assert_eq!(typed("~"), Some(home.clone()));
            assert_eq!(typed("~/notes"), Some(home.join("notes")));
            assert_eq!(typed("notes"), Some(home.join("notes")));
            assert_eq!(typed(" \"~/a b\" "), Some(home.join("a b")));
        }
        assert_eq!(typed("  "), None);
        if let Some(home) = home() {
            let stroke = std::path::MAIN_SEPARATOR;
            assert_eq!(shown(&home.join("notes")), format!("~{stroke}notes"));
            assert_eq!(shown(&home), "~");
            assert_eq!(typed(&shown(&home.join("notes"))), Some(home.join("notes")));
        }
        let full = dir.path().join("Work");
        assert_eq!(typed(&full.to_string_lossy()), Some(full));
    }

    #[test]
    fn where_a_path_starts_from_is_not_a_folder_of_notes() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("me");
        let stroke = std::path::MAIN_SEPARATOR;
        assert!(!could_hold_notes(&own, Some(&own)));
        let written = PathBuf::from(format!("{}{stroke}", own.display()));
        assert!(!could_hold_notes(&written, Some(&own)));
        assert!(could_hold_notes(&own.join("notes"), Some(&own)));
        assert!(could_hold_notes(&own, None));
        let disk = dir.path().ancestors().last().unwrap();
        assert!(!could_hold_notes(disk, Some(&own)));
    }
}
