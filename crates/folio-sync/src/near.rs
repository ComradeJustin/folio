//! Finding the vault's other devices on the network this one is on.
//!
//! A device that has no relay, or cannot reach the one it has, says on the
//! local network that it is there, and hears the others that say so: every
//! couple of seconds, to a multicast group and to each network's broadcast
//! address, on every network the machine is on. What it says is sealed with
//! the vault's key. Only the vault's devices can open it, and to anything
//! else on the network it is bytes that say nothing: not what the device is
//! called, and not that two of them are of one vault.
//!
//! What is said is who the device is, which port it would carry the vault
//! on (a relay of its own, for the vault's room alone: [`crate::relay`]),
//! whom it follows, and whom it has lately heard. A device that hears
//! another which has not heard *it* answers that one alone, at the address
//! it was heard from: so a device whose machine lets nothing in unasked (a
//! firewall that was never told otherwise) still finds the others, by the
//! answers to what it said itself.
//!
//! Of the devices that find each other, one carries the vault for the rest.
//! [`choose`] says which, and says the same on every device that hears the
//! same ones.
//!
//! Only IPv4 is spoken here: a network that has none finds nothing.

use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use tokio::{net::UdpSocket, sync::watch, task::JoinHandle, time::Instant};

use crate::{
    config,
    keys::{Keys, Kind},
};

/// The group devices say they are there to. It is one of those that stay
/// within a site, and what is sent to it goes no further than the network
/// it is sent on.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 70, 76);

/// The port they say it on.
pub const PORT: u16 = 47076;

/// Which way of saying it this is: what is said another way is not heard.
const VERSION: u8 = 1;

/// The longest thing said that is listened to, in bytes.
const MAX_SAID: usize = 1200;

/// How many of the devices it has heard a device names when it speaks.
const MAX_HEARS: usize = 32;

/// How devices are looked for.
#[derive(Debug, Clone)]
pub struct NearOptions {
    /// Where the others are listened for.
    pub listen: SocketAddr,
    /// Where this device says it is there. Left unsaid, that is the group
    /// and the broadcast address of every network the machine is on, at the
    /// port listened on; tests say exactly where.
    pub to: Option<Vec<SocketAddr>>,
    /// Whether only this machine is spoken to: the vaults open on it find
    /// each other, and nothing leaves it.
    pub here: bool,
    /// How often it is said.
    pub every: Duration,
    /// How long a device may go unheard before it is taken to have gone.
    pub gone_after: Duration,
}

impl Default for NearOptions {
    fn default() -> Self {
        NearOptions {
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), PORT),
            to: None,
            here: false,
            every: Duration::from_secs(2),
            gone_after: Duration::from_secs(7),
        }
    }
}

impl NearOptions {
    /// Looking on this machine only. (Where a socket must listen to
    /// everything to hear a group at all, it still does: but nothing is
    /// said beyond the machine, and nothing from beyond it is of a group
    /// it has joined.)
    pub fn here() -> NearOptions {
        let listen = match cfg!(windows) {
            true => Ipv4Addr::LOCALHOST,
            false => Ipv4Addr::UNSPECIFIED,
        };
        NearOptions {
            listen: SocketAddr::new(IpAddr::V4(listen), PORT),
            here: true,
            ..NearOptions::default()
        }
    }
}

/// Who this device is, to the others.
#[derive(Debug, Clone)]
pub struct Me {
    /// What tells it from the others. Never zero.
    pub id: u64,
    /// What it is called.
    pub name: String,
    /// The port it would carry the vault on.
    pub port: u16,
}

/// A device of the vault that was heard on this network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub id: u64,
    pub name: String,
    /// Where it would carry the vault: the address it was heard from, and
    /// the port it said.
    pub addr: SocketAddr,
    /// The device it has the vault carried by, itself perhaps: zero while
    /// it has none.
    pub follows: u64,
}

/// What a device says, before it is sealed.
#[derive(Serialize, Deserialize)]
struct Said {
    version: u8,
    id: u64,
    port: u16,
    follows: u64,
    name: String,
    /// The devices it has lately heard.
    hears: Vec<u64>,
    kind: u8,
}

/// Said to everyone, in turn.
const HERE: u8 = 0;
/// Said to one device, which had not heard this one. Never answered.
const ANSWER: u8 = 1;
/// Said on leaving, so that nobody waits to find it gone.
const GONE: u8 = 2;

/// A device as it is kept count of.
struct Known {
    name: String,
    addr: SocketAddr,
    /// When it was last heard from that address.
    addr_at: Instant,
    follows: u64,
    at: Instant,
    answered: Option<Instant>,
}

/// A network the machine is on: its own address there, and the address
/// everything on it listens at.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Network {
    own: Ipv4Addr,
    broadcast: Option<Ipv4Addr>,
}

/// This device, being looked for and looking. It goes on until it is
/// stopped or let go.
pub struct Near {
    follows: watch::Sender<u64>,
    heard: watch::Receiver<Vec<Heard>>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    listening: SocketAddr,
}

impl Near {
    /// Start saying that this device is here, and hearing the others. Must
    /// be called from within a Tokio runtime.
    pub fn start(keys: Keys, me: Me, options: NearOptions) -> io::Result<Near> {
        let listen = listening(options.listen)?;
        let listening = listen.local_addr()?;
        let speak = speaking()?;
        let (follows, follows_now) = watch::channel(0);
        let (heard_now, heard) = watch::channel(Vec::new());
        let (stop, stopped) = watch::channel(false);
        let looking = Looking {
            keys,
            me,
            port: listening.port(),
            options,
            listen,
            speak,
            known: HashMap::new(),
            networks: Vec::new(),
            joined: HashSet::new(),
            follows: 0,
        };
        let task = tokio::spawn(looking.run(follows_now, heard_now, stopped));
        Ok(Near {
            follows,
            heard,
            stop,
            task,
            listening,
        })
    }

    /// Where the others are listened for: the port, if it was left to be
    /// chosen.
    pub fn local_addr(&self) -> SocketAddr {
        self.listening
    }

    /// Say from now on which device this one has the vault carried by:
    /// zero for none.
    pub fn follow(&self, id: u64) {
        self.follows.send_if_modified(|follows| {
            let changed = *follows != id;
            *follows = id;
            changed
        });
    }

    /// The devices heard, as they now are.
    pub fn heard(&self) -> Vec<Heard> {
        self.heard.borrow().clone()
    }

    /// Something to wait on for the devices heard to change.
    pub fn watch(&self) -> watch::Receiver<Vec<Heard>> {
        self.heard.clone()
    }

    /// Say that this device is going, and stop.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// A socket to hear the others on: one that the vaults open on a machine
/// can all have, each hearing everything and opening what is its own.
fn listening(at: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&at.into())?;
    UdpSocket::from_std(socket.into())
}

/// A socket to speak from, and to hear answers on.
fn speaking() -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_nonblocking(true)?;
    socket.set_broadcast(true)?;
    // What is said to the group goes no further than this network, and is
    // heard by the other vaults that are open on this machine.
    socket.set_multicast_ttl_v4(1)?;
    socket.set_multicast_loop_v4(true)?;
    let anywhere = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    socket.bind(&anywhere.into())?;
    UdpSocket::from_std(socket.into())
}

/// The networks the machine is on. One that is on none still has itself:
/// the vaults open on it find each other. With `here`, itself is all it is
/// taken to have.
fn networks(here: bool) -> Vec<Network> {
    let found = match here {
        true => Vec::new(),
        false => if_addrs::get_if_addrs().unwrap_or_default(),
    };
    let mut networks: Vec<Network> = (found.into_iter())
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some(Network {
                own: v4.ip,
                broadcast: v4.broadcast,
            }),
            _ => None,
        })
        .collect();
    if networks.is_empty() {
        networks.push(Network {
            own: Ipv4Addr::LOCALHOST,
            broadcast: Some(Ipv4Addr::new(127, 255, 255, 255)),
        });
    }
    networks
}

struct Looking {
    keys: Keys,
    me: Me,
    /// The port the others listen on, which is the one this device does.
    port: u16,
    options: NearOptions,
    listen: UdpSocket,
    speak: UdpSocket,
    known: HashMap<u64, Known>,
    networks: Vec<Network>,
    /// The networks whose group has been joined.
    joined: HashSet<Ipv4Addr>,
    follows: u64,
}

impl Looking {
    async fn run(
        mut self,
        mut follows: watch::Receiver<u64>,
        heard: watch::Sender<Vec<Heard>>,
        mut stop: watch::Receiver<bool>,
    ) {
        let every = self.options.every;
        let mut rounds = 0u32;
        let mut next = Instant::now();
        let (mut heard_here, mut heard_back) = ([0u8; 2048], [0u8; 2048]);
        loop {
            tokio::select! {
                // Stopped, or let go.
                _ = stop.changed() => break,
                changed = follows.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    // Whom this device follows is news the others choose
                    // by: it is said at once.
                    self.follows = *follows.borrow_and_update();
                    self.say(HERE, None);
                }
                _ = tokio::time::sleep_until(next) => {
                    // The networks a machine is on change: it is looked at
                    // again now and then.
                    if rounds.is_multiple_of(5) {
                        self.look_at_networks();
                    }
                    rounds += 1;
                    // (Said quickly at first, to be found quickly.)
                    next = Instant::now() + if rounds < 4 { every / 4 } else { every };
                    self.forget_the_gone();
                    self.say(HERE, None);
                    self.tell(&heard);
                }
                got = self.listen.recv_from(&mut heard_here) => match got {
                    Ok((len, from)) => {
                        self.take(&heard_here[..len], from);
                        self.tell(&heard);
                    }
                    // (An error here is of something sent, on some systems:
                    // there is nothing to do about it but not spin.)
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                got = self.speak.recv_from(&mut heard_back) => match got {
                    Ok((len, from)) => {
                        self.take(&heard_back[..len], from);
                        self.tell(&heard);
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
            }
        }
        self.say(GONE, None);
    }

    fn look_at_networks(&mut self) {
        if self.options.to.is_some() {
            return;
        }
        self.networks = networks(self.options.here);
        for network in &self.networks {
            if self.joined.contains(&network.own) {
                continue;
            }
            if self.listen.join_multicast_v4(GROUP, network.own).is_ok() {
                self.joined.insert(network.own);
            }
        }
    }

    fn forget_the_gone(&mut self) {
        let gone_after = self.options.gone_after;
        self.known
            .retain(|_, known| known.at.elapsed() < gone_after);
    }

    /// Say that this device is here (or going): to one address, or to
    /// everyone.
    fn say(&self, kind: u8, to: Option<SocketAddr>) {
        // Those heard in the last round or so: a device left out of them
        // answers, and is heard again before it is taken to have gone.
        let lately = self.options.every * 3 / 2;
        let mut hears: Vec<u64> = (self.known.iter())
            .filter(|(_, known)| known.at.elapsed() <= lately)
            .map(|(id, _)| *id)
            .collect();
        hears.sort_unstable();
        hears.truncate(MAX_HEARS);
        let said = Said {
            version: VERSION,
            id: self.me.id,
            port: self.me.port,
            follows: self.follows,
            name: self.me.name.clone(),
            hears,
            kind,
        };
        let sealed = rmp_serde::to_vec(&said)
            .ok()
            .and_then(|plain| self.keys.seal(Kind::Near, b"", &plain).ok());
        let Some(sealed) = sealed else {
            return;
        };
        // (Nothing here waits: what cannot be sent now is said again in
        // its turn.)
        if let Some(to) = to {
            let _ = self.speak.try_send_to(&sealed, to);
            return;
        }
        if let Some(to) = &self.options.to {
            for to in to {
                let _ = self.speak.try_send_to(&sealed, *to);
            }
            return;
        }
        for network in &self.networks {
            if SockRef::from(&self.speak)
                .set_multicast_if_v4(&network.own)
                .is_ok()
            {
                let group = SocketAddr::new(IpAddr::V4(GROUP), self.port);
                let _ = self.speak.try_send_to(&sealed, group);
            }
            if let Some(broadcast) = network.broadcast {
                let everyone = SocketAddr::new(IpAddr::V4(broadcast), self.port);
                let _ = self.speak.try_send_to(&sealed, everyone);
            }
        }
    }

    /// Something arrived. If it opens, it is one of the vault's devices
    /// saying where it is.
    fn take(&mut self, sealed: &[u8], from: SocketAddr) {
        // (Looking on this machine only, nothing from beyond it is heard.)
        let from_beyond = self.options.here && !from.ip().is_loopback();
        if sealed.len() > MAX_SAID || from_beyond {
            return;
        }
        let Ok(plain) = self.keys.open(Kind::Near, b"", sealed) else {
            return;
        };
        let Ok(said) = rmp_serde::from_slice::<Said>(&plain) else {
            return;
        };
        // (What this device said itself comes back to it, from the group.)
        if said.version != VERSION || said.id == 0 || said.id == self.me.id {
            return;
        }
        if said.kind == GONE {
            self.known.remove(&said.id);
            return;
        }
        let now = Instant::now();
        let addr = SocketAddr::new(from.ip(), said.port);
        let name = config::device_name(&said.name);
        let every = self.options.every;
        let known = self.known.entry(said.id).or_insert_with(|| Known {
            name: name.clone(),
            addr,
            addr_at: now,
            follows: said.follows,
            at: now,
            answered: None,
        });
        known.name = name;
        known.follows = said.follows;
        known.at = now;
        // A device on two networks with this one is heard from two
        // addresses: the one it was first heard from stands while it goes
        // on being heard from there.
        if known.addr == addr || known.addr_at.elapsed() > every * 2 {
            known.addr = addr;
            known.addr_at = now;
        }
        // It has not heard this device: it is told, where it spoke from.
        let unheard = said.kind != ANSWER && !said.hears.contains(&self.me.id);
        let lately = known.answered.is_some_and(|at| at.elapsed() < every / 2);
        if unheard && !lately {
            known.answered = Some(now);
            self.say(ANSWER, Some(from));
        }
    }

    /// Say which devices are heard now, if that is not what was last said.
    fn tell(&self, heard: &watch::Sender<Vec<Heard>>) {
        let mut now: Vec<Heard> = (self.known.iter())
            .map(|(id, known)| Heard {
                id: *id,
                name: known.name.clone(),
                addr: known.addr,
                follows: known.follows,
            })
            .collect();
        now.sort_by_key(|heard| heard.id);
        heard.send_if_modified(|said| {
            let changed = *said != now;
            if changed {
                *said = now;
            }
            changed
        });
    }
}

/// Which device carries the vault for the others: `me`, one of those
/// `heard`, or nobody while no other device is heard.
///
/// It is the device that the others already follow, if there is one and it
/// is here; and otherwise the one with the lowest number. So a device that
/// arrives joins what it finds, rather than have everyone move to it, and
/// devices that arrive together agree without a word. A device that is
/// `shunned` (it was tried, and could not be reached) is not chosen.
pub fn choose(me: u64, heard: &[Heard], shunned: impl Fn(u64) -> bool) -> Option<u64> {
    if heard.is_empty() {
        return None;
    }
    let here: Vec<u64> = (heard.iter().map(|heard| heard.id))
        .chain([me])
        .filter(|id| !shunned(*id))
        .collect();
    let followed = (heard.iter().map(|heard| heard.follows))
        .filter(|id| *id != 0 && here.contains(id))
        .min();
    followed.or_else(|| here.iter().copied().min())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VaultKey;

    fn heard(id: u64, follows: u64) -> Heard {
        Heard {
            id,
            name: format!("device {id}"),
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1),
            follows,
        }
    }

    #[test]
    fn nobody_carries_for_a_device_that_hears_no_other() {
        assert_eq!(choose(5, &[], |_| false), None);
    }

    #[test]
    fn devices_that_arrive_together_agree_on_the_lowest() {
        // As each of three sees it, none following anyone yet.
        assert_eq!(choose(5, &[heard(3, 0), heard(9, 0)], |_| false), Some(3));
        assert_eq!(choose(3, &[heard(5, 0), heard(9, 0)], |_| false), Some(3));
        assert_eq!(choose(9, &[heard(3, 0), heard(5, 0)], |_| false), Some(3));
    }

    #[test]
    fn a_device_that_arrives_joins_what_it_finds() {
        // Two that follow 5 already; the one that arrives is lower than
        // both, and follows 5 as they do.
        assert_eq!(choose(1, &[heard(5, 5), heard(9, 5)], |_| false), Some(5));
        // What a device follows itself does not count: it is alone in it.
        assert_eq!(choose(1, &[heard(5, 0), heard(9, 0)], |_| false), Some(1));
        // Of two that are followed, the lower.
        let both = [heard(5, 5), heard(7, 7), heard(8, 7)];
        assert_eq!(choose(1, &both, |_| false), Some(5));
    }

    #[test]
    fn a_device_that_has_gone_is_followed_no_longer() {
        // They followed 3, which is heard no more.
        assert_eq!(choose(9, &[heard(5, 3)], |_| false), Some(5));
        assert_eq!(choose(5, &[heard(9, 3)], |_| false), Some(5));
    }

    #[test]
    fn a_device_that_could_not_be_reached_is_not_chosen() {
        // 3 is the lowest, and lets nobody in.
        let shunned = |id: u64| id == 3;
        assert_eq!(choose(5, &[heard(3, 3), heard(9, 3)], shunned), Some(5));
        // And as 3 sees it, once the others follow 5: it follows them.
        assert_eq!(choose(3, &[heard(5, 5), heard(9, 5)], |_| false), Some(5));
    }

    fn options(to: Vec<SocketAddr>) -> NearOptions {
        NearOptions {
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            to: Some(to),
            here: false,
            every: Duration::from_millis(80),
            gone_after: Duration::from_millis(600),
        }
    }

    fn me(id: u64, name: &str) -> Me {
        Me {
            id,
            name: name.to_owned(),
            port: 7000 + id as u16,
        }
    }

    /// Wait until a device hears what it should, or say what it hears.
    async fn hears(near: &Near, what: impl Fn(&[Heard]) -> bool) -> Vec<Heard> {
        let mut watch = near.watch();
        let waiting = async {
            loop {
                if what(&watch.borrow_and_update()) {
                    break;
                }
                watch.changed().await.unwrap();
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(10), waiting).await;
        let heard = near.heard();
        assert!(waited.is_ok(), "heard only {heard:?}");
        heard
    }

    #[tokio::test]
    async fn devices_of_a_vault_find_each_other_and_no_other_vaults() {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let others = Keys::derive(&VaultKey::generate().unwrap());

        // The desk speaks to nobody: it is found, and answers.
        let desk = Near::start(keys.clone(), me(1, "desk"), options(vec![])).unwrap();
        let to_desk = vec![desk.local_addr()];
        let laptop = Near::start(keys.clone(), me(2, "laptop"), options(to_desk.clone())).unwrap();
        let stranger = Near::start(others, me(3, "stranger"), options(to_desk)).unwrap();

        let heard = hears(&desk, |heard| heard.len() == 1).await;
        assert_eq!((heard[0].id, heard[0].name.as_str()), (2, "laptop"));
        // Where it would carry the vault: where it was heard from, at the
        // port it said.
        assert!(heard[0].addr.ip().is_loopback());
        assert_eq!(heard[0].addr.port(), 7002);
        let heard = hears(&laptop, |heard| heard.len() == 1).await;
        assert_eq!((heard[0].id, heard[0].name.as_str()), (1, "desk"));

        // Whom a device follows is heard as soon as it is said.
        laptop.follow(1);
        hears(&desk, |heard| heard.first().is_some_and(|d| d.follows == 1)).await;

        // The laptop goes on hearing the desk, which says nothing to it
        // but in answer: for longer than a device may go unheard.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(laptop.heard().len(), 1);
        // And the other vault's device, which spoke to the desk all the
        // while, heard nothing and was not heard.
        assert_eq!(desk.heard().len(), 1);
        assert!(stranger.heard().is_empty());

        // A device that says it is going is gone at once; one that just
        // stops is found gone.
        laptop.stop().await;
        hears(&desk, |heard| heard.is_empty()).await;
        stranger.stop().await;
        desk.stop().await;
    }

    #[tokio::test]
    async fn a_device_that_stops_without_a_word_is_found_gone() {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let desk = Near::start(keys.clone(), me(1, "desk"), options(vec![])).unwrap();
        let laptop = Near::start(keys, me(2, "laptop"), options(vec![desk.local_addr()])).unwrap();
        hears(&desk, |heard| heard.len() == 1).await;
        laptop.task.abort();
        hears(&desk, |heard| heard.is_empty()).await;
        desk.stop().await;
    }

    /// Two devices that speak as devices do, to the group and at the port
    /// that all of them use, and go on hearing each other.
    async fn find_each_other(options: NearOptions) {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let desk = Near::start(keys.clone(), me(1, "desk"), options.clone()).unwrap();
        let laptop = Near::start(keys, me(2, "laptop"), options.clone()).unwrap();
        let heard = hears(&desk, |heard| heard.len() == 1).await;
        assert_eq!(
            (heard[0].name.as_str(), heard[0].addr.port()),
            ("laptop", 7002)
        );
        hears(&laptop, |heard| heard.len() == 1).await;
        // For longer than a device may go unheard.
        tokio::time::sleep(options.gone_after + options.every).await;
        assert_eq!((desk.heard().len(), laptop.heard().len()), (1, 1));
        laptop.stop().await;
        hears(&desk, |heard| heard.is_empty()).await;
        desk.stop().await;
    }

    #[tokio::test]
    async fn the_vaults_open_on_one_machine_find_each_other_without_leaving_it() {
        let quick = NearOptions {
            every: Duration::from_millis(200),
            gone_after: Duration::from_millis(900),
            ..NearOptions::here()
        };
        find_each_other(quick).await;
    }

    /// On the network the machine is really on. Not run with the others:
    /// it speaks where whatever else is on that network hears it, and on
    /// Windows has the firewall ask about the test program. `cargo test -p
    /// folio-sync -- --ignored` runs it.
    #[tokio::test]
    #[ignore = "speaks on the network this machine is on"]
    async fn devices_find_each_other_on_the_network_the_machine_is_on() {
        find_each_other(NearOptions::default()).await;
    }

    #[tokio::test]
    async fn what_is_not_from_the_vault_is_passed_over() {
        let keys = Keys::derive(&VaultKey::generate().unwrap());
        let desk = Near::start(keys.clone(), me(1, "desk"), options(vec![])).unwrap();
        let noise = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        noise.send_to(b"", desk.local_addr()).unwrap();
        noise.send_to(b"hello", desk.local_addr()).unwrap();
        noise.send_to(&[0xff; 1500], desk.local_addr()).unwrap();
        // Sealed by the vault, and not something a device says.
        let sealed = keys.seal(Kind::Near, b"", b"not a device").unwrap();
        noise.send_to(&sealed, desk.local_addr()).unwrap();
        // A name is held to what a name may be.
        let said = Said {
            version: VERSION,
            id: 7,
            port: 9,
            follows: 0,
            name: "lap/top\n".to_owned(),
            hears: vec![1],
            kind: HERE,
        };
        let sealed = (keys.seal(Kind::Near, b"", &rmp_serde::to_vec(&said).unwrap())).unwrap();
        noise.send_to(&sealed, desk.local_addr()).unwrap();
        let heard = hears(&desk, |heard| !heard.is_empty()).await;
        assert_eq!(heard.len(), 1);
        assert_eq!((heard[0].id, heard[0].name.as_str()), (7, "laptop"));
        desk.stop().await;
    }
}
