//! Folders of a vault. A folder is a vault directory, named by its path from
//! the top with `/` separators, as a note is. An empty folder remains a folder,
//! for the next note.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use folio_core::NotePath;

use crate::attach::ASSETS;

/// Maximum folder depth of the disk scan.
const DEEPEST: usize = 16;

/// Returns the parent folder of a folder or note path, or an empty string at
/// the top.
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Returns the last part of a folder path.
pub fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Returns the note path for `typed`: a valid note path as is, else a note name
/// with `extension` appended. A dot is part of a name, as in `v1.2 plan`.
pub fn note_path(typed: &str, extension: &str) -> folio_core::Result<NotePath> {
    NotePath::parse(typed).or_else(|_| NotePath::parse(&format!("{typed}.{extension}")))
}

/// Returns the path of `name` in `folder`.
pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Returns true if `path` is `folder` or is inside it. Every path is inside the
/// top folder, which has an empty name.
pub fn is_under(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path == folder
        || (path.starts_with(folder) && path.as_bytes().get(folder.len()) == Some(&b'/'))
}

/// Returns the new path of `path` when folder `from` becomes `to`, or `None` if
/// it is not in `from`.
pub fn moved(path: &str, from: &str, to: &str) -> Option<String> {
    if from.is_empty() || !is_under(path, from) {
        return None;
    }
    Some(format!("{to}{}", &path[from.len()..]))
}

/// Converts a typed folder name to a folder path, or returns the reason it is
/// not valid.
pub fn clean(typed: &str) -> Result<String, String> {
    let path = typed.trim().replace('\\', "/");
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Err("A folder must have a name".to_owned());
    }
    // A folder name is valid if a note path inside the folder is valid.
    match NotePath::parse(&format!("{path}/note.md")) {
        Ok(_) => Ok(path.to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

/// Returns true if a vault directory is a note folder: not hidden and not
/// `ASSETS`.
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

/// Returns all folders of a vault: folders on disk and parents of `notes`. A
/// new note is not always on disk yet.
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

/// Returns the folders directly inside `of`, sorted by name.
pub fn children<'a>(folders: &'a [String], of: &str) -> Vec<&'a str> {
    let mut inside: Vec<&str> = folders
        .iter()
        .map(String::as_str)
        .filter(|folder| parent(folder) == of)
        .collect();
    inside.sort_by_key(|folder| name(folder).to_lowercase());
    inside
}

pub struct TreeRow<'a> {
    pub path: &'a str,
    pub label: String,
    pub depth: usize,
    pub icon: crate::Icon,
    pub current: bool,
}

pub fn visible_rows<'a>(
    panel: &'a crate::Panel,
    showing: &str,
    mut visit: impl FnMut(TreeRow<'a>),
) {
    fn visit_folder<'a>(
        panel: &'a crate::Panel,
        folder: &str,
        depth: usize,
        showing: &str,
        visit: &mut impl FnMut(TreeRow<'a>),
    ) {
        for path in children(&panel.folders, folder) {
            let closed = panel.folded.iter().any(|folded| folded == path);
            let label = if closed {
                let count = panel
                    .notes
                    .iter()
                    .filter(|note| note.path.is_at_or_under(path))
                    .count();
                format!("{}  {count}", name(path))
            } else {
                name(path).to_owned()
            };
            visit(TreeRow {
                path,
                label,
                depth,
                icon: if closed {
                    crate::Icon::Folder
                } else {
                    crate::Icon::FolderOpen
                },
                current: false,
            });
            if !closed {
                visit_folder(panel, path, depth + 1, showing, visit);
            }
        }
        for note in panel
            .notes
            .iter()
            .filter(|note| note.path.parent() == folder)
        {
            visit(TreeRow {
                path: note.path.as_str(),
                label: note.path.stem().to_owned(),
                depth,
                icon: crate::Icon::Note,
                current: note.path.as_str() == showing,
            });
        }
    }
    visit_folder(panel, "", 0, showing, &mut visit);
}

fn on_disk(root: &Path, folder: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(folder.split('/').filter(|part| !part.is_empty()));
    path
}

/// Creates a folder and its parent folders that do not exist.
pub fn create(root: &Path, folder: &str) -> io::Result<()> {
    std::fs::create_dir_all(on_disk(root, folder))
}

/// Deletes a folder and its subfolders where they are empty. Returns true if
/// the folder itself is deleted.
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
        assert_eq!(
            children(&folders, ""),
            ["empty", "journal", "projects", "Work"]
        );
        assert_eq!(children(&folders, "projects"), ["projects/old"]);
        assert!(children(&folders, "empty").is_empty());
    }

    #[test]
    fn only_a_folder_with_nothing_in_it_is_taken_away() {
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        create(root, "kept/inside").unwrap();
        std::fs::write(root.join("kept/inside/data.csv"), "1").unwrap();
        assert!(!remove_empty(root, "kept"));
        assert!(root.join("kept/inside/data.csv").exists());

        create(root, "gone/inside").unwrap();
        assert!(remove_empty(root, "gone"));
        assert!(!root.join("gone").exists());
        assert!(!remove_empty(root, ""), "the vault itself stays");
    }
}
