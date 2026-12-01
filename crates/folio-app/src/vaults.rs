//! Vault selection and the user's recently opened folders and notes.

use std::path::{Path, PathBuf};

use anyhow::Context;
use folio_core::{SIDECAR_DIR, Vault};
use serde::{Deserialize, Serialize};

use crate::Session;

/// A vault that has been opened here before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub path: PathBuf,
    /// The note that was being shown when it was last left.
    #[serde(default)]
    pub note: Option<String>,
}

impl Known {
    /// What to call it: the name of its folder.
    pub fn name(&self) -> String {
        name(&self.path)
    }

    /// Whether it is still there, and still a vault.
    pub fn exists(&self) -> bool {
        self.path.join(SIDECAR_DIR).is_dir()
    }
}

/// What to call a vault: the name of its folder.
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

/// The list of vaults, and where it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    file: PathBuf,
}

impl Registry {
    /// The user's own list, kept where their settings for programs are:
    /// `%APPDATA%\folio` on Windows, `~/.config/folio` on Linux, and
    /// `~/Library/Application Support/folio` on a Mac. `FOLIO_CONFIG_DIR`
    /// says otherwise.
    pub fn user() -> Option<Registry> {
        Some(Registry::at(config_dir()?.join("vaults.json")))
    }

    /// A list kept in a file of one's choosing.
    pub fn at(file: impl Into<PathBuf>) -> Registry {
        Registry { file: file.into() }
    }

    /// Somewhere to keep notes for someone who has not yet said where
    /// theirs are: a folder beside the list.
    pub fn starter(&self) -> PathBuf {
        let beside = self.file.parent().unwrap_or(Path::new("."));
        beside.join("notes")
    }

    /// The vaults that have been opened, most lately first.
    pub fn list(&self) -> Vec<Known> {
        crate::config::read::<Saved>(&self.file)
            .unwrap_or_default()
            .vaults
    }

    /// The one most lately opened that is still there.
    pub fn latest(&self) -> Option<Known> {
        self.list().into_iter().find(Known::exists)
    }

    /// What is remembered of a vault, if it has been opened before.
    pub fn find(&self, root: &Path) -> Option<Known> {
        let wanted = key(root);
        self.list()
            .into_iter()
            .find(|known| key(&known.path) == wanted)
    }

    /// Note that a vault was opened, or left with a note showing: it goes
    /// to the top of the list. With no note given, the one remembered for
    /// it stays.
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

    /// Take a vault off the list. The folder is left as it is.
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

/// The folder folio keeps what is the user's rather than a vault's in: the
/// list of vaults, and how the window was left. It is where the system
/// keeps such things (`%APPDATA%\folio` on Windows, `~/.config/folio` on
/// Linux, `~/Library/Application Support/folio` on a Mac), unless
/// `FOLIO_CONFIG_DIR` says otherwise.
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

/// A path as it is compared with another: in full, and on Windows without
/// regard to capitals or which way the strokes lean.
fn key(path: &Path) -> String {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = full.to_string_lossy().into_owned();
    let text = text.trim_end_matches(['/', '\\']).to_owned();
    match cfg!(windows) {
        true => text.replace('/', "\\").to_lowercase(),
        false => text,
    }
}

/// Whether two paths are of the same folder.
pub fn same(one: &Path, other: &Path) -> bool {
    key(one) == key(other)
}

/// Whether a folder could be meant as a folder of notes. The folder all of
/// someone's files are in could not, nor could a whole disk: either is where
/// a path starts from, and made a vault, everything under it would be taken
/// for notes.
pub fn could_hold_notes(root: &Path, home: Option<&Path>) -> bool {
    let own = home.is_some_and(|home| same(home, root));
    let full = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    !own && full.parent().is_some()
}

/// The user's own folder.
pub fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = std::env::var_os(name).filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home))
}

/// A folder's path as it is shown: from `~` where it is in the user's own
/// folder, which is shorter and is how it would be typed.
pub fn shown(path: &Path) -> String {
    let inside = home().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf));
    match inside {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

/// The folder that a path as typed means: `~` is the user's own folder, and
/// anything not in full is from there too, since a window has no folder of
/// its own that anyone would know of.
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

/// What has been typed of a folder's path, carried on as far as the folders
/// there are allow: to the one folder it could be, or to as much as those
/// it could be have in common. Nothing if there is nothing to add.
pub fn complete(text: &str) -> Option<String> {
    let split = text.rfind(['/', '\\']).map_or(0, |at| at + 1);
    let (before, started) = text.split_at(split);
    if before.is_empty() && !started.starts_with('~') {
        return None;
    }
    // (`~` alone is a folder, which wants its stroke.)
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
        // What is hidden is offered only once its dot has been typed.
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
    // As much as they all start with, capitals aside.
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

/// Ask for a folder with the system's own dialog for choosing one. Waits
/// for the answer, so it is for a thread of its own. Nothing if none was
/// chosen, or if this system has no such dialog to ask with.
pub fn browse() -> Option<PathBuf> {
    let asked = if cfg!(windows) {
        // A form of its own, on top, for the dialog to belong to: without
        // one it can open behind the window that asked.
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
        // Whichever of the usual two there is.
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
        // (Asked and answered, even if the answer was no.)
        return (answer.status.success() && !chosen.is_empty()).then(|| PathBuf::from(chosen));
    }
    None
}

/// Make a folder a vault, if it is not one: the folder is made if it is not
/// there, and folio's own folder is put in it. The notes in it, if it has
/// any, are left exactly as they are. Returns the vault's folder in full.
pub fn prepare(root: &Path) -> anyhow::Result<PathBuf> {
    let root = std::path::absolute(root)?;
    if root.is_file() {
        anyhow::bail!("{} is a file, not a folder", root.display());
    }
    std::fs::create_dir_all(&root)
        .with_context(|| format!("could not make the folder {}", root.display()))?;
    if !root.join(SIDECAR_DIR).is_dir() {
        Vault::init(&root)?;
    }
    Ok(root)
}

/// Which note to show in a vault that was opened without saying which: the
/// one that was showing when it was last left, if it is still there; or
/// the inbox; or the note most lately written in; or, in a vault with no
/// notes yet, an inbox to start with.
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
        // (Not what new notes start from, which are notes too.)
        .filter(|path| !path.starts_with(&format!("{}/", crate::presets::FOLDER)))
        .max_by_key(|path| written(path));
    latest.map_or_else(|| crate::workspace::INBOX.to_owned(), str::to_owned)
}

/// Where a frontend is to open: the vault, the note in it if one was asked
/// for, and whether this is the first time, with nowhere yet said to hold
/// notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub vault: PathBuf,
    pub note: Option<String>,
    pub first_time: bool,
}

/// Work out what to open from what a frontend was started with: a note or
/// a folder, a vault named outright, or neither. The window and the
/// terminal go by the same rules.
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
        // A folder is a vault to open, and is made one if it is not.
        (Some(folder), None) if folder.is_dir() => Ok(at(prepare(folder)?)),
        (None, Some(folder)) => Ok(at(prepare(folder)?)),
        // Nothing was said. The vault this was started in, if it was
        // started in one; or the one that was open last; or, the first
        // time, somewhere to begin, and the list of vaults to choose from.
        (None, None) => {
            let here = std::env::current_dir().ok();
            if let Some(root) = here.and_then(|here| Vault::find_root(&here)) {
                return Ok(at(root));
            }
            if let Some(known) = registry.and_then(Registry::latest) {
                return Ok(at(known.path));
            }
            let starter = registry
                .context("there is nowhere to keep notes: say which folder with --vault")?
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

        // Opening one again moves it up, and keeps the note it was left at
        // unless told another.
        registry.remember(&work, None);
        assert_eq!(names(&registry), ["Work", "home notes"]);
        assert_eq!(registry.list()[0].note.as_deref(), Some("plan.md"));
        registry.remember(&work, Some("ideas.md"));
        assert_eq!(
            registry.find(&work).unwrap().note.as_deref(),
            Some("ideas.md")
        );
        assert_eq!(registry.list().len(), 2, "each vault once");
        // (However its path is written.)
        let other = format!("{}/", work.display());
        assert!(same(Path::new(&other), &work));
        assert!(registry.find(Path::new(&other)).is_some());

        // One that is no longer there is not the latest, but stays listed
        // until it is forgotten.
        std::fs::remove_dir_all(&work).unwrap();
        assert_eq!(registry.latest().unwrap().name(), "home notes");
        assert!(!registry.list()[0].exists());
        registry.forget(&work);
        assert_eq!(names(&registry), ["home notes"]);
        assert!(
            home.join(SIDECAR_DIR).is_dir(),
            "forgetting deletes nothing"
        );

        // A file that cannot be read is an empty list.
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
        // Again changes nothing; a new folder is made; a file is refused.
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

        // `~` is the user's own folder.
        if let Some(home) = home() {
            assert_eq!(typed("~"), Some(home.clone()));
            assert_eq!(typed("~/notes"), Some(home.join("notes")));
            assert_eq!(typed("notes"), Some(home.join("notes")));
            assert_eq!(typed(" \"~/a b\" "), Some(home.join("a b")));
        }
        assert_eq!(typed("  "), None);
        // And it is shown the same way, where that is where it is.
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
        // Someone's own folder, however it is written; but any folder in it.
        assert!(!could_hold_notes(&own, Some(&own)));
        let written = PathBuf::from(format!("{}{stroke}", own.display()));
        assert!(!could_hold_notes(&written, Some(&own)));
        assert!(could_hold_notes(&own.join("notes"), Some(&own)));
        assert!(could_hold_notes(&own, None));
        // A whole disk.
        let disk = dir.path().ancestors().last().unwrap();
        assert!(!could_hold_notes(disk, Some(&own)));
    }
}
