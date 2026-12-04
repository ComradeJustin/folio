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
//! A vault that is synced with other machines has a fourth, which feeds the
//! same queue: a link to the vault's relay, and on the actor's thread what
//! decides what goes over it (`sync.rs`). The relay is the one the vault's
//! settings name, or, when there is none or it is not reached, one that a
//! device of the vault on the same network runs for the others: `seek.rs`
//! finds which, and `synced.rs` moves the vault from one to the other.
//!
//! Pairing such a vault with its relay and its other machines (starting,
//! joining, stopping) is in [`pair`], for the command line and for a window
//! alike.
//!
//! [`Vault`]: folio_core::Vault

mod actor;
pub mod pair;
mod seek;
mod server;
mod sync;
mod synced;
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
use tokio::sync::broadcast;

pub use folio_sync::{link::LinkOptions, near::NearOptions};

use crate::{actor::Command, synced::Synced};
pub use crate::{seek::Nearby, sync::kept_status};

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
    /// How the link to the vault's relay waits, if the vault is synced.
    pub link: LinkOptions,
    /// How the vault's other devices on the same network are looked for,
    /// when it has no relay or its relay is not reached.
    pub nearby: Nearby,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            flush_delay: Duration::from_millis(250),
            fs_quiet: Duration::from_millis(100),
            fs_max_delay: Duration::from_secs(1),
            link: LinkOptions::default(),
            nearby: Nearby::default(),
        }
    }
}

/// A running daemon. Call [`Daemon::shutdown`] to stop it cleanly.
pub struct Daemon {
    root: PathBuf,
    endpoint: Endpoint,
    commands: mpsc::Sender<Command>,
    actor: thread::JoinHandle<folio_core::Result<()>>,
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
        // A note that cannot be written yet is tried again as the vault runs.
        if let Err(e) = vault.flush() {
            tracing::warn!(error = %e, "could not write every note on opening the vault");
        }
        vault.take_events();
        tracing::info!(root = %root.display(), notes = vault.len(), "vault ready");

        let endpoint = Endpoint::for_vault(&root)?;
        let listener = endpoint
            .listen()
            .with_context(|| format!("could not listen on {endpoint}"))?;
        endpoint
            .publish(&root)
            .context("could not record the daemon's endpoint")?;

        // A vault that has settings to sync by is kept in step from here
        // on: with its relay, or with its devices on this network.
        let runtime = tokio::runtime::Handle::current();
        let sync = Synced::start(&root, &options, commands.clone(), &runtime);

        let (events, _) = broadcast::channel(1024);
        let actor = thread::Builder::new().name("folio-vault".into()).spawn({
            let events = events.clone();
            move || actor::run(vault, inbox, events, options, sync, runtime)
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
    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.accept.abort();
        let _ = self.commands.send(Command::Shutdown);
        tokio::task::spawn_blocking(move || self.actor.join())
            .await?
            .map_err(|_| anyhow::anyhow!("vault thread panicked"))?
            .context("could not write pending changes on shutdown")
    }
}

/// The code that takes a vault to another device, if the vault is synced:
/// its key and where its relay is. Whoever has it has the vault.
pub fn pairing_code(root: &Path) -> Option<String> {
    let config = folio_sync::Config::load(root).ok().flatten()?;
    Some(config.code())
}
