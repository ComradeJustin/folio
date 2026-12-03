use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    DocId, Error, FS_ACTOR, Hash, ImportOutcome, NoteDoc, NotePath, Result,
    error::IoContext,
    fsutil::{atomic_write, from_hex, hash_bytes, to_hex},
    index::LinkIndex,
    links::Backlink,
    manifest::Manifest,
    note::ChangeInfo,
    path::{is_hidden, relative_slash_path},
    structure::NoteSummary,
};

/// Name of the sidecar directory at the vault root.
pub const SIDECAR_DIR: &str = ".folio";

/// A note known to the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteInfo {
    pub id: DocId,
    pub path: NotePath,
}

/// A deleted note in the trash, available to restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trashed {
    pub id: DocId,
    /// Path of the note before deletion.
    pub path: String,
    /// Time of deletion, in seconds since the Unix epoch, if known.
    pub deleted: Option<i64>,
}

/// A change in the vault for other replicas. [`Vault`] collects these events,
/// and [`Vault::take_events`] removes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultEvent {
    /// Note change from the file system, with the edit in `update`.
    Updated {
        id: DocId,
        update: Vec<u8>,
    },
    Created {
        id: DocId,
        path: NotePath,
    },
    Renamed {
        id: DocId,
        from: NotePath,
        to: NotePath,
    },
    Removed {
        id: DocId,
        path: NotePath,
    },
}

/// Known content of a note file: its hash and the CRDT version of exactly that
/// content. It is the merge base for external edits to the file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Projection {
    hash: Hash,
    frontiers: Vec<u8>,
}

/// On-disk form of a [`Projection`], with the note path. The path identifies a
/// trashed document if its file comes back.
#[derive(Serialize, Deserialize)]
struct MetaFile {
    path: String,
    hash: String,
    frontiers: String,
}

struct Loaded {
    doc: NoteDoc,
    /// Projection of the file on disk, `None` only if the file does not exist
    /// yet.
    disk: Option<Projection>,
    snapshot_stale: bool,
    meta_stale: bool,
}

struct TrashEntry {
    id: DocId,
    path: String,
    hash: Hash,
}

/// Result of an update from another device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// Update applied to a note of the vault.
    Applied(ImportOutcome),
    /// Update stored for a note outside the vault: a deleted note, or one whose
    /// location is not known yet.
    Kept,
}

enum Flushed {
    Done,
    /// File present at the last check and absent now. A reconcile decides
    /// between a move and a deletion.
    FileVanished,
}

struct Sidecar {
    docs: PathBuf,
    tmp: PathBuf,
    trash: PathBuf,
    manifest: PathBuf,
    lock: PathBuf,
    unwritten: PathBuf,
}

impl Sidecar {
    fn at(root: &Path) -> Self {
        let dir = root.join(SIDECAR_DIR);
        Sidecar {
            docs: dir.join("docs"),
            tmp: dir.join("tmp"),
            trash: dir.join("trash"),
            manifest: dir.join("manifest.loro"),
            lock: dir.join("lock"),
            unwritten: dir.join("unwritten"),
        }
    }

    fn snapshot(&self, id: DocId) -> PathBuf {
        self.docs.join(format!("{id}.loro"))
    }

    fn meta(&self, id: DocId) -> PathBuf {
        self.docs.join(format!("{id}.meta"))
    }

    fn trashed_snapshot(&self, id: DocId) -> PathBuf {
        self.trash.join(format!("{id}.loro"))
    }

    fn trashed_meta(&self, id: DocId) -> PathBuf {
        self.trash.join(format!("{id}.meta"))
    }
}

/// The single owner of a vault directory.
pub struct Vault {
    root: PathBuf,
    sidecar: Sidecar,
    /// Lock file, held for the lifetime of the vault. The OS releases the lock
    /// if folio crashes.
    _lock: File,
    manifest: Manifest,
    loaded: HashMap<DocId, Loaded>,
    /// Loaded notes whose snapshot, file or meta is older than the CRDT.
    dirty: BTreeSet<DocId>,
    unwritten: BTreeSet<DocId>,
    /// Notes whose history can be longer than at the last
    /// [`Vault::take_touched`] call. Another device can lack this history.
    touched: BTreeSet<DocId>,
    trash: Option<Vec<TrashEntry>>,
    /// Links in each note, from the text that the vault last wrote to or read
    /// from its file.
    index: LinkIndex,
    events: Vec<VaultEvent>,
}

impl Vault {
    /// Makes `root` a vault. A second call on the same vault is safe.
    pub fn init(root: &Path) -> Result<()> {
        let sidecar = Sidecar::at(root);
        for dir in [&sidecar.docs, &sidecar.tmp, &sidecar.trash] {
            fs::create_dir_all(dir).at(dir)?;
        }
        Ok(())
    }

    /// Returns the nearest vault that contains `start`, as git finds its
    /// repository.
    pub fn find_root(start: &Path) -> Option<PathBuf> {
        let start = std::path::absolute(start).ok()?;
        start
            .ancestors()
            .find(|dir| dir.join(SIDECAR_DIR).is_dir())
            .map(Path::to_path_buf)
    }

    /// Opens a vault and takes exclusive ownership of it. It does not read the
    /// note files, so call [`Vault::reconcile_all`] for changes while the vault
    /// was closed.
    pub fn open(root: &Path) -> Result<Self> {
        let root = std::path::absolute(root).at(root)?;
        if !root.join(SIDECAR_DIR).is_dir() {
            return Err(Error::NotAVault(root));
        }
        Self::init(&root)?;
        let sidecar = Sidecar::at(&root);

        let lock = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&sidecar.lock)
            .at(&sidecar.lock)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(Error::VaultLocked(root)),
            Err(fs::TryLockError::Error(e)) => return Err(e).at(&sidecar.lock),
        }

        // Files in the temp folder are leftovers from a crash during a write.
        if let Ok(entries) = fs::read_dir(&sidecar.tmp) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }

        let manifest = Manifest::load(&sidecar.manifest)?;
        let unwritten: BTreeSet<DocId> = fs::read_to_string(&sidecar.unwritten)
            .map(|list| list.lines().filter_map(|id| id.parse().ok()).collect())
            .unwrap_or_default();
        let mut vault = Vault {
            root,
            sidecar,
            _lock: lock,
            manifest,
            loaded: HashMap::new(),
            dirty: BTreeSet::new(),
            unwritten,
            touched: BTreeSet::new(),
            trash: None,
            index: LinkIndex::default(),
            events: Vec::new(),
        };
        for id in vault.unwritten.clone() {
            if vault.manifest.path_of(id).is_some() {
                let _ = vault.load(id);
            }
        }
        vault.record_unwritten();
        Ok(vault)
    }

    fn record_unwritten(&mut self) {
        if self.dirty == self.unwritten {
            return;
        }
        let file = &self.sidecar.unwritten;
        let recorded = match self.dirty.is_empty() {
            true => remove_if_present(file).is_ok(),
            false => {
                let list: String = self.dirty.iter().map(|id| format!("{id}\n")).collect();
                atomic_write(&self.sidecar.tmp, file, list.as_bytes()).is_ok()
            }
        };
        if recorded {
            self.unwritten = self.dirty.clone();
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns all notes, ordered by path.
    pub fn list(&self) -> Vec<NoteInfo> {
        let mut notes: Vec<_> = self
            .manifest
            .iter()
            .map(|(id, path)| NoteInfo {
                id,
                path: path.clone(),
            })
            .collect();
        notes.sort_by(|a, b| a.path.cmp(&b.path));
        notes
    }

    pub fn len(&self) -> usize {
        self.manifest.len()
    }

    pub fn is_empty(&self) -> bool {
        self.manifest.len() == 0
    }

    pub fn resolve(&self, path: &NotePath) -> Option<DocId> {
        self.manifest.id_of(path)
    }

    pub fn path_of(&self, id: DocId) -> Option<&NotePath> {
        self.manifest.path_of(id)
    }

    /// Returns the notes that link to `id`, with the line of each link. The
    /// result shows flushed edits only, from the index that
    /// [`Vault::reconcile_all`] fills.
    pub fn backlinks(&self, id: DocId) -> Result<Vec<Backlink>> {
        if self.manifest.path_of(id).is_none() {
            return Err(Error::UnknownDoc(id));
        }
        let notes: Vec<(DocId, NotePath)> = self
            .manifest
            .iter()
            .map(|(id, path)| (id, path.clone()))
            .collect();
        Ok(self.index.backlinks(id, &notes))
    }

    /// Returns each note with its title and labels, ordered by path. As for
    /// [`Vault::backlinks`], the result reflects the files on disk.
    pub fn overview(&self) -> Vec<NoteSummary> {
        self.filtered_overview("", None)
    }

    pub fn filtered_overview(&self, folder: &str, label: Option<&str>) -> Vec<NoteSummary> {
        let mut notes: Vec<_> = self
            .manifest
            .iter()
            .filter(|(_, path)| path.is_at_or_under(folder))
            .filter_map(|(id, path)| self.index.summary(id, path, label))
            .collect();
        notes.sort_by(|a, b| a.path.cmp(&b.path));
        notes
    }

    /// Returns true if a note has changes that are not on disk yet.
    pub fn has_unflushed(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Returns and removes the events since the last call.
    pub fn take_events(&mut self) -> Vec<VaultEvent> {
        std::mem::take(&mut self.events)
    }

    // ---- operations for clients ---------------------------------------

    pub fn create(&mut self, path: NotePath, text: &str, actor: &str) -> Result<DocId> {
        let id = DocId::generate();
        self.admit(id, path, NoteDoc::with_text(text, actor))?;
        Ok(id)
    }

    pub fn take_draft(&mut self, id: DocId, path: NotePath, update: &[u8]) -> Result<()> {
        if self.manifest.path_of(id).is_some() {
            return match update.is_empty() {
                true => Ok(()),
                false => self.import(id, update).map(drop),
            };
        }
        if self.sidecar.trashed_snapshot(id).exists() {
            return Err(Error::AlreadyExists(path.to_string()));
        }
        let doc = match update.is_empty() {
            true => NoteDoc::new(),
            false => NoteDoc::from_bytes(update)?,
        };
        self.admit(id, path, doc)
    }

    fn admit(&mut self, id: DocId, path: NotePath, doc: NoteDoc) -> Result<()> {
        if self.manifest.id_of(&path).is_some() || path.to_fs(&self.root).exists() {
            return Err(Error::AlreadyExists(path.to_string()));
        }
        self.manifest.set(id, path.clone())?;
        self.loaded.insert(
            id,
            Loaded {
                doc,
                disk: None,
                snapshot_stale: true,
                meta_stale: true,
            },
        );
        self.dirty.insert(id);
        self.touched.insert(id);
        self.flush_now(id)?;
        self.save_manifest()?;
        self.events.push(VaultEvent::Created { id, path });
        Ok(())
    }

    /// Returns each note with its path.
    fn everywhere(&self) -> Vec<(DocId, NotePath)> {
        let notes = self.manifest.iter();
        notes.map(|(id, path)| (id, path.clone())).collect()
    }

    /// Moves a note to `to`, and `actor` rewrites the links that the move
    /// breaks. These are links to the note in other notes, and relative links
    /// in the note.
    pub fn rename(&mut self, id: DocId, to: NotePath, actor: &str) -> Result<()> {
        let from = self
            .manifest
            .path_of(id)
            .ok_or(Error::UnknownDoc(id))?
            .clone();
        if from == to {
            return Ok(());
        }
        let _ = self.flush();
        let before = self.everywhere();
        self.move_note(id, &from, &to)?;
        self.save_manifest()?;
        let moved = |path: &str| (path == from.as_str()).then(|| to.to_string());
        self.follow_moves(&before, &moved, actor);
        Ok(())
    }

    /// Moves a folder with all its contents to `to` and returns the number of
    /// moved notes. Links follow as for a single note move.
    pub fn rename_folder(&mut self, from: &str, to: &str, actor: &str) -> Result<usize> {
        let source = NotePath::parse(&format!("{from}/note.md"))?;
        let target = NotePath::parse(&format!("{to}/note.md"))?;
        let (from, to) = (source.parent(), target.parent());
        if from.is_empty() || to.is_empty() || target.is_at_or_under(from) {
            return Err(Error::InvalidPath {
                path: to.to_owned(),
                reason: "cannot move a folder into itself or the vault root",
            });
        }
        let old = checked_directory(&self.root, from)?;
        let new = checked_directory(&self.root, to)?;
        let resolved_source = old.canonicalize().at(&old)?;
        // Compare canonical paths to catch aliases on case-insensitive file
        // systems.
        for ancestor in new.ancestors() {
            if ancestor
                .canonicalize()
                .is_ok_and(|path| path == resolved_source)
            {
                return Err(Error::InvalidPath {
                    path: to.to_owned(),
                    reason: "the destination is inside the source",
                });
            }
        }
        check_folder_move(&old, &new)?;
        let _ = self.flush();
        let before = self.everywhere();
        let moved = |path: &str| {
            path.strip_prefix(from)
                .filter(|tail| tail.is_empty() || tail.starts_with('/'))
                .map(|tail| format!("{to}{tail}"))
        };
        // Collect each note in the folder with its new path, and fail if a new
        // path is taken.
        let mut inside = Vec::new();
        for (id, was) in &before {
            let Some(now) = moved(was.as_str()) else {
                continue;
            };
            let now = NotePath::parse(&now)?;
            if self.manifest.id_of(&now).is_some() || now.to_fs(&self.root).exists() {
                return Err(Error::AlreadyExists(now.to_string()));
            }
            inside.push((*id, was.clone(), now));
        }
        let mut stayed: Vec<String> = Vec::new();
        let mut failed = None;
        for (index, (id, was, now)) in inside.iter().enumerate() {
            if let Err(e) = self.move_note(*id, was, now) {
                stayed.extend(inside[index..].iter().map(|(_, was, _)| was.to_string()));
                failed = Some(e);
                break;
            }
        }
        if let Err(e) = self.save_manifest() {
            failed.get_or_insert(e);
        }
        if failed.is_none() {
            let mut left = Vec::new();
            carry(&old, &new, &mut left);
            for (path, e) in left {
                let within = path.strip_prefix(&self.root).ok();
                let parts = within.and_then(|path| {
                    let parts = path.iter().map(|part| part.to_str());
                    parts.collect::<Option<Vec<_>>>()
                });
                stayed.extend(parts.map(|parts| parts.join("/")));
                failed.get_or_insert(Error::io(path.display().to_string(), e));
            }
        }
        let went = |path: &str| {
            let under = |folder: &String| {
                (path.strip_prefix(folder.as_str()))
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
            };
            match stayed.iter().any(under) {
                true => None,
                false => moved(path),
            }
        };
        self.follow_moves(&before, &went, actor);
        match failed {
            Some(e) => Err(e),
            None => Ok(inside.len()),
        }
    }

    /// Moves the file of a note and records its new path, without link changes.
    fn move_note(&mut self, id: DocId, from: &NotePath, to: &NotePath) -> Result<()> {
        let to_abs = to.to_fs(&self.root);
        if self.manifest.id_of(to).is_some() || to_abs.exists() {
            return Err(Error::AlreadyExists(to.to_string()));
        }
        // The file must hold the latest text before it moves.
        if self.dirty.contains(&id) {
            self.flush_now(id)?;
        }
        if let Some(parent) = to_abs.parent() {
            fs::create_dir_all(parent).at(parent)?;
        }
        match fs::rename(from.to_fs(&self.root), &to_abs) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // No file to move, so the note is written at its new path.
                let loaded = self.load(id)?;
                loaded.disk = None;
                loaded.meta_stale = true;
                self.dirty.insert(id);
            }
            Err(e) => return Err(e).at(&to_abs),
        }
        self.manifest.set(id, to.clone())?;
        if let Some(projection) = self.read_meta(id) {
            self.write_meta(id, to, &projection)?;
        }
        if self.dirty.contains(&id) {
            self.flush_now(id)?;
        }
        self.events.push(VaultEvent::Renamed {
            id,
            from: from.clone(),
            to: to.clone(),
        });
        Ok(())
    }

    /// Rewrites the links that the moves break, with `before` as the old notes
    /// and `moved` as the path map. A note whose links cannot be rewritten
    /// stays unchanged, and the move stands.
    fn follow_moves(
        &mut self,
        before: &[(DocId, NotePath)],
        moved: &dyn Fn(&str) -> Option<String>,
        actor: &str,
    ) {
        let now = |path: &NotePath| {
            let gone = moved(path.as_str()).and_then(|path| NotePath::parse(&path).ok());
            gone.unwrap_or_else(|| path.clone())
        };
        let were: Vec<NotePath> = before.iter().map(|(_, path)| path.clone()).collect();
        let are: Vec<NotePath> = were.iter().map(now).collect();
        let (was, is) = (
            crate::links::Resolver::new(&were),
            crate::links::Resolver::new(&are),
        );
        let places: std::collections::HashMap<DocId, (NotePath, NotePath)> = before
            .iter()
            .map(|(id, path)| (*id, (path.clone(), now(path))))
            .collect();
        // Only notes with a link that no longer reaches its old target are
        // opened.
        let sources = self.index.with_links(|id, kind, target| {
            places.get(&id).is_some_and(|(was_at, is_at)| {
                crate::links::link_changes(kind, target, (was_at, is_at), moved, &was, &is)
            })
        });
        for source in sources {
            let Some((was_at, is_at)) = places.get(&source) else {
                continue;
            };
            let written = self.rewrite_links(source, (was_at, is_at), moved, &was, &is, actor);
            if let Err(e) = written {
                tracing::warn!(note = %is_at, error = %e, "cannot write its links again");
            }
        }
    }

    fn rewrite_links(
        &mut self,
        source: DocId,
        here: (&NotePath, &NotePath),
        moved: &dyn Fn(&str) -> Option<String>,
        was: &crate::links::Resolver,
        is: &crate::links::Resolver,
        actor: &str,
    ) -> Result<()> {
        let loaded = self.load(source)?;
        let edits = crate::links::edits_for_move(&loaded.doc.text(), here, moved, was, is);
        if edits.is_empty() {
            return Ok(());
        }
        let mut updates = Vec::with_capacity(edits.len());
        for (start, end, with) in edits {
            updates.push(loaded.doc.splice(actor, start, end - start, &with)?);
        }
        loaded.snapshot_stale = true;
        self.dirty.insert(source);
        self.touched.insert(source);
        // The event updates each client that has the note open.
        for update in updates {
            self.events.push(VaultEvent::Updated { id: source, update });
        }
        self.flush_now(source)
    }

    /// Returns the restorable deleted notes, most recently deleted first.
    pub fn trashed(&mut self) -> Vec<Trashed> {
        let sidecar = &self.sidecar;
        let index = self.trash.get_or_insert_with(|| read_trash_index(sidecar));
        let mut found: Vec<Trashed> = index
            .iter()
            .map(|entry| Trashed {
                id: entry.id,
                path: entry.path.clone(),
                deleted: modified(&sidecar.trashed_meta(entry.id)),
            })
            .collect();
        found.sort_by_key(|note| std::cmp::Reverse((note.deleted, note.id)));
        found
    }

    /// Restores a deleted note with its history and returns its path. If
    /// another file uses the old path, the note goes beside it under another
    /// name.
    pub fn restore_trashed(&mut self, id: DocId) -> Result<NotePath> {
        let sidecar = &self.sidecar;
        let index = self.trash.get_or_insert_with(|| read_trash_index(sidecar));
        let entry = index.iter().find(|entry| entry.id == id);
        let was = entry
            .map(|entry| entry.path.clone())
            .ok_or(Error::UnknownDoc(id))?;
        let (stem, extension) = was.rsplit_once('.').unwrap_or((&was, "md"));
        let mut path = NotePath::parse(&was)?;
        let mut tried = 1;
        while self.manifest.id_of(&path).is_some() || path.to_fs(&self.root).exists() {
            let mark = match tried {
                1 => " (restored)".to_owned(),
                more => format!(" (restored {more})"),
            };
            path = NotePath::parse(&format!("{stem}{mark}.{extension}"))?;
            tried += 1;
        }
        self.restore(id, &path)?;
        // The note file is written again from the kept snapshot.
        let loaded = self.load(id)?;
        loaded.disk = None;
        loaded.meta_stale = true;
        self.dirty.insert(id);
        self.touched.insert(id);
        self.flush_now(id)?;
        self.save_manifest()?;
        self.events.push(VaultEvent::Created {
            id,
            path: path.clone(),
        });
        Ok(path)
    }

    /// Deletes the file of a note and keeps its history in the sidecar trash.
    pub fn delete(&mut self, id: DocId) -> Result<()> {
        let path = self
            .manifest
            .path_of(id)
            .ok_or(Error::UnknownDoc(id))?
            .clone();
        let abs = path.to_fs(&self.root);
        match fs::remove_file(&abs) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).at(&abs),
        }
        self.discard(id)?;
        self.save_manifest()?;
        self.events.push(VaultEvent::Removed { id, path });
        Ok(())
    }

    pub fn text(&mut self, id: DocId) -> Result<String> {
        Ok(self.load(id)?.doc.text())
    }

    pub fn read_lines(&mut self, path: &NotePath, skip: usize, limit: usize) -> Result<String> {
        let id = self
            .resolve(path)
            .ok_or_else(|| Error::NoSuchNote(path.to_string()))?;
        self.load(id)?.doc.read_lines(skip, limit)
    }

    pub fn version(&mut self, id: DocId) -> Result<Vec<u8>> {
        Ok(self.load(id)?.doc.version())
    }

    pub fn history(&mut self, id: DocId) -> Result<Vec<ChangeInfo>> {
        self.load(id)?.doc.history()
    }

    /// Returns all data for `id` that a replica at `version` lacks.
    pub fn export_since(&mut self, id: DocId, version: &[u8]) -> Result<Vec<u8>> {
        self.load(id)?.doc.export_since(version)
    }

    /// Imports an update from a client replica. The change reaches disk on the
    /// next [`Vault::flush`].
    pub fn import(&mut self, id: DocId, update: &[u8]) -> Result<ImportOutcome> {
        let loaded = self.load(id)?;
        let outcome = loaded.doc.import(update)?;
        loaded.snapshot_stale = true;
        self.dirty.insert(id);
        self.touched.insert(id);
        Ok(outcome)
    }

    // ---- other devices -------------------------------------------------
    //
    // Another device has its own copy of the vault. The two copies stay in sync
    // when the devices exchange updates. The devices exchange the updates of
    // each note and of the map of notes. The map shows the path of each note.
    // No code here knows how the updates travel.

    /// Returns and clears the notes whose history can be longer since the last
    /// call. Another device can lack this history.
    pub fn take_touched(&mut self) -> Vec<DocId> {
        std::mem::take(&mut self.touched).into_iter().collect()
    }

    /// Returns each note with its kept version, from memory or else from the
    /// last saved snapshot. The call does not load the notes.
    pub fn versions(&self) -> Vec<(DocId, Vec<u8>)> {
        let mut out = Vec::with_capacity(self.manifest.len());
        for (id, _) in self.manifest.iter() {
            let version = match self.loaded.get(&id) {
                Some(loaded) => Some(loaded.doc.version()),
                None => fs::read(self.sidecar.snapshot(id))
                    .ok()
                    .and_then(|saved| crate::version::carried(&saved).ok())
                    .map(|carried| carried.version),
            };
            out.extend(version.map(|version| (id, version)));
        }
        out
    }

    /// Imports an update to a note from another device. For a note not in the
    /// vault, the vault keeps the update until the note is restored or its
    /// location arrives.
    pub fn import_remote(&mut self, id: DocId, update: &[u8]) -> Result<Taken> {
        if self.manifest.path_of(id).is_some() {
            return self.import(id, update).map(Taken::Applied);
        }
        let file = self.sidecar.trashed_snapshot(id);
        let doc = match fs::read(&file) {
            Ok(saved) => NoteDoc::from_bytes(&saved)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => NoteDoc::new(),
            Err(e) => return Err(e).at(&file),
        };
        doc.import(update)?;
        atomic_write(&self.sidecar.tmp, &file, &doc.snapshot()?).at(&file)?;
        Ok(Taken::Kept)
    }

    /// Returns the version of the note map: all note locations that this vault
    /// has seen.
    pub fn manifest_version(&self) -> Vec<u8> {
        self.manifest.version()
    }

    /// Returns the note map data that this vault has and a device at `version`
    /// lacks.
    pub fn manifest_export_since(&self, version: &[u8]) -> Result<Vec<u8>> {
        self.manifest.export_since(version)
    }

    /// Imports note map updates from other devices and makes the folder agree
    /// with the map. On a path conflict, the note made first keeps the path,
    /// and a different note gets a device suffix.
    pub fn import_manifest(
        &mut self,
        updates: &[Vec<u8>],
        theirs: &str,
        mine: &str,
    ) -> Result<ImportOutcome> {
        if updates.is_empty() {
            return Ok(ImportOutcome { pending: false });
        }
        // The map still shows the owner of each file, so read the files that
        // the import leaves or overwrites now.
        let coming = self.manifest.preview(updates)?;
        let before = self.manifest.all();
        // An unowned file at a target path becomes a note and is not
        // overwritten, for any letter case.
        let known: BTreeSet<String> = (before.values())
            .map(|path| path.as_str().to_lowercase())
            .collect();
        let wanted: Vec<PathBuf> = coming
            .iter()
            .filter(|(id, path)| before.get(id) != Some(path))
            .filter(|(_, path)| !known.contains(&path.as_str().to_lowercase()))
            .map(|(_, path)| path.to_fs(&self.root))
            .collect();
        if !wanted.is_empty() {
            self.reconcile_paths(&wanted)?;
        }
        for (id, path) in &before {
            if coming.get(id) == Some(path) || self.manifest.path_of(*id).is_none() {
                continue;
            }
            match self.sync_file(*id) {
                Ok(Some(update)) => self.events.push(VaultEvent::Updated { id: *id, update }),
                Ok(None) => {}
                Err(e) => tracing::warn!(%path, error = %e, "cannot read a note that will move"),
            }
            // Each note that moves stays in memory from here, so nothing comes
            // from its new path.
            if coming.contains_key(id)
                && let Err(e) = self.load(*id)
            {
                tracing::warn!(%path, error = %e, "cannot read a note that will move");
            }
        }
        if let Err(e) = self.flush() {
            tracing::warn!(error = %e, "cannot write everything before the vault applies a move");
        }
        let before = self.manifest.all();

        let whole = self.manifest.import(updates)?;
        let after = self.manifest.all();

        // A file that cannot move now stays in place as an unknown file, so
        // nothing stops half done or is overwritten.

        // These notes are absent from the new map.
        for (id, was) in &before {
            if after.contains_key(id) {
                continue;
            }
            if let Err(e) = remove_if_present(&was.to_fs(&self.root)) {
                tracing::warn!(path = %was, error = %e, "cannot remove the file of a deleted note");
            }
            if let Err(e) = self.put_away(*id, was) {
                tracing::warn!(path = %was, error = %e, "cannot put a deleted note in the trash");
            }
            self.events.push(VaultEvent::Removed {
                id: *id,
                path: was.clone(),
            });
        }
        // These notes moved: the old files go now, and the new files are
        // written after all paths are settled.
        let mut arriving: Vec<(DocId, Option<NotePath>)> = Vec::new();
        for (id, was) in &before {
            if after.get(id).is_none_or(|now| now == was) {
                continue;
            }
            if let Err(e) = remove_if_present(&was.to_fs(&self.root)) {
                tracing::warn!(path = %was, error = %e, "cannot remove the file of a moved note");
            }
            arriving.push((*id, Some(was.clone())));
        }
        // These notes are new or restored on this device.
        for id in after.keys() {
            if !before.contains_key(id) {
                if let Err(e) = self.take_out(*id) {
                    tracing::warn!(%id, error = %e, "cannot restore the kept data of a note");
                }
                arriving.push((*id, None));
            }
        }
        self.settle_paths(&before, &mut arriving, theirs, mine);

        // Neither note writes to a path that two notes still claim, for example
        // after a failed move.
        let mut claims: HashMap<String, usize> = HashMap::new();
        for (_, path) in self.manifest.iter() {
            *claims.entry(path.as_str().to_lowercase()).or_default() += 1;
        }
        for (id, from) in arriving {
            // This rule excludes a note that is a duplicate of another note.
            let Some(path) = self.manifest.path_of(id).cloned() else {
                continue;
            };
            if claims.get(&path.as_str().to_lowercase()) != Some(&1) {
                tracing::warn!(%path, "two notes are at one path: folio does not write the note that arrived");
                continue;
            }
            match self.load(id) {
                // The note file is written again, without regard to its last
                // known state.
                Ok(loaded) => {
                    loaded.disk = None;
                    loaded.meta_stale = true;
                }
                Err(e) => {
                    tracing::warn!(%path, error = %e, "cannot read a note that arrived");
                    continue;
                }
            }
            self.dirty.insert(id);
            // This vault can have more of the note than the other devices.
            self.touched.insert(id);
            if let Err(e) = self.flush_now(id) {
                tracing::warn!(%path, error = %e, "cannot write a note that arrived and will try again");
            }
            match from {
                Some(from) if from == path => {}
                Some(from) => self.events.push(VaultEvent::Renamed { id, from, to: path }),
                None => self.events.push(VaultEvent::Created { id, path }),
            }
        }
        self.save_manifest()?;
        Ok(ImportOutcome { pending: !whole })
    }

    /// Loads a note that arrived in the note map from its kept data, or empty
    /// if there is none. The note has no file of its own yet, so the file is
    /// not read.
    fn take_out(&mut self, id: DocId) -> Result<()> {
        if self.loaded.contains_key(&id) {
            return Ok(());
        }
        let kept = [self.sidecar.trashed_snapshot(id), self.sidecar.snapshot(id)];
        let saved = kept.iter().find_map(|file| fs::read(file).ok());
        let doc = match saved.as_deref().map(NoteDoc::from_bytes) {
            Some(Ok(doc)) => Some(doc),
            Some(Err(e)) => {
                tracing::warn!(%id, error = %e, "cannot read the kept data of a note");
                None
            }
            None => None,
        };
        move_if_present(
            &self.sidecar.trashed_snapshot(id),
            &self.sidecar.snapshot(id),
        )?;
        // The old location and the old file record are no longer valid.
        remove_if_present(&self.sidecar.trashed_meta(id))?;
        remove_if_present(&self.sidecar.meta(id))?;
        if let Some(index) = self.trash.as_mut() {
            index.retain(|entry| entry.id != id);
        }
        self.loaded.insert(
            id,
            Loaded {
                snapshot_stale: doc.is_none(),
                doc: doc.unwrap_or_default(),
                disk: None,
                meta_stale: true,
            },
        );
        Ok(())
    }

    /// Ensures that no two notes share one path after the merge of notes from
    /// other devices. `here` holds the earlier notes, and `arriving` holds the
    /// notes without a file yet.
    fn settle_paths(
        &mut self,
        here: &BTreeMap<DocId, NotePath>,
        arriving: &mut Vec<(DocId, Option<NotePath>)>,
        theirs: &str,
        mine: &str,
    ) {
        // The ids are in creation order, so the first note at a path is the
        // oldest.
        let mut claims: BTreeMap<String, Vec<DocId>> = BTreeMap::new();
        for (id, path) in self.manifest.iter() {
            claims
                .entry(path.as_str().to_lowercase())
                .or_default()
                .push(id);
        }
        for ids in claims.into_values().filter(|ids| ids.len() > 1) {
            let keeper = ids[0];
            for loser in &ids[1..] {
                let whose = match here.contains_key(loser) {
                    true => mine,
                    false => theirs,
                };
                let was_here = here.contains_key(loser);
                if let Err(e) = self.settle(keeper, *loser, was_here, arriving, whose) {
                    tracing::warn!(error = %e, "cannot separate two notes at one path");
                }
            }
        }
    }

    /// Resolves two notes at one path in favor of `keeper`, the older note. An
    /// identical `loser` goes to the trash, else it moves to a name with the
    /// device name `whose`.
    fn settle(
        &mut self,
        keeper: DocId,
        loser: DocId,
        was_here: bool,
        arriving: &mut Vec<(DocId, Option<NotePath>)>,
        whose: &str,
    ) -> Result<()> {
        let Some(path) = self.manifest.path_of(loser).cloned() else {
            return Ok(());
        };
        let coming = |id: DocId| arriving.iter().any(|(coming, _)| *coming == id);
        // True if the file at the path belongs only to the later note.
        let in_the_way = !coming(loser) && coming(keeper);
        // A note that cannot be read is never identical to another note.
        let texts = (
            self.text_for_settling(keeper),
            self.text_for_settling(loser),
        );
        if let (Ok(first), Ok(later)) = &texts
            && first == later
        {
            // A device made the same note twice, and one copy is enough.
            if in_the_way && let Err(e) = remove_if_present(&path.to_fs(&self.root)) {
                tracing::warn!(%path, error = %e, "cannot remove the file of a note made twice");
            }
            self.manifest.remove(loser)?;
            self.put_away(loser, &path)?;
            if was_here {
                self.events.push(VaultEvent::Removed { id: loser, path });
            }
            return Ok(());
        }
        let beside = self.free_beside(&path, whose)?;
        if in_the_way {
            // If the file cannot move, the keeper takes the other path instead,
            // so the two notes always have two paths.
            if let Err(e) = self.move_note(loser, &path, &beside) {
                tracing::warn!(%path, error = %e, "cannot move a note away from the path of another note");
                self.manifest.set(keeper, beside)?;
            }
            return Ok(());
        }
        self.manifest.set(loser, beside)?;
        if !coming(loser) {
            // The two notes shared one file, so this note is written at its new
            // path.
            self.load(loser)?;
            arriving.push((loser, Some(path)));
        }
        Ok(())
    }

    /// Returns the text of a note with `\r\n` as `\n`, to compare notes for
    /// duplicates.
    fn text_for_settling(&mut self, id: DocId) -> Result<String> {
        Ok(self.load(id)?.doc.text().replace("\r\n", "\n"))
    }

    /// Returns a free path beside `path` that names the source device, such as
    /// `plan (from laptop).md`.
    fn free_beside(&self, path: &NotePath, device: &str) -> Result<NotePath> {
        let device: String = device
            .chars()
            .filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c))
            .collect();
        let device = match device.trim().trim_matches('.') {
            "" => "another device",
            device => device,
        };
        let name = path.file_name();
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "md"));
        let folder = match path.parent() {
            "" => String::new(),
            folder => format!("{folder}/"),
        };
        let taken: BTreeSet<String> = (self.manifest.iter())
            .map(|(_, path)| path.as_str().to_lowercase())
            .collect();
        let mut tried = 1;
        loop {
            let mark = match tried {
                1 => format!(" (from {device})"),
                more => format!(" (from {device} {more})"),
            };
            let beside = NotePath::parse(&format!("{folder}{stem}{mark}.{extension}"))?;
            if !taken.contains(&beside.as_str().to_lowercase())
                && !beside.to_fs(&self.root).exists()
            {
                return Ok(beside);
            }
            tried += 1;
        }
    }

    /// Returns the vault paths of the non-note files that notes name. The
    /// result reflects the notes on disk, and the files are not checked for
    /// existence.
    pub fn linked_files(&self) -> BTreeSet<String> {
        let mut files = BTreeSet::new();
        for (id, path) in self.manifest.iter() {
            let written = self.index.files(id).iter();
            files.extend(written.filter_map(|written| crate::links::file_path(path, written)));
        }
        files
    }

    /// Returns a number that changes when [`Vault::linked_files`] can return a
    /// different result.
    pub fn links_changed(&self) -> u64 {
        self.index.changes()
    }

    // ---- CRDT -> disk --------------------------------------------------

    /// Writes each pending change to disk in the order snapshot, note file,
    /// file record. The order makes a crash at any point recoverable.
    pub fn flush(&mut self) -> Result<()> {
        let mut first_error = None;
        let mut vanished = false;
        for id in self.dirty.clone() {
            match self.flush_one(id) {
                Ok(Flushed::Done) => {
                    self.dirty.remove(&id);
                }
                Ok(Flushed::FileVanished) => vanished = true,
                Err(e) => {
                    tracing::warn!(%id, error = %e, "cannot flush the note and will try again");
                    first_error.get_or_insert(e);
                }
            }
        }
        if vanished {
            self.reconcile_all()?;
            for id in self.dirty.clone() {
                match self.flush_one(id) {
                    Ok(Flushed::Done) => {
                        self.dirty.remove(&id);
                    }
                    Ok(Flushed::FileVanished) => {
                        first_error.get_or_insert_with(|| Error::Io {
                            context: format!("note {id} disappeared during the save"),
                            source: io::ErrorKind::NotFound.into(),
                        });
                    }
                    Err(e) => {
                        first_error.get_or_insert(e);
                    }
                }
            }
        }
        self.record_unwritten();
        self.save_manifest()?;
        first_error.map_or(Ok(()), Err)
    }

    fn flush_now(&mut self, id: DocId) -> Result<()> {
        if let Flushed::Done = self.flush_one(id)? {
            self.dirty.remove(&id);
        }
        Ok(())
    }

    fn flush_one(&mut self, id: DocId) -> Result<Flushed> {
        let Some(path) = self.manifest.path_of(id).cloned() else {
            return Ok(Flushed::Done);
        };
        if !self.loaded.contains_key(&id) {
            return Ok(Flushed::Done);
        }
        let abs = path.to_fs(&self.root);

        // Read the file before the write: an external edit since the last flush
        // must merge first.
        let looked = match fs::read(&abs) {
            Ok(bytes) => {
                let hash = hash_bytes(&bytes);
                self.absorb(id, bytes, hash).map(|update| {
                    self.events
                        .extend(update.map(|update| VaultEvent::Updated { id, update }));
                })
            }
            Err(e) if is_gone(&e) => {
                if self.loaded[&id].disk.is_some() {
                    return Ok(Flushed::FileVanished);
                }
                Ok(())
            }
            Err(e) => Err(e).at(&abs),
        };
        let kept = self.keep_snapshot(id);
        looked?;
        kept?;

        let loaded = self.loaded.get_mut(&id).expect("checked above");
        let text = loaded.doc.text();
        let hash = hash_bytes(text.as_bytes());
        self.index.update(id, hash, &text);
        if loaded.disk.as_ref().map(|d| d.hash) != Some(hash) {
            atomic_write(&self.sidecar.tmp, &abs, text.as_bytes()).at(&abs)?;
            loaded.disk = Some(Projection {
                hash,
                frontiers: loaded.doc.frontiers(),
            });
            loaded.meta_stale = true;
        }

        if loaded.meta_stale {
            if let Some(projection) = loaded.disk.clone() {
                self.write_meta(id, &path, &projection)?;
            }
            self.loaded.get_mut(&id).expect("checked above").meta_stale = false;
        }
        Ok(Flushed::Done)
    }

    fn keep_snapshot(&mut self, id: DocId) -> Result<()> {
        let Some(loaded) = self.loaded.get_mut(&id) else {
            return Ok(());
        };
        if loaded.snapshot_stale {
            let file = self.sidecar.snapshot(id);
            atomic_write(&self.sidecar.tmp, &file, &loaded.doc.snapshot()?).at(&file)?;
            loaded.snapshot_stale = false;
        }
        Ok(())
    }

    // ---- disk -> CRDT --------------------------------------------------

    /// Reconciles the whole vault directory with the vault state.
    pub fn reconcile_all(&mut self) -> Result<()> {
        let root = self.root.clone();
        self.reconcile_paths(&[root])
    }

    /// Reconciles the given files or directories with the vault, and merges,
    /// adopts, moves or trashes each changed note. Only the current disk state
    /// counts, so the order and count of file system events do not matter.
    pub fn reconcile_paths(&mut self, paths: &[PathBuf]) -> Result<()> {
        let mut on_disk = BTreeSet::new();
        let mut prefixes = Vec::new();
        for scope in paths {
            // `None` means a path outside the vault or inside a hidden entry.
            let Some(prefix) = relative_slash_path(&self.root, scope) else {
                continue;
            };
            walk(&self.root, scope, &mut on_disk);
            prefixes.push(prefix);
        }
        if prefixes.is_empty() {
            return Ok(());
        }

        let known: Vec<(DocId, NotePath)> = self
            .manifest
            .iter()
            .filter(|(_, path)| prefixes.iter().any(|prefix| path.is_at_or_under(prefix)))
            .map(|(id, path)| (id, path.clone()))
            .collect();

        let mut missing = Vec::new();
        for (id, path) in known {
            let abs = path.to_fs(&self.root);
            let present = if on_disk.remove(&path) {
                true
            } else {
                match fs::symlink_metadata(&abs) {
                    Ok(meta) => meta.is_file(),
                    Err(e) if is_gone(&e) => false,
                    Err(e) => {
                        tracing::warn!(%path, error = %e, "cannot check the note and skips it");
                        continue;
                    }
                }
            };
            if present {
                match self.sync_file(id) {
                    Ok(Some(update)) => self.events.push(VaultEvent::Updated { id, update }),
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!(%path, error = %e, "cannot read the note and leaves it as it was")
                    }
                }
            } else {
                missing.push((id, path));
            }
        }

        // Each file still on disk has no document yet.
        for path in on_disk {
            let abs = path.to_fs(&self.root);
            let bytes = match fs::read(&abs) {
                Ok(bytes) => bytes,
                Err(e) => {
                    tracing::warn!(%path, error = %e, "cannot read the new file and skips it");
                    continue;
                }
            };
            let hash = hash_bytes(&bytes);

            // A file with the content of a note that just disappeared is that
            // note after a move.
            let moved = missing
                .iter()
                .position(|(id, _)| self.last_seen_hash(*id) == Some(hash));
            if let Some(index) = moved {
                let (id, from) = missing.swap_remove(index);
                self.manifest.set(id, path.clone())?;
                if let Some(projection) = self.last_projection(id) {
                    self.write_meta(id, &path, &projection)?;
                }
                self.events.push(VaultEvent::Renamed { id, from, to: path });
                continue;
            }

            // A trashed note returns when an editor saves by delete and create,
            // or a move arrives as two events.
            if let Some(id) = self.find_in_trash(&path, hash) {
                self.restore(id, &path)?;
                if let Err(e) = self.sync_file(id) {
                    tracing::warn!(%path, error = %e, "cannot read the restored note");
                }
                self.events.push(VaultEvent::Created { id, path });
                continue;
            }

            match String::from_utf8(bytes) {
                Ok(text) => {
                    let id = self.adopt(&path, &text, hash)?;
                    self.events.push(VaultEvent::Created { id, path });
                }
                Err(_) => tracing::warn!(%path, "skips a file that is not valid UTF-8"),
            }
        }

        for (id, path) in missing {
            self.discard(id)?;
            self.events.push(VaultEvent::Removed { id, path });
        }

        self.save_manifest()
    }

    /// Updates the CRDT of a known note from its file. Returns the update to
    /// broadcast, if the file had new content.
    fn sync_file(&mut self, id: DocId) -> Result<Option<Vec<u8>>> {
        let path = self
            .manifest
            .path_of(id)
            .ok_or(Error::UnknownDoc(id))?
            .clone();
        let abs = path.to_fs(&self.root);
        let bytes = match fs::read(&abs) {
            Ok(bytes) => bytes,
            Err(e) if is_gone(&e) => return Ok(None),
            Err(e) => return Err(e).at(&abs),
        };
        let hash = hash_bytes(&bytes);
        if !self.index.is_current(id, hash)
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            self.index.update(id, hash, text);
        }
        // This common case needs no load of the document.
        if !self.loaded.contains_key(&id) && self.read_meta(id).is_some_and(|m| m.hash == hash) {
            return Ok(None);
        }
        self.absorb(id, bytes, hash)
    }

    /// Merges the file content into the CRDT, unless the vault saw this content
    /// there last.
    fn absorb(&mut self, id: DocId, bytes: Vec<u8>, hash: Hash) -> Result<Option<Vec<u8>>> {
        let path = self
            .manifest
            .path_of(id)
            .ok_or(Error::UnknownDoc(id))?
            .to_string();
        let loaded = self.load(id)?;
        if loaded.disk.as_ref().is_some_and(|d| d.hash == hash) {
            return Ok(None);
        }
        let text = String::from_utf8(bytes).map_err(|_| Error::NotUtf8 { path })?;
        if text == loaded.doc.text() {
            // The file already matches the CRDT and only the record is old, so
            // a merge here applies the same edit twice.
            loaded.disk = Some(Projection {
                hash,
                frontiers: loaded.doc.frontiers(),
            });
            loaded.meta_stale = true;
            self.dirty.insert(id);
            return Ok(None);
        }
        let base = loaded.disk.as_ref().map(|d| d.frontiers.as_slice());
        let merge = loaded.doc.merge_external(base, &text, FS_ACTOR)?;
        loaded.disk = Some(Projection {
            hash,
            frontiers: merge.frontiers,
        });
        loaded.meta_stale = true;
        loaded.snapshot_stale = true;
        self.dirty.insert(id);
        self.touched.insert(id);
        Ok((!merge.update.is_empty()).then_some(merge.update))
    }

    /// Creates a document for a file without one, with a history that starts
    /// here.
    fn adopt(&mut self, path: &NotePath, text: &str, hash: Hash) -> Result<DocId> {
        let id = DocId::generate();
        let doc = NoteDoc::with_text(text, FS_ACTOR);
        let file = self.sidecar.snapshot(id);
        atomic_write(&self.sidecar.tmp, &file, &doc.snapshot()?).at(&file)?;
        self.write_meta(
            id,
            path,
            &Projection {
                hash,
                frontiers: doc.frontiers(),
            },
        )?;
        self.manifest.set(id, path.clone())?;
        self.index.update(id, hash, text);
        self.touched.insert(id);
        Ok(id)
    }

    // ---- load ----------------------------------------------------------

    fn load(&mut self, id: DocId) -> Result<&mut Loaded> {
        if !self.loaded.contains_key(&id) {
            let (loaded, needs_flush) = self.read_from_sidecar(id)?;
            if needs_flush {
                self.dirty.insert(id);
            }
            // A stale snapshot means the load rebuilt the history from the
            // file.
            if loaded.snapshot_stale {
                self.touched.insert(id);
            }
            self.loaded.insert(id, loaded);
        }
        Ok(self.loaded.get_mut(&id).expect("just inserted"))
    }

    fn read_from_sidecar(&self, id: DocId) -> Result<(Loaded, bool)> {
        let path = self.manifest.path_of(id).ok_or(Error::UnknownDoc(id))?;
        let abs = path.to_fs(&self.root);
        let snapshot_file = self.sidecar.snapshot(id);

        let saved = match fs::read(&snapshot_file) {
            Ok(bytes) => match NoteDoc::from_bytes(&bytes) {
                Ok(doc) => Some(doc),
                Err(e) => {
                    tracing::warn!(%path, error = %e, "cannot read the snapshot and builds the history again from the file");
                    None
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).at(&snapshot_file),
        };
        let mut snapshot_stale = saved.is_none();
        let doc = saved.unwrap_or_default();

        // A projection record counts only if the CRDT contains its version,
        // which fails after a sidecar restore from an older backup.
        let mut meta_stale = false;
        let mut disk = self.read_meta(id).filter(|m| doc.contains(&m.frontiers));
        if disk.is_none() {
            // No trusted record of the file version exists, so the file content
            // becomes the note content.
            match fs::read(&abs) {
                Ok(bytes) => {
                    let hash = hash_bytes(&bytes);
                    let text = String::from_utf8(bytes).map_err(|_| Error::NotUtf8 {
                        path: path.to_string(),
                    })?;
                    let merge = doc.merge_external(None, &text, FS_ACTOR)?;
                    snapshot_stale |= !merge.update.is_empty();
                    disk = Some(Projection {
                        hash,
                        frontiers: merge.frontiers,
                    });
                    meta_stale = true;
                }
                Err(e) if is_gone(&e) => {}
                Err(e) => return Err(e).at(&abs),
            }
        }

        // After a crash between the snapshot save and the file write, the next
        // flush updates the file.
        let file_is_behind =
            disk.as_ref().map(|d| d.hash) != Some(hash_bytes(doc.text().as_bytes()));
        let needs_flush = snapshot_stale || meta_stale || file_is_behind;
        Ok((
            Loaded {
                doc,
                disk,
                snapshot_stale,
                meta_stale,
            },
            needs_flush,
        ))
    }

    fn last_projection(&self, id: DocId) -> Option<Projection> {
        match self.loaded.get(&id) {
            Some(loaded) => loaded.disk.clone(),
            None => self.read_meta(id),
        }
    }

    fn last_seen_hash(&self, id: DocId) -> Option<Hash> {
        self.last_projection(id).map(|p| p.hash)
    }

    // ---- sidecar files -------------------------------------------------

    fn read_meta(&self, id: DocId) -> Option<Projection> {
        parse_meta(&fs::read(self.sidecar.meta(id)).ok()?).map(|(_, projection)| projection)
    }

    fn write_meta(&self, id: DocId, path: &NotePath, projection: &Projection) -> Result<()> {
        let meta = MetaFile {
            path: path.to_string(),
            hash: to_hex(&projection.hash),
            frontiers: to_hex(&projection.frontiers),
        };
        let bytes = serde_json::to_vec(&meta).expect("meta is plain strings");
        let file = self.sidecar.meta(id);
        atomic_write(&self.sidecar.tmp, &file, &bytes).at(&file)
    }

    fn save_manifest(&mut self) -> Result<()> {
        self.manifest
            .save(&self.sidecar.tmp, &self.sidecar.manifest)
    }

    // ---- trash ---------------------------------------------------------

    /// Removes a note whose file is gone and keeps its history in the trash.
    fn discard(&mut self, id: DocId) -> Result<()> {
        let Some(path) = self.manifest.remove(id)? else {
            return Ok(());
        };
        self.put_away(id, &path)
    }

    /// Moves the kept data of a note that left the note map to the trash, with
    /// `path` as its old path.
    fn put_away(&mut self, id: DocId, path: &NotePath) -> Result<()> {
        self.dirty.remove(&id);
        self.index.remove(id);

        if let Some(loaded) = self.loaded.remove(&id) {
            // Data that is only in memory also goes to the trash.
            if loaded.snapshot_stale {
                let file = self.sidecar.snapshot(id);
                atomic_write(&self.sidecar.tmp, &file, &loaded.doc.snapshot()?).at(&file)?;
            }
            if let (true, Some(projection)) = (loaded.meta_stale, &loaded.disk) {
                self.write_meta(id, path, projection)?;
            }
        }

        let trashed = self.read_meta(id).map(|p| TrashEntry {
            id,
            path: path.to_string(),
            hash: p.hash,
        });
        move_if_present(
            &self.sidecar.snapshot(id),
            &self.sidecar.trashed_snapshot(id),
        )?;
        move_if_present(&self.sidecar.meta(id), &self.sidecar.trashed_meta(id))?;
        // The modification time of the trashed record is the deletion time.
        let record = fs::OpenOptions::new()
            .write(true)
            .open(self.sidecar.trashed_meta(id));
        if let Ok(record) = record {
            let _ = record.set_modified(std::time::SystemTime::now());
        }
        if let (Some(index), Some(entry)) = (self.trash.as_mut(), trashed) {
            index.push(entry);
        }
        Ok(())
    }

    /// Returns the trashed document with the same content as this file, else
    /// the last one at this path.
    fn find_in_trash(&mut self, path: &NotePath, hash: Hash) -> Option<DocId> {
        let sidecar = &self.sidecar;
        let index = self.trash.get_or_insert_with(|| read_trash_index(sidecar));
        index
            .iter()
            .rev()
            .find(|entry| entry.hash == hash)
            .or_else(|| index.iter().rev().find(|entry| entry.path == path.as_str()))
            .map(|entry| entry.id)
    }

    fn restore(&mut self, id: DocId, path: &NotePath) -> Result<()> {
        move_if_present(
            &self.sidecar.trashed_snapshot(id),
            &self.sidecar.snapshot(id),
        )?;
        move_if_present(&self.sidecar.trashed_meta(id), &self.sidecar.meta(id))?;
        if let Some(index) = self.trash.as_mut() {
            index.retain(|entry| entry.id != id);
        }
        self.manifest.set(id, path.clone())
    }
}

fn parse_meta(bytes: &[u8]) -> Option<(String, Projection)> {
    let meta: MetaFile = serde_json::from_slice(bytes).ok()?;
    let hash: Hash = from_hex(&meta.hash)?.try_into().ok()?;
    let frontiers = from_hex(&meta.frontiers)?;
    Some((meta.path, Projection { hash, frontiers }))
}

fn read_trash_index(sidecar: &Sidecar) -> Vec<TrashEntry> {
    let Ok(entries) = fs::read_dir(&sidecar.trash) else {
        return Vec::new();
    };
    let mut index: Vec<TrashEntry> = entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.path();
            if file.extension()? != "meta" {
                return None;
            }
            let id: DocId = file.file_stem()?.to_str()?.parse().ok()?;
            let (path, projection) = parse_meta(&fs::read(&file).ok()?)?;
            Some(TrashEntry {
                id,
                path,
                hash: projection.hash,
            })
        })
        .collect();
    // Ids sort by creation time, so a search from the back prefers recent
    // notes.
    index.sort_by_key(|entry| entry.id);
    index
}

/// Returns the last modification time of a file, in seconds since the Unix
/// epoch.
fn modified(file: &Path) -> Option<i64> {
    let changed = fs::metadata(file).ok()?.modified().ok()?;
    let since = changed.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_secs()).ok()
}

fn checked_directory(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for component in relative.split('/') {
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_dir() => {
                return Err(Error::InvalidPath {
                    path: relative.to_owned(),
                    reason: "expected a directory inside the vault",
                });
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e).at(&path),
            _ => {}
        }
    }
    Ok(path)
}

fn check_folder_move(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from).at(from)? {
        let entry = entry.at(from)?;
        let target = to.join(entry.file_name());
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_dir() && entry.file_type().at(from)?.is_dir() => {
                check_folder_move(&entry.path(), &target)?;
            }
            Ok(_) if is_clutter(&entry.file_name()) => {}
            Ok(_) => return Err(Error::AlreadyExists(target.display().to_string())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).at(&target),
        }
    }
    Ok(())
}

fn is_clutter(name: &std::ffi::OsStr) -> bool {
    let known = |name: &str| {
        name == ".DS_Store"
            || name.eq_ignore_ascii_case("desktop.ini")
            || name.eq_ignore_ascii_case("Thumbs.db")
    };
    name.to_str().is_some_and(known)
}

fn carry(from: &Path, to: &Path, left: &mut Vec<(PathBuf, io::Error)>) {
    let entries = match fs::create_dir_all(to).and_then(|()| fs::read_dir(from)) {
        Ok(entries) => entries,
        Err(e) => return left.push((from.to_owned(), e)),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => return left.push((from.to_owned(), e)),
        };
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        let went = match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                carry(&path, &target, left);
                continue;
            }
            Ok(_) => match target.try_exists() {
                Ok(false) => fs::rename(&path, &target),
                Ok(true) if is_clutter(&entry.file_name()) => fs::remove_file(&path),
                Ok(true) => Err(io::ErrorKind::AlreadyExists.into()),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        if let Err(e) = went {
            left.push((path, e));
        }
    }
    let _ = fs::remove_dir(from);
}

fn is_gone(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn remove_if_present(file: &Path) -> Result<()> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).at(file),
    }
}

fn move_if_present(from: &Path, to: &Path) -> Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).at(from),
    }
}

/// Collects each note file at or below `start`, without hidden entries and
/// symbolic links.
fn walk(root: &Path, start: &Path, out: &mut BTreeSet<NotePath>) {
    let Ok(meta) = fs::symlink_metadata(start) else {
        return;
    };
    if meta.is_file() {
        out.extend(NotePath::from_fs(root, start));
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(start) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_none_or(is_hidden) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(root, &entry.path(), out);
        } else if kind.is_file() {
            out.extend(NotePath::from_fs(root, &entry.path()));
        }
    }
}
