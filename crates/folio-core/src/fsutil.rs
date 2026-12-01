use std::{
    fs,
    io::{self, Write},
    path::Path,
    thread,
    time::Duration,
};

/// BLAKE3 hash of a file's bytes. Used to tell "the file still holds what we
/// last wrote" from "something else changed it".
pub type Hash = [u8; 32];

pub fn hash_bytes(bytes: &[u8]) -> Hash {
    *blake3::hash(bytes).as_bytes()
}

/// Atomically replace a file. A destination on a different filesystem
/// needs a staging file in its own directory.
pub fn atomic_write(tmp_dir: &Path, dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = parent_dir(dest);
    fs::create_dir_all(parent)?;
    fs::create_dir_all(tmp_dir)?;
    match replace_from(tmp_dir, dest, bytes, false) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            replace_from(parent, dest, bytes, false)
        }
        result => result,
    }
}

fn parent_dir(dest: &Path) -> &Path {
    dest.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Stage beside the destination when a separate staging directory is unnecessary.
pub fn atomic_write_sibling(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = parent_dir(dest);
    fs::create_dir_all(parent)?;
    replace_from(parent, dest, bytes, false)
}

/// Sync the staged file before replacement and restrict it to its owner on Unix.
pub fn atomic_write_private(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = parent_dir(dest);
    fs::create_dir_all(parent)?;
    replace_from(parent, dest, bytes, true)
}

fn replace_from(dir: &Path, dest: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    if !private {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dest)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0o666);
        builder.permissions(fs::Permissions::from_mode(mode));
    }
    let mut tmp = builder.prefix(".folio-write-").tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    if private {
        tmp.as_file().sync_all()?;
    }
    let mut staged = tmp.into_temp_path();
    let mut attempt = 0;
    loop {
        match staged.persist(dest) {
            Ok(()) => return Ok(()),
            Err(e) if e.error.kind() == io::ErrorKind::PermissionDenied && attempt < 3 => {
                staged = e.path;
                thread::sleep(Duration::from_millis(10 << attempt));
                attempt += 1;
            }
            Err(e) => return Err(e.error),
        }
    }
}

pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0xf) as usize] as char);
    }
    out
}

pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    s.as_bytes()
        .chunks(2)
        .map(|pair| {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            Some((hi * 16 + lo) as u8)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes = [0u8, 1, 0x7f, 0x80, 0xff];
        assert_eq!(from_hex(&to_hex(&bytes)).unwrap(), bytes);
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }
}
