use std::{collections::HashMap, ops::ControlFlow, sync::Mutex};

use loro::{
    ExportMode, Frontiers, ID, LoroDoc, LoroText, UndoManager, UpdateOptions, UpdateTimeoutError,
    VersionVector,
    cursor::{Cursor, Side},
};

use crate::{Error, Result};

/// Name of the text container for the note source.
const TEXT: &str = "content";

/// Time limit of a character-level diff before the fallback to a line-level
/// diff, in milliseconds. Character diffs merge better, and line diffs are fast
/// on large files.
const CHAR_DIFF_BUDGET_MS: f64 = 150.0;

/// One note as a text CRDT. Replicas that apply the same updates in any order
/// and any number of times converge to the same text.
pub struct NoteDoc {
    doc: LoroDoc,
    text: LoroText,
    /// Lock that serializes local edits and imports, so each commit has the
    /// actor that made it.
    gate: Mutex<()>,
    /// Undo manager, present after [`NoteDoc::enable_undo`].
    undo: Mutex<Option<UndoManager>>,
    /// Device name for each replica on another device, set by
    /// [`NoteDoc::name_replicas`].
    devices: Mutex<HashMap<u64, String>>,
}

/// A position in a note that stays with the text around it while other replicas
/// edit elsewhere.
#[derive(Debug, Clone)]
pub struct Anchor(Cursor);

/// Result of the import of an update blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportOutcome {
    /// True if part of the update depends on operations that this replica
    /// lacks. The replica holds that part until they arrive, and the caller
    /// must resync.
    pub pending: bool,
}

/// One entry in the history of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeInfo {
    /// Replica that made the change.
    pub peer: u64,
    /// Actor name at commit time, such as `fs` or a client name, or the device
    /// name for a remote change.
    pub actor: Option<String>,
    /// Time of the change, in seconds since the Unix epoch.
    pub timestamp: i64,
    /// Logical clock that orders changes causally.
    pub lamport: u32,
    /// Number of operations in the change.
    pub ops: usize,
    /// Number of the last operation of the change in its replica. With `peer`,
    /// it names the note version immediately after the change, for
    /// [`NoteDoc::text_at`].
    pub counter: i32,
}

/// Result of [`NoteDoc::merge_external`].
pub(crate) struct ExternalMerge {
    /// Update blob with the imported edit, empty if nothing changed.
    pub update: Vec<u8>,
    /// Version that corresponds exactly to the external text.
    pub frontiers: Vec<u8>,
}

impl NoteDoc {
    pub fn new() -> Self {
        Self::wrap(LoroDoc::new())
    }

    /// Creates a note whose first change, by `actor`, inserts `text`.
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

    /// Rebuilds a note from a snapshot or a full update blob.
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
            undo: Mutex::new(None),
            devices: Mutex::new(HashMap::new()),
        }
    }

    /// Records device names for replicas on other devices, without a change to
    /// the note. [`NoteDoc::history`] shows that device name as the actor of
    /// the changes of those replicas.
    pub fn name_replicas(&self, devices: impl IntoIterator<Item = (u64, String)>) {
        self.devices.lock().unwrap().extend(devices);
    }

    pub fn text(&self) -> String {
        self.text.to_string()
    }

    /// Returns `limit` source lines from line `skip`, zero-based, with their
    /// original line endings.
    pub(crate) fn read_lines(&self, mut skip: usize, mut limit: usize) -> Result<String> {
        if skip == 0 && limit == usize::MAX {
            return Ok(self.text());
        }
        let _gate = self.gate.lock().unwrap();
        let length = self.len_chars();
        let mut result = String::new();
        let mut pos = 0;
        while pos < length && limit > 0 {
            let end = (pos + 4096).min(length);
            let chunk = self.text.slice(pos, end).map_err(Error::crdt)?;
            for part in chunk.split_inclusive('\n') {
                if skip == 0 {
                    result.push_str(part);
                    if part.ends_with('\n') {
                        limit -= 1;
                        if limit == 0 {
                            break;
                        }
                    }
                } else if part.ends_with('\n') {
                    skip -= 1;
                }
            }
            pos = end;
        }
        Ok(result)
    }

    /// Returns the length in Unicode scalar values, the unit of edit positions.
    pub fn len_chars(&self) -> usize {
        self.text.len_unicode()
    }

    /// Returns the encoded version vector of all changes that this replica
    /// received.
    pub fn version(&self) -> Vec<u8> {
        self.doc.oplog_vv().encode()
    }

    /// Returns the encoded frontiers, a compact name for the current version.
    pub fn frontiers(&self) -> Vec<u8> {
        self.doc.oplog_frontiers().encode()
    }

    /// Returns a snapshot of the full state and history.
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        self.doc.export(ExportMode::Snapshot).map_err(Error::crdt)
    }

    /// Returns all data that this replica has and a replica at `version` lacks.
    /// An empty `version` requests all data.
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

    /// Returns true if a replica at `version` lacks changes that this replica
    /// has.
    pub fn is_ahead_of(&self, version: &[u8]) -> Result<bool> {
        let theirs = if version.is_empty() {
            VersionVector::default()
        } else {
            VersionVector::decode(version).map_err(Error::crdt)?
        };
        Ok(!theirs.includes_vv(&self.doc.oplog_vv()))
    }

    /// Imports an update blob from another replica.
    pub fn import(&self, bytes: &[u8]) -> Result<ImportOutcome> {
        let _gate = self.gate.lock().unwrap();
        let status = self.doc.import(bytes).map_err(Error::crdt)?;
        Ok(ImportOutcome {
            pending: status.pending.is_some(),
        })
    }

    /// Runs a local edit and returns its update blob, empty if the edit changed
    /// nothing. Positions are in Unicode scalar values.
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

    pub fn append_line(&self, actor: &str, line: &str) -> Result<Vec<u8>> {
        self.edit(actor, |text| {
            let end = text.len_unicode();
            let lead = if end > 0 && text.char_at(end - 1)? != '\n' {
                "\n"
            } else {
                ""
            };
            let trail = if line.ends_with('\n') { "" } else { "\n" };
            text.insert(end, &format!("{lead}{line}{trail}"))
        })
    }

    /// Replaces `len` characters at `pos` with `s` as one change.
    pub fn splice(&self, actor: &str, pos: usize, len: usize, s: &str) -> Result<Vec<u8>> {
        self.edit(actor, |t| t.splice(pos, len, s).map(|_| ()))
    }

    /// Replaces matches of `old` with `new` and returns the match count and one
    /// update. Without `all`, the replacement requires a unique match.
    pub fn replace_matches(
        &self,
        actor: &str,
        old: &str,
        new: &str,
        all: bool,
    ) -> Result<(usize, Vec<u8>)> {
        let mut count = 0;
        let update = self.edit(actor, |text| {
            let written = text.to_string();
            let mut positions = Vec::new();
            let mut previous = 0;
            let mut column = 0;
            for (at, _) in written.match_indices(old) {
                column += written[previous..at].chars().count();
                positions.push(column);
                previous = at;
            }
            count = positions.len();
            if old != new && (all || count == 1) {
                let length = old.chars().count();
                for at in positions.into_iter().rev() {
                    text.splice(at, length, new)?;
                }
            }
            Ok(())
        })?;
        Ok((count, update))
    }

    /// Returns a stable anchor at the character position `pos`.
    pub fn anchor(&self, pos: usize) -> Option<Anchor> {
        self.text.get_cursor(pos, Side::Left).map(Anchor)
    }

    /// Returns the current position of an anchor.
    pub fn resolve(&self, anchor: &Anchor) -> Option<usize> {
        self.doc
            .get_cursor_pos(&anchor.0)
            .ok()
            .map(|found| found.current.pos)
    }

    /// Starts to record the edits of this replica for undo. Undo never reverts
    /// edits from other replicas.
    pub fn enable_undo(&self) {
        let _gate = self.gate.lock().unwrap();
        let mut slot = self.undo.lock().unwrap();
        if slot.is_none() {
            self.doc.commit();
            // Only explicit checkpoints end an undo step, so each edit in an
            // open group joins that group.
            let mut manager = UndoManager::new(&self.doc);
            manager.set_merge_interval(0);
            let _ = manager.group_start();
            *slot = Some(manager);
        }
    }

    /// Ends the current undo step, so later edits undo separately from earlier
    /// edits.
    pub fn undo_checkpoint(&self) {
        let _gate = self.gate.lock().unwrap();
        if let Some(manager) = self.undo.lock().unwrap().as_mut() {
            self.doc.commit();
            manager.group_end();
            let _ = manager.group_start();
        }
    }

    /// Undoes the latest step of this replica and returns the update blob of
    /// the reversal. The blob is empty if there is nothing to undo.
    pub fn undo(&self) -> Result<Vec<u8>> {
        self.step_history(|manager| manager.undo())
    }

    pub fn redo(&self) -> Result<Vec<u8>> {
        self.step_history(|manager| manager.redo())
    }

    fn step_history(
        &self,
        step: impl FnOnce(&mut UndoManager) -> loro::LoroResult<bool>,
    ) -> Result<Vec<u8>> {
        let _gate = self.gate.lock().unwrap();
        let mut slot = self.undo.lock().unwrap();
        let Some(manager) = slot.as_mut() else {
            return Ok(Vec::new());
        };
        self.doc.commit();
        let before = self.doc.oplog_vv();
        manager.group_end();
        let stepped = step(manager);
        self.doc.commit();
        let _ = manager.group_start();
        stepped.map_err(Error::crdt)?;
        self.updates_since(&before)
    }

    /// Sets the text to `new_text` through the smallest diff, which keeps
    /// concurrent edits elsewhere in the note.
    pub fn set_text(&self, actor: &str, new_text: &str) -> Result<Vec<u8>> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let before = self.doc.oplog_vv();
        diff_into(&self.text, new_text)?;
        self.commit_as(&self.doc, actor);
        self.updates_since(&before)
    }

    /// Merges text from an external writer, such as an editor or git, that
    /// started from version `base`. Changes since `base` stay as concurrent
    /// edits, and without a usable base the new text replaces the old.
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

    /// Returns true if this replica contains each operation that `frontiers`
    /// names.
    pub(crate) fn contains(&self, frontiers: &[u8]) -> bool {
        let Ok(frontiers) = Frontiers::decode(frontiers) else {
            return false;
        };
        let vv = self.doc.oplog_vv();
        frontiers.iter().all(|id| vv.includes_id(id))
    }

    /// Returns the changes of the note, newest first.
    pub fn history(&self) -> Result<Vec<ChangeInfo>> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let heads: Vec<ID> = self.doc.oplog_frontiers().iter().collect();
        let devices = self.devices.lock().unwrap();
        let mut out = Vec::new();
        self.doc
            .travel_change_ancestors(&heads, &mut |change| {
                let device = devices.get(&change.id.peer).cloned();
                out.push(ChangeInfo {
                    peer: change.id.peer,
                    actor: device.or_else(|| change.message.as_deref().map(str::to_owned)),
                    timestamp: change.timestamp,
                    lamport: change.lamport,
                    ops: change.len,
                    counter: change.id.counter + change.len as i32 - 1,
                });
                ControlFlow::Continue(())
            })
            .map_err(Error::crdt)?;
        Ok(out)
    }

    /// Returns the text of the note immediately after the change that `peer`
    /// and `counter` name, without later changes.
    pub fn text_at(&self, peer: u64, counter: i32) -> Result<String> {
        let _gate = self.gate.lock().unwrap();
        self.doc.commit();
        let then = Frontiers::from_id(ID::new(peer, counter));
        let fork = self.doc.fork_at(&then).map_err(Error::crdt)?;
        Ok(fork.get_text(TEXT).to_string())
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

    #[test]
    fn ranged_reads_preserve_unicode_and_line_endings_across_chunks() {
        let text = format!("{}\r\n{}\n\nlast", "é".repeat(4095), "🍁".repeat(8200));
        let doc = NoteDoc::with_text(&text, "writer");
        for skip in 0..6 {
            for limit in [0, 1, 2, usize::MAX] {
                let expected: String = text.split_inclusive('\n').skip(skip).take(limit).collect();
                assert_eq!(doc.read_lines(skip, limit).unwrap(), expected);
            }
        }
    }

    fn sync(a: &NoteDoc, b: &NoteDoc) {
        b.import(&a.export_since(&b.version()).unwrap()).unwrap();
        a.import(&b.export_since(&a.version()).unwrap()).unwrap();
    }

    #[test]
    fn exact_replacements_share_one_update_and_ambiguous_edits_change_nothing() {
        let note = NoteDoc::with_text("éX 猫X", "writer");
        let peer = NoteDoc::new();
        sync(&note, &peer);
        assert_eq!(
            note.replace_matches("agent", "X", "Q", false).unwrap(),
            (2, vec![])
        );
        let (count, update) = note.replace_matches("agent", "X", "Q", true).unwrap();
        assert_eq!(count, 2);
        peer.import(&update).unwrap();
        assert_eq!(peer.text(), "éQ 猫Q");
        let changes = peer.history().unwrap();
        assert_eq!(
            changes
                .iter()
                .filter(|c| c.actor.as_deref() == Some("agent"))
                .count(),
            1
        );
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

        note.append("a", "four\n").unwrap();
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
    fn anchors_follow_the_text_they_point_at() {
        let note = NoteDoc::with_text("hello world", "a");
        let on_w = note.anchor(6).unwrap();
        let at_end = note.anchor(11).unwrap();

        note.insert("b", 0, ">> ").unwrap();
        assert_eq!(note.resolve(&on_w), Some(9));
        assert_eq!(note.resolve(&at_end), Some(14));

        note.delete("b", 3, 9).unwrap();
        assert_eq!(note.text(), ">> ld");
        assert_eq!(note.resolve(&on_w), Some(3));
    }

    #[test]
    fn undo_reverts_only_this_replicas_edits() {
        let mine = NoteDoc::with_text(
            "base
", "setup",
        );
        let theirs = NoteDoc::from_bytes(&mine.snapshot().unwrap()).unwrap();
        mine.enable_undo();

        mine.append(
            "me", "mine
",
        )
        .unwrap();
        theirs
            .insert(
                "them", 0, "theirs
",
            )
            .unwrap();
        sync(&mine, &theirs);
        assert_eq!(
            mine.text(),
            "theirs
base
mine
"
        );

        let reversal = mine.undo().unwrap();
        assert!(!reversal.is_empty());
        assert_eq!(
            mine.text(),
            "theirs
base
"
        );

        theirs.import(&reversal).unwrap();
        assert_eq!(
            theirs.text(),
            "theirs
base
"
        );

        mine.redo().unwrap();
        assert_eq!(
            mine.text(),
            "theirs
base
mine
"
        );
        assert!(mine.redo().unwrap().is_empty());
    }

    #[test]
    fn checkpoints_separate_undo_steps() {
        let note = NoteDoc::with_text("", "a");
        note.enable_undo();

        note.append("a", "one").unwrap();
        note.append("a", " two").unwrap();
        note.undo_checkpoint();
        note.append("a", " three").unwrap();

        note.undo().unwrap();
        assert_eq!(note.text(), "one two");
        note.undo().unwrap();
        assert_eq!(note.text(), "");
        assert!(note.undo().unwrap().is_empty());
    }

    #[test]
    fn a_change_made_on_another_device_is_that_devices_in_history() {
        let note = NoteDoc::with_text("a", "editor");
        let elsewhere = NoteDoc::from_bytes(&note.snapshot().unwrap()).unwrap();
        let update = elsewhere.append("editor", "b").unwrap();
        note.import(&update).unwrap();
        let actors = |note: &NoteDoc| -> Vec<String> {
            let changes = note.history().unwrap();
            changes.into_iter().filter_map(|c| c.actor).collect()
        };
        assert_eq!(actors(&note), ["editor", "editor"]);

        let replica = note.history().unwrap()[0].peer;
        note.name_replicas([(replica, "laptop".to_owned())]);
        assert_eq!(actors(&note), ["laptop", "editor"]);
        let copy = NoteDoc::from_bytes(&note.snapshot().unwrap()).unwrap();
        assert_eq!(actors(&copy), ["editor", "editor"]);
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
