//! Labels a vault keeps for itself.
//!
//! A label is in a vault because a note has it. A vault can also keep
//! labels that no note has yet, so that the names it means to sort its
//! notes by are there to be chosen before the first note that wants one:
//! they are a list of names in `.folio/labels.json`. A kept label stays
//! kept when notes come to have it, and so is still there when the last of
//! them gives it up.

use std::{io, path::Path};

use crate::{SIDECAR_DIR, atomic_write, structure};

/// The file the kept labels are in, in the vault's own folder.
pub const FILE: &str = "labels.json";

/// The longest a label's name is taken to be.
const LONGEST: usize = 100;

/// A name as a label can have it: no `#` before it, and nothing in it
/// that a label in a note could not have. Nothing, if that leaves no name.
pub fn name(typed: &str) -> Option<String> {
    let name = typed.trim().trim_start_matches('#');
    let fits = !name.is_empty()
        && name.chars().count() <= LONGEST
        && name.chars().all(structure::is_label_char);
    fits.then(|| name.to_owned())
}

/// Whether two names are one label: capitals do not tell labels apart.
fn same(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// The labels a vault keeps, in the order of their names. A file that is
/// not there, or cannot be read as a list of names, keeps none; and a name
/// in it that no label could have is passed over.
pub fn kept(root: &Path) -> Vec<String> {
    let said = std::fs::read_to_string(root.join(SIDECAR_DIR).join(FILE)).unwrap_or_default();
    let listed: Vec<String> = serde_json::from_str(&said).unwrap_or_default();
    let mut kept: Vec<String> = Vec::new();
    for label in listed.iter().filter_map(|label| name(label)) {
        if !kept.iter().any(|known| same(known, &label)) {
            kept.push(label);
        }
    }
    kept.sort_by_key(|label| label.to_lowercase());
    kept
}

fn write(root: &Path, kept: &[String]) -> io::Result<()> {
    let folder = root.join(SIDECAR_DIR);
    let mut said = serde_json::to_string_pretty(kept).map_err(io::Error::other)?;
    said.push('\n');
    atomic_write(&folder.join("tmp"), &folder.join(FILE), said.as_bytes())
}

/// Keep a label. Whether it was not kept already.
pub fn keep(root: &Path, label: &str) -> io::Result<bool> {
    let Some(label) = name(label) else {
        return Ok(false);
    };
    let mut kept = kept(root);
    if kept.iter().any(|known| same(known, &label)) {
        return Ok(false);
    }
    kept.push(label);
    kept.sort_by_key(|label| label.to_lowercase());
    write(root, &kept).map(|()| true)
}

/// Keep a label no longer. Whether it was kept.
pub fn forget(root: &Path, label: &str) -> io::Result<bool> {
    let mut kept = kept(root);
    let before = kept.len();
    kept.retain(|known| !same(known, label));
    if kept.len() == before {
        return Ok(false);
    }
    write(root, &kept).map(|()| true)
}

/// Call a kept label something else. Given the name of another label that
/// is kept, the two are one from then on. Whether it was kept.
pub fn rename(root: &Path, label: &str, to: &str) -> io::Result<bool> {
    let Some(to) = name(to) else {
        return Ok(false);
    };
    let mut kept = kept(root);
    let before = kept.len();
    kept.retain(|known| !same(known, label));
    if kept.len() == before {
        return Ok(false);
    }
    if !kept.iter().any(|known| same(known, &to)) {
        kept.push(to);
    }
    kept.sort_by_key(|label| label.to_lowercase());
    write(root, &kept).map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(SIDECAR_DIR)).unwrap();
        dir
    }

    #[test]
    fn a_label_is_kept_once_whatever_its_capitals_and_listed_by_name() {
        let dir = vault();
        let root = dir.path();
        assert_eq!(kept(root), Vec::<String>::new());
        assert!(keep(root, "reading").unwrap());
        assert!(keep(root, "#Ideas").unwrap());
        assert!(!keep(root, "READING").unwrap(), "kept already");
        assert_eq!(kept(root), ["Ideas", "reading"]);
        // It is a list of names in the vault's own folder, and nothing
        // is left behind of the writing of it.
        let said = std::fs::read_to_string(root.join(".folio/labels.json")).unwrap();
        assert_eq!(said, "[\n  \"Ideas\",\n  \"reading\"\n]\n");
        assert!(forget(root, "ideas").unwrap());
        assert!(!forget(root, "ideas").unwrap(), "not kept any more");
        assert_eq!(kept(root), ["reading"]);
    }

    #[test]
    fn a_kept_label_is_renamed_and_two_of_one_name_are_one() {
        let dir = vault();
        let root = dir.path();
        for label in ["reading", "to-read", "work"] {
            keep(root, label).unwrap();
        }
        assert!(rename(root, "work", "office").unwrap());
        assert_eq!(kept(root), ["office", "reading", "to-read"]);
        assert!(rename(root, "to-read", "Reading").unwrap());
        assert_eq!(kept(root), ["office", "reading"]);
        assert!(!rename(root, "nothing", "something").unwrap());
        assert!(!rename(root, "office", "two words").unwrap());
        assert_eq!(kept(root), ["office", "reading"]);
    }

    #[test]
    fn a_name_no_label_could_have_is_not_kept_and_not_read() {
        let dir = vault();
        let root = dir.path();
        for not_one in [
            "",
            "#",
            "two words",
            "tab\tbed",
            "new\nline",
            "esc\u{1b}[31m",
        ] {
            assert_eq!(name(not_one), None, "{not_one:?}");
            assert!(!keep(root, not_one).unwrap(), "{not_one:?}");
        }
        assert_eq!(name(&"x".repeat(101)), None);
        assert_eq!(
            name(" #project/folio_2 ").as_deref(),
            Some("project/folio_2")
        );
        // A file written by something else is read for the names in it
        // that are names, once each; and one that is no list keeps none.
        let file = root.join(".folio/labels.json");
        let written = r#"["ok", "two words", "OK", "esc\u001b[2J", "also-ok"]"#;
        std::fs::write(&file, written).unwrap();
        assert_eq!(kept(root), ["also-ok", "ok"]);
        std::fs::write(&file, r#"{"labels": ["ok"]}"#).unwrap();
        assert_eq!(kept(root), Vec::<String>::new());
    }
}
