//! The window's connection to a vault.
//!
//! The window is an ordinary client of the vault's daemon. If no daemon is
//! running for the vault, the window runs one itself for as long as it is
//! open, so a single window "just works" and a second window, a CLI command
//! or an agent can still join in.

use std::path::{Path, PathBuf};

use anyhow::Context;
use folio_core::{NotePath, Vault};
use folio_daemon::{Daemon, Options};
use folio_ipc::{Client, ErrorKind, IpcError, Note};
use tokio::{runtime::Runtime, task::JoinHandle};

pub struct Session {
    runtime: Runtime,
    /// Present when this process is the one running the vault's daemon.
    daemon: Option<Daemon>,
    client: Client,
}

impl Session {
    pub fn connect(root: &Path, actor: &str) -> anyhow::Result<Session> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (daemon, client) = runtime.block_on(async {
            match Client::connect(root, actor).await {
                Ok(client) => anyhow::Ok((None, client)),
                Err(IpcError::NotRunning(_)) => {
                    let daemon = Daemon::start(root, Options::default())?;
                    let client = Client::connect(root, actor).await?;
                    Ok((Some(daemon), client))
                }
                Err(e) => Err(e.into()),
            }
        })?;
        Ok(Session {
            runtime,
            daemon,
            client,
        })
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    /// Open a note for editing, creating it if it does not exist. Updates
    /// from other writers are held for the editor to apply itself.
    pub fn open(&self, path: &str) -> anyhow::Result<Note> {
        self.runtime.block_on(async {
            let note = match self.client.open(path).await {
                Ok(note) => note,
                Err(IpcError::Remote(e)) if e.kind == ErrorKind::NotFound => {
                    self.client.create(path, "").await?;
                    self.client.open(path).await?
                }
                Err(e) => return Err(e.into()),
            };
            note.hold_remote_updates();
            Ok(note)
        })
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

    pub fn shutdown(self) {
        let _ = self.runtime.block_on(self.client.flush());
        if let Some(daemon) = self.daemon {
            self.runtime.block_on(daemon.shutdown());
        }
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
