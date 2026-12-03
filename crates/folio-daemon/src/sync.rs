//! Keeps a vault in sync with its relay. The relay link from
//! [`folio_sync::link`] runs as a separate task, and the vault thread never
//! waits for the network. Per note and for the manifest, it stores the version
//! that the relay holds and sends any newer data. A count that is behind
//! resends some data, and a double import has no effect.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use folio_core::{DocId, Hash, Taken, Vault, atomic_write, version};
use folio_ipc::{Event, SyncState, SyncStatus};
use folio_sync::{
    Config, Keys,
    files::{self, Seen},
    link::{self, Device, Inbound, LinkOptions, LogItem, Outbound, Trouble},
    proto::Body,
};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use tokio::sync::broadcast;

use crate::actor::{self, Broadcast, Command, Scope};

/// Maximum time that the sync state stays ahead of its saved copy. After a
/// kill, the daemon requests and sends that data again, without harm.
const SAVE_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    Relay,
    Device { id: u64, addr: SocketAddr },
}

#[derive(Clone, Default)]
pub(crate) struct Carried {
    devices: HashMap<u64, String>,
    mine: BTreeSet<u64>,
    seen: BTreeMap<String, Seen>,
    agreed: BTreeMap<String, Hash>,
}

impl Carried {
    pub fn devices_of(&self, version: &[u8]) -> Vec<(u64, String)> {
        let replicas = version::replicas(version).unwrap_or_default();
        let named = |replica: &u64| Some((*replica, self.devices.get(replica)?.clone()));
        replicas.iter().filter_map(named).collect()
    }
}

/// Sync state that a device keeps between runs, in `.folio/sync/state`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// The room of this state. A recreated room holds none of the data.
    epoch: Option<[u8; 16]>,
    /// The last relay log entry that the vault imported.
    cursor: u64,
    /// The manifest version that the relay is known to hold.
    manifest: ByteBuf,
    /// The version of each note that the relay is known to hold.
    notes: BTreeMap<DocId, ByteBuf>,
    /// The replicas on other devices, each with its device name.
    devices: HashMap<u64, String>,
    /// The replicas of this device. Their data stays attributed to this device,
    /// even if another device claims it.
    mine: BTreeSet<u64>,
    /// The room's statement about each linked file.
    files: BTreeMap<String, Said>,
    /// The state of each linked file at the last check on this device.
    seen: BTreeMap<String, Seen>,
    /// The hash of each linked file when this device and the room last agreed.
    /// It shows on which side a file changed.
    agreed: BTreeMap<String, Hash>,
    /// Count of unsent items, for a status request when no daemon is active.
    waiting: u32,
    in_step_at: Option<i64>,
}

/// The room's statement about a file.
#[derive(Clone, Serialize, Deserialize)]
struct Said {
    hash: Hash,
    size: u64,
    /// Number of changes that the room stated for the file. Of two statements,
    /// the higher count stands.
    clock: u64,
    /// The device that made the statement, which settles a tie between two
    /// statements.
    device: String,
    /// True if the relay is known to have this statement.
    sent: bool,
    /// The previous hash of the file on the device that made the statement.
    was: Option<Hash>,
}

/// Data sent to the relay that the relay did not yet confirm as stored.
enum Sent {
    Note { doc: DocId, version: Vec<u8> },
    Manifest { version: Vec<u8> },
    File { path: String, hash: Hash },
}

/// Counter for link numbers in this process, which identify the source link of
/// each message.
static LINKS: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Syncing {
    root: PathBuf,
    config: Config,
    file: PathBuf,
    at: String,
    /// The link that this state is for.
    link: u64,
    asks: tokio::sync::mpsc::UnboundedSender<Outbound>,
    state: State,
    /// Start of the period in which the saved copy is behind `state`, if it is
    /// behind.
    unsaved: Option<Instant>,

    /// The connection to the relay, while there is one.
    conn: Option<u64>,
    /// True if this connection received all that the relay had.
    caught_up: bool,
    /// True if a connection ended or failed to open.
    lost: bool,
    trouble: Option<String>,
    /// Number of the last entry in the relay's log, as the relay last reported.
    head: u64,
    max_frame: usize,
    /// True if the room is at its data limit. The daemon sends no more on this
    /// connection.
    full: bool,
    /// True if the vault imported data that depends on data that did not
    /// arrive.
    gaps: bool,
    /// True if the daemon already requested the whole log again once.
    replayed: bool,

    /// Notes that possibly have data that the relay does not have.
    pending: BTreeSet<DocId>,
    /// The notes in `pending` that the daemon cannot send as they are.
    stuck: HashSet<DocId>,
    sending: HashMap<u64, Sent>,
    notes_sending: HashSet<DocId>,
    manifest_sending: bool,
    manifest_behind: bool,
    /// True if the vault holds data that is not on disk yet. The note files and
    /// the link index are older than this data.
    unwritten: bool,
    next_tag: u64,

    /// The version of the link index at the last calculation of `wanted`.
    links_seen: Option<u64>,
    /// The files that notes link to.
    wanted: BTreeSet<String>,
    /// Files under examination now.
    looking: HashSet<String>,
    /// Files in transfer to or from the relay.
    moving: HashSet<String>,
    /// Files to examine again after the current action on them ends.
    again: HashSet<String>,
    /// Files that differ from the room's statement, or that the room does not
    /// know yet.
    unsettled: BTreeSet<String>,
    /// File statements not yet sent to the relay.
    unsaid: BTreeSet<String>,
    files_sending: HashSet<String>,
}

const NEAR_STATE: &str = "near-";

fn state_file(root: &Path, place: &Place) -> PathBuf {
    let name = match place {
        Place::Relay => "state".to_owned(),
        Place::Device { id, .. } => format!("{NEAR_STATE}{id:016x}"),
    };
    Config::state_dir(root).join(name)
}

fn state_files(root: &Path) -> Vec<PathBuf> {
    let Ok(kept) = std::fs::read_dir(Config::state_dir(root)) else {
        return Vec::new();
    };
    let is_state = |file: &PathBuf| {
        let name = file.file_name().map(|name| name.to_string_lossy());
        name.is_some_and(|name| name == "state" || name.starts_with(NEAR_STATE))
    };
    let written = |file: &PathBuf| {
        let meta = std::fs::metadata(file);
        meta.and_then(|meta| meta.modified()).ok()
    };
    let files = kept.flatten().map(|entry| entry.path());
    let mut files: Vec<PathBuf> = files
        .filter(|file| file.is_file() && is_state(file))
        .collect();
    files.sort_by_key(written);
    files
}

/// Returns the stored sync status of a vault, for a request while no daemon is
/// active. Returns `None` if the vault has no sync settings.
pub fn kept_status(root: &Path) -> Option<SyncStatus> {
    let config = Config::load(root).ok().flatten()?;
    let last = state_files(root).pop();
    let state = last.map_or_else(State::default, |file| load_state(&file));
    Some(SyncStatus {
        state: SyncState::Off,
        waiting: state.waiting,
        in_step_at: state.in_step_at,
        relay: config.relay,
        device: config.device,
        trouble: None,
        nearby: Vec::new(),
        looking: false,
    })
}

fn load_state(file: &Path) -> State {
    let saved = std::fs::read(file).ok();
    let read = saved.and_then(|bytes| rmp_serde::from_slice(&bytes).ok());
    // An absent or unreadable state file gives the default state, and the
    // daemon requests everything again.
    read.unwrap_or_default()
}

pub(crate) fn load_carried(root: &Path) -> Carried {
    let mut carried = Carried::default();
    for file in state_files(root) {
        let state = load_state(&file);
        carried.mine.extend(state.mine);
        for (replica, device) in state.devices {
            carried.devices.entry(replica).or_insert(device);
        }
        for (path, seen) in state.seen {
            carried.seen.entry(path).or_insert(seen);
        }
        carried.agreed = state.agreed;
    }
    let Carried { devices, mine, .. } = &mut carried;
    devices.retain(|replica, _| !mine.contains(replica));
    carried
}

impl Syncing {
    /// Starts the sync of a vault. The link sends its messages as commands to
    /// the vault thread.
    pub fn start(
        root: &Path,
        config: Config,
        place: &Place,
        carried: Option<Carried>,
        options: &LinkOptions,
        commands: mpsc::Sender<Command>,
        runtime: &tokio::runtime::Handle,
    ) -> Syncing {
        let at = match place {
            Place::Relay => config.relay.clone(),
            Place::Device { addr, .. } => addr.to_string(),
        };
        let device = Device {
            root: root.to_path_buf(),
            relay: at.clone(),
            keys: Keys::derive(&config.key),
            name: config.device.clone(),
        };
        let link = LINKS.fetch_add(1, Ordering::Relaxed);
        let _in_runtime = runtime.enter();
        let (asks, _task) = link::spawn(device, options.clone(), move |inbound| {
            let _ = commands.send(Command::Sync { link, inbound });
        });
        tracing::info!(%at, device = %config.device, "syncing");
        let file = state_file(root, place);
        let mut state = load_state(&file);
        let carried = carried.unwrap_or_else(|| load_carried(root));
        state.devices = carried.devices;
        state.mine = carried.mine;
        state.seen = carried.seen;
        if state.epoch.is_none() {
            state.agreed = carried.agreed;
        }
        Syncing {
            root: root.to_path_buf(),
            config,
            file,
            at,
            link,
            asks,
            state,
            unsaved: None,
            conn: None,
            caught_up: false,
            lost: false,
            trouble: None,
            head: 0,
            max_frame: folio_sync::proto::DEFAULT_MAX_FRAME,
            full: false,
            gaps: false,
            replayed: false,
            pending: BTreeSet::new(),
            stuck: HashSet::new(),
            sending: HashMap::new(),
            notes_sending: HashSet::new(),
            manifest_sending: false,
            manifest_behind: false,
            unwritten: false,
            next_tag: 1,
            links_seen: None,
            wanted: BTreeSet::new(),
            looking: HashSet::new(),
            moving: HashSet::new(),
            again: HashSet::new(),
            unsettled: BTreeSet::new(),
            unsaid: BTreeSet::new(),
            files_sending: HashSet::new(),
        }
    }

    pub fn carried(&self) -> Carried {
        Carried {
            devices: self.state.devices.clone(),
            mine: self.state.mine.clone(),
            seen: self.state.seen.clone(),
            agreed: self.state.agreed.clone(),
        }
    }

    /// Marks as pending the data written while no sync state was active.
    /// Sources are a daemon without sync, or one that stopped before a save.
    pub fn begin(&mut self, vault: &mut Vault) {
        for (id, kept) in vault.versions() {
            if !self.relay_has(id, &kept) {
                self.pending.insert(id);
            }
        }
        self.unsaid = (self.state.files.iter())
            .filter(|(_, said)| !said.sent)
            .map(|(path, _)| path.clone())
            .collect();
        self.tick(vault);
    }

    /// Returns the number of the link whose messages this state accepts.
    pub fn link(&self) -> u64 {
        self.link
    }

    fn relay_has(&self, id: DocId, version: &[u8]) -> bool {
        let known = self.state.notes.get(&id).map_or(&[][..], |known| known);
        version::covers(known, version).unwrap_or(false)
    }

    fn changed(&mut self) {
        self.unsaved.get_or_insert_with(Instant::now);
    }

    /// Returns the replicas in `replicas` that are on other devices, each with
    /// its device name.
    pub fn devices_in(&self, replicas: &[u64]) -> Vec<(u64, String)> {
        let named = |replica: &u64| Some((*replica, self.state.devices.get(replica)?.clone()));
        replicas.iter().filter_map(named).collect()
    }

    /// Returns the replicas of a note `version` that are on other devices, each
    /// with its device name.
    pub fn devices_of(&self, version: &[u8]) -> Vec<(u64, String)> {
        self.devices_in(&version::replicas(version).unwrap_or_default())
    }

    // ---- between the vault's other work ------------------------------------

    /// Collects the vault changes since the last call and requests the link to
    /// send what it can. The daemon calls it after each vault thread action.
    pub fn tick(&mut self, vault: &mut Vault) {
        // All touched notes changed on this device, because relay data is
        // counted at import.
        for id in vault.take_touched() {
            self.stuck.remove(&id);
            self.pending.insert(id);
            if let Ok(version) = vault.version(id) {
                self.these_are_mine(&version);
            }
        }
        let map = vault.manifest_version();
        self.manifest_behind = !version::covers(&self.state.manifest, &map).unwrap_or(false);
        self.unwritten = vault.has_unflushed();
        self.refresh_wanted(vault);
        self.send_what_can_go(vault);
    }

    /// Marks the replicas of `version` that are not on other devices as
    /// replicas of this device.
    fn these_are_mine(&mut self, version: &[u8]) {
        let replicas = version::replicas(version).unwrap_or_default();
        let before = self.state.mine.len();
        let devices = &self.state.devices;
        let mine = replicas.into_iter().filter(|r| !devices.contains_key(r));
        self.state.mine.extend(mine);
        if self.state.mine.len() != before {
            self.changed();
        }
    }

    fn tag(&mut self) -> u64 {
        self.next_tag += 1;
        self.next_tag
    }

    fn send_what_can_go(&mut self, vault: &mut Vault) {
        let Some(conn) = self.conn.filter(|_| self.caught_up && !self.full) else {
            return;
        };
        // Send notes before the manifest: the content of two notes at one path
        // decides if they are one note.
        let ready: Vec<DocId> = (self.pending.iter().copied())
            .filter(|id| !self.notes_sending.contains(id) && !self.stuck.contains(id))
            .collect();
        for id in ready {
            // A note absent from the vault, or fully held by the relay, has
            // nothing to send.
            let Ok(version) = vault.version(id) else {
                self.pending.remove(&id);
                continue;
            };
            if self.relay_has(id, &version) {
                self.pending.remove(&id);
                continue;
            }
            let known = self.state.notes.get(&id).map_or(&[][..], |known| known);
            let Ok(update) = vault.export_since(id, known) else {
                continue;
            };
            if update.len() + 4096 > self.max_frame {
                let path = vault.path_of(id).map(ToString::to_string);
                tracing::warn!(
                    ?path,
                    "a note's changes are more than the relay accepts at one time"
                );
                self.stuck.insert(id);
                continue;
            }
            // Replicas not known to belong to another device are from this
            // device.
            let carried = version::carried(&update).map_or_else(|_| Vec::new(), |c| c.replicas);
            let own: Vec<u64> = (carried.into_iter())
                .filter(|replica| !self.state.devices.contains_key(replica))
                .collect();
            let tag = self.tag();
            self.sending.insert(tag, Sent::Note { doc: id, version });
            self.notes_sending.insert(id);
            let body = Body::Note {
                doc: id,
                update: ByteBuf::from(update),
                own,
            };
            let _ = self.asks.send(Outbound::Append { conn, tag, body });
        }
        if self.manifest_behind && !self.manifest_sending {
            let version = vault.manifest_version();
            if let Ok(update) = vault.manifest_export_since(&self.state.manifest) {
                let tag = self.tag();
                self.sending.insert(tag, Sent::Manifest { version });
                self.manifest_sending = true;
                let body = Body::Manifest {
                    update: ByteBuf::from(update),
                };
                let _ = self.asks.send(Outbound::Append { conn, tag, body });
            }
        }
        let unsaid: Vec<String> = (self.unsaid.iter())
            .filter(|path| !self.files_sending.contains(*path))
            .cloned()
            .collect();
        for path in unsaid {
            let Some(said) = self.state.files.get(&path).cloned() else {
                self.unsaid.remove(&path);
                continue;
            };
            let tag = self.tag();
            self.files_sending.insert(path.clone());
            self.sending.insert(
                tag,
                Sent::File {
                    path: path.clone(),
                    hash: said.hash,
                },
            );
            let body = Body::File {
                path,
                hash: ByteBuf::from(said.hash.to_vec()),
                size: said.size,
                clock: said.clock,
                was: said.was.map(|was| ByteBuf::from(was.to_vec())),
            };
            let _ = self.asks.send(Outbound::Append { conn, tag, body });
        }
    }

    /// Returns the time of the next save, if the state is unsaved.
    pub fn due(&self) -> Option<Instant> {
        self.unsaved.map(|since| since + SAVE_EVERY)
    }

    /// Returns true if the state is unsaved for `SAVE_EVERY` or longer.
    pub fn save_is_due(&self, now: Instant) -> bool {
        self.unsaved.is_some_and(|since| since + SAVE_EVERY <= now)
    }

    /// Restarts the save delay, for a save that is not possible now.
    pub fn save_later(&mut self) {
        self.unsaved = Some(Instant::now());
    }

    /// Saves the sync state to disk. Requires a fully written vault: the saved
    /// relay log position must not exceed the data on disk.
    pub fn save(&mut self) {
        // A vault without sync settings keeps no state, and a removed state
        // stays removed.
        if !Config::file(&self.root).is_file() {
            self.unsaved = None;
            return;
        }
        self.state.waiting = self.status().waiting;
        let Ok(bytes) = rmp_serde::to_vec_named(&self.state) else {
            return;
        };
        let tmp = self.root.join(".folio/tmp");
        match atomic_write(&tmp, &self.file, &bytes) {
            Ok(()) => self.unsaved = None,
            Err(e) => {
                tracing::warn!(error = %e, "cannot save the progress of the sync");
                // Retry after the full delay, not immediately.
                self.unsaved = Some(Instant::now());
            }
        }
    }

    // ---- data from the link ------------------------------------------------

    pub fn handle(
        &mut self,
        inbound: Inbound,
        vault: &mut Vault,
        events: &broadcast::Sender<Broadcast>,
    ) {
        match inbound {
            Inbound::Connected {
                conn,
                epoch,
                head,
                max_frame,
            } => {
                // A vault that is first in its room wrote all its data on this
                // device.
                if self.state.epoch.is_none() && head == 0 {
                    for (_, version) in vault.versions() {
                        self.these_are_mine(&version);
                    }
                }
                self.forget_what_was_on_its_way();
                self.conn = Some(conn);
                self.caught_up = false;
                self.lost = false;
                self.trouble = None;
                self.full = false;
                self.gaps = false;
                self.head = head;
                self.max_frame = max_frame;
                // A recreated room, or a log shorter than the cursor, holds
                // none of the data that this device expects.
                if self.state.epoch != Some(epoch) || self.state.cursor > head {
                    if self.state.epoch.is_some() {
                        tracing::info!(
                            "the relay's room is new: folio sends everything to it again"
                        );
                        self.state.agreed.clear();
                    }
                    self.state.epoch = Some(epoch);
                    self.state.cursor = 0;
                    self.state.manifest = ByteBuf::new();
                    self.state.notes.clear();
                    self.state.files.clear();
                    self.unsaid.clear();
                    self.unsettled.clear();
                    self.pending = vault.list().into_iter().map(|note| note.id).collect();
                    self.changed();
                }
                let after = self.state.cursor;
                let _ = self.asks.send(Outbound::Since { conn, after });
            }
            Inbound::Lost { conn, why } => {
                if conn.is_none() || conn == self.conn {
                    self.forget_what_was_on_its_way();
                    self.conn = None;
                    self.caught_up = false;
                    self.lost = true;
                    self.trouble = Some(why);
                }
            }
            Inbound::Log { conn, items } if Some(conn) == self.conn => {
                self.take_log(conn, items, vault, events);
            }
            Inbound::Looked { path, seen } => {
                self.looking.remove(&path);
                let known = self.state.seen.get(&path);
                if known != seen.as_ref() {
                    match seen {
                        Some(seen) => self.state.seen.insert(path.clone(), seen),
                        None => self.state.seen.remove(&path),
                    };
                    self.changed();
                }
                match self.again.remove(&path) {
                    true => self.examine(path),
                    false => self.decide(&path),
                }
            }
            Inbound::Uploaded {
                conn,
                path,
                hash,
                outcome,
            } if Some(conn) == self.conn => self.uploaded(path, hash, outcome),
            Inbound::Fetched {
                conn,
                path,
                hash,
                outcome,
            } if Some(conn) == self.conn => self.fetched(path, hash, outcome),
            // Ignore messages from a closed connection.
            Inbound::Log { .. } | Inbound::Uploaded { .. } | Inbound::Fetched { .. } => {}
        }
    }

    /// Clears all unconfirmed sends, because the relay possibly did not store
    /// data from a closed connection. The next connection examines all again.
    fn forget_what_was_on_its_way(&mut self) {
        self.sending.clear();
        self.notes_sending.clear();
        self.manifest_sending = false;
        self.files_sending.clear();
        self.moving.clear();
    }

    fn take_log(
        &mut self,
        conn: u64,
        items: Vec<LogItem>,
        vault: &mut Vault,
        events: &broadcast::Sender<Broadcast>,
    ) {
        let began_at = self.state.cursor;
        let mut again = false;
        // Manifest updates, each with the device that sent it.
        let mut maps: Vec<(String, Vec<u8>)> = Vec::new();
        for item in items {
            match item {
                LogItem::Entry { seq, envelope } => {
                    let device = envelope.device;
                    match envelope.body {
                        Body::Note { doc, update, own } => {
                            if !self.take_note(doc, &update, &own, &device, vault, events) {
                                again = true;
                                break;
                            }
                        }
                        Body::Manifest { update } => maps.push((device, update.into_vec())),
                        Body::File {
                            path,
                            hash,
                            size,
                            clock,
                            was,
                        } => {
                            let was = was.and_then(|was| Hash::try_from(was.as_ref()).ok());
                            self.file_said(path, &hash, (size, clock, was), device);
                        }
                    }
                    self.state.cursor = seq;
                }
                LogItem::Unreadable { seq } => {
                    tracing::warn!(seq, "this vault did not seal an entry of the relay's log");
                    self.state.cursor = seq;
                }
                LogItem::Stored { seq, tag } => {
                    self.stored(tag);
                    self.state.cursor = seq;
                }
                LogItem::Dropped { tag, why } => self.dropped(tag, why),
                LogItem::CaughtUp { head } => {
                    self.caught_up = true;
                    self.head = head;
                    // Retry file actions that failed while the relay was
                    // unreachable.
                    for path in self.wanted.clone() {
                        self.examine(path);
                    }
                }
            }
            self.head = self.head.max(self.state.cursor);
        }
        // Import the manifest after its notes, one batch per device: a note
        // that loses its path gets its source device name.
        let mut at = 0;
        while at < maps.len() && !again {
            let device = maps[at].0.clone();
            let run = maps[at..].iter().take_while(|(from, _)| *from == device);
            let updates: Vec<Vec<u8>> = run.map(|(_, update)| update.clone()).collect();
            at += updates.len();
            match vault.import_manifest(&updates, &device, &self.config.device) {
                Ok(outcome) => self.gaps |= outcome.pending,
                Err(e @ folio_core::Error::Io { .. }) => {
                    tracing::warn!(error = %e, "cannot apply the paths of the notes and asks for them again");
                    again = true;
                    break;
                }
                Err(e) => {
                    tracing::warn!(%device, error = %e, "cannot read the note paths that a device sent");
                    continue;
                }
            }
            // The relay sent these updates, so it holds them.
            for update in &updates {
                if let Ok(carried) = version::carried(update)
                    && let Ok(merged) = version::merged(&self.state.manifest, &carried.version)
                {
                    self.state.manifest = ByteBuf::from(merged);
                }
            }
        }
        // The touched notes hold no local data, but a note restored from the
        // trash possibly has more to send.
        for id in vault.take_touched() {
            self.pending.insert(id);
        }
        self.changed();
        if again {
            // The vault failed to write an entry, so request the log again from
            // before it on a new connection.
            self.state.cursor = began_at;
            self.ask_again(conn);
            return;
        }
        if self.caught_up && self.gaps && !self.replayed {
            // Data arrived that depends on absent data, and one full replay of
            // the log is the only remedy.
            tracing::warn!("some data from the relay was missing: folio asks for all of it again");
            self.replayed = true;
            self.state.cursor = 0;
            self.ask_again(conn);
            return;
        }
        let _ = self.asks.send(Outbound::Next { conn });
    }

    fn ask_again(&mut self, conn: u64) {
        self.forget_what_was_on_its_way();
        self.conn = None;
        self.caught_up = false;
        let _ = self.asks.send(Outbound::Again { conn });
    }

    /// Imports changes to a note from another device. Returns false if the
    /// vault cannot write them now.
    fn take_note(
        &mut self,
        doc: DocId,
        update: &[u8],
        own: &[u64],
        device: &str,
        vault: &mut Vault,
        events: &broadcast::Sender<Broadcast>,
    ) -> bool {
        let Ok(carried) = version::carried(update) else {
            tracing::warn!(device, "cannot read the data that a device sent for a note");
            return true;
        };
        // Replicas that the sender claims become that device's, unless already
        // attributed to another device or to this one.
        for replica in own.iter().filter(|own| carried.replicas.contains(own)) {
            if !self.state.mine.contains(replica) {
                let devices = &mut self.state.devices;
                devices.entry(*replica).or_insert_with(|| device.to_owned());
            }
        }
        match vault.import_remote(doc, update) {
            Ok(Taken::Applied(outcome)) => {
                self.gaps |= outcome.pending;
                // Subscribers receive the update as a writer's change, with its
                // device names.
                let event = Event::Update {
                    doc,
                    update: ByteBuf::from(update.to_vec()),
                    devices: self.devices_in(&carried.replicas),
                };
                actor::send(events, None, Scope::Subscribers(doc), event);
            }
            Ok(Taken::Kept) => {}
            Err(e @ folio_core::Error::Io { .. }) => {
                tracing::warn!(error = %e, "cannot apply a note's changes and asks for them again");
                return false;
            }
            Err(e) => {
                tracing::warn!(device, error = %e, "cannot apply the data that a device sent for a note");
                return true;
            }
        }
        // The relay sent this update, so it holds it.
        let known = self.state.notes.entry(doc).or_default();
        if let Ok(merged) = version::merged(known, &carried.version) {
            *known = ByteBuf::from(merged);
        }
        true
    }

    /// Records that the relay stored data that this device sent.
    fn stored(&mut self, tag: u64) {
        match self.sending.remove(&tag) {
            Some(Sent::Note { doc, version }) => {
                self.notes_sending.remove(&doc);
                let known = self.state.notes.entry(doc).or_default();
                if let Ok(merged) = version::merged(known, &version) {
                    *known = ByteBuf::from(merged);
                }
            }
            Some(Sent::Manifest { version }) => {
                self.manifest_sending = false;
                if let Ok(merged) = version::merged(&self.state.manifest, &version) {
                    self.state.manifest = ByteBuf::from(merged);
                }
            }
            Some(Sent::File { path, hash }) => {
                self.files_sending.remove(&path);
                // Mark the file sent only if no newer statement replaced it.
                if let Some(said) = self.state.files.get_mut(&path)
                    && said.hash == hash
                {
                    said.sent = true;
                    self.unsaid.remove(&path);
                }
            }
            None => {}
        }
    }

    /// Records that the relay did not store data that this device sent.
    fn dropped(&mut self, tag: u64, why: Trouble) {
        let sent = self.sending.remove(&tag);
        match &sent {
            Some(Sent::Note { doc, .. }) => {
                self.notes_sending.remove(doc);
                if why == Trouble::TooLarge {
                    tracing::warn!(%doc, "a note's changes are more than the relay accepts at one time");
                    self.stuck.insert(*doc);
                }
            }
            Some(Sent::Manifest { .. }) => self.manifest_sending = false,
            Some(Sent::File { path, .. }) => {
                self.files_sending.remove(path);
            }
            None => {}
        }
        if why == Trouble::Full {
            self.room_is_full();
        }
    }

    fn room_is_full(&mut self) {
        if !self.full {
            tracing::warn!(at = %self.at, "the relay's room for this vault is full");
        }
        self.full = true;
        self.trouble = Some("the relay's room for this vault is full".to_owned());
    }

    // ---- the files that notes link to --------------------------------------

    /// Recalculates the linked files if the note links changed, and examines
    /// newly linked files.
    fn refresh_wanted(&mut self, vault: &Vault) {
        let links = vault.links_changed();
        if self.links_seen == Some(links) {
            return;
        }
        self.links_seen = Some(links);
        let linked = vault.linked_files().into_iter();
        let wanted: BTreeSet<String> = linked.filter(|path| files::is_carried(path)).collect();
        let new: Vec<String> = wanted.difference(&self.wanted).cloned().collect();
        self.unsettled.retain(|path| wanted.contains(path));
        self.wanted = wanted;
        for path in new {
            self.examine(path);
        }
    }

    /// Examines a changed path again if it is a linked file or a folder that
    /// holds one.
    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        for changed in paths {
            let Ok(inside) = changed.strip_prefix(&self.root) else {
                continue;
            };
            let parts: Vec<_> = inside.iter().map(|part| part.to_string_lossy()).collect();
            let path = parts.join("/");
            let within = format!("{path}/");
            let touched: Vec<String> = (self.wanted.iter())
                .filter(|wanted| path.is_empty() || **wanted == path || wanted.starts_with(&within))
                .cloned()
                .collect();
            for path in touched {
                self.examine(path);
            }
        }
    }

    /// Requests a look at a file to decide its next action.
    fn examine(&mut self, path: String) {
        if self.looking.contains(&path) || self.moving.contains(&path) {
            self.again.insert(path);
            return;
        }
        let known = self.state.seen.get(&path).cloned();
        self.looking.insert(path.clone());
        let _ = self.asks.send(Outbound::Look { path, known });
    }

    /// Decides the action for a linked file after its local state is known.
    fn decide(&mut self, path: &str) {
        if !self.wanted.contains(path) {
            self.unsettled.remove(path);
            return;
        }
        let here = self.state.seen.get(path).map(|seen| seen.hash);
        let said = self.state.files.get(path);
        let there = said.map(|said| said.hash);
        // `was` is the file hash before the statement, on the device that made
        // it.
        let was = said.and_then(|said| said.was);
        let agreed = self.state.agreed.get(path).copied();
        enum Do {
            Nothing,
            Upload(Hash),
            Fetch(Hash, bool),
        }
        let todo = match (here, there) {
            // No device has the linked file.
            (None, None) => Do::Nothing,
            (Some(here), Some(there)) if here == there => {
                if agreed != Some(here) {
                    self.state.agreed.insert(path.to_owned(), here);
                    self.changed();
                }
                Do::Nothing
            }
            (Some(here), None) => Do::Upload(here),
            (None, Some(there)) => Do::Fetch(there, false),
            // If the room states the hash that this device last agreed on, the
            // local file changed since.
            (Some(here), Some(there)) if agreed == Some(there) => Do::Upload(here),
            // Otherwise fetch the room's file, and keep the local file beside
            // it if it differs from `was`.
            (Some(here), Some(there)) => Do::Fetch(there, was != Some(here)),
        };
        let conn = self.conn.filter(|_| self.caught_up && !self.full);
        match (todo, conn) {
            (Do::Nothing, _) => {
                self.unsettled.remove(path);
            }
            // Without the relay, wait: files are examined again after each
            // catch-up with the relay.
            (_, None) => {
                self.unsettled.insert(path.to_owned());
            }
            (Do::Upload(hash), Some(conn)) => {
                self.unsettled.insert(path.to_owned());
                self.moving.insert(path.to_owned());
                let path = path.to_owned();
                let _ = self.asks.send(Outbound::Upload { conn, path, hash });
            }
            (Do::Fetch(hash, keep), Some(conn)) => {
                self.unsettled.insert(path.to_owned());
                self.moving.insert(path.to_owned());
                let fetch = Outbound::Fetch {
                    conn,
                    path: path.to_owned(),
                    hash,
                    keep_as: keep.then(|| self.config.device.clone()),
                };
                let _ = self.asks.send(fetch);
            }
        }
    }

    fn uploaded(&mut self, path: String, hash: Hash, outcome: Result<(), Trouble>) {
        self.moving.remove(&path);
        match outcome {
            // The relay holds the file, so state its new hash to the room
            // unless the room states it already.
            Ok(()) => {
                let said = self.state.files.get(&path);
                if said.map(|said| said.hash) != Some(hash) {
                    let was = self.state.agreed.get(&path).copied();
                    let changed = was.is_some_and(|was| was != hash);
                    let said = Said {
                        hash,
                        size: self.state.seen.get(&path).map_or(0, |seen| seen.len),
                        clock: said.map_or(u64::from(changed), |said| said.clock) + 1,
                        device: self.config.device.clone(),
                        sent: false,
                        was: was.filter(|was| *was != hash),
                    };
                    self.state.files.insert(path.clone(), said);
                    self.unsaid.insert(path.clone());
                }
                self.state.agreed.insert(path.clone(), hash);
                self.unsettled.remove(&path);
                self.changed();
            }
            // The file changed during the upload, so examine it again.
            Err(Trouble::Changed) => self.again.extend([path.clone()]),
            Err(Trouble::Full) => self.room_is_full(),
            Err(why) => {
                tracing::warn!(path, ?why, "does not sync a file that notes have links to");
                self.unsettled.remove(&path);
            }
        }
        if self.again.remove(&path) {
            self.examine(path);
        }
    }

    fn fetched(&mut self, path: String, hash: Hash, outcome: Result<Seen, Trouble>) {
        self.moving.remove(&path);
        match outcome {
            Ok(seen) => {
                self.state.seen.insert(path.clone(), seen);
                self.state.agreed.insert(path.clone(), hash);
                self.unsettled.remove(&path);
                self.changed();
            }
            // The room states the file, but the relay does not hold it yet:
            // request it again after the next catch-up.
            Err(why) => {
                tracing::warn!(path, ?why, "cannot fetch a file that notes have links to")
            }
        }
        if self.again.remove(&path) {
            self.examine(path);
        }
    }

    /// Records a device statement about the file at `path`: hash, size, clock
    /// and previous hash.
    fn file_said(
        &mut self,
        path: String,
        hash: &[u8],
        (size, clock, was): (u64, u64, Option<Hash>),
        device: String,
    ) {
        let Ok(hash) = Hash::try_from(hash) else {
            return;
        };
        if !files::is_carried(&path) {
            tracing::warn!(
                path,
                device,
                "a device sent a file path that folio does not sync"
            );
            return;
        }
        // Of two statements the later stands, and a tie resolves the same way
        // on every device.
        let stands = match self.state.files.get(&path) {
            Some(said) => (clock, &device, &hash) > (said.clock, &said.device, &said.hash),
            None => true,
        };
        if !stands {
            return;
        }
        let said = Said {
            hash,
            size,
            clock,
            device,
            sent: true,
            was,
        };
        self.state.files.insert(path.clone(), said);
        self.unsaid.remove(&path);
        if self.wanted.contains(&path) {
            self.examine(path);
        }
    }

    // ---- the status report -------------------------------------------------

    pub fn status(&self) -> SyncStatus {
        let state = match (self.conn, self.caught_up, self.lost) {
            (Some(_), true, _) => SyncState::Connected,
            (Some(_), false, _) | (None, _, false) => SyncState::Connecting,
            (None, _, true) => SyncState::Unreached,
        };
        let behind = match self.conn {
            Some(_) => self.head.saturating_sub(self.state.cursor) as usize,
            None => 0,
        };
        // Examined files and unwritten vault data count as pending, because
        // both can still produce data to send.
        let looking = (self.looking.iter())
            .filter(|path| !self.unsettled.contains(*path))
            .count();
        let waiting = self.pending.len()
            + usize::from(self.manifest_behind)
            + usize::from(self.unwritten)
            + self.unsettled.len()
            + looking
            + self.unsaid.len()
            + behind;
        SyncStatus {
            state,
            waiting: u32::try_from(waiting).unwrap_or(u32::MAX),
            in_step_at: self.state.in_step_at,
            relay: self.config.relay.clone(),
            device: self.config.device.clone(),
            trouble: self.trouble.clone(),
            nearby: Vec::new(),
            looking: false,
        }
    }

    pub fn in_step_at(&mut self, at: i64) {
        if self.state.in_step_at != Some(at) {
            self.state.in_step_at = Some(at);
            self.changed();
        }
    }
}

pub(crate) fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}
