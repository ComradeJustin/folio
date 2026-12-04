//! A vault that is synced: where it is kept in step, as that changes.
//!
//! A vault is kept in step at one place at a time ([`Place`]): its relay,
//! or a device of the vault on the same network that carries it for the
//! others there. Which is found off the vault's thread ([`crate::seek`]),
//! and told to it. What is here, on the vault's thread, moves the vault
//! from one place to the next: what kept it in step at the old one is let
//! go, having saved how far it got there, and the vault is kept in step at
//! the new one from wherever it had got to *there* the last time. Each
//! place has a log of its own, and what a device has taken in of one says
//! nothing of another.
//!
//! How the vault stands is said from here too, since only here is it known
//! whether there is anyone to be in step with.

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

/// How often, at most, clients are told that the count of what is waiting
/// has changed. That the relay was lost or found is told at once.
const TELL_EVERY: Duration = Duration::from_millis(250);

/// What clients were last told, as far as it tells one telling from the
/// next.
type ToldAs = (SyncState, String, Vec<String>);

pub(crate) struct Synced {
    root: PathBuf,
    config: Config,
    link: LinkOptions,
    /// How long the vault's devices are looked for before it is said that
    /// none was found.
    patience: Duration,
    /// How long a relay that is lost is given before it is said to be:
    /// as long as it takes to find whether the vault's devices are here
    /// instead. Nothing, if they are not looked for.
    grace: Duration,
    /// Since when the relay has been lost.
    lost_since: Option<Instant>,
    seeker: Seeker,
    found: Found,
    /// Where the vault is kept in step now.
    place: Option<Place>,
    syncing: Option<Syncing>,
    /// What the device knows of the vault whichever place it is at, as of
    /// the place it was last at.
    carried: Carried,
    in_step_at: Option<i64>,
    told: Option<ToldAs>,
    told_at: Instant,
}

impl Synced {
    /// Start keeping a vault in step, if it has settings to sync by: at
    /// its relay if it has one, and otherwise wherever its other devices
    /// are found.
    pub fn start(
        root: &Path,
        options: &Options,
        commands: mpsc::Sender<Command>,
        runtime: &tokio::runtime::Handle,
    ) -> Option<Synced> {
        let config = match Config::load(root) {
            Ok(config) => config?,
            Err(e) => {
                tracing::warn!(error = %e, "this vault's settings for syncing cannot be read");
                return None;
            }
        };
        let seeker = Seeker::start(root, &config, &options.nearby, commands.clone(), runtime);
        let has_relay = !config.relay.is_empty();
        // Until the seeker says otherwise: at the relay, if there is one.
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

    /// Find what there is to send that was written while nothing was
    /// keeping count.
    pub fn begin(&mut self, vault: &mut Vault) {
        if let Some(syncing) = &mut self.syncing {
            syncing.begin(vault);
        }
        self.tell(None);
    }

    /// Which seeker's findings are this one's to hear.
    pub fn seeker(&self) -> u64 {
        self.seeker.number()
    }

    /// The replicas of a version that are on other devices, each with what
    /// its device is called.
    pub fn devices_of(&self, version: &[u8]) -> Vec<(u64, String)> {
        match &self.syncing {
            Some(syncing) => syncing.devices_of(version),
            None => self.carried.devices_of(version),
        }
    }

    // ---- between the vault's other work ------------------------------------

    pub fn tick(&mut self, vault: &mut Vault, events: Option<&broadcast::Sender<Broadcast>>) {
        if let Some(syncing) = &mut self.syncing {
            syncing.tick(vault);
        }
        self.tell(events);
    }

    /// When this next has something to do by itself, if it has.
    pub fn due(&self) -> Option<Instant> {
        let save = self.syncing.as_ref().and_then(Syncing::due);
        let tell = (self.told.as_ref())
            .filter(|told| **told != told_as(&self.status()))
            .map(|_| self.told_at + TELL_EVERY);
        // When, having looked for long enough, it is said that nobody was
        // found.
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

    /// Save how far the vault has got at the place it is at. Only ever
    /// called when the vault has written everything it holds.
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

    /// News from a link: of the place the vault is at, or of one it has
    /// left, which is passed over.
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
        // What became of the link is what the seeker goes by.
        match (&inbound, &self.place) {
            (Inbound::Lost { conn, .. }, Some(Place::Relay)) => {
                self.lost_since.get_or_insert_with(Instant::now);
                // (One that was lost is tried again at once by its link:
                // only one that cannot be made is told of.)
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

    /// The seeker found where the vault is to be kept in step. If that is
    /// not where it is, it is moved there. `commands` is where a new
    /// link's news is to go.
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
        tracing::info!(?place, "keeping this vault in step somewhere else");
        self.place = place;
        self.lost_since = None;
        if let Some(place) = &self.place {
            let mut syncing = self.sync_at(place, commands, runtime);
            syncing.begin(vault);
            self.syncing = Some(syncing);
        }
    }

    /// Let go of what keeps the vault in step where it is, having saved
    /// how far it got: its link ends with it.
    fn let_go(&mut self, vault: &mut Vault) {
        let Some(mut old) = self.syncing.take() else {
            return;
        };
        // What it saves must not say more than the vault has written
        // down.
        let _ = vault.flush();
        if !vault.has_unflushed() {
            old.save();
        }
        self.carried = old.carried();
    }

    /// Stop keeping the vault in step: what was looking stops, and says
    /// so to the others.
    pub fn stop(mut self, vault: &mut Vault, runtime: &tokio::runtime::Handle) {
        self.let_go(vault);
        self.seeker.stop(runtime);
    }

    // ---- saying how things stand -------------------------------------------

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
            // Kept in step with devices here: how that goes is how the
            // vault stands.
            Some(_) if at_a_device && anyone => status.nearby = self.found.nearby.clone(),
            // Nobody to be in step with: looking still, or having looked.
            Some(since) if at_a_device || self.place.is_none() => {
                let looked = since.elapsed() >= self.patience;
                status.state = match looked {
                    true => SyncState::Unreached,
                    false => SyncState::Connecting,
                };
                status.trouble = looked.then(|| match self.found.heard {
                    0 => "none of this vault's other devices was found on this network".to_owned(),
                    _ => "this vault's devices on this network could not be reached".to_owned(),
                });
            }
            // A vault with no relay, whose devices are not looked for:
            // there is nowhere it could be kept in step.
            None if self.place.is_none() => {
                status.state = SyncState::Unreached;
                let off = "this vault has no relay, and its devices are not being looked for";
                status.trouble = Some(off.to_owned());
            }
            // At the relay, reached or not: its link says. But a relay
            // that is lost is not said to be until the vault's devices
            // have been looked for here.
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

    /// Tell clients how things stand, if that is not what they were last
    /// told: at once if the relay was lost or found, and otherwise not
    /// more often than they could make anything of.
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

/// Take away what a device kept to sync a vault by that outlived the
/// vault's settings: what it carried for the others may have been written
/// to once more after it was forgotten.
pub(crate) fn forget_if_stopped(root: &Path) {
    if !Config::file(root).is_file() {
        let _ = std::fs::remove_dir_all(seek::host_dir(root));
        let _ = std::fs::remove_dir(Config::state_dir(root));
    }
}
