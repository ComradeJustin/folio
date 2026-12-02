//! A frontend's connection to a vault.
//!
//! A frontend is an ordinary client of the vault's daemon. If no daemon is
//! running for the vault, the session runs one itself for as long as it is
//! open, so a single window "just works" and a second window, a CLI command
//! or an agent can still join in.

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
    /// Present when this process is the one running the vault's daemon.
    daemon: Option<Daemon>,
    client: Client,
    /// How the vault stands with its relay, as the daemon last said it had
    /// changed, until it is taken.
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
                    // A daemon that has only just stopped (a window closed a
                    // moment ago) may not have let go of the vault yet. Give
                    // it a little while before saying it cannot be had.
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

    /// How the vault stands with its relay: whether it is synced with
    /// other machines at all, and if it is, whether it is in step.
    pub fn sync_status(&self) -> SyncStatus {
        let asked = self.runtime.block_on(self.client.sync_status());
        asked.unwrap_or_else(|_| SyncStatus::off())
    }

    /// Subscribe before reading the initial status so a completed sync cannot be missed.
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

    /// How the vault stands with its relay, if that has changed since this
    /// was last asked.
    pub fn take_sync_news(&self) -> Option<SyncStatus> {
        self.sync_news.lock().unwrap().take()
    }

    /// The code that takes this vault to another machine, if it is synced.
    pub fn pairing_code(&self) -> Option<String> {
        folio_daemon::pairing_code(&self.root)
    }

    /// The vault's directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    /// Find the vault's daemon again after the one this session was using
    /// went away (the window, or the agent, that was running it closed): the
    /// one that is there now, or this session's own if there is none. The
    /// notes that are open stay open, and nothing typed meanwhile is lost.
    /// Returns whether the session is connected.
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
            // Nobody is running one: this session does, from now on. (The
            // process that was may not have let go of the vault yet; the
            // next try will find out.)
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

    /// Whether this session is the one running the vault's daemon: the
    /// first to have the vault open.
    pub fn is_host(&self) -> bool {
        self.daemon.is_some()
    }

    /// Open a note for editing. If it does not exist it is created holding
    /// what `initial` returns; the second value says whether that happened.
    /// Updates from other writers are held for the editor to apply itself.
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

    /// Open a note that is known to exist, by its identity.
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

    /// Delete a note. The vault keeps it in its trash.
    pub fn delete(&self, id: DocId) -> anyhow::Result<()> {
        Ok(self.runtime.block_on(self.client.delete(id))?)
    }

    /// Move a folder, with everything in it, to another path. Returns how
    /// many notes moved.
    pub fn rename_folder(&self, from: &str, to: &str) -> anyhow::Result<u32> {
        Ok(self.runtime.block_on(self.client.rename_folder(from, to))?)
    }

    /// The notes that have been deleted and can be brought back.
    pub fn trash(&self) -> anyhow::Result<Vec<folio_core::Trashed>> {
        Ok(self.runtime.block_on(self.client.trash())?)
    }

    /// Bring a deleted note back. Returns where it is.
    pub fn restore(&self, id: DocId) -> anyhow::Result<String> {
        Ok(self.runtime.block_on(self.client.restore(id))?)
    }

    /// Move a note to another path in the vault.
    pub fn rename(&self, id: DocId, to: &str) -> anyhow::Result<()> {
        Ok(self.runtime.block_on(self.client.rename(id, to))?)
    }

    /// Every note with its title and labels.
    pub fn overview(&self) -> anyhow::Result<Vec<NoteSummary>> {
        Ok(self.runtime.block_on(self.client.overview())?)
    }

    pub fn backlinks(&self, id: DocId) -> anyhow::Result<Vec<Backlink>> {
        Ok(self.runtime.block_on(self.client.backlinks(id))?)
    }

    /// Search every note without waiting for the answer; `done` is called
    /// with it from another thread.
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

    /// Fetch what a side panel shows about a note (who links to it, and the
    /// vault's notes) without waiting; `done` is called from another thread.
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

    /// Call `wake` whenever something arrives for `note`.
    pub fn watch(&self, note: &Note, wake: impl Fn() + Send + 'static) -> JoinHandle<()> {
        let mut changes = note.changes();
        self.runtime.spawn(async move {
            while changes.changed().await.is_ok() {
                wake();
            }
        })
    }

    /// Write pending changes to disk now.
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

/// Work out which vault and which note a command line refers to.
///
/// A note is given as an ordinary file path; its vault is the nearest
/// enclosing one unless `vault` says otherwise. With no note, the vault's
/// `inbox.md` is used.
pub fn locate(note: Option<&Path>, vault: Option<&Path>) -> anyhow::Result<(PathBuf, String)> {
    let start = match note {
        Some(file) => std::path::absolute(file)?,
        None => std::env::current_dir()?.join("inbox.md"),
    };
    let root = match vault {
        Some(dir) => std::path::absolute(dir)?,
        None => Vault::find_root(start.parent().unwrap_or(&start)).with_context(|| {
            format!(
                "{} is not inside a vault; run `folio init` in the folder that holds your notes",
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
