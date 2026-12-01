//! Looking for the vault's other devices on the network this one is on, and
//! saying where the vault is to be kept in step.
//!
//! A vault that has a relay is kept in step there. When the relay is not
//! reached (it is tried once more, a few seconds on, before that is
//! believed), and for a vault that has no relay at all, the vault's devices
//! look for each other on the network they are on ([`folio_sync::near`]).
//! Those that find each other choose one among them, and that one carries
//! the vault for the rest: it runs a relay of its own, for this vault's
//! room alone, and the others link to it as they would to any relay. So
//! does the device itself. What goes over that link is sealed as what goes
//! to a relay is.
//!
//! Meanwhile the vault's own relay is tried now and then, and when it
//! answers the vault goes back to it and stops looking.
//!
//! All of it is a task of its own: the vault's thread is told where to keep
//! the vault in step ([`Found`]) and tells what became of its links
//! ([`Told`]), and neither waits for the other.

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use folio_sync::{
    Config, Keys, Limits, Relay, config, keys,
    near::{self, Heard, Me, Near, NearOptions},
    proto::{self, FromRelay, PROTOCOL, ToRelay},
};
use futures::{SinkExt, StreamExt};
use serde_bytes::ByteBuf;
use tokio::{
    net::TcpStream,
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        watch,
    },
    task::JoinHandle,
    time::Instant,
};

use crate::{actor::Command, sync::Place};

/// How a vault's other devices on the same network are looked for.
#[derive(Debug, Clone)]
pub struct Nearby {
    /// Whether they are looked for at all.
    pub look: bool,
    /// Where they are spoken to and listened for, and how often.
    pub near: NearOptions,
    /// The address this device carries the vault on for the others.
    pub carry_on: IpAddr,
    /// How long after its relay could not be reached a vault's devices are
    /// looked for here: the relay is tried once more first.
    pub after: Duration,
    /// How long the others are listened for before one is chosen.
    pub settle: Duration,
    /// How long they are looked for before it is said that none was found.
    pub patience: Duration,
    /// How often the vault's relay is tried while the vault is carried by a
    /// device here.
    pub relay_every: Duration,
    /// How long a device that could not be reached is passed over.
    pub shun: Duration,
    /// How long the relay has to answer when it is tried.
    pub connect: Duration,
}

impl Default for Nearby {
    /// As the environment says (`FOLIO_NEARBY`), and otherwise on every
    /// network the machine is on.
    fn default() -> Self {
        Nearby::as_told(std::env::var("FOLIO_NEARBY").ok().as_deref())
    }
}

impl Nearby {
    /// How devices are looked for, given what `FOLIO_NEARBY` says: `off`
    /// for not at all, `here` for among the vaults open on this machine
    /// only, and anything else, or nothing, for on every network.
    pub fn as_told(told: Option<&str>) -> Nearby {
        let mut nearby = Nearby {
            look: true,
            near: NearOptions::default(),
            carry_on: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            after: Duration::from_secs(4),
            settle: Duration::from_millis(1500),
            patience: Duration::from_secs(12),
            relay_every: Duration::from_secs(30),
            shun: Duration::from_secs(30),
            connect: Duration::from_secs(5),
        };
        match told.map(str::trim) {
            Some("off") => nearby.look = false,
            Some("here") => {
                nearby.near = NearOptions::here();
                nearby.carry_on = IpAddr::V4(Ipv4Addr::LOCALHOST);
            }
            _ => {}
        }
        nearby
    }
}

/// What the vault's thread tells of its links.
#[derive(Debug)]
pub(crate) enum Told {
    /// The link to the vault's relay could not be made.
    RelayLost,
    /// The link to the vault's relay is made.
    RelayReached,
    /// The device that carries the vault could not be linked to.
    Unreached(u64),
}

/// Where the vault is to be kept in step, as that is found.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Found {
    /// Where: nowhere, for a vault that has no relay while none of its
    /// other devices is found.
    pub place: Option<Place>,
    /// The vault's other devices that are kept in step at the same device
    /// as this one, by name.
    pub nearby: Vec<String>,
    /// Since when the vault's devices have been looked for on this
    /// network, if they are.
    pub looking: Option<std::time::Instant>,
    /// How many of them are heard, kept in step with or not.
    pub heard: usize,
    /// Why they are not looked for, when they should be.
    pub trouble: Option<String>,
}

/// Numbers the seekers this process has started, so that what one found
/// can be told from what one before it did.
static SEEKERS: AtomicU64 = AtomicU64::new(1);

/// What looks. It goes on until it is stopped or let go.
pub(crate) struct Seeker {
    number: u64,
    told: Option<UnboundedSender<Told>>,
    task: Option<JoinHandle<()>>,
}

impl Seeker {
    /// Start looking for where a vault is to be kept in step. What is
    /// found comes back as commands for the vault's thread.
    pub fn start(
        root: &Path,
        config: &Config,
        options: &Nearby,
        commands: mpsc::Sender<Command>,
        runtime: &tokio::runtime::Handle,
    ) -> Seeker {
        let number = SEEKERS.fetch_add(1, Ordering::Relaxed);
        if !options.look {
            return Seeker {
                number,
                told: None,
                task: None,
            };
        }
        let (told, hears) = unbounded_channel();
        let seeking = Seeking {
            number,
            root: root.to_path_buf(),
            relay: config.relay.clone(),
            device: config.device.clone(),
            keys: Keys::derive(&config.key),
            options: options.clone(),
            commands,
            active: None,
            shunned: HashMap::new(),
            check_at: None,
            retry_at: None,
            trouble: None,
            said: None,
        };
        let task = runtime.spawn(seeking.run(hears));
        Seeker {
            number,
            told: Some(told),
            task: Some(task),
        }
    }

    /// Which seeker this is.
    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn tell(&self, told: Told) {
        if let Some(hears) = &self.told {
            let _ = hears.send(told);
        }
    }

    /// Stop looking: the others are told this device is going, and what it
    /// carried for them is closed. Called from the vault's thread, which
    /// waits a moment for that and no longer.
    pub fn stop(mut self, runtime: &tokio::runtime::Handle) {
        self.told = None;
        let Some(mut task) = self.task.take() else {
            return;
        };
        runtime.block_on(async {
            let waited = tokio::time::timeout(Duration::from_millis(1500), &mut task);
            if waited.await.is_err() {
                task.abort();
            }
        });
    }
}

/// The folder a device keeps what it carries for the others in.
pub(crate) fn host_dir(root: &Path) -> PathBuf {
    Config::state_dir(root).join("host")
}

/// What tells this device from the vault's others, to those that hear it.
/// It is kept with what the device carries for them, and both are this
/// device's and this folder's: in a vault that was copied from another
/// machine, or moved, what is found there was another's to carry, and is
/// let go.
fn host_id(host: &Path, root: &Path) -> io::Result<u64> {
    let owner = format!("{}\n{}", config::machine_name(), root.display());
    let ours = std::fs::read_to_string(host.join("owner")).is_ok_and(|said| said == owner);
    let kept = std::fs::read_to_string(host.join("id")).ok();
    let id = kept.and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok());
    if let (true, Some(id)) = (ours, id.filter(|id| *id != 0)) {
        return Ok(id);
    }
    match std::fs::remove_dir_all(host) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(host)?;
    let random = keys::random::<8>().map_err(|e| io::Error::other(e.to_string()))?;
    // (Never zero, which is what following nobody is said as.)
    let id = u64::from_le_bytes(random) | 1;
    std::fs::write(host.join("id"), format!("{id:016x}"))?;
    std::fs::write(host.join("owner"), owner)?;
    Ok(id)
}

/// A device that is looking, and can be found.
struct Active {
    near: Near,
    heard: watch::Receiver<Vec<Heard>>,
    /// What this device carries the vault on, should it be the one.
    relay: Relay,
    id: u64,
    port: u16,
    since: Instant,
    /// When the vault's own relay is next tried.
    probe_at: Instant,
}

struct Seeking {
    number: u64,
    root: PathBuf,
    /// Where the vault's relay is: nowhere, if it has none.
    relay: String,
    device: String,
    keys: Keys,
    options: Nearby,
    commands: mpsc::Sender<Command>,
    active: Option<Active>,
    /// Devices that could not be reached, and until when they are passed
    /// over.
    shunned: HashMap<u64, Instant>,
    /// When the relay, which was lost, is tried once more.
    check_at: Option<Instant>,
    /// When looking, which could not be started, is tried again.
    retry_at: Option<Instant>,
    trouble: Option<String>,
    said: Option<Found>,
}

impl Seeking {
    fn has_relay(&self) -> bool {
        !self.relay.is_empty()
    }

    async fn run(mut self, mut hears: UnboundedReceiver<Told>) {
        // A vault with no relay has nowhere else to look.
        if !self.has_relay() {
            self.start_looking().await;
        }
        loop {
            self.say();
            let wake = self.next_wake();
            let heard = self.active.as_mut().map(|active| &mut active.heard);
            tokio::select! {
                told = hears.recv() => match told {
                    // Stopped, or let go.
                    None => break,
                    Some(Told::RelayLost) => {
                        let idle = self.active.is_none() && self.check_at.is_none();
                        if self.has_relay() && idle {
                            self.check_at = Some(Instant::now() + self.options.after);
                        }
                    }
                    Some(Told::RelayReached) => {
                        self.check_at = None;
                        self.stop_looking().await;
                    }
                    Some(Told::Unreached(id)) => {
                        let own = self.active.as_ref().is_some_and(|active| active.id == id);
                        if !own {
                            let until = Instant::now() + self.options.shun;
                            self.shunned.insert(id, until);
                        }
                    }
                },
                changed = changed(heard) => {
                    if changed.is_err() {
                        // What listened has ended by itself: start over.
                        self.stop_looking().await;
                        self.retry_at = Some(Instant::now() + Duration::from_secs(10));
                    }
                }
                _ = tokio::time::sleep_until(wake) => {}
            }
            self.keep_time().await;
        }
        self.stop_looking().await;
    }

    /// When there is next something to do without being told.
    fn next_wake(&self) -> Instant {
        let now = Instant::now();
        let settled = (self.active.as_ref())
            .map(|active| active.since + self.options.settle)
            .filter(|at| *at > now);
        let probe = (self.active.as_ref())
            .filter(|_| self.has_relay())
            .map(|active| active.probe_at);
        let shun = self.shunned.values().copied().min();
        let times = [settled, probe, shun, self.check_at, self.retry_at];
        let soonest = times.into_iter().flatten().min();
        soonest.unwrap_or(now + Duration::from_secs(3600))
    }

    /// Do what has come due.
    async fn keep_time(&mut self) {
        let now = Instant::now();
        self.shunned.retain(|_, until| *until > now);
        if self.check_at.is_some_and(|at| at <= now) {
            self.check_at = None;
            // A relay that answers after all is found again by the link
            // that lost it.
            if !self.relay_answers().await {
                self.start_looking().await;
            }
        }
        if self.retry_at.is_some_and(|at| at <= now) {
            self.retry_at = None;
            self.start_looking().await;
        }
        let probe = (self.active.as_ref()).is_some_and(|active| active.probe_at <= now);
        if probe && self.has_relay() {
            if self.relay_answers().await {
                self.stop_looking().await;
            } else if let Some(active) = &mut self.active {
                active.probe_at = Instant::now() + self.options.relay_every;
            }
        }
    }

    /// Whether the vault's relay lets this device in, now.
    async fn relay_answers(&self) -> bool {
        let greeting = async {
            let stream = TcpStream::connect(&self.relay).await.ok()?;
            let (read_half, write_half) = stream.into_split();
            let mut incoming = proto::reader(read_half, proto::GREETING_MAX_FRAME);
            let mut outgoing = proto::writer(write_half, proto::GREETING_MAX_FRAME);
            let hello = ToRelay::Hello {
                protocol: PROTOCOL,
                room: ByteBuf::from(self.keys.room().to_vec()),
                token: ByteBuf::from(self.keys.token().to_vec()),
            };
            outgoing.send(proto::encode(&hello).ok()?).await.ok()?;
            proto::decode::<FromRelay>(&incoming.next().await?.ok()?).ok()
        };
        let answer = tokio::time::timeout(self.options.connect, greeting).await;
        matches!(answer, Ok(Some(FromRelay::Welcome { .. })))
    }

    async fn start_looking(&mut self) {
        if self.active.is_some() {
            return;
        }
        match self.look().await {
            Ok(active) => {
                tracing::info!(
                    port = active.port,
                    "looking for this vault's devices nearby"
                );
                self.active = Some(active);
                self.trouble = None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not look for this vault's devices nearby");
                self.trouble = Some(format!("could not look on this network: {e}"));
                self.retry_at = Some(Instant::now() + Duration::from_secs(10));
            }
        }
    }

    async fn look(&self) -> io::Result<Active> {
        let host = host_dir(&self.root);
        let id = host_id(&host, &self.root)?;
        // The relay this device would carry the vault on takes this
        // vault's devices and nobody else.
        let limits = Limits {
            max_rooms: 1,
            only: Some((*self.keys.room(), keys::token_check(self.keys.token()))),
            ..Limits::default()
        };
        let listen = SocketAddr::new(self.options.carry_on, 0).to_string();
        let relay = Relay::start(&listen, &host, limits).await?;
        let port = relay.local_addr().port();
        let me = Me {
            id,
            name: self.device.clone(),
            port,
        };
        let near = match Near::start(self.keys.clone(), me, self.options.near.clone()) {
            Ok(near) => near,
            Err(e) => {
                relay.shutdown().await;
                return Err(e);
            }
        };
        let now = Instant::now();
        Ok(Active {
            heard: near.watch(),
            near,
            relay,
            id,
            port,
            since: now,
            probe_at: now + self.options.relay_every,
        })
    }

    async fn stop_looking(&mut self) {
        let Some(active) = self.active.take() else {
            return;
        };
        self.shunned.clear();
        // Said first, so that the vault's thread has let go of what this
        // device carried before that is closed under it.
        self.say();
        active.near.stop().await;
        active.relay.shutdown().await;
    }

    /// Where the vault is to be kept in step, as things are.
    fn found(&self) -> Found {
        let relay = self.has_relay().then_some(Place::Relay);
        let Some(active) = &self.active else {
            return Found {
                place: relay,
                nearby: Vec::new(),
                looking: None,
                heard: 0,
                trouble: self.trouble.clone(),
            };
        };
        let heard = active.heard.borrow().clone();
        // (Not before the others have had time to say they are here: a
        // device that chose at once would choose itself.)
        let settled = active.since.elapsed() >= self.options.settle;
        let carrier = match settled {
            true => near::choose(active.id, &heard, |id| self.shunned.contains_key(&id)),
            false => None,
        };
        active.near.follow(carrier.unwrap_or(0));
        let place = match carrier {
            // Nobody else is here: a vault with a relay goes on trying it.
            None => relay,
            Some(id) if id == active.id => Some(Place::Device {
                id,
                addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), active.port),
            }),
            Some(id) => {
                let carrier = heard.iter().find(|heard| heard.id == id);
                carrier.map(|carrier| Place::Device {
                    id,
                    addr: carrier.addr,
                })
            }
        };
        // Those that are in on it: the one that carries, and whoever
        // follows it.
        let nearby = (heard.iter())
            .filter(|heard| carrier.is_some_and(|id| heard.id == id || heard.follows == id))
            .map(|heard| heard.name.clone())
            .collect();
        Found {
            place,
            nearby,
            looking: Some(active.since.into_std()),
            heard: heard.len(),
            trouble: None,
        }
    }

    /// Tell the vault's thread where the vault is to be kept in step, if
    /// that is not what it was last told.
    fn say(&mut self) {
        let found = self.found();
        if self.said.as_ref() == Some(&found) {
            return;
        }
        self.said = Some(found.clone());
        let _ = self.commands.send(Command::Found {
            seeker: self.number,
            found,
            commands: self.commands.clone(),
        });
    }
}

/// Wait for the devices heard to change, while any are listened for.
async fn changed(
    heard: Option<&mut watch::Receiver<Vec<Heard>>>,
) -> Result<(), watch::error::RecvError> {
    match heard {
        Some(heard) => heard.changed().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_environment_says_of_looking_is_done() {
        assert!(Nearby::as_told(None).look);
        assert!(!Nearby::as_told(None).near.here);
        assert!(!Nearby::as_told(Some("off")).look);
        // Among the vaults open on this machine, and nowhere else.
        let here = Nearby::as_told(Some(" here "));
        assert!(here.look && here.near.here);
        assert!(here.carry_on.is_loopback());
        // What is not understood changes nothing.
        assert!(Nearby::as_told(Some("yes")).look);
    }

    #[test]
    fn a_device_has_one_number_which_is_this_folders_and_this_machines() {
        let dir = tempfile::TempDir::new().unwrap();
        let host = dir.path().join("host");
        let id = host_id(&host, dir.path()).unwrap();
        assert_ne!(id, 0);
        std::fs::write(host.join("kept"), b"x").unwrap();
        // The same again, and what was kept with it stays.
        assert_eq!(host_id(&host, dir.path()).unwrap(), id);
        assert!(host.join("kept").is_file());
        // In a folder that was copied from elsewhere it is another, and
        // what the other carried is let go.
        let elsewhere = dir.path().join("elsewhere");
        let other = host_id(&host, &elsewhere).unwrap();
        assert_ne!(other, id);
        assert!(!host.join("kept").exists());
    }
}
