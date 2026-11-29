//! Folders: where in a vault its notes are kept.
//!
//! A folder is a directory of the vault, named by its path from the top with
//! `/` between the parts, as a note is. An empty folder is still a folder:
//! it is somewhere to put the next note.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use folio_core::NotePath;

use crate::attach::ASSETS;

/// How deep folders are looked for on disk.
const DEEPEST: usize = 16;

/// The folder a folder (or a note) is in: nothing for one at the top.
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// A folder's own name, without the folders it is in.
pub fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The path of something called `name` in `folder`.
pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Whether a path is a folder itself or is somewhere inside it. Everything
/// is inside the top of the vault, which has no name.
pub fn is_under(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path == folder
        || (path.starts_with(folder) && path.as_bytes().get(folder.len()) == Some(&b'/'))
}

/// Where a path ends up when the folder `from` becomes `to`: nowhere new if
/// it is not in that folder.
pub fn moved(path: &str, from: &str, to: &str) -> Option<String> {
    if from.is_empty() || !is_under(path, from) {
        return None;
    }
    Some(format!("{to}{}", &path[from.len()..]))
}

/// What was typed as the name of a folder, as a folder's path; or why it
/// cannot be one.
pub fn clean(typed: &str) -> Result<String, String> {
    let path = typed.trim().replace('\\', "/");
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Err("A folder needs a name".to_owned());
    }
    // A folder can be named whatever a note in it could be reached by.
    match NotePath::parse(&format!("{path}/note.md")) {
        Ok(_) => Ok(path.to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether a directory of the vault is a folder for notes: not one that is
/// hidden, and not the one pictures are saved in.
fn for_notes(name: &str) -> bool {
    !name.starts_with('.') && name != ASSETS
}

fn walk(directory: &Path, path: &str, depth: usize, found: &mut BTreeSet<String>) {
    if depth > DEEPEST {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_directory && for_notes(&name) {
            let inner = join(path, &name);
            walk(&entry.path(), &inner, depth + 1, found);
            found.insert(inner);
        }
    }
}

/// Every folder of a vault: those there are on disk, and those its notes say
/// they are in (a note just made may not have reached the disk yet).
pub fn all<'a>(root: &Path, notes: impl IntoIterator<Item = &'a NotePath>) -> Vec<String> {
    let mut found = BTreeSet::new();
    walk(root, "", 0, &mut found);
    for note in notes {
        let mut folder = note.parent();
        while !folder.is_empty() {
            found.insert(folder.to_owned());
            folder = parent(folder);
        }
    }
    found.into_iter().collect()
}

/// The folders directly inside `of`, by name.
pub fn children<'a>(folders: &'a [String], of: &str) -> Vec<&'a str> {
    let mut inside: Vec<&str> = folders
        .iter()
        .map(String::as_str)
        .filter(|folder| parent(folder) == of)
        .collect();
    inside.sort_by_key(|folder| name(folder).to_lowercase());
    inside
}

fn on_disk(root: &Path, folder: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(folder.split('/').filter(|part| !part.is_empty()));
    path
}

/// Make a folder, and any folders it is in that are not there yet.
pub fn create(root: &Path, folder: &str) -> io::Result<()> {
    std::fs::create_dir_all(on_disk(root, folder))
}

/// Move whatever is still in the folder `from` (pictures, and anything else
/// that is not a note) to the same place in `to`, and take away what is left
/// empty. The notes are moved first, by the vault.
pub fn move_rest(root: &Path, from: &str, to: &str) -> io::Result<()> {
    fn carry(from: &Path, to: &Path) -> io::Result<()> {
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                std::fs::create_dir_all(&target)?;
                carry(&entry.path(), &target)?;
                let _ = std::fs::remove_dir(entry.path());
            } else if !target.exists() {
                std::fs::rename(entry.path(), target)?;
            }
        }
        Ok(())
    }
    let (source, target) = (on_disk(root, from), on_disk(root, to));
    if !source.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(&target)?;
    carry(&source, &target)?;
    remove_empty(root, from);
    Ok(())
}

/// Take away a folder and the folders in it, as far as they are empty.
/// Returns whether the folder itself is gone.
pub fn remove_empty(root: &Path, folder: &str) -> bool {
    fn prune(directory: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return !directory.exists();
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                prune(&entry.path());
            }
        }
        std::fs::remove_dir(directory).is_ok()
    }
    if folder.is_empty() {
        return false;
    }
    prune(&on_disk(root, folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_named_by_their_paths() {
        assert_eq!((parent("a/b/c"), name("a/b/c")), ("a/b", "c"));
        assert_eq!((parent("top"), name("top")), ("", "top"));
        assert_eq!(join("", "a"), "a");
        assert_eq!(join("a/b", "c.md"), "a/b/c.md");

        assert!(is_under("a/b/c.md", "a/b") && is_under("a/b", "a/b"));
        assert!(is_under("anything", ""));
        assert!(!is_under("a/bc/d.md", "a/b"), "not just the same letters");

        assert_eq!(moved("a/b/c.md", "a/b", "x").as_deref(), Some("x/c.md"));
        assert_eq!(moved("a/b", "a/b", "x/y").as_deref(), Some("x/y"));
        assert_eq!(moved("a/bc.md", "a/b", "x"), None);

        assert_eq!(clean("  projects\\2026/ ").as_deref(), Ok("projects/2026"));
        assert!(clean("").is_err() && clean(" / ").is_err());
        assert!(clean(".hidden").is_err(), "nothing hidden");
        assert!(clean("a/../b").is_err(), "nowhere outside the vault");
    }

    #[test]
    fn a_vault_has_the_folders_on_disk_and_those_its_notes_are_in() {
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        for folder in ["projects/old", "empty", ".folio/cache", "assets", "Work"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let notes = [
            NotePath::parse("projects/plan.md").unwrap(),
            NotePath::parse("journal/2026/may.md").unwrap(),
            NotePath::parse("top.md").unwrap(),
        ];
        let folders = all(root, &notes);
        assert_eq!(
            folders,
            [
                "Work",
                "empty",
                "journal",
                "journal/2026",
                "projects",
                "projects/old"
            ]
        );
        // Those at the top, by name whatever their case; and those in one.
        assert_eq!(
            children(&folders, ""),
            ["empty", "journal", "projects", "Work"]
        );
        assert_eq!(children(&folders, "projects"), ["projects/old"]);
        assert!(children(&folders, "empty").is_empty());
    }

    #[test]
    fn what_is_left_in_a_folder_moves_with_it() {
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        create(root, "a/pics").unwrap();
        std::fs::write(root.join("a/pics/one.png"), "1").unwrap();
        std::fs::write(root.join("a/data.csv"), "2").unwrap();
        create(root, "a/nothing").unwrap();

        move_rest(root, "a", "b/c").unwrap();
        assert_eq!(std::fs::read(root.join("b/c/pics/one.png")).unwrap(), b"1");
        assert_eq!(std::fs::read(root.join("b/c/data.csv")).unwrap(), b"2");
        assert!(!root.join("a").exists(), "nothing is left behind");

        // A folder with something in it is not taken away; an empty one is.
        assert!(!remove_empty(root, "b"));
        assert!(root.join("b/c/data.csv").exists());
        create(root, "gone/inside").unwrap();
        assert!(remove_empty(root, "gone"));
        assert!(!remove_empty(root, ""), "the vault itself stays");
    }
}
