use std::{fs, io, path::Path};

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
    let _lock = lock(path)?;
    let mut data = read(path)?;
    edit(&mut data);
    let mut bytes = serde_json::to_vec_pretty(&data).map_err(io::Error::other)?;
    bytes.push(b'\n');
    folio_core::atomic_write_sibling(path, &bytes)
}
