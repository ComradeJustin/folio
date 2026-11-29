use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::Path,
};

use loro::{ExportMode, LoroDoc, LoroMap, LoroValue};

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
        self.by_id.clear();
        self.by_path.clear();
        let LoroValue::Map(entries) = self.notes.get_deep_value() else {
            return;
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
            self.by_id.insert(id, path);
        }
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
