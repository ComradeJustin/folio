use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

pub(crate) fn read<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// Lock a stable sibling because each save replaces the data file's inode.
pub(crate) fn lock(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub(crate) fn update<T>(path: &Path, edit: impl FnOnce(&mut T)) -> io::Result<()>
where
    T: DeserializeOwned + Default + Serialize,
{
    update_with(path, None, edit).map(|_| ())
}

/// Like [`update`], but copies a file that cannot be parsed to `aside` and starts again; true if it did.
pub(crate) fn update_or_replace<T>(
    path: &Path,
    aside: &Path,
    edit: impl FnOnce(&mut T),
) -> io::Result<bool>
where
    T: DeserializeOwned + Default + Serialize,
{
    update_with(path, Some(aside), edit)
}

fn update_with<T>(path: &Path, aside: Option<&Path>, edit: impl FnOnce(&mut T)) -> io::Result<bool>
where
    T: DeserializeOwned + Default + Serialize,
{
    let _lock = lock(path)?;
    let mut replaced = false;
    let mut data = match fs::read(path) {
        Ok(bytes) => match (serde_json::from_slice(&bytes), aside) {
            (Ok(data), _) => data,
            (Err(_), Some(aside)) => {
                folio_core::atomic_write_sibling(aside, &bytes)?;
                replaced = true;
                T::default()
            }
            (Err(e), None) => return Err(io::Error::other(e)),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => T::default(),
        Err(e) => return Err(e),
    };
    edit(&mut data);
    let mut bytes = serde_json::to_vec_pretty(&data).map_err(io::Error::other)?;
    bytes.push(b'\n');
    folio_core::atomic_write_sibling(&written_at(path), &bytes)?;
    Ok(replaced)
}

/// A symbolic link is written through, so that it stays a link.
fn written_at(path: &Path) -> PathBuf {
    let linked = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    match linked {
        true => fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
        false => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(to: &Path, at: &Path) -> io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(to, at);
    }

    #[test]
    fn a_file_that_is_a_link_stays_one() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles").join("settings.json");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "{\"font_size\": 17}").unwrap();
        let file = dir.path().join("settings.json");
        // (Not everyone may make links, on Windows.)
        if link(&real, &file).is_err() {
            return;
        }
        update(
            &file,
            |kept: &mut serde_json::Map<String, serde_json::Value>| {
                kept.insert("theme".to_owned(), "nord".into());
            },
        )
        .unwrap();
        let is_link = |file: &Path| fs::symlink_metadata(file).unwrap().file_type().is_symlink();
        assert!(is_link(&file) && !is_link(&real));
        let kept: serde_json::Value = read(&real).unwrap();
        assert_eq!(kept["theme"], "nord");
        assert_eq!(kept["font_size"], 17);
    }
}
