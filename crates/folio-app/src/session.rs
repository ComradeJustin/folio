//! Connection of a frontend to a vault. `Session` is a client of the vault
//! daemon. If no daemon runs, the session runs one while it is open, and other
//! clients can connect to it.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::Context;
use folio_core::{Backlink, DocId, NotePath, NoteSummary, SearchHit, Vault};
use folio_daemon::{Daemon, Options as DaemonOptions};
use folio_ipc::{Client, ErrorKind, Event, IpcError, Note, SyncStatus};
use tokio::{runtime::Runtime, task::JoinHandle};

pub struct Session {
    root: PathBuf,
    runtime: Runtime,
    /// Daemon of the vault, if this process runs it.
    daemon: Option<Daemon>,
    client: Client,
    /// Latest relay sync status change from the daemon, until the code takes
    /// it.
    sync_news: Arc<Mutex<Option<SyncStatus>>>,
}

impl Session {
    pub fn connect(root: &Path, actor: &str) -> anyhow::Result<Session> {
        let root = std::path::absolute(root)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (daemon, client) = runtime.block_on(async {
            match Client::connect(&root, actor).await {
                Ok(client) => anyhow::Ok((None, client)),
                Err(IpcError::NotRunning(_)) => {
                    // A daemon that stopped a moment ago can still hold the
                    // vault, so retry for up to two seconds.
                    let mut tries = 0;
                    let daemon = loop {
                        match Daemon::start(&root, DaemonOptions::default()) {
                            Ok(daemon) => break daemon,
                            Err(_) if tries < 40 => {
                                tries += 1;
                                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            }
                            Err(e) => return Err(e),
                        }
                    };
                    let client = Client::connect(&root, actor).await?;
                    Ok((Some(daemon), client))
                }
                Err(e) => Err(e.into()),
            }
        })?;
        Ok(Session {
            root,
            runtime,
            daemon,
            client,
            sync_news: Arc::default(),
        })
    }

    /// Returns the relay sync status of the vault: off, or on and whether it is
    /// in sync.
    pub fn sync_status(&self) -> SyncStatus {
        let asked = self.runtime.block_on(self.client.sync_status());
        asked.unwrap_or_else(|_| SyncStatus::off())
    }

    /// Watches sync status changes and returns the initial status. Subscribes
    /// before the initial read, so a completed sync is not lost.
    pub fn watch_sync(&self, wake: impl Fn() + Send + 'static) -> SyncStatus {
        let mut events = self.client.events();
        let initial = self.sync_status();
        let client = self.client.clone();
        let news = self.sync_news.clone();
        self.runtime.spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let status = match events.recv().await {
                    Ok(Event::Sync(status)) => status,
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => match client.sync_status().await {
                        Ok(status) => status,
                        Err(_) => continue,
                    },
                    Err(RecvError::Closed) => break,
                };
                *news.lock().unwrap() = Some(status);
                wake();
            }
        });
        initial
    }

    /// Returns the relay sync status if it changed since the last call.
    pub fn take_sync_news(&self) -> Option<SyncStatus> {
        self.sync_news.lock().unwrap().take()
    }

    /// Returns the pairing code of the vault for another device, if the vault
    /// syncs.
    pub fn pairing_code(&self) -> Option<String> {
        folio_daemon::pairing_code(&self.root)
    }

    /// Returns the vault directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    /// Reconnects to the current vault daemon, or starts one in this session,
    /// and keeps open notes and edits. Returns true if the session is
    /// connected.
    pub fn reconnect(&mut self) -> bool {
        if self.client.is_connected() {
            return true;
        }
        let (root, client) = (self.root.clone(), self.client.clone());
        let started = self.runtime.block_on(async {
            match client.reconnect(&root).await {
                Ok(()) => return Ok(None),
                Err(IpcError::NotRunning(_)) => {}
                Err(e) => return Err(anyhow::Error::from(e)),
            }
            // No daemon runs, so start one here, and a later call retries if
            // the old process still holds the vault.
            let daemon = Daemon::start(&root, DaemonOptions::default())?;
            client.reconnect(&root).await?;
            Ok(Some(daemon))
        });
        match started {
            Ok(Some(daemon)) => self.daemon = Some(daemon),
            Ok(None) => {}
            Err(e) => tracing::debug!("not connected to the vault again yet: {e:#}"),
        }
        self.client.is_connected()
    }

    /// Returns true if this session runs the vault daemon.
    pub fn is_host(&self) -> bool {
        self.daemon.is_some()
    }

    /// Opens a note for edits, and creates it with the text of `initial` if it
    /// does not exist. The second value is true if the note is new, and the
    /// editor applies held updates from other writers.
    pub fn open(
        &self,
        path: &str,
        initial: impl FnOnce() -> String,
    ) -> anyhow::Result<(Note, bool)> {
        self.open_with(path, initial, false)
    }

    pub fn open_with(
        &self,
        path: &str,
        initial: impl FnOnce() -> String,
        draft: bool,
    ) -> anyhow::Result<(Note, bool)> {
        self.runtime.block_on(async {
            let (note, created) = match self.client.open(path).await {
                Ok(note) => (note, false),
                Err(IpcError::Remote(e)) if e.kind == ErrorKind::NotFound && draft => {
                    NotePath::parse(path)?;
                    (self.client.draft(path, &initial()), true)
                }
                Err(IpcError::Remote(e)) if e.kind == ErrorKind::NotFound => {
                    self.client.create(path, &initial()).await?;
                    (self.client.open(path).await?, true)
                }
                Err(e) => return Err(e.into()),
            };
            note.hold_remote_updates();
            Ok((note, created))
        })
    }

    pub fn draft(&self, path: &str, text: &str) -> Note {
        let note = self.client.draft(path, text);
        note.hold_remote_updates();
        note
    }

    pub fn reopen(&self, id: DocId) -> anyhow::Result<Note> {
        self.runtime.block_on(async {
            let note = self.client.reopen(id).await?;
            note.hold_remote_updates();
            Ok(note)
        })
    }

    pub fn write(&mut self, note: &Note) -> anyhow::Result<()> {
        if !self.client.is_connected() {
            self.reconnect();
        }
        self.runtime.block_on(async {
            note.write().await?;
            Ok(self.client.flush().await?)
        })
    }

    /// Opens a note that exists, by its id.
    pub fn open_id(&self, id: DocId) -> anyhow::Result<Note> {
        self.runtime.block_on(async {
            let note = self.client.open_id(id).await?;
            note.hold_remote_updates();
            Ok(note)
        })
    }

    pub fn close(&self, note: Note) {
        let _ = self.runtime.block_on(note.close());
    }

    /// Deletes a note. The vault keeps it in its trash.
    pub fn delete(&self, id: DocId) -> anyhow::Result<()> {
        Ok(self.runtime.block_on(self.client.delete(id))?)
    }

    /// Moves a folder and its contents to another path. Returns the number of
    /// notes moved.
    pub fn rename_folder(&self, from: &str, to: &str) -> anyhow::Result<u32> {
        Ok(self.runtime.block_on(self.client.rename_folder(from, to))?)
    }

    /// Returns the deleted notes that the user can restore.
    pub fn trash(&self) -> anyhow::Result<Vec<folio_core::Trashed>> {
        Ok(self.runtime.block_on(self.client.trash())?)
    }

    /// Restores a deleted note. Returns its path.
    pub fn restore(&self, id: DocId) -> anyhow::Result<String> {
        Ok(self.runtime.block_on(self.client.restore(id))?)
    }

    /// Moves a note to another path in the vault.
    pub fn rename(&self, id: DocId, to: &str) -> anyhow::Result<()> {
        Ok(self.runtime.block_on(self.client.rename(id, to))?)
    }

    /// Returns all notes with their titles and labels.
    pub fn overview(&self) -> anyhow::Result<Vec<NoteSummary>> {
        Ok(self.runtime.block_on(self.client.overview())?)
    }

    pub fn backlinks(&self, id: DocId) -> anyhow::Result<Vec<Backlink>> {
        Ok(self.runtime.block_on(self.client.backlinks(id))?)
    }

    /// Starts a search of all notes and returns immediately. Another thread
    /// calls `done` with the hits.
    pub fn search_in_background(
        &self,
        query: String,
        limit: u32,
        done: impl FnOnce(Vec<SearchHit>) + Send + 'static,
    ) {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            done(client.search(&query, limit).await.unwrap_or_default());
        });
    }

    /// Fetches the backlinks of `doc` and the vault notes for a side panel, and
    /// returns immediately. Another thread calls `done`.
    pub fn surroundings_in_background(
        &self,
        doc: DocId,
        done: impl FnOnce(Vec<Backlink>, Vec<NoteSummary>) + Send + 'static,
    ) {
        let client = self.client.clone();
        self.runtime.spawn(async move {
            let backlinks = client.backlinks(doc).await.unwrap_or_default();
            let notes = client.overview().await.unwrap_or_default();
            done(backlinks, notes);
        });
    }

    /// Calls `wake` on each change of `note`.
    pub fn watch(&self, note: &Note, wake: impl Fn() + Send + 'static) -> JoinHandle<()> {
        let mut changes = note.changes();
        self.runtime.spawn(async move {
            while changes.changed().await.is_ok() {
                wake();
            }
        })
    }

    /// Writes pending changes to disk now.
    pub fn flush(&self) -> anyhow::Result<()> {
        Ok(self.runtime.block_on(self.client.flush())?)
    }

    pub fn flush_edits(&mut self) -> anyhow::Result<()> {
        if !self.client.is_connected() {
            self.reconnect();
        }
        Ok(self.runtime.block_on(self.client.flush_open_notes())?)
    }

    pub fn shutdown(mut self) -> anyhow::Result<()> {
        let flushed = self.flush_edits();
        if let Some(daemon) = self.daemon {
            self.runtime.block_on(daemon.shutdown())?;
        }
        flushed
    }
}

/// Returns the vault root and the note path for command-line arguments. A note
/// is a file path in the nearest vault, unless `vault` is given, and the
/// default note is `inbox.md`.
pub fn locate(note: Option<&Path>, vault: Option<&Path>) -> anyhow::Result<(PathBuf, String)> {
    let start = match note {
        Some(file) => std::path::absolute(file)?,
        None => std::env::current_dir()?.join("inbox.md"),
    };
    let root = match vault {
        Some(dir) => std::path::absolute(dir)?,
        None => Vault::find_root(start.parent().unwrap_or(&start)).with_context(|| {
            format!(
                "{} is not in a vault. Run `folio init` in the folder that contains your notes.",
                start.display()
            )
        })?,
    };
    let file = if note.is_some() {
        start
    } else {
        root.join("inbox.md")
    };
    let path = NotePath::from_fs(&root, &file).with_context(|| {
        format!(
            "{} is not a note in {} (notes end in .md, .markdown or .typ)",
            file.display(),
            root.display()
        )
    })?;
    Ok((root, path.to_string()))
}
