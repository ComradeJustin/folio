//! The per-vault daemon.
//!
//! Three pieces, all feeding one queue:
//!
//! - the **actor** (`actor.rs`): a single thread that owns the [`Vault`]. Every
//!   change to the vault goes through it, one at a time, so there is nothing
//!   to lock and no ordering to get wrong.
//! - the **server** (`server.rs`): accepts local-socket connections and turns
//!   client requests into commands for the actor.
//! - the **watcher** (`watcher.rs`): turns filesystem notifications into
//!   "look at these paths again" commands.
//!
//! [`Vault`]: folio_core::Vault

mod actor;
mod server;
mod watcher;

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use anyhow::Context;
use folio_core::Vault;
use folio_ipc::transport::Endpoint;
use tokio::sync::{broadcast, oneshot};

use crate::actor::Command;

/// Timing knobs. The defaults suit interactive use; tests shorten them.
#[derive(Debug, Clone)]
pub struct Options {
    /// How long a change may sit in memory before it is written to disk.
    pub flush_delay: Duration,
    /// How long the filesystem must be quiet before changed files are read.
    /// Gives a program that writes a file in several steps time to finish.
    pub fs_quiet: Duration,
    /// Upper bound on that wait when changes keep arriving.
    pub fs_max_delay: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            flush_delay: Duration::from_millis(250),
            fs_quiet: Duration::from_millis(100),
            fs_max_delay: Duration::from_secs(1),
        }
    }
}

/// A running daemon. Call [`Daemon::shutdown`] to stop it cleanly.
pub struct Daemon {
    root: PathBuf,
    endpoint: Endpoint,
    commands: mpsc::Sender<Command>,
    actor: thread::JoinHandle<()>,
    accept: tokio::task::JoinHandle<()>,
    _watcher: notify::RecommendedWatcher,
}

impl Daemon {
    /// Take ownership of the vault at `root`, catch up with anything that
    /// changed on disk while no daemon was running, and start serving.
    ///
    /// Must be called from within a Tokio runtime.
    pub fn start(root: &Path, options: Options) -> anyhow::Result<Daemon> {
        let mut vault = Vault::open(root)?;
        let root = vault.root().to_path_buf();
        let (commands, inbox) = mpsc::channel();

        // Watch first, then scan: a change that lands during the scan is
        // queued and looked at again afterwards instead of being missed.
        let watcher = watcher::start(&root, commands.clone())
            .context("could not watch the vault directory")?;
        vault.reconcile_all()?;
        vault.flush()?;
        vault.take_events();
        tracing::info!(root = %root.display(), notes = vault.len(), "vault ready");

        let endpoint = Endpoint::for_vault(&root)?;
        let listener = endpoint
            .listen()
            .with_context(|| format!("could not listen on {endpoint}"))?;
        endpoint
            .publish(&root)
            .context("could not record the daemon's endpoint")?;

        let (events, _) = broadcast::channel(1024);
        let actor = thread::Builder::new().name("folio-vault".into()).spawn({
            let events = events.clone();
            move || actor::run(vault, inbox, events, options)
        })?;
        let accept = tokio::spawn(server::accept_loop(listener, commands.clone(), events));

        Ok(Daemon {
            root,
            endpoint,
            commands,
            actor,
            accept,
            _watcher: watcher,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Stop accepting connections, write everything to disk, release the vault.
    pub async fn shutdown(self) {
        self.accept.abort();
        let (done, flushed) = oneshot::channel();
        if self.commands.send(Command::Shutdown(done)).is_ok() {
            let _ = flushed.await;
        }
        let _ = tokio::task::spawn_blocking(move || self.actor.join()).await;
        Endpoint::unpublish(&self.root);
    }
}
