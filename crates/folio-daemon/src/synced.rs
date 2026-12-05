use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use folio_core::Vault;
use folio_ipc::{Event, SyncState, SyncStatus};
use folio_sync::{Config, link::Inbound};
use tokio::sync::broadcast;

use crate::{
    LinkOptions, Options,
    actor::{self, Broadcast, Command, Scope},
    seek::{self, Found, Seeker, Told},
    sync::{self, Carried, Place, Syncing},
};

/// Minimum interval between notices to clients of a change in the pending
/// count. A relay loss or reconnection is notified at once.
const TELL_EVERY: Duration = Duration::from_millis(250);

type ToldAs = (SyncState, String, Vec<String>);

pub(crate) struct Synced {
    root: PathBuf,
    config: Config,
    link: LinkOptions,
    patience: Duration,
    grace: Duration,
    lost_since: Option<Instant>,
    seeker: Seeker,
    found: Found,
    place: Option<Place>,
    syncing: Option<Syncing>,
    carried: Carried,
    in_step_at: Option<i64>,
    told: Option<ToldAs>,
    told_at: Instant,
}

impl Synced {
    pub fn start(
        root: &Path,
        options: &Options,
        commands: mpsc::Sender<Command>,
        runtime: &tokio::runtime::Handle,
    ) -> Option<Synced> {
        let config = match Config::load(root) {
            Ok(config) => config?,
            Err(e) => {
                tracing::warn!(error = %e, "cannot read this vault's settings for syncing");
                return None;
            }
        };
        let seeker = Seeker::start(root, &config, &options.nearby, commands.clone(), runtime);
        let has_relay = !config.relay.is_empty();
        let found = Found {
            place: has_relay.then_some(Place::Relay),
            nearby: Vec::new(),
            looking: (!has_relay && options.nearby.look).then(Instant::now),
            heard: 0,
            trouble: None,
        };
        let mut synced = Synced {
            root: root.to_path_buf(),
            config,
            link: options.link.clone(),
            patience: options.nearby.patience,
            grace: match options.nearby.look {
                true => options.nearby.after + options.nearby.connect + options.nearby.settle * 2,
                false => Duration::ZERO,
            },
            lost_since: None,
            seeker,
            place: None,
            syncing: None,
            carried: sync::load_carried(root),
            in_step_at: sync::kept_status(root).and_then(|kept| kept.in_step_at),
            told: None,
            told_at: Instant::now(),
            found: found.clone(),
        };
        synced.place = found.place;
        if let Some(place) = &synced.place {
            synced.syncing = Some(synced.sync_at(place, commands, runtime));
        }
        Some(synced)
    }

    fn sync_at(
        &self,
        place: &Place,
        commands: mpsc::Sender<Command>,
        runtime: &tokio::runtime::Handle,
    ) -> Syncing {
        let (config, carried) = (self.config.clone(), Some(self.carried.clone()));
        Syncing::start(
            &self.root, config, place, carried, &self.link, commands, runtime,
        )
    }

    pub fn begin(&mut self, vault: &mut Vault) {
        if let Some(syncing) = &mut self.syncing {
            syncing.begin(vault);
        }
        self.tell(None);
    }

    pub fn seeker(&self) -> u64 {
        self.seeker.number()
    }

    pub fn devices_of(&self, version: &[u8]) -> Vec<(u64, String)> {
        match &self.syncing {
            Some(syncing) => syncing.devices_of(version),
            None => self.carried.devices_of(version),
        }
    }

    pub fn tick(&mut self, vault: &mut Vault, events: Option<&broadcast::Sender<Broadcast>>) {
        if let Some(syncing) = &mut self.syncing {
            syncing.tick(vault);
        }
        self.tell(events);
    }

    pub fn due(&self) -> Option<Instant> {
        let save = self.syncing.as_ref().and_then(Syncing::due);
        let tell = (self.told.as_ref())
            .filter(|told| **told != told_as(&self.status()))
            .map(|_| self.told_at + TELL_EVERY);
        let looked = (self.found.looking)
            .map(|since| since + self.patience)
            .filter(|at| *at > Instant::now());
        let lost = (self.lost_since)
            .map(|since| since + self.grace)
            .filter(|at| *at > Instant::now());
        [save, tell, looked, lost].into_iter().flatten().min()
    }

    pub fn save_is_due(&self, now: Instant) -> bool {
        (self.syncing.as_ref()).is_some_and(|syncing| syncing.save_is_due(now))
    }

    pub fn save_later(&mut self) {
        if let Some(syncing) = &mut self.syncing {
            syncing.save_later();
        }
    }

    pub fn save(&mut self) {
        if let Some(syncing) = &mut self.syncing {
            syncing.save();
        }
    }

    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        if let Some(syncing) = &mut self.syncing {
            syncing.files_changed(paths);
        }
    }

    pub fn handle(
        &mut self,
        link: u64,
        inbound: Inbound,
        vault: &mut Vault,
        events: &broadcast::Sender<Broadcast>,
    ) {
        let Some(syncing) = self.syncing.as_mut().filter(|sync| sync.link() == link) else {
            return;
        };
        match (&inbound, &self.place) {
            (Inbound::Lost { conn, .. }, Some(Place::Relay)) => {
                self.lost_since.get_or_insert_with(Instant::now);
                if conn.is_none() {
                    self.seeker.tell(Told::RelayLost);
                }
            }
            (Inbound::Lost { conn: None, .. }, Some(Place::Device { id, .. })) => {
                self.seeker.tell(Told::Unreached(*id));
            }
            (Inbound::Connected { .. }, Some(Place::Relay)) => {
                self.lost_since = None;
                self.seeker.tell(Told::RelayReached);
            }
            _ => {}
        }
        syncing.handle(inbound, vault, events);
    }

    pub fn found(
        &mut self,
        found: Found,
        commands: mpsc::Sender<Command>,
        vault: &mut Vault,
        runtime: &tokio::runtime::Handle,
    ) {
        let place = found.place.clone();
        self.found = found;
        if place == self.place {
            return;
        }
        self.let_go(vault);
        tracing::info!(?place, "syncs this vault at a different address");
        self.place = place;
        self.lost_since = None;
        if let Some(place) = &self.place {
            let mut syncing = self.sync_at(place, commands, runtime);
            syncing.begin(vault);
            self.syncing = Some(syncing);
        }
    }

    fn let_go(&mut self, vault: &mut Vault) {
        let Some(mut old) = self.syncing.take() else {
            return;
        };
        let _ = vault.flush();
        if !vault.has_unflushed() {
            old.save();
        }
        self.carried = old.carried();
    }

    pub fn stop(mut self, vault: &mut Vault, runtime: &tokio::runtime::Handle) {
        self.let_go(vault);
        self.seeker.stop(runtime);
    }

    pub fn status(&self) -> SyncStatus {
        let mut status = match &self.syncing {
            Some(syncing) => syncing.status(),
            None => SyncStatus {
                state: SyncState::Connecting,
                in_step_at: self.in_step_at,
                relay: self.config.relay.clone(),
                device: self.config.device.clone(),
                ..SyncStatus::off()
            },
        };
        status.looking = self.found.looking.is_some();
        let at_a_device = matches!(self.place, Some(Place::Device { .. }));
        let anyone = !self.found.nearby.is_empty();
        match self.found.looking {
            Some(_) if at_a_device && anyone => status.nearby = self.found.nearby.clone(),
            Some(since) if at_a_device || self.place.is_none() => {
                let looked = since.elapsed() >= self.patience;
                status.state = match looked {
                    true => SyncState::Unreached,
                    false => SyncState::Connecting,
                };
                status.trouble = looked.then(|| match self.found.heard {
                    0 => "cannot find another device of this vault on this network".to_owned(),
                    _ => "cannot reach this vault's devices on this network".to_owned(),
                });
            }
            None if self.place.is_none() => {
                status.state = SyncState::Unreached;
                let off = "this vault has no relay, and folio does not look for its devices";
                status.trouble = Some(off.to_owned());
            }
            _ => {
                let given = (self.lost_since).is_some_and(|since| since.elapsed() < self.grace);
                if given && status.state == SyncState::Unreached {
                    status.state = SyncState::Connecting;
                }
            }
        }
        if let (Some(trouble), None) = (&self.found.trouble, &status.trouble) {
            status.trouble = Some(trouble.clone());
        }
        if status.in_step() {
            status.in_step_at = Some(sync::now());
        }
        status
    }

    /// Sends the sync status to clients if it changed since the last notice.
    /// Sends at once for a relay loss or reconnection, else at most once per
    /// `TELL_EVERY`.
    fn tell(&mut self, events: Option<&broadcast::Sender<Broadcast>>) {
        let status = self.status();
        if let (true, Some(at)) = (status.in_step(), status.in_step_at) {
            self.in_step_at = Some(at);
            if let Some(syncing) = &mut self.syncing {
                syncing.in_step_at(at);
            }
        }
        let now = told_as(&status);
        let Some(events) = events else {
            self.told = Some(now);
            return;
        };
        let connection_changed = self.told.as_ref().map(|told| told.0) != Some(now.0);
        if self.told.as_ref() == Some(&now)
            || (!connection_changed && self.told_at.elapsed() < TELL_EVERY)
        {
            return;
        }
        self.told = Some(now);
        self.told_at = Instant::now();
        actor::send(events, None, Scope::Everyone, Event::Sync(status));
    }
}

fn told_as(status: &SyncStatus) -> ToldAs {
    (status.state, status.said(), status.nearby.clone())
}

pub(crate) fn forget_if_stopped(root: &Path) {
    if !Config::file(root).is_file() {
        let _ = std::fs::remove_dir_all(seek::host_dir(root));
        let _ = std::fs::remove_dir(Config::state_dir(root));
    }
}
