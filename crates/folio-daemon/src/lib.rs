//! The daemon for one vault, with three parts that feed one command queue. The
//! actor thread owns the [`Vault`] and applies each change in order, so no lock
//! is necessary. The server accepts local-socket connections, and the watcher
//! converts file notifications into commands. A synced vault adds a relay link,
//! the sync logic in `sync.rs` and the pair functions in [`pair`].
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

/// Delay values for the daemon. The defaults suit interactive use, and tests
/// use shorter values.
#[derive(Debug, Clone)]
pub struct Options {
    /// Maximum time that a change stays in memory before the write to disk.
    pub flush_delay: Duration,
    /// Quiet period before the daemon reads changed files, for writers that
    /// save a file in several steps.
    pub fs_quiet: Duration,
    /// Maximum of that wait while changes continue to arrive.
    pub fs_max_delay: Duration,
    /// Wait settings for the link to the vault's relay, if the vault is synced.
    pub link: LinkOptions,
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

/// A started daemon. [`Daemon::shutdown`] stops it cleanly.
pub struct Daemon {
    root: PathBuf,
    endpoint: Endpoint,
    commands: mpsc::Sender<Command>,
    actor: thread::JoinHandle<folio_core::Result<()>>,
    accept: tokio::task::JoinHandle<()>,
    _watcher: notify::RecommendedWatcher,
}

impl Daemon {
    /// Opens the vault at `root`, reconciles disk changes made while no daemon
    /// ran, and starts to serve. Requires a current Tokio runtime.
    pub fn start(root: &Path, options: Options) -> anyhow::Result<Daemon> {
        let mut vault = Vault::open(root)?;
        let root = vault.root().to_path_buf();
        let (commands, inbox) = mpsc::channel();

        // Watch before the scan: the daemon queues a change during the scan and
        // examines it after the scan.
        let watcher =
            watcher::start(&root, commands.clone()).context("cannot watch the vault directory")?;
        vault.reconcile_all()?;
        if let Err(e) = vault.flush() {
            tracing::warn!(error = %e, "cannot write all the notes when the vault opens");
        }
        vault.take_events();
        tracing::info!(root = %root.display(), notes = vault.len(), "the vault is ready");

        let endpoint = Endpoint::for_vault(&root)?;
        let listener = endpoint
            .listen()
            .with_context(|| format!("cannot listen on {endpoint}"))?;
        endpoint
            .publish(&root)
            .context("cannot record the daemon's endpoint")?;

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

    /// Closes the listener, writes all pending changes to disk and releases the
    /// vault.
    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.accept.abort();
        let _ = self.commands.send(Command::Shutdown);
        tokio::task::spawn_blocking(move || self.actor.join())
            .await?
            .map_err(|_| anyhow::anyhow!("the vault thread panicked"))?
            .context("cannot write the pending changes at shutdown")
    }
}

/// Returns the pairing code of the vault, or `None` if the vault is not synced.
/// The code holds the vault key and the relay address, and gives full access to
/// the vault.
pub fn pairing_code(root: &Path) -> Option<String> {
    let config = folio_sync::Config::load(root).ok().flatten()?;
    Some(config.code())
}
