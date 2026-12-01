//! Versions, as replicas tell them to each other.
//!
//! A version says how much of each replica's writing a note holds. Replicas
//! exchange them encoded, as [`NoteDoc::version`] gives them, to work out
//! what the other lacks. Whatever keeps count of what another replica has
//! (a device keeping count of what its relay has, say) needs to put two
//! versions together and to tell whether one covers another, without
//! holding the notes they are of: that is what is here.
//!
//! An empty version is that of a note nothing has been written in.
//!
//! [`NoteDoc::version`]: crate::NoteDoc::version

use loro::{LoroDoc, VersionVector};

use crate::{Error, Result};

fn decode(version: &[u8]) -> Result<VersionVector> {
    if version.is_empty() {
        return Ok(VersionVector::default());
    }
    VersionVector::decode(version).map_err(Error::crdt)
}

/// What an update, or a whole snapshot, carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// The version a replica is at least at once it has taken this in:
    /// for each replica whose writing is in it, how far that writing goes.
    pub version: Vec<u8>,
    /// The replicas whose writing is in it.
    pub replicas: Vec<u64>,
}

/// What an update or a snapshot carries, read from its first few bytes
/// without taking it in.
pub fn carried(blob: &[u8]) -> Result<Carried> {
    let meta = LoroDoc::decode_import_blob_meta(blob, false).map_err(Error::crdt)?;
    let mut replicas: Vec<u64> = meta.partial_end_vv.iter().map(|(peer, _)| *peer).collect();
    replicas.sort_unstable();
    Ok(Carried {
        version: meta.partial_end_vv.encode(),
        replicas,
    })
}

/// The version that holds everything either of two does.
pub fn merged(one: &[u8], other: &[u8]) -> Result<Vec<u8>> {
    let mut both = decode(one)?;
    both.merge(&decode(other)?);
    Ok(both.encode())
}

/// Whether a replica at version `one` has everything a replica at `other`
/// has.
pub fn covers(one: &[u8], other: &[u8]) -> Result<bool> {
    Ok(decode(one)?.includes_vv(&decode(other)?))
}

/// The replicas that have written anything by a version.
pub fn replicas(version: &[u8]) -> Result<Vec<u64>> {
    let mut replicas: Vec<u64> = decode(version)?.iter().map(|(peer, _)| *peer).collect();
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

        // Only the replica that wrote it; and with what was there before,
        // it comes to what the writer now has.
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
        // What is not a version, or an update, is an error and no panic.
        assert!(covers(&[0xff, 0xff, 0xff], &[]).is_err());
        assert!(carried(b"not an update").is_err());
    }
}
