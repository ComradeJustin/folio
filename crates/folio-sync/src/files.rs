//! Handles the files that notes link to, as they are on disk on this device.
//! Notes travel as CRDT updates, but a linked file travels whole as a blob
//! named by its content hash. The module checks if a path can be carried, reads
//! the current file state, and writes received files into place.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use folio_core::{Hash, NOTE_EXTENSIONS, SIDECAR_DIR, atomic_write, hash_bytes};
use serde::{Deserialize, Serialize};

/// The state of a file at the last check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// The hash of its content.
    pub hash: Hash,
    pub len: u64,
    /// Time of the last write, in nanoseconds since the Unix epoch. With `len`,
    /// it shows an unchanged file without a read.
    pub modified: i64,
}

/// Returns true if the file at a vault path can be carried: inside the vault,
/// not a note, and not hidden. Received paths get the same check, so no device
/// can write outside the vault or into `.folio`.
pub fn is_carried(path: &str) -> bool {
    let inside = !path.is_empty()
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != ".."
                && !part.starts_with('.')
                && !part.contains(['\\', ':', '\0'])
        });
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'));
    let note = extension.is_some_and(|(_, extension)| {
        NOTE_EXTENSIONS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension))
    });
    inside && !note
}

/// Returns the disk path of a vault path.
pub fn on_disk(root: &Path, path: &str) -> PathBuf {
    let mut file = root.to_path_buf();
    file.extend(path.split('/'));
    file
}

/// Returns the current state of the file at `path`, or `None` if no file is
/// there. Reuses `known` without a read if the length and write time match.
pub fn look(root: &Path, path: &str, known: Option<&Seen>) -> Option<Seen> {
    let file = on_disk(root, path);
    let meta = fs::metadata(&file).ok().filter(|meta| meta.is_file())?;
    let (len, modified) = (meta.len(), modified(&meta));
    if let Some(known) = known.filter(|known| known.len == len && known.modified == modified) {
        return Some(known.clone());
    }
    let hash = hash_bytes(&fs::read(&file).ok()?);
    Some(Seen {
        hash,
        len,
        modified,
    })
}

fn modified(meta: &fs::Metadata) -> i64 {
    let since = meta.modified().ok().map(|at| at.duration_since(UNIX_EPOCH));
    let nanos = |length: std::time::Duration| i64::try_from(length.as_nanos()).unwrap_or(i64::MAX);
    match since {
        Some(Ok(after)) => nanos(after),
        Some(Err(before)) => -nanos(before.duration()),
        None => 0,
    }
}

/// Writes a received file to its vault path atomically. If a file is there and
/// `keep_as` names a device, renames the old file beside it with that device
/// name.
pub fn place(root: &Path, path: &str, bytes: &[u8], keep_as: Option<&str>) -> io::Result<Seen> {
    let file = on_disk(root, path);
    if let Some(device) = keep_as
        && file.is_file()
    {
        let kept = free_beside(&file, device);
        fs::rename(&file, &kept)?;
    }
    atomic_write(&root.join(SIDECAR_DIR).join("tmp"), &file, bytes)?;
    let meta = fs::metadata(&file)?;
    Ok(Seen {
        hash: hash_bytes(bytes),
        len: meta.len(),
        modified: modified(&meta),
    })
}

/// Returns an unused name beside `file` that names the device, such as `chart
/// (from laptop).png` or `chart (from laptop 2).png`.
fn free_beside(file: &Path, device: &str) -> PathBuf {
    let stem = file
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let extension = file.extension().map(|e| e.to_string_lossy().into_owned());
    let mut tried = 1;
    loop {
        let mark = match tried {
            1 => format!("{stem} (from {device})"),
            more => format!("{stem} (from {device} {more})"),
        };
        let name = match &extension {
            Some(extension) => format!("{mark}.{extension}"),
            None => mark,
        };
        let beside = file.with_file_name(name);
        if !beside.exists() {
            return beside;
        }
        tried += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_inside_the_vault_that_are_not_notes_or_hidden_are_carried() {
        for carried in [
            "assets/chart.png",
            "paper.pdf",
            "data/2026/table.csv",
            "assets/no extension",
        ] {
            assert!(is_carried(carried), "{carried}");
        }
        for not in [
            "",
            "note.md",
            "work/plan.typ",
            "Loud.MD",
            ".folio/settings.json",
            ".folio/sync.json",
            "assets/.hidden.png",
            ".git/config",
            "../outside.png",
            "assets/../../outside.png",
            "/etc/passwd",
            "assets//chart.png",
            "C:/Users/chart.png",
            "assets\\chart.png",
        ] {
            assert!(!is_carried(not), "{not}");
        }
    }

    #[test]
    fn a_file_is_looked_at_and_not_read_again_while_it_is_as_it_was() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(look(dir.path(), "assets/a.png", None), None);

        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("assets/a.png"), b"pixels").unwrap();
        let seen = look(dir.path(), "assets/a.png", None).unwrap();
        assert_eq!((seen.hash, seen.len), (hash_bytes(b"pixels"), 6));
        assert_eq!(look(dir.path(), "assets", None), None);

        let mut believed = seen.clone();
        believed.hash = [0; 32];
        assert_eq!(
            look(dir.path(), "assets/a.png", Some(&believed)),
            Some(believed)
        );
        fs::write(dir.path().join("assets/a.png"), b"more pixels").unwrap();
        let again = look(dir.path(), "assets/a.png", Some(&seen)).unwrap();
        assert_eq!(again.hash, hash_bytes(b"more pixels"));
    }

    #[test]
    fn a_file_that_arrives_is_put_in_place_and_one_in_its_way_can_be_kept() {
        let dir = tempfile::TempDir::new().unwrap();
        let read = |path: &str| fs::read(dir.path().join(path)).ok();

        let seen = place(dir.path(), "assets/a.png", b"first", None).unwrap();
        assert_eq!(read("assets/a.png").unwrap(), b"first");
        assert_eq!(look(dir.path(), "assets/a.png", None), Some(seen));

        place(dir.path(), "assets/a.png", b"second", None).unwrap();
        assert_eq!(read("assets/a.png").unwrap(), b"second");
        place(dir.path(), "assets/a.png", b"third", Some("laptop")).unwrap();
        assert_eq!(read("assets/a.png").unwrap(), b"third");
        assert_eq!(read("assets/a (from laptop).png").unwrap(), b"second");
        place(dir.path(), "assets/a.png", b"fourth", Some("laptop")).unwrap();
        assert_eq!(read("assets/a (from laptop 2).png").unwrap(), b"third");
        assert_eq!(read("assets/a (from laptop).png").unwrap(), b"second");
    }
}
