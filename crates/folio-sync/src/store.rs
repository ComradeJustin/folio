//! The relay storage on disk: one folder per room, under `DATA/rooms/<room
//! hex>/`. A room folder holds `room.json` with the token hash and the epoch,
//! the append-only `log`, and `blobs/<name>`. The entry number is its position
//! in the log, and an open removes a partial entry at the end. All data is
//! sealed, and the folder name is the room name, which reveals nothing about
//! the vault.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::keys::{BLOB_LEN, ROOM_LEN};

/// The room metadata in its folder.
#[derive(Serialize, Deserialize)]
struct Meta {
    /// SHA-256 of the room's token, in hex.
    check: String,
    /// Identifier that distinguishes this room from a later room with the same
    /// name, in hex.
    epoch: String,
}

/// Size of the length prefix of each log entry, in bytes.
const HEADER: u64 = 4;

pub(crate) struct Room {
    dir: PathBuf,
    check: [u8; 32],
    epoch: [u8; 16],
    log: File,
    /// Log offset of each entry header.
    starts: Vec<u64>,
    /// Length of the log, in bytes.
    end: u64,
    /// Total size of the room's blobs, in bytes.
    blob_bytes: u64,
}

/// Returns the folder of `room` under `data`.
pub(crate) fn room_dir(data: &Path, room: &[u8; ROOM_LEN]) -> PathBuf {
    data.join("rooms").join(folio_core::to_hex(room))
}

/// Returns the number of rooms.
pub(crate) fn count_rooms(data: &Path) -> usize {
    fs::read_dir(data.join("rooms")).map_or(0, |rooms| rooms.flatten().count())
}

impl Room {
    /// Returns true if a room exists in `dir`.
    pub fn exists(dir: &Path) -> bool {
        dir.join("room.json").is_file()
    }

    /// Creates a room whose token hash is `check`.
    pub fn create(dir: &Path, check: [u8; 32], epoch: [u8; 16]) -> io::Result<Room> {
        fs::create_dir_all(dir.join("blobs"))?;
        let meta = Meta {
            check: folio_core::to_hex(&check),
            epoch: folio_core::to_hex(&epoch),
        };
        let text = serde_json::to_string(&meta).expect("two strings");
        // Create the log first: the room exists only after `room.json` exists.
        File::create(dir.join("log"))?.sync_all()?;
        let mut file = File::create(dir.join("room.json"))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Room::open(dir)
    }

    /// Opens a room that the relay created before.
    pub fn open(dir: &Path) -> io::Result<Room> {
        let unreadable = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("cannot read {}", dir.join("room.json").display()),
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
        // A partial entry from the last stop is not an entry, because no device
        // received a confirmation for it.
        if log.metadata()?.len() != end {
            tracing::warn!(dir = %dir.display(), "removes an incomplete entry at the end of the log");
            log.set_len(end)?;
        }
        log.seek(SeekFrom::Start(end))?;

        fs::create_dir_all(dir.join("blobs"))?;
        let mut blob_bytes = 0;
        for blob in fs::read_dir(dir.join("blobs"))?.flatten() {
            let name = blob.file_name();
            if name.to_string_lossy().ends_with(".tmp") {
                // A temporary file from a blob write that a relay stop
                // interrupted.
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

    /// Returns the number of the last entry, which equals the entry count.
    pub fn head(&self) -> u64 {
        self.starts.len() as u64
    }

    /// Returns the room size in bytes, log and blobs included.
    pub fn used(&self) -> u64 {
        self.end + self.blob_bytes
    }

    /// Appends an entry to the log and returns its number. The entry is on disk
    /// when the function returns.
    pub fn append(&mut self, data: &[u8]) -> io::Result<u64> {
        let length = u32::try_from(data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "an entry is too long"))?;
        // Use one write, to keep the risk of a partial entry as small as
        // possible.
        let mut record = Vec::with_capacity(data.len() + HEADER as usize);
        record.extend_from_slice(&length.to_be_bytes());
        record.extend_from_slice(data);
        let written = self
            .log
            .write_all(&record)
            .and_then(|()| self.log.sync_data());
        if let Err(e) = written {
            // A partial write is not an entry, so truncate the log to its old
            // end.
            let _ = self.log.set_len(self.end);
            let _ = self.log.seek(SeekFrom::Start(self.end));
            return Err(e);
        }
        self.starts.push(self.end);
        self.end += record.len() as u64;
        Ok(self.head())
    }

    /// Returns the entries after number `after`, in order, as many as fit in
    /// `budget` bytes. Returns at least one entry if one exists.
    pub fn read(&self, after: u64, budget: usize) -> io::Result<Vec<(u64, Vec<u8>)>> {
        let mut out = Vec::new();
        let Some(start) = self.starts.get(after as usize) else {
            return Ok(out);
        };
        // Use a separate file handle, because the write handle stays at the end
        // of the file.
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

    /// Counts `bytes` of a blob in the room size before the blob write.
    pub fn reserve(&mut self, bytes: u64) {
        self.blob_bytes += bytes;
    }

    /// Removes the count of a blob that the relay failed to write.
    pub fn release(&mut self, bytes: u64) {
        self.blob_bytes = self.blob_bytes.saturating_sub(bytes);
    }
}

/// Writes a blob to `file` atomically: all of it or nothing.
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

/// Returns the start of each complete entry in a log, and the end of the last
/// one.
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
        // Torn writes: a length larger than the data that follows, or a partial
        // length.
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
        let beside: Vec<_> = fs::read_dir(dir.path().join("blobs")).unwrap().collect();
        assert_eq!(beside.len(), 1);
    }
}
