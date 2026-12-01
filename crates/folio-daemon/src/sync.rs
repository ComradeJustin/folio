//! Keeping a vault in step with its relay.
//!
//! A vault that has settings to sync by (`.folio/sync.json`) has a link to
//! its relay ([`folio_sync::link`]), which is a task of its own: the vault's
//! thread never waits for the network. What is here runs on the vault's
//! thread, between its other work, and decides what the link is asked to
//! do and what becomes of what the link brings.
//!
//! The relay is the one the vault's settings name, or one that a device of
//! the vault on the same network runs for the others ([`Place`]): which of
//! them, and when, is decided elsewhere ([`crate::synced`]). What is here
//! keeps a vault in step with one of them, and keeps count for each apart,
//! since each has a log of its own.
//!
//! It keeps count, for each note and for the map of notes, of the version
//! the relay is known to have: what the relay said it kept of what was sent
//! from here, and what it sent here. Whatever a note has beyond that is
//! what there is to send, however it came to be there: typed in a window,
//! written by another program, appended from the command line while the
//! relay was away. Nothing has to remember each change as it happens, and
//! nothing is lost by forgetting: a count that is behind sends a little
//! again, and taking in twice changes nothing.
//!
//! What arrives is taken into the vault as any other writer's updates are,
//! and whoever has the note open is sent it the same way, with the name of
//! the device it came from.
//!
//! The files that notes link to are carried whole: each is looked at (off
//! this thread), given to the relay under a name made from its hash, and
//! said to the room; and a file the room says there is, that a note here
//! links to, is fetched.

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

/// How long what is kept count of may be ahead of what is saved of it. A
/// daemon that is killed asks again for what it heard since, and sends
/// again what it sent since: neither does any harm.
const SAVE_EVERY: Duration = Duration::from_secs(2);

/// Where a vault's devices meet: what a device's link is to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// The relay the vault's settings name.
    Relay,
    /// One of the vault's devices on this network, which carries the vault
    /// for the others there: this one, perhaps.
    Device { id: u64, addr: SocketAddr },
}

/// What a device knows of the vault whichever place it is kept in step at:
/// whose each replica is, and what the linked files were when last looked
/// at. It goes with the device from one place to the next.
#[derive(Clone, Default)]
pub(crate) struct Carried {
    devices: HashMap<u64, String>,
    mine: BTreeSet<u64>,
    seen: BTreeMap<String, Seen>,
    /// The hash each linked file had when this device and the place it
    /// was last at had the same one. At a place it has never been, that
    /// is what tells a file it has changed since from one it has not.
    agreed: BTreeMap<String, Hash>,
}

impl Carried {
    /// The replicas of a version that are on other devices, each with what
    /// its device is called.
    pub fn devices_of(&self, version: &[u8]) -> Vec<(u64, String)> {
        let replicas = version::replicas(version).unwrap_or_default();
        let named = |replica: &u64| Some((*replica, self.devices.get(replica)?.clone()));
        replicas.iter().filter_map(named).collect()
    }
}

/// What a device keeps count of between runs: `.folio/sync/state`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// The room this count is of: a relay whose room has been made anew
    /// has none of it.
    epoch: Option<[u8; 16]>,
    /// The last entry of the relay's log that has been taken in.
    cursor: u64,
    /// The version of the map of notes that the relay is known to have.
    manifest: ByteBuf,
    /// The version of each note that the relay is known to have.
    notes: BTreeMap<DocId, ByteBuf>,
    /// The replicas that are on other devices, each with what its device
    /// is called.
    devices: HashMap<u64, String>,
    /// The replicas known to be this device's own: what was written here
    /// stays written here, whoever else sends it on and calls it theirs.
    mine: BTreeSet<u64>,
    /// What the room says each linked file is.
    files: BTreeMap<String, Said>,
    /// What each linked file was here when it was last looked at.
    seen: BTreeMap<String, Seen>,
    /// The hash each linked file had when this device and the room last
    /// had the same one: what tells a file changed here from one changed
    /// elsewhere.
    agreed: BTreeMap<String, Hash>,
    /// For whoever asks while no daemon is running.
    waiting: u32,
    in_step_at: Option<i64>,
}

/// What the room says a file is.
#[derive(Clone, Serialize, Deserialize)]
struct Said {
    hash: Hash,
    size: u64,
    /// Counts the times the file has been said to be something else: of
    /// two sayings, the later stands.
    clock: u64,
    /// The device that said it, which settles two sayings at once.
    device: String,
    /// Whether the relay is known to have this saying.
    sent: bool,
    /// What the file was, on the device that said it, before it was this.
    was: Option<Hash>,
}

/// Something sent to the relay that it has not yet said it kept.
enum Sent {
    Note { doc: DocId, version: Vec<u8> },
    Manifest { version: Vec<u8> },
    File { path: String, hash: Hash },
}

/// Numbers the links this process has started, so that each one's news can
/// be told from another's.
static LINKS: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Syncing {
    root: PathBuf,
    config: Config,
    /// Where what is kept count of is saved: a file to a place.
    file: PathBuf,
    /// Where the place is, as it is said.
    at: String,
    /// Which link this is keeping count for.
    link: u64,
    asks: tokio::sync::mpsc::UnboundedSender<Outbound>,
    state: State,
    /// Whether what is saved is behind `state`, and since when.
    unsaved: Option<Instant>,

    /// The connection to the relay, while there is one.
    conn: Option<u64>,
    /// Whether everything the relay had has been heard on this connection.
    caught_up: bool,
    /// Whether a connection has been lost, or could not be made.
    lost: bool,
    trouble: Option<String>,
    /// The number of the last entry in the relay's log, as last heard.
    head: u64,
    max_frame: usize,
    /// The room holds as much as it may: nothing more is sent on this
    /// connection.
    full: bool,
    /// Something was taken in that builds on what has not arrived.
    gaps: bool,
    /// The whole log has been asked for again once already.
    replayed: bool,

    /// Notes that may have something the relay has not.
    pending: BTreeSet<DocId>,
    /// Those of them that cannot be sent as they are.
    stuck: HashSet<DocId>,
    sending: HashMap<u64, Sent>,
    notes_sending: HashSet<DocId>,
    manifest_sending: bool,
    manifest_behind: bool,
    /// Whether the vault holds something it has not written down yet: the
    /// notes' files, and what is known of their links, are behind it.
    unwritten: bool,
    next_tag: u64,

    /// The index of links as it was when `wanted` was worked out.
    links_seen: Option<u64>,
    /// The files that notes link to.
    wanted: BTreeSet<String>,
    /// Files being looked at.
    looking: HashSet<String>,
    /// Files on their way to or from the relay.
    moving: HashSet<String>,
    /// Files to look at again once what is being done with them is done.
    again: HashSet<String>,
    /// Files that are not yet what the room says, or that the room has not
    /// been told of.
    unsettled: BTreeSet<String>,
    /// Sayings of files that the relay has yet to be sent.
    unsaid: BTreeSet<String>,
    files_sending: HashSet<String>,
}

/// What begins the name of the file a device keeps count in for a device
/// that carries the vault. For the relay, the file is `state`.
const NEAR_STATE: &str = "near-";

fn state_file(root: &Path, place: &Place) -> PathBuf {
    let name = match place {
        Place::Relay => "state".to_owned(),
        Place::Device { id, .. } => format!("{NEAR_STATE}{id:016x}"),
    };
    Config::state_dir(root).join(name)
}

/// Every file a device keeps count in: one for each place it has kept the
/// vault in step at, the last written of them last.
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

/// What a device kept count of, for whoever asks while no daemon is
/// running: how much was waiting, and when it was last in step. Of the
/// places it has kept the vault in step at, the one it was last at.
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
    // (Nothing kept, or nothing readable: everything is asked for again.)
    read.unwrap_or_default()
}

/// What a device knows of the vault whichever place it is at, as it was
/// last saved: put together from what was kept for every place.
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
        // (Of the place it was last at.)
        carried.agreed = state.agreed;
    }
    // What was written here stays written here, whoever else calls it
    // theirs.
    let Carried { devices, mine, .. } = &mut carried;
    devices.retain(|replica, _| !mine.contains(replica));
    carried
}

impl Syncing {
    /// Start keeping a vault in step at a place. The link's news comes
    /// back as commands for the vault's thread. `carried` is what the
    /// device knew at the place it was at before: without it, that is read
    /// from what was saved.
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
        // A place the device has never been knows nothing of its files:
        // what it last agreed on anywhere says which it has changed since.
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

    /// What the device knows of the vault whichever place it is at, to go
    /// with it to the next.
    pub fn carried(&self) -> Carried {
        Carried {
            devices: self.state.devices.clone(),
            mine: self.state.mine.clone(),
            seen: self.state.seen.clone(),
            agreed: self.state.agreed.clone(),
        }
    }

    /// Find what there is to send that was written while nothing was
    /// keeping count: by a daemon that was not syncing yet, or one that
    /// was stopped before it had said so.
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

    /// Which link's news is this one's to hear.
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

    /// The replicas among those of a version that are on other devices,
    /// each with what its device is called.
    pub fn devices_in(&self, replicas: &[u64]) -> Vec<(u64, String)> {
        let named = |replica: &u64| Some((*replica, self.state.devices.get(replica)?.clone()));
        replicas.iter().filter_map(named).collect()
    }

    /// The same, for a note as the vault has it.
    pub fn devices_of(&self, version: &[u8]) -> Vec<(u64, String)> {
        self.devices_in(&version::replicas(version).unwrap_or_default())
    }

    // ---- between the vault's other work ------------------------------------

    /// Look at what has changed in the vault since the last look, and ask
    /// the link to send what can be sent. Called after everything the
    /// vault's thread does.
    pub fn tick(&mut self, vault: &mut Vault) {
        // What was touched since the last look was touched from here: by a
        // window, a command, another program writing the file. (What the
        // relay sent is taken count of as it is taken in.)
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

    /// Whatever replicas of a version are not known to be another
    /// device's are this device's own, from here on.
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
        // Notes before the map, so that what a note says is there before
        // the news of where the note is: two notes at one path can then be
        // told apart, or found to be one, by what they say.
        let ready: Vec<DocId> = (self.pending.iter().copied())
            .filter(|id| !self.notes_sending.contains(id) && !self.stuck.contains(id))
            .collect();
        for id in ready {
            // A note that is not in the vault any more has nothing to
            // send until it is in it again; and one the relay has all of
            // has nothing to send.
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
                    "a note's changes are more than the relay takes at once"
                );
                self.stuck.insert(id);
                continue;
            }
            // Whatever in it is not known to be another device's was
            // written on this one.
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

    /// When this next has something to do by itself, if it has.
    pub fn due(&self) -> Option<Instant> {
        self.unsaved.map(|since| since + SAVE_EVERY)
    }

    /// Whether what is kept count of has been unsaved for long enough.
    pub fn save_is_due(&self, now: Instant) -> bool {
        self.unsaved.is_some_and(|since| since + SAVE_EVERY <= now)
    }

    /// It cannot be saved just now: try again after the usual wait.
    pub fn save_later(&mut self) {
        self.unsaved = Some(Instant::now());
    }

    /// Save what is kept count of. Only ever called when the vault has
    /// written everything it holds: what is saved here says how much of
    /// the relay's log has been taken in, and must not say more than the
    /// vault would still have after being killed.
    pub fn save(&mut self) {
        // (A vault whose settings for syncing have been taken away keeps
        // count of nothing: what is forgotten stays forgotten.)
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
                tracing::warn!(error = %e, "could not save how far syncing has got");
                // (Not at once again.)
                self.unsaved = Some(Instant::now());
            }
        }
    }

    // ---- what the link brings ----------------------------------------------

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
                // A vault that is the first into its room wrote everything
                // it has itself.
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
                // A room that was made anew (the relay lost what it kept,
                // or is another relay), or a log shorter than what was
                // taken in of it, has nothing this device thought it had.
                if self.state.epoch != Some(epoch) || self.state.cursor > head {
                    if self.state.epoch.is_some() {
                        tracing::info!("the relay's room is new: sending it everything again");
                        // (What was agreed with the room that is no more.
                        // A device that was never in any room here keeps
                        // what it agreed where it last was.)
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
            // News of a connection that has gone.
            Inbound::Log { .. } | Inbound::Uploaded { .. } | Inbound::Fetched { .. } => {}
        }
    }

    /// What was sent on a connection that has gone may or may not have
    /// been kept: none of it is counted, and all of it is looked at
    /// again on the next.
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
        // Changes to the map of notes, each with the device that sent it.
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
                    tracing::warn!(
                        seq,
                        "an entry of the relay's log was not sealed by this vault"
                    );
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
                    // Whatever could not be done with a file while the
                    // relay was away can be tried now.
                    for path in self.wanted.clone() {
                        self.examine(path);
                    }
                }
            }
            self.head = self.head.max(self.state.cursor);
        }
        // The map after the notes it is of: a batch at a time for each
        // device, so that a note that lost its path to another is named
        // for the device it came from.
        let mut at = 0;
        while at < maps.len() && !again {
            let device = maps[at].0.clone();
            let run = maps[at..].iter().take_while(|(from, _)| *from == device);
            let updates: Vec<Vec<u8>> = run.map(|(_, update)| update.clone()).collect();
            at += updates.len();
            match vault.import_manifest(&updates, &device, &self.config.device) {
                Ok(outcome) => self.gaps |= outcome.pending,
                Err(e @ folio_core::Error::Io { .. }) => {
                    tracing::warn!(error = %e, "could not take in where notes are; asking again");
                    again = true;
                    break;
                }
                Err(e) => {
                    tracing::warn!(%device, error = %e, "what a device said of where notes are is unreadable");
                    continue;
                }
            }
            // The relay has them, having sent them.
            for update in &updates {
                if let Ok(carried) = version::carried(update)
                    && let Ok(merged) = version::merged(&self.state.manifest, &carried.version)
                {
                    self.state.manifest = ByteBuf::from(merged);
                }
            }
        }
        // What that touched has nothing in it from here: it is looked at
        // for what there is to send (a note that came back from the trash
        // may have more than the others have), and no more.
        for id in vault.take_touched() {
            self.pending.insert(id);
        }
        self.changed();
        if again {
            // Something the log said could not be written down. It is
            // asked for again, from before it, on another connection.
            self.state.cursor = began_at;
            self.ask_again(conn);
            return;
        }
        if self.caught_up && self.gaps && !self.replayed {
            // Something arrived that builds on what never did. Hearing
            // the whole log again puts that right, if anything can.
            tracing::warn!("part of what the relay sent was missing; asking for all of it again");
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

    /// Take in changes to a note from another device. Says whether it is
    /// done with: not, if it could not be written down for now.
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
            tracing::warn!(device, "what a device sent of a note is unreadable");
            return true;
        };
        // The replicas the sender says are its own are that device's from
        // now on, unless they were already someone's: another device's, or
        // this one's (a vault copied to another machine with its history
        // has this machine's writing in it, which that machine then sends
        // as what it has).
        for replica in own.iter().filter(|own| carried.replicas.contains(own)) {
            if !self.state.mine.contains(replica) {
                let devices = &mut self.state.devices;
                devices.entry(*replica).or_insert_with(|| device.to_owned());
            }
        }
        match vault.import_remote(doc, update) {
            Ok(Taken::Applied(outcome)) => {
                self.gaps |= outcome.pending;
                // Whoever has the note open is sent it as any other
                // writer's change is, with whose it is.
                let event = Event::Update {
                    doc,
                    update: ByteBuf::from(update.to_vec()),
                    devices: self.devices_in(&carried.replicas),
                };
                actor::send(events, None, Scope::Subscribers(doc), event);
            }
            Ok(Taken::Kept) => {}
            Err(e @ folio_core::Error::Io { .. }) => {
                tracing::warn!(error = %e, "could not take in a note's changes; asking again");
                return false;
            }
            Err(e) => {
                tracing::warn!(device, error = %e, "what a device sent of a note cannot be taken in");
                return true;
            }
        }
        // The relay has it, having sent it.
        let known = self.state.notes.entry(doc).or_default();
        if let Ok(merged) = version::merged(known, &carried.version) {
            *known = ByteBuf::from(merged);
        }
        true
    }

    /// The relay kept something this device sent.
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
                // (Unless something else has been said of it meanwhile.)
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

    /// The relay did not keep something this device sent.
    fn dropped(&mut self, tag: u64, why: Trouble) {
        let sent = self.sending.remove(&tag);
        match &sent {
            Some(Sent::Note { doc, .. }) => {
                self.notes_sending.remove(doc);
                if why == Trouble::TooLarge {
                    tracing::warn!(%doc, "a note's changes are more than the relay takes at once");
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

    // ---- the files notes link to -------------------------------------------

    /// Work out again which files notes link to, if the notes' links have
    /// changed; and look at those that are newly linked to.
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

    /// Something changed on disk: if it is, or holds, a file that notes
    /// link to, look at the file again.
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

    /// Have a file looked at, to see what is to be done with it.
    fn examine(&mut self, path: String) {
        if self.looking.contains(&path) || self.moving.contains(&path) {
            self.again.insert(path);
            return;
        }
        let known = self.state.seen.get(&path).cloned();
        self.looking.insert(path.clone());
        let _ = self.asks.send(Outbound::Look { path, known });
    }

    /// What is to be done with a file that notes link to, now that it is
    /// known what it is here.
    fn decide(&mut self, path: &str) {
        if !self.wanted.contains(path) {
            self.unsettled.remove(path);
            return;
        }
        let here = self.state.seen.get(path).map(|seen| seen.hash);
        let said = self.state.files.get(path);
        let there = said.map(|said| said.hash);
        // What the file was, where the room's saying of it was made.
        let was = said.and_then(|said| said.was);
        let agreed = self.state.agreed.get(path).copied();
        enum Do {
            Nothing,
            Upload(Hash),
            Fetch(Hash, bool),
        }
        let todo = match (here, there) {
            // A link to a file that nobody has.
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
            // They differ. If the room says what this device had, it is
            // this device's file that has changed since.
            (Some(here), Some(there)) if agreed == Some(there) => Do::Upload(here),
            // Otherwise the room's is taken. Whoever said what the room
            // says made it from a file that was something before: if that
            // is what is here, nothing is lost by taking theirs. If it is
            // not (both changed it while apart, or this folder had a file
            // of that name before it joined), this device's is kept
            // beside the one that arrives.
            (Some(here), Some(there)) => Do::Fetch(there, was != Some(here)),
        };
        let conn = self.conn.filter(|_| self.caught_up && !self.full);
        match (todo, conn) {
            (Do::Nothing, _) => {
                self.unsettled.remove(path);
            }
            // (Without the relay it waits: files are looked at again
            // whenever the relay has been caught up with.)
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
            // The relay has the file. The room is told what the file at
            // this path is now, unless that is what it says already.
            Ok(()) => {
                let said = self.state.files.get(&path);
                if said.map(|said| said.hash) != Some(hash) {
                    let was = self.state.agreed.get(&path).copied();
                    // The first saying of a file in a room is one later if
                    // the file is known to have changed since it was last
                    // agreed on, somewhere else: so that it stands over
                    // the saying of a device that still has the old one.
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
            // It changed while it was being sent: look again.
            Err(Trouble::Changed) => self.again.extend([path.clone()]),
            Err(Trouble::Full) => self.room_is_full(),
            Err(why) => {
                tracing::warn!(path, ?why, "a file that notes link to is not carried");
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
            // The room says there is such a file and the relay has not got
            // it (yet): it is asked for again the next time the relay has
            // been caught up with.
            Err(why) => {
                tracing::warn!(path, ?why, "a file that notes link to could not be fetched")
            }
        }
        if self.again.remove(&path) {
            self.examine(path);
        }
    }

    /// A device said what the file at a path is: its hash, and with it how
    /// long it is, which saying of the file this is, and what the file was
    /// before.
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
                "a device said a file is where no file is carried"
            );
            return;
        }
        // Of two sayings the later stands; of two at once, one of them on
        // every device alike.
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

    // ---- saying how things stand -------------------------------------------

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
        // (A file that is being looked at may turn out to have somewhere
        // to go; and what the vault has yet to write down may turn out to
        // link to a file.)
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

    /// The vault and the place it is at have nothing to tell each other,
    /// as of now.
    pub fn in_step_at(&mut self, at: i64) {
        if self.state.in_step_at != Some(at) {
            self.state.in_step_at = Some(at);
            self.changed();
        }
    }
}

/// Now, in seconds since the Unix epoch.
pub(crate) fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() as i64)
}
