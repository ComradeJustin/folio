use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::Path,
};

use loro::{ExportMode, LoroDoc, LoroMap, LoroValue, VersionVector};

use crate::{DocId, Error, NotePath, Result, error::IoContext, fsutil::atomic_write};

/// Which document lives at which path.
///
/// The mapping is itself a CRDT (a map from document id to path) so that, once
/// devices sync, a rename on one device and an edit on another merge instead
/// of producing two files.
pub(crate) struct Manifest {
    doc: LoroDoc,
    notes: LoroMap,
    by_id: BTreeMap<DocId, NotePath>,
    by_path: HashMap<NotePath, DocId>,
    unsaved: bool,
}

impl Manifest {
    pub fn load(file: &Path) -> Result<Self> {
        let doc = LoroDoc::new();
        match fs::read(file) {
            Ok(bytes) => {
                doc.import(&bytes)
                    .map_err(|e| Error::Corrupt(format!("manifest: {e}")))?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).at(file),
        }
        let notes = doc.get_map("notes");
        let mut manifest = Manifest {
            doc,
            notes,
            by_id: BTreeMap::new(),
            by_path: HashMap::new(),
            unsaved: false,
        };
        manifest.rebuild_index();
        Ok(manifest)
    }

    fn rebuild_index(&mut self) {
        self.by_id = read(&self.notes);
        self.by_path.clear();
        // If two documents claim one path (possible after a merge between
        // devices), the oldest id keeps it; the other stays reachable by id.
        for (id, path) in &self.by_id {
            self.by_path.entry(path.clone()).or_insert(*id);
        }
    }

    pub fn save(&mut self, tmp_dir: &Path, file: &Path) -> Result<()> {
        if !self.unsaved {
            return Ok(());
        }
        self.doc.commit();
        let bytes = self.doc.export(ExportMode::Snapshot).map_err(Error::crdt)?;
        atomic_write(tmp_dir, file, &bytes).at(file)?;
        self.unsaved = false;
        Ok(())
    }

    pub fn path_of(&self, id: DocId) -> Option<&NotePath> {
        self.by_id.get(&id)
    }

    pub fn id_of(&self, path: &NotePath) -> Option<DocId> {
        self.by_path.get(path).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (DocId, &NotePath)> {
        self.by_id.iter().map(|(id, path)| (*id, path))
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Add a document or move an existing one.
    pub fn set(&mut self, id: DocId, path: NotePath) -> Result<()> {
        self.notes
            .insert(&id.to_string(), path.as_str())
            .map_err(Error::crdt)?;
        if let Some(old) = self.by_id.insert(id, path.clone())
            && self.by_path.get(&old) == Some(&id)
        {
            self.by_path.remove(&old);
        }
        self.by_path.insert(path, id);
        self.unsaved = true;
        Ok(())
    }

    // ---- for other devices ---------------------------------------------

    /// Encoded version vector of the map: everything this replica of it
    /// has seen.
    pub fn version(&self) -> Vec<u8> {
        self.doc.commit();
        self.doc.oplog_vv().encode()
    }

    /// Everything this replica of the map has that one at `version` lacks.
    pub fn export_since(&self, version: &[u8]) -> Result<Vec<u8>> {
        let vv = if version.is_empty() {
            VersionVector::default()
        } else {
            VersionVector::decode(version).map_err(Error::crdt)?
        };
        self.doc.commit();
        self.doc
            .export(ExportMode::updates(&vv))
            .map_err(Error::crdt)
    }

    /// Every note with where it is.
    pub fn all(&self) -> BTreeMap<DocId, NotePath> {
        self.by_id.clone()
    }

    /// What the map would be with updates from another replica taken in,
    /// without taking them in.
    pub fn preview(&self, updates: &[Vec<u8>]) -> Result<BTreeMap<DocId, NotePath>> {
        self.doc.commit();
        let fork = self.doc.fork();
        fork.import_batch(updates).map_err(Error::crdt)?;
        Ok(read(&fork.get_map("notes")))
    }

    /// Take in updates from another replica of the map. Two replicas that
    /// said different things of one note end up agreeing on one of them.
    /// Says whether all of it could be taken in: not, if some of it builds
    /// on changes this replica has not seen, which is then held back until
    /// they arrive.
    pub fn import(&mut self, updates: &[Vec<u8>]) -> Result<bool> {
        self.doc.commit();
        let status = self.doc.import_batch(updates).map_err(Error::crdt)?;
        self.rebuild_index();
        self.unsaved = true;
        Ok(status.pending.is_none())
    }

    pub fn remove(&mut self, id: DocId) -> Result<Option<NotePath>> {
        let Some(path) = self.by_id.remove(&id) else {
            return Ok(None);
        };
        self.notes.delete(&id.to_string()).map_err(Error::crdt)?;
        if self.by_path.get(&path) == Some(&id) {
            self.by_path.remove(&path);
        }
        self.unsaved = true;
        Ok(Some(path))
    }
}

/// The notes a map names, each with its path. What is in the map but could
/// not be a note here (a name that is not an id, a path that is not a
/// note's) is passed over: another device, or a later folio, may have put
/// it there.
fn read(notes: &LoroMap) -> BTreeMap<DocId, NotePath> {
    let mut by_id = BTreeMap::new();
    let LoroValue::Map(entries) = notes.get_deep_value() else {
        return by_id;
    };
    for (key, value) in entries.iter() {
        let (Ok(id), LoroValue::String(path)) = (key.parse::<DocId>(), value) else {
            tracing::warn!(key, "ignoring malformed manifest entry");
            continue;
        };
        let Ok(path) = NotePath::parse(path) else {
            tracing::warn!(key, "ignoring manifest entry with an invalid path");
            continue;
        };
        by_id.insert(id, path);
    }
    by_id
}
