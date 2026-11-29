use std::{ops::ControlFlow, sync::Mutex};

use loro::{
    ExportMode, Frontiers, ID, LoroDoc, LoroText, UpdateOptions, UpdateTimeoutError, VersionVector,
};

use crate::{Error, Result};

/// Name of the text container that holds a note's source.
const TEXT: &str = "content";

/// How long a character-level diff may run before falling back to a
/// line-level one. Character diffs merge better; line diffs are fast on
/// large files.
const CHAR_DIFF_BUDGET_MS: f64 = 150.0;

/// One note as a text CRDT.
///
/// The daemon holds one `NoteDoc` per open note and every client holds its own
/// replica. Replicas exchange opaque update blobs ([`NoteDoc::export_since`],
/// [`NoteDoc::import`]); applying the same updates in any order, any number of
/// times, converges to the same text.
pub struct NoteDoc {
    doc: LoroDoc,
    text: LoroText,
    /// Serializes local edits against imports so that a commit always carries
    /// the actor that made it.
    gate: Mutex<()>,
}

/// Result of importing an update blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportOutcome {
    /// Part of the update depends on operations this replica has not seen.
    /// It is held back until they arrive; the caller should resync.
    pub pending: bool,
}

/// One entry in a note's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeInfo {
    /// Replica that made the change.
    pub peer: u64,
    /// Who made it, as recorded at commit time (`fs`, a client name, ...).
    pub actor: Option<String>,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    /// Logical clock; orders changes causally.
    pub lamport: u32,
    /// Number of operations in the change.
    pub ops: usize,
}

/// What [`NoteDoc::merge_external`] did.
pub(crate) struct ExternalMerge {
    /// Update blob carrying the imported edit, or empty if nothing changed.
    pub update: Vec<u8>,
    /// Version that corresponds exactly to the external text.
    pub frontiers: Vec<u8>,
}

impl NoteDoc {
    pub fn new() -> Self {
        Self::wrap(LoroDoc::new())
    }

    /// A new note whose first change inserts `text`.
    pub fn with_text(text: &str, actor: &str) -> Self {
        let note = Self::new();
        if !text.is_empty() {
            note.text
                .insert(0, text)
                .expect("insert into a fresh text container");
            note.doc.set_next_commit_message(actor);
            note.doc.commit();
        }
        note
    }

    /// Rebuild a note from a snapshot or from a full update blob.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let note = Self::new();
        note.doc.import(bytes).map_err(Error::crdt)?;
        Ok(note)
    }

    fn wrap(doc: LoroDoc) -> Self {
        doc.set_record_timestamp(true);
        let text = doc.get_text(TEXT);
        NoteDoc {
            doc,
            text,
            gate: Mutex::new(()),
        }
    }

    pub fn text(&self) -> String {
        self.text.to_string()
    }

    /// Length in Unicode scalar values, the unit used by edit positions.
    pub fn len_chars(&self) -> usize {
        self.text.len_unicode()
    }

    /// Encoded version vector: everything this replica has seen.
    pub fn version(&self) -> Vec<u8> {
        self.doc.oplog_vv().encode()
    }

    /// Encoded frontiers: a compact name for the current version.
    pub fn frontiers(&self) -> Vec<u8> {
        self.doc.oplog_frontiers().encode()
    }

    /// Full state and history.
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        self.doc.export(ExportMode::Snapshot).map_err(Error::crdt)
    }

    /// Everything this replica has that a replica at `version` lacks. An empty
    /// `version` means "send everything".
    pub fn export_since(&self, version: &[u8]) -> Result<Vec<u8>> {
        let vv = if version.is_empty() {
            VersionVector::default()
        } else {
            VersionVector::decode(version).map_err(Error::crdt)?
        };
        self.doc
            .export(ExportMode::updates(&vv))
            .map_err(Error::crdt)
    }

    /// True if a replica at `version` is missing something this one has.
    pub fn is_ahead_of(&self, version: &[u8]) -> Result<bool> {
        let theirs = if version.is_empty() {
            VersionVector::default()
        } else {
            VersionVector::decode(version).map_err(Error::crdt)?
        };
        Ok(!theirs.includes_vv(&self.doc.oplog_vv()))
    }

    /// Apply an update blob from another replica.
    pub fn import(&self, bytes: &[u8]) -> Result<ImportOutcome> {
        let _gate = self.gate.lock().unwrap();
        let status = self.doc.import(bytes).map_err(Error::crdt)?;
        Ok(ImportOutcome {
            pending: status.pending.is_some(),
        })
    }

    /// Run a local edit and return the update blob that carries it (empty if
    /// the edit changed nothing). Positions are in Unicode scalar values.
    pub fn edit(
        &self,
        actor: &str,
        f: impl FnOnce(&LoroText) -> loro::LoroResult<()>,
    ) -> Result<Vec<u8>> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let before = self.doc.oplog_vv();
        f(&self.text).map_err(Error::crdt)?;
        self.commit_as(&self.doc, actor);
        self.updates_since(&before)
    }

    pub fn insert(&self, actor: &str, pos: usize, s: &str) -> Result<Vec<u8>> {
        self.edit(actor, |t| t.insert(pos, s))
    }

    pub fn delete(&self, actor: &str, pos: usize, len: usize) -> Result<Vec<u8>> {
        self.edit(actor, |t| t.delete(pos, len))
    }

    pub fn append(&self, actor: &str, s: &str) -> Result<Vec<u8>> {
        self.edit(actor, |t| t.insert(t.len_unicode(), s))
    }

    /// Make the text equal to `new_text` by applying the smallest diff, so
    /// that concurrent edits elsewhere in the note are preserved.
    pub fn set_text(&self, actor: &str, new_text: &str) -> Result<Vec<u8>> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let before = self.doc.oplog_vv();
        diff_into(&self.text, new_text)?;
        self.commit_as(&self.doc, actor);
        self.updates_since(&before)
    }

    /// Bring in text that was written by something that knows nothing about
    /// the CRDT (an editor, an agent, git) and that was based on the version
    /// `base`.
    ///
    /// If the note has moved on since `base`, the diff is applied to a fork at
    /// `base` and merged, which makes the external edit *concurrent* with
    /// whatever happened in between instead of overwriting it. With no usable
    /// base the external text simply becomes the new text.
    pub(crate) fn merge_external(
        &self,
        base: Option<&[u8]>,
        new_text: &str,
        actor: &str,
    ) -> Result<ExternalMerge> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let before = self.doc.oplog_vv();
        let head = self.doc.oplog_frontiers();

        let base = base
            .and_then(|bytes| Frontiers::decode(bytes).ok())
            .filter(|f| f.iter().all(|id| before.includes_id(id)));

        let frontiers = match base {
            Some(base) if base != head => {
                let fork = self.doc.fork_at(&base).map_err(Error::crdt)?;
                fork.set_record_timestamp(true);
                diff_into(&fork.get_text(TEXT), new_text)?;
                self.commit_as(&fork, actor);
                let update = fork
                    .export(ExportMode::updates(&before))
                    .map_err(Error::crdt)?;
                self.doc.import(&update).map_err(Error::crdt)?;
                fork.oplog_frontiers()
            }
            _ => {
                diff_into(&self.text, new_text)?;
                self.commit_as(&self.doc, actor);
                self.doc.oplog_frontiers()
            }
        };

        Ok(ExternalMerge {
            update: self.updates_since(&before)?,
            frontiers: frontiers.encode(),
        })
    }

    /// True if every operation named by `frontiers` is in this replica.
    pub(crate) fn contains(&self, frontiers: &[u8]) -> bool {
        let Ok(frontiers) = Frontiers::decode(frontiers) else {
            return false;
        };
        let vv = self.doc.oplog_vv();
        frontiers.iter().all(|id| vv.includes_id(id))
    }

    /// The note's changes, newest first.
    pub fn history(&self) -> Result<Vec<ChangeInfo>> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let heads: Vec<ID> = self.doc.oplog_frontiers().iter().collect();
        let mut out = Vec::new();
        self.doc
            .travel_change_ancestors(&heads, &mut |change| {
                out.push(ChangeInfo {
                    peer: change.id.peer,
                    actor: change.message.as_deref().map(str::to_owned),
                    timestamp: change.timestamp,
                    lamport: change.lamport,
                    ops: change.len,
                });
                ControlFlow::Continue(())
            })
            .map_err(Error::crdt)?;
        Ok(out)
    }

    fn commit_as(&self, doc: &LoroDoc, actor: &str) {
        if doc.get_pending_txn_len() > 0 {
            doc.set_next_commit_message(actor);
        }
        doc.commit();
    }

    fn updates_since(&self, before: &VersionVector) -> Result<Vec<u8>> {
        if self.doc.oplog_vv() == *before {
            return Ok(Vec::new());
        }
        self.doc
            .export(ExportMode::updates(before))
            .map_err(Error::crdt)
    }
}

impl Default for NoteDoc {
    fn default() -> Self {
        Self::new()
    }
}

fn diff_into(text: &LoroText, new_text: &str) -> Result<()> {
    let options = UpdateOptions {
        timeout_ms: Some(CHAR_DIFF_BUDGET_MS),
        use_refined_diff: true,
    };
    match text.update(new_text, options) {
        Ok(()) => Ok(()),
        Err(UpdateTimeoutError::Timeout) => text
            .update_by_line(new_text, UpdateOptions::default())
            .map_err(Error::crdt),
        Err(e) => Err(Error::crdt(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync(a: &NoteDoc, b: &NoteDoc) {
        b.import(&a.export_since(&b.version()).unwrap()).unwrap();
        a.import(&b.export_since(&a.version()).unwrap()).unwrap();
    }

    #[test]
    fn concurrent_edits_converge() {
        let a = NoteDoc::with_text("hello world", "a");
        let b = NoteDoc::from_bytes(&a.snapshot().unwrap()).unwrap();

        a.insert("a", 0, ">> ").unwrap();
        b.append("b", "!").unwrap();
        sync(&a, &b);

        assert_eq!(a.text(), ">> hello world!");
        assert_eq!(a.text(), b.text());
    }

    #[test]
    fn updates_are_idempotent() {
        let a = NoteDoc::with_text("abc", "a");
        let b = NoteDoc::new();
        let update = a.export_since(&[]).unwrap();
        b.import(&update).unwrap();
        b.import(&update).unwrap();
        assert_eq!(b.text(), "abc");
    }

    #[test]
    fn no_op_edit_produces_no_update() {
        let a = NoteDoc::with_text("abc", "a");
        assert!(a.set_text("a", "abc").unwrap().is_empty());
    }

    #[test]
    fn external_edit_is_merged_against_its_base() {
        let note = NoteDoc::with_text("one\ntwo\nthree\n", "a");
        let on_disk = note.frontiers();

        // The note moves on after the file was written...
        note.append("a", "four\n").unwrap();
        // ...and meanwhile something rewrites the file from the old content.
        let merge = note
            .merge_external(Some(&on_disk), "ONE\ntwo\nthree\n", "fs")
            .unwrap();

        assert_eq!(note.text(), "ONE\ntwo\nthree\nfour\n");
        assert!(!merge.update.is_empty());
        assert!(note.contains(&merge.frontiers));
    }

    #[test]
    fn external_edit_without_a_base_replaces_the_text() {
        let note = NoteDoc::with_text("old", "a");
        note.merge_external(None, "new", "fs").unwrap();
        assert_eq!(note.text(), "new");
    }

    #[test]
    fn history_records_actors() {
        let note = NoteDoc::with_text("a", "alice");
        let replica = NoteDoc::from_bytes(&note.snapshot().unwrap()).unwrap();
        replica.append("bob", "b").unwrap();
        sync(&note, &replica);

        let actors: Vec<_> = note
            .history()
            .unwrap()
            .into_iter()
            .filter_map(|c| c.actor)
            .collect();
        assert_eq!(actors, ["bob", "alice"]);
    }
}
