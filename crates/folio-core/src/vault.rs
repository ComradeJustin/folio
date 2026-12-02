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

/// A deleted note that is kept in the trash, and can be brought back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trashed {
    pub id: DocId,
    /// Where it was.
    pub path: String,
    /// When it was deleted, in seconds since the Unix epoch, if that is
    /// known.
    pub deleted: Option<i64>,
}

/// Something that happened to the vault that other replicas need to hear
/// about. Collected by [`Vault`] and drained with [`Vault::take_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultEvent {
    /// The filesystem changed a note; `update` carries the edit.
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

/// What a note's file is known to contain: its hash, and the CRDT version that
/// produced exactly that content. This is the merge base for anything that
/// edits the file behind our back.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Projection {
    hash: Hash,
    frontiers: Vec<u8>,
}

/// On-disk form of a [`Projection`], plus the note's path so that a trashed
/// document can be recognised if its file comes back.
#[derive(Serialize, Deserialize)]
struct MetaFile {
    path: String,
    hash: String,
    frontiers: String,
}

struct Loaded {
    doc: NoteDoc,
    /// `None` only when the file does not exist yet.
    disk: Option<Projection>,
    snapshot_stale: bool,
    meta_stale: bool,
}

struct TrashEntry {
    id: DocId,
    path: String,
    hash: Hash,
}

/// What became of an update from another device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// It was taken into a note of the vault.
    Applied(ImportOutcome),
    /// It is of a note that is not in the vault (it was deleted, or the
    /// news of where it is has yet to come), and was put by for it.
    Kept,
}

enum Flushed {
    Done,
    /// The file was there last time we looked and is gone now. It may have
    /// been moved or deleted; a reconcile decides which.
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
    /// Held for the lifetime of the vault; the OS releases it if we crash.
    _lock: File,
    manifest: Manifest,
    loaded: HashMap<DocId, Loaded>,
    /// Loaded notes whose snapshot, file or meta is behind the CRDT.
    dirty: BTreeSet<DocId>,
    /// The notes recorded on disk as not yet written, to be written when the vault is next opened.
    unwritten: BTreeSet<DocId>,
    /// Notes whose history may have grown since [`Vault::take_touched`]
    /// was last called: what another device may not have yet.
    touched: BTreeSet<DocId>,
    trash: Option<Vec<TrashEntry>>,
    /// The links in every note, as of the text last written to or read from
    /// its file.
    index: LinkIndex,
    events: Vec<VaultEvent>,
}

impl Vault {
    /// Turn `root` into a vault. Safe to call on an existing vault.
    pub fn init(root: &Path) -> Result<()> {
        let sidecar = Sidecar::at(root);
        for dir in [&sidecar.docs, &sidecar.tmp, &sidecar.trash] {
            fs::create_dir_all(dir).at(dir)?;
        }
        Ok(())
    }

    /// The nearest enclosing vault of `start`, like git finds its repository.
    pub fn find_root(start: &Path) -> Option<PathBuf> {
        let start = std::path::absolute(start).ok()?;
        start
            .ancestors()
            .find(|dir| dir.join(SIDECAR_DIR).is_dir())
            .map(Path::to_path_buf)
    }

    /// Open a vault and take exclusive ownership of it.
    ///
    /// This does not look at the note files; call [`Vault::reconcile_all`] to
    /// pick up whatever changed while nothing was watching.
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

        // Leftovers from a crash mid-write.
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
        // Loading a note whose file is behind marks it to be written.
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

    /// All notes, ordered by path.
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

    /// The notes that link to `id`, with the line each link is on.
    ///
    /// Reflects what is on disk, so an edit shows up here once it has been
    /// flushed. The index is filled by [`Vault::reconcile_all`].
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

    /// Every note with its title and labels, ordered by path. Like
    /// [`Vault::backlinks`], this reflects what is on disk.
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

    /// True if some note has changes that have not reached disk yet.
    pub fn has_unflushed(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Drain the events produced since the last call.
    pub fn take_events(&mut self) -> Vec<VaultEvent> {
        std::mem::take(&mut self.events)
    }

    // ---- client-facing operations -------------------------------------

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

    /// Every note there is, with where it is.
    fn everywhere(&self) -> Vec<(DocId, NotePath)> {
        let notes = self.manifest.iter();
        notes.map(|(id, path)| (id, path.clone())).collect()
    }

    /// Move a note to another path. The links that this would break are
    /// written again, by `actor`: those to the note in other notes, and
    /// those in it that are found from where it is.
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

    /// Move a folder to another path, with everything in it: its notes, the
    /// folders in it, and whatever else is there. Links follow, as they do
    /// when one note moves. Returns how many notes moved.
    pub fn rename_folder(&mut self, from: &str, to: &str, actor: &str) -> Result<usize> {
        let source = NotePath::parse(&format!("{from}/note.md"))?;
        let target = NotePath::parse(&format!("{to}/note.md"))?;
        let (from, to) = (source.parent(), target.parent());
        if from.is_empty() || to.is_empty() || target.is_at_or_under(from) {
            return Err(Error::InvalidPath {
                path: to.to_owned(),
                reason: "a folder cannot be moved into itself or the vault root",
            });
        }
        let old = checked_directory(&self.root, from)?;
        let new = checked_directory(&self.root, to)?;
        let resolved_source = old.canonicalize().at(&old)?;
        // Also catch aliases on case-insensitive filesystems.
        for ancestor in new.ancestors() {
            if ancestor
                .canonicalize()
                .is_ok_and(|path| path == resolved_source)
            {
                return Err(Error::InvalidPath {
                    path: to.to_owned(),
                    reason: "destination is inside the source",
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
        // Every note in it, with where it goes; none of which may be taken.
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

    /// Move a note's file, and say where the note is now. Links are not
    /// looked at here.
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
                // Nothing to move; write the note out at its new path instead.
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

    /// Write again the links that moves would otherwise have broken.
    /// `before` is every note as it was, and `moved` says where a path has
    /// gone. A note whose links cannot be written is left as it is: the
    /// move has happened, and stands.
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
        // Only the notes with a link that no longer leads where it did are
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
                tracing::warn!(note = %is_at, error = %e, "could not write its links again");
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
        // Whoever has the note open sees it change.
        for update in updates {
            self.events.push(VaultEvent::Updated { id: source, update });
        }
        self.flush_now(source)
    }

    /// The notes that have been deleted and can be brought back, the last
    /// deleted first.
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

    /// Bring a deleted note back, with its history: to where it was, or
    /// beside there under another name if something else is there now.
    /// Returns where it is.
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
        // Its file is written again from what was kept.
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

    /// Delete a note's file. Its history is kept in the sidecar trash.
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

    /// Everything the vault has for `id` that a replica at `version` lacks.
    pub fn export_since(&mut self, id: DocId, version: &[u8]) -> Result<Vec<u8>> {
        self.load(id)?.doc.export_since(version)
    }

    /// Apply an update from a client replica. The change reaches disk on the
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
    // Another device has a copy of the vault of its own, and the two are
    // kept in step by exchanging updates: of each note, and of the map
    // that says which note is where. Nothing here knows how the updates
    // travel.

    /// The notes whose history may have grown since this was last called,
    /// by any writer: what another device may not have yet.
    pub fn take_touched(&mut self) -> Vec<DocId> {
        std::mem::take(&mut self.touched).into_iter().collect()
    }

    /// Every note with the version of it that is kept: the one held in
    /// memory, or for a note that is not, the one last saved. Read without
    /// loading the notes.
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

    /// Take in an update to a note from another device. A note that is
    /// not in the vault has it put by: for when the note is brought back,
    /// or for when the news that there is such a note arrives.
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

    /// The version of the map of notes: everything this vault has seen of
    /// which note is where.
    pub fn manifest_version(&self) -> Vec<u8> {
        self.manifest.version()
    }

    /// Everything this vault knows of which note is where that a device
    /// at `version` does not.
    pub fn manifest_export_since(&self, version: &[u8]) -> Result<Vec<u8>> {
        self.manifest.export_since(version)
    }

    /// Take in what other devices did to the map of notes, and make the
    /// folder agree with it: a note made or brought back there appears
    /// here, one moved there moves here, one deleted there goes into the
    /// trash here. `theirs` is what the device that sent the updates is
    /// called, and `mine` what this one is.
    ///
    /// Two devices can each have made a note at one path while apart. They
    /// are the same note only if they say the same thing: then the one
    /// made first is kept, and the other goes into the trash. Otherwise
    /// both are kept: the one made first keeps the path, and the other is
    /// moved to a name beside it that says which device it came from,
    /// `plan (from laptop).md`. Paths that differ only in the case of
    /// their letters are one path, as they are one file on most systems.
    /// Every device decides the same way, so they agree without asking.
    ///
    /// As for a note, the outcome says whether part of what was sent
    /// builds on changes that have not been seen here, and is held back.
    pub fn import_manifest(
        &mut self,
        updates: &[Vec<u8>],
        theirs: &str,
        mine: &str,
    ) -> Result<ImportOutcome> {
        if updates.is_empty() {
            return Ok(ImportOutcome { pending: false });
        }
        // While the map is still as it was, so that it is known whose
        // each file is: whatever is in the files that are about to be left
        // behind, or written over, is read first.
        let coming = self.manifest.preview(updates)?;
        let before = self.manifest.all();
        // (A file at a path a note is coming to, that is nobody's yet, is
        // a note from here on, and is not written over. One that is a
        // note's already, under whatever case of letters, is that note's.)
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
                Err(e) => tracing::warn!(%path, error = %e, "could not read a note that is moving"),
            }
            // A note that is moving is held from here on, so that nothing
            // of it has to be read from where it is going.
            if coming.contains_key(id)
                && let Err(e) = self.load(*id)
            {
                tracing::warn!(%path, error = %e, "could not read a note that is moving");
            }
        }
        if let Err(e) = self.flush() {
            tracing::warn!(error = %e, "could not write everything before taking in a move");
        }
        let before = self.manifest.all();

        let whole = self.manifest.import(updates)?;
        let after = self.manifest.all();

        // From here on the map is as the other devices have it, and the
        // folder is made to agree with it as far as it can be. A file that
        // cannot be removed or moved just now (another program has it
        // open) is left where it is, to be found again as a file nobody
        // knows of: nothing is given up half way, and nothing is written
        // over.

        // Notes that are no longer anywhere.
        for (id, was) in &before {
            if after.contains_key(id) {
                continue;
            }
            if let Err(e) = remove_if_present(&was.to_fs(&self.root)) {
                tracing::warn!(path = %was, error = %e, "could not remove a deleted note's file");
            }
            if let Err(e) = self.put_away(*id, was) {
                tracing::warn!(path = %was, error = %e, "could not put a deleted note away");
            }
            self.events.push(VaultEvent::Removed {
                id: *id,
                path: was.clone(),
            });
        }
        // Notes that are somewhere else: their files are taken from where
        // they were, and are written where they are once every path is
        // settled.
        let mut arriving: Vec<(DocId, Option<NotePath>)> = Vec::new();
        for (id, was) in &before {
            if after.get(id).is_none_or(|now| now == was) {
                continue;
            }
            if let Err(e) = remove_if_present(&was.to_fs(&self.root)) {
                tracing::warn!(path = %was, error = %e, "could not remove a moved note's file");
            }
            arriving.push((*id, Some(was.clone())));
        }
        // Notes that are new here, or back.
        for id in after.keys() {
            if !before.contains_key(id) {
                if let Err(e) = self.take_out(*id) {
                    tracing::warn!(%id, error = %e, "could not bring out what was kept of a note");
                }
                arriving.push((*id, None));
            }
        }
        self.settle_paths(&before, &mut arriving, theirs, mine);

        // A path that two notes still have (one of them could not be got
        // out of the way) is written to by neither of them.
        let mut claims: HashMap<String, usize> = HashMap::new();
        for (_, path) in self.manifest.iter() {
            *claims.entry(path.as_str().to_lowercase()).or_default() += 1;
        }
        for (id, from) in arriving {
            // (Not one that turned out to be the same note as another.)
            let Some(path) = self.manifest.path_of(id).cloned() else {
                continue;
            };
            if claims.get(&path.as_str().to_lowercase()) != Some(&1) {
                tracing::warn!(%path, "two notes are at one path; the one that arrived is not written");
                continue;
            }
            match self.load(id) {
                // Its file is to be written, whatever was last known of it.
                Ok(loaded) => {
                    loaded.disk = None;
                    loaded.meta_stale = true;
                }
                Err(e) => {
                    tracing::warn!(%path, error = %e, "could not read a note that arrived");
                    continue;
                }
            }
            self.dirty.insert(id);
            // What this vault has of it may be more than the others have.
            self.touched.insert(id);
            if let Err(e) = self.flush_now(id) {
                tracing::warn!(%path, error = %e, "could not write a note that arrived; will retry");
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

    /// Have a note that has come into the map of notes held in memory, as
    /// what was kept of it: it was deleted here, or its text came ahead of
    /// the news that it exists. Empty, if nothing was kept. Its file is
    /// not looked at: there is none of its own yet.
    fn take_out(&mut self, id: DocId) -> Result<()> {
        if self.loaded.contains_key(&id) {
            return Ok(());
        }
        let kept = [self.sidecar.trashed_snapshot(id), self.sidecar.snapshot(id)];
        let saved = kept.iter().find_map(|file| fs::read(file).ok());
        let doc = match saved.as_deref().map(NoteDoc::from_bytes) {
            Some(Ok(doc)) => Some(doc),
            Some(Err(e)) => {
                tracing::warn!(%id, error = %e, "what was kept of a note is unreadable");
                None
            }
            None => None,
        };
        move_if_present(
            &self.sidecar.trashed_snapshot(id),
            &self.sidecar.snapshot(id),
        )?;
        // (Where it was, and what its file held then, is no longer so.)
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

    /// See that no two notes are at one path, after other devices' notes
    /// have joined this one's. `here` is the notes that were in the vault
    /// before, and `arriving` those that have no file of their own yet.
    fn settle_paths(
        &mut self,
        here: &BTreeMap<DocId, NotePath>,
        arriving: &mut Vec<(DocId, Option<NotePath>)>,
        theirs: &str,
        mine: &str,
    ) {
        // (In the order of their ids, which is the order they were made
        // in: the first at a path is the one made first.)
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
                    tracing::warn!(error = %e, "could not tell two notes at one path apart");
                }
            }
        }
    }

    /// Of two notes at one path, have the one made later (`loser`) give
    /// way to the one made first (`keeper`): into the trash if they say
    /// the same thing, and otherwise to a name beside, which says that it
    /// came from the device called `whose`.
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
        // Whether the file at the path is the later note's alone.
        let in_the_way = !coming(loser) && coming(keeper);
        // (A note that cannot be read is not the same as any other.)
        let texts = (
            self.text_for_settling(keeper),
            self.text_for_settling(loser),
        );
        if let (Ok(first), Ok(later)) = &texts
            && first == later
        {
            // The same note, made twice: one is enough.
            if in_the_way && let Err(e) = remove_if_present(&path.to_fs(&self.root)) {
                tracing::warn!(%path, error = %e, "could not remove the file of a note made twice");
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
            // Its file goes with it, and the path is the other's. If the
            // file cannot be moved, the note that is arriving goes beside
            // it instead: either way there are two notes at two paths.
            if let Err(e) = self.move_note(loser, &path, &beside) {
                tracing::warn!(%path, error = %e, "could not move a note out of another's way");
                self.manifest.set(keeper, beside)?;
            }
            return Ok(());
        }
        self.manifest.set(loser, beside)?;
        if !coming(loser) {
            // (Two notes that had one file between them: this one is
            // written out where it is now.)
            self.load(loser)?;
            arriving.push((loser, Some(path)));
        }
        Ok(())
    }

    /// A note's text, to tell whether another note is the same note. A
    /// file that was written on a system that ends lines another way says
    /// the same thing.
    fn text_for_settling(&mut self, id: DocId) -> Result<String> {
        Ok(self.load(id)?.doc.text().replace("\r\n", "\n"))
    }

    /// A path beside `path` that no note has and no file is at, which
    /// says which device the note came from: `plan (from laptop).md`.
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

    /// The files that notes name which are not notes (pictures, and
    /// whatever else a note links to), as paths in the vault. Going by the
    /// notes as they are on disk, as [`Vault::backlinks`] does; and
    /// whether there is a file at each is not looked at.
    pub fn linked_files(&self) -> BTreeSet<String> {
        let mut files = BTreeSet::new();
        for (id, path) in self.manifest.iter() {
            let written = self.index.files(id).iter();
            files.extend(written.filter_map(|written| crate::links::file_path(path, written)));
        }
        files
    }

    /// A number that is another whenever [`Vault::linked_files`] may give
    /// another answer.
    pub fn links_changed(&self) -> u64 {
        self.index.changes()
    }

    // ---- CRDT -> disk --------------------------------------------------

    /// Write every pending change to disk: snapshot first, then the note
    /// file, then the record of what the file holds.
    ///
    /// That order is what makes a crash at any point recoverable: the record
    /// never claims the file holds something the saved CRDT does not contain.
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
                    tracing::warn!(%id, error = %e, "flush failed; will retry");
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
                            context: format!("note {id} disappeared during save"),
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

        // Look before overwriting: if the file is not what we last saw,
        // something else wrote it and that edit has to be merged in first.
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
        // The edits are kept in the sidecar even when the file is out of reach.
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

    /// Compare the whole vault directory with what the vault knows.
    pub fn reconcile_all(&mut self) -> Result<()> {
        let root = self.root.clone();
        self.reconcile_paths(&[root])
    }

    /// Compare the given files or directories with what the vault knows and
    /// absorb the differences: edited files are merged, new files become
    /// notes, moved files keep their identity, deleted files are trashed.
    ///
    /// This looks only at the current state of the disk, so it does not
    /// matter which filesystem events were seen, in what order, or how often.
    pub fn reconcile_paths(&mut self, paths: &[PathBuf]) -> Result<()> {
        let mut on_disk = BTreeSet::new();
        let mut prefixes = Vec::new();
        for scope in paths {
            // `None` means outside the vault or inside something hidden.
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
                        tracing::warn!(%path, error = %e, "could not check note; skipping");
                        continue;
                    }
                }
            };
            if present {
                match self.sync_file(id) {
                    Ok(Some(update)) => self.events.push(VaultEvent::Updated { id, update }),
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!(%path, error = %e, "could not read note; leaving it as it was")
                    }
                }
            } else {
                missing.push((id, path));
            }
        }

        // Whatever is left on disk has no document yet.
        for path in on_disk {
            let abs = path.to_fs(&self.root);
            let bytes = match fs::read(&abs) {
                Ok(bytes) => bytes,
                Err(e) => {
                    tracing::warn!(%path, error = %e, "could not read new file; skipping");
                    continue;
                }
            };
            let hash = hash_bytes(&bytes);

            // Same content as a note that just went missing: it was moved.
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

            // A note we trashed earlier is back (an editor that saves by
            // delete-and-recreate, or a move seen as two separate events).
            if let Some(id) = self.find_in_trash(&path, hash) {
                self.restore(id, &path)?;
                if let Err(e) = self.sync_file(id) {
                    tracing::warn!(%path, error = %e, "restored note could not be read");
                }
                self.events.push(VaultEvent::Created { id, path });
                continue;
            }

            match String::from_utf8(bytes) {
                Ok(text) => {
                    let id = self.adopt(&path, &text, hash)?;
                    self.events.push(VaultEvent::Created { id, path });
                }
                Err(_) => tracing::warn!(%path, "not valid UTF-8; skipping"),
            }
        }

        for (id, path) in missing {
            self.discard(id)?;
            self.events.push(VaultEvent::Removed { id, path });
        }

        self.save_manifest()
    }

    /// Bring a known note's CRDT in line with its file. Returns the update to
    /// broadcast, if the file held something new.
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
        // The common case, without loading the document at all.
        if !self.loaded.contains_key(&id) && self.read_meta(id).is_some_and(|m| m.hash == hash) {
            return Ok(None);
        }
        self.absorb(id, bytes, hash)
    }

    /// Merge file content into the CRDT unless it is what we last saw there.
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
            // The file already holds exactly what the CRDT holds; only our
            // record of it is out of date (a crash after writing the file but
            // before recording it). Merging here would apply the same edit
            // twice.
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

    /// A file with no document: give it one whose history starts here.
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

    // ---- loading -------------------------------------------------------

    fn load(&mut self, id: DocId) -> Result<&mut Loaded> {
        if !self.loaded.contains_key(&id) {
            let (loaded, needs_flush) = self.read_from_sidecar(id)?;
            if needs_flush {
                self.dirty.insert(id);
            }
            // (Its history may have been made again from its file.)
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
                    tracing::warn!(%path, error = %e, "snapshot unreadable; rebuilding history from the file");
                    None
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).at(&snapshot_file),
        };
        let mut snapshot_stale = saved.is_none();
        let doc = saved.unwrap_or_default();

        // A projection record is only usable if the CRDT actually contains
        // the version it names (it may not, if the sidecar was restored from
        // an older backup than the files).
        let mut meta_stale = false;
        let mut disk = self.read_meta(id).filter(|m| doc.contains(&m.frontiers));
        if disk.is_none() {
            // No trustworthy record of what the file corresponds to, so the
            // file wins: its content becomes the note's content.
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

        // After a crash between saving the snapshot and writing the file, the
        // CRDT is ahead of the file; the next flush brings the file up to date.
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

    /// Forget a note whose file is gone, keeping its history in the trash.
    fn discard(&mut self, id: DocId) -> Result<()> {
        let Some(path) = self.manifest.remove(id)? else {
            return Ok(());
        };
        self.put_away(id, &path)
    }

    /// Put what is kept of a note that is no longer in the map of notes
    /// into the trash: it was at `path`.
    fn put_away(&mut self, id: DocId, path: &NotePath) -> Result<()> {
        self.dirty.remove(&id);
        self.index.remove(id);

        if let Some(loaded) = self.loaded.remove(&id) {
            // Whatever is only in memory goes into the trash too.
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
        // When it was deleted is when its record was last touched.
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

    /// A trashed document that this file is a continuation of: one with the
    /// same content, or failing that the one last seen at this path.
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
    // Ids sort by creation time; searching from the back prefers recent notes.
    index.sort_by_key(|entry| entry.id);
    index
}

/// When a file was last changed, in seconds since the Unix epoch.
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

/// Files the system keeps in folders it has shown: no reason to refuse a move.
fn is_clutter(name: &std::ffi::OsStr) -> bool {
    let known = |name: &str| {
        name == ".DS_Store"
            || name.eq_ignore_ascii_case("desktop.ini")
            || name.eq_ignore_ascii_case("Thumbs.db")
    };
    name.to_str().is_some_and(known)
}

/// Moves what it can; `left` is given whatever stayed, with why.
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
    // A folder still in use stays: what was in it has moved.
    let _ = fs::remove_dir(from);
}

/// A file is as missing when a folder on the way to it has become a file.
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

/// Collect every note file at or below `start`, skipping hidden entries and
/// symlinks.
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
