//! Encoded versions of notes, for exchange between replicas. A version states
//! how much of the writes of each replica a note contains. The functions here
//! merge two versions and compare them, without the notes. An empty version
//! belongs to a note with no writes.

use loro::{LoroDoc, VersionVector};

use crate::{Error, Result};

fn decode(version: &[u8]) -> Result<VersionVector> {
    if version.is_empty() {
        return Ok(VersionVector::default());
    }
    VersionVector::decode(version).map_err(Error::crdt)
}

/// Version data that an update or a snapshot carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// Minimum version of a replica after the import of this data, with the
    /// extent of the writes of each replica in it.
    pub version: Vec<u8>,
    /// Replicas whose writes the data contains.
    pub replicas: Vec<u64>,
}

/// Returns the version data of an update or a snapshot from its header, without
/// an import.
pub fn carried(blob: &[u8]) -> Result<Carried> {
    let meta = LoroDoc::decode_import_blob_meta(blob, false).map_err(Error::crdt)?;
    let mut replicas: Vec<u64> = meta.partial_end_vv.keys().copied().collect();
    replicas.sort_unstable();
    Ok(Carried {
        version: meta.partial_end_vv.encode(),
        replicas,
    })
}

/// Returns the version that contains all writes of either version.
pub fn merged(one: &[u8], other: &[u8]) -> Result<Vec<u8>> {
    let mut both = decode(one)?;
    both.merge(&decode(other)?);
    Ok(both.encode())
}

/// Returns true if a replica at version `one` has all that a replica at `other`
/// has.
pub fn covers(one: &[u8], other: &[u8]) -> Result<bool> {
    Ok(decode(one)?.includes_vv(&decode(other)?))
}

/// Returns the replicas with writes in a version.
pub fn replicas(version: &[u8]) -> Result<Vec<u64>> {
    let mut replicas: Vec<u64> = decode(version)?.keys().copied().collect();
    replicas.sort_unstable();
    Ok(replicas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoteDoc;

    #[test]
    fn what_a_snapshot_carries_is_the_notes_whole_version() {
        let note = NoteDoc::with_text("one\n", "a");
        let other = NoteDoc::from_bytes(&note.snapshot().unwrap()).unwrap();
        other.append("b", "two\n").unwrap();
        note.import(&other.export_since(&note.version()).unwrap())
            .unwrap();
        note.append("a", "three\n").unwrap();

        let carried = carried(&note.snapshot().unwrap()).unwrap();
        assert!(covers(&carried.version, &note.version()).unwrap());
        assert!(covers(&note.version(), &carried.version).unwrap());
        assert_eq!(carried.replicas.len(), 2);
        assert_eq!(carried.replicas, replicas(&note.version()).unwrap());
    }

    #[test]
    fn what_an_update_carries_is_whose_writing_is_in_it_and_how_far_it_goes() {
        let note = NoteDoc::with_text("one\n", "a");
        let before = note.version();
        let other = NoteDoc::from_bytes(&note.snapshot().unwrap()).unwrap();
        let update = other.append("b", "two\n").unwrap();

        let carried = carried(&update).unwrap();
        assert_eq!(carried.replicas.len(), 1);
        assert!(!replicas(&before).unwrap().contains(&carried.replicas[0]));
        let after = merged(&before, &carried.version).unwrap();
        assert!(covers(&after, &other.version()).unwrap());
        assert!(covers(&other.version(), &after).unwrap());
        assert!(!covers(&before, &after).unwrap());
        assert!(covers(&after, &before).unwrap());
    }

    #[test]
    fn an_empty_version_is_that_of_nothing() {
        let note = NoteDoc::with_text("text", "a");
        assert!(covers(&note.version(), &[]).unwrap());
        assert!(!covers(&[], &note.version()).unwrap());
        assert!(covers(&[], &[]).unwrap());
        assert_eq!(merged(&[], &note.version()).unwrap(), note.version());
        assert!(replicas(&[]).unwrap().is_empty());
        assert!(covers(&[0xff, 0xff, 0xff], &[]).is_err());
        assert!(carried(b"not an update").is_err());
    }
}
