//! What the relay keeps on disk: a folder to a room.
//!
//! ```text
//! DATA/rooms/<room, in hex>/
//!     room.json     what the room's token hashes to, and when the room was made
//!     log           every entry, one after another: a length, then the entry
//!     blobs/<name>  a file, under the name its sender gave it
//! ```
//!
//! The log is only ever added to. An entry's number is its place in the
//! file, counting from one, so nothing but the file itself has to be kept
//! right: when a room is opened the log is read through once to find where
//! each entry starts, and an entry that was cut short by the relay being
//! stopped in the middle of writing it is taken off the end.
//!
//! Nothing here is plain: entries and blobs arrive sealed, and a room's
//! folder is named by what the room is called, which says nothing of the
//! vault.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::keys::{BLOB_LEN, ROOM_LEN};

/// What a room's folder says of the room.
#[derive(Serialize, Deserialize)]
struct Meta {
    /// SHA-256 of the room's token, in hex.
    check: String,
    /// What tells this room from one made later under the same name.
    epoch: String,
}

/// The bytes before each entry in the log: how long the entry is.
const HEADER: u64 = 4;

pub(crate) struct Room {
    dir: PathBuf,
    check: [u8; 32],
    epoch: [u8; 16],
    log: File,
    /// Where each entry's header starts in the log.
    starts: Vec<u64>,
    /// How long the log is.
    end: u64,
    /// How much the room's blobs hold, together.
    blob_bytes: u64,
}

/// The folder of a room.
pub(crate) fn room_dir(data: &Path, room: &[u8; ROOM_LEN]) -> PathBuf {
    data.join("rooms").join(folio_core::to_hex(room))
}

/// How many rooms there are.
pub(crate) fn count_rooms(data: &Path) -> usize {
    fs::read_dir(data.join("rooms")).map_or(0, |rooms| rooms.flatten().count())
}

impl Room {
    /// Whether a room has been made in this folder.
    pub fn exists(dir: &Path) -> bool {
        dir.join("room.json").is_file()
    }

    /// Make a room, whose token hashes to `check`.
    pub fn create(dir: &Path, check: [u8; 32], epoch: [u8; 16]) -> io::Result<Room> {
        fs::create_dir_all(dir.join("blobs"))?;
        let meta = Meta {
            check: folio_core::to_hex(&check),
            epoch: folio_core::to_hex(&epoch),
        };
        let text = serde_json::to_string(&meta).expect("two strings");
        // The log first: a room is there once what says so is.
        File::create(dir.join("log"))?.sync_all()?;
        let mut file = File::create(dir.join("room.json"))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Room::open(dir)
    }

    /// Open a room that was made before.
    pub fn open(dir: &Path) -> io::Result<Room> {
        let unreadable = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} could not be read", dir.join("room.json").display()),
            )
        };
        let text = fs::read_to_string(dir.join("room.json"))?;
        let meta: Meta = serde_json::from_str(&text).map_err(|_| unreadable())?;
        let bytes = |hex: &str| folio_core::from_hex(hex).ok_or_else(unreadable);
        let check: [u8; 32] = bytes(&meta.check)?.try_into().map_err(|_| unreadable())?;
        let epoch: [u8; 16] = bytes(&meta.epoch)?.try_into().map_err(|_| unreadable())?;

        let mut log = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("log"))?;
        let (starts, end) = entries(&mut log)?;
        // What was half written when the relay last stopped is not an
        // entry: nobody was told it was kept.
        if log.metadata()?.len() != end {
            tracing::warn!(dir = %dir.display(), "the log ended in half an entry; taking it off");
            log.set_len(end)?;
        }
        log.seek(SeekFrom::Start(end))?;

        fs::create_dir_all(dir.join("blobs"))?;
        let mut blob_bytes = 0;
        for blob in fs::read_dir(dir.join("blobs"))?.flatten() {
            let name = blob.file_name();
            if name.to_string_lossy().ends_with(".tmp") {
                // A blob that was being written when the relay stopped.
                let _ = fs::remove_file(blob.path());
                continue;
            }
            blob_bytes += blob.metadata().map_or(0, |meta| meta.len());
        }
        Ok(Room {
            dir: dir.to_path_buf(),
            check,
            epoch,
            log,
            starts,
            end,
            blob_bytes,
        })
    }

    pub fn check(&self) -> &[u8; 32] {
        &self.check
    }

    pub fn epoch(&self) -> &[u8; 16] {
        &self.epoch
    }

    /// The number of the last entry: how many there are.
    pub fn head(&self) -> u64 {
        self.starts.len() as u64
    }

    /// How much the room holds, in bytes: its log and its blobs.
    pub fn used(&self) -> u64 {
        self.end + self.blob_bytes
    }

    /// Add an entry to the log, and return its number. It is on disk when
    /// this returns.
    pub fn append(&mut self, data: &[u8]) -> io::Result<u64> {
        let length = u32::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "an entry too long"))?;
        // In one write, so that as little as can be is ever half there.
        let mut record = Vec::with_capacity(data.len() + HEADER as usize);
        record.extend_from_slice(&length.to_be_bytes());
        record.extend_from_slice(data);
        let written = self
            .log
            .write_all(&record)
            .and_then(|()| self.log.sync_data());
        if let Err(e) = written {
            // Whatever part of it was written is not an entry.
            let _ = self.log.set_len(self.end);
            let _ = self.log.seek(SeekFrom::Start(self.end));
            return Err(e);
        }
        self.starts.push(self.end);
        self.end += record.len() as u64;
        Ok(self.head())
    }

    /// The entries after number `after`, in order: as many as fit in
    /// `budget` bytes, and one at least if there is one.
    pub fn read(&self, after: u64, budget: usize) -> io::Result<Vec<(u64, Vec<u8>)>> {
        let mut out = Vec::new();
        let Some(start) = self.starts.get(after as usize) else {
            return Ok(out);
        };
        // (Another handle on the file: the one that writes stays at the
        // end of it.)
        let mut log = File::open(self.dir.join("log"))?;
        log.seek(SeekFrom::Start(*start))?;
        let mut taken = 0;
        for seq in after + 1..=self.head() {
            let mut header = [0u8; HEADER as usize];
            log.read_exact(&mut header)?;
            let length = u32::from_be_bytes(header) as usize;
            if !out.is_empty() && taken + length > budget {
                break;
            }
            let mut data = vec![0u8; length];
            log.read_exact(&mut data)?;
            taken += length;
            out.push((seq, data));
        }
        Ok(out)
    }

    pub fn blob_file(&self, name: &[u8; BLOB_LEN]) -> PathBuf {
        self.dir.join("blobs").join(folio_core::to_hex(name))
    }

    /// Count a blob that is about to be written as held.
    pub fn reserve(&mut self, bytes: u64) {
        self.blob_bytes += bytes;
    }

    /// Take back what was counted for a blob that could not be written.
    pub fn release(&mut self, bytes: u64) {
        self.blob_bytes = self.blob_bytes.saturating_sub(bytes);
    }
}

/// Write a blob where it is to be, all of it or none.
pub(crate) fn write_blob(file: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let written = File::create(&tmp).and_then(|mut out| {
        out.write_all(data)?;
        out.sync_all()
    });
    let moved = written.and_then(|()| fs::rename(&tmp, file));
    if moved.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    moved
}

/// Where each whole entry starts in a log, and where the last of them ends.
fn entries(log: &mut File) -> io::Result<(Vec<u64>, u64)> {
    let length = log.metadata()?.len();
    let mut reader = io::BufReader::new(log);
    reader.seek(SeekFrom::Start(0))?;
    let mut starts = Vec::new();
    let mut at = 0u64;
    loop {
        if at + HEADER > length {
            break;
        }
        let mut header = [0u8; HEADER as usize];
        reader.read_exact(&mut header)?;
        let next = at + HEADER + u64::from(u32::from_be_bytes(header));
        if next > length {
            break;
        }
        starts.push(at);
        reader.seek_relative((next - at - HEADER) as i64)?;
        at = next;
    }
    Ok((starts, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(dir: &Path) -> Room {
        Room::create(dir, [7; 32], [9; 16]).unwrap()
    }

    #[test]
    fn entries_are_numbered_from_one_and_read_back_in_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut room = room(dir.path());
        assert_eq!(room.head(), 0);
        assert!(room.read(0, 1000).unwrap().is_empty());

        assert_eq!(room.append(b"one").unwrap(), 1);
        assert_eq!(room.append(b"").unwrap(), 2);
        assert_eq!(room.append(b"three").unwrap(), 3);
        let all = room.read(0, 1000).unwrap();
        assert_eq!(
            all,
            [
                (1, b"one".to_vec()),
                (2, Vec::new()),
                (3, b"three".to_vec())
            ]
        );
        assert_eq!(room.read(2, 1000).unwrap(), [(3, b"three".to_vec())]);
        assert!(room.read(3, 1000).unwrap().is_empty());
        assert!(room.read(99, 1000).unwrap().is_empty());
        // A few at a time, where they do not all fit: one at least.
        assert_eq!(room.read(0, 1).unwrap(), [(1, b"one".to_vec())]);
        assert_eq!(room.read(0, 3).unwrap().len(), 2);
        assert_eq!(room.used(), 3 * HEADER + 8);
    }

    #[test]
    fn a_room_is_as_it_was_when_it_is_opened_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut made = room(dir.path());
        made.append(b"one").unwrap();
        made.append(b"two").unwrap();
        fs::write(made.blob_file(&[1; BLOB_LEN]), b"a blob").unwrap();
        drop(made);

        assert!(Room::exists(dir.path()));
        let mut room = Room::open(dir.path()).unwrap();
        assert_eq!((room.check(), room.epoch()), (&[7; 32], &[9; 16]));
        assert_eq!(room.head(), 2);
        assert_eq!(room.used(), 2 * HEADER + 6 + 6);
        assert_eq!(room.append(b"three").unwrap(), 3);
        assert_eq!(room.read(1, 1000).unwrap().len(), 2);
    }

    #[test]
    fn half_an_entry_at_the_end_of_the_log_is_taken_off() {
        // The relay stopped while writing: a length that promises more
        // than is there, or only part of a length.
        for torn in [&[0u8, 0, 0, 9, b'h', b'a'][..], &[0u8, 0][..]] {
            let dir = tempfile::TempDir::new().unwrap();
            let mut made = room(dir.path());
            made.append(b"whole").unwrap();
            drop(made);
            let mut log = File::options()
                .append(true)
                .open(dir.path().join("log"))
                .unwrap();
            log.write_all(torn).unwrap();
            drop(log);

            let mut room = Room::open(dir.path()).unwrap();
            assert_eq!(room.head(), 1);
            assert_eq!(room.read(0, 1000).unwrap(), [(1, b"whole".to_vec())]);
            // And the next entry goes where the half one was.
            assert_eq!(room.append(b"next").unwrap(), 2);
            drop(room);
            let room = Room::open(dir.path()).unwrap();
            assert_eq!(room.read(1, 1000).unwrap(), [(2, b"next".to_vec())]);
        }
    }

    #[test]
    fn a_blob_is_written_whole_or_not_at_all() {
        let dir = tempfile::TempDir::new().unwrap();
        let room = room(dir.path());
        let file = room.blob_file(&[3; BLOB_LEN]);
        write_blob(&file, b"sealed bytes").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"sealed bytes");
        // Nothing is left beside it.
        let beside: Vec<_> = fs::read_dir(dir.path().join("blobs")).unwrap().collect();
        assert_eq!(beside.len(), 1);
    }
}
