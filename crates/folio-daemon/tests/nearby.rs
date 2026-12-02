//! Machines that find each other on the network they are on, with no relay
//! or with one that cannot be reached: two or three vaults in folders of
//! their own, each with its own daemon, as each would have on a machine of
//! its own. What they say to be found is said on this machine only, each to
//! the others' ports and to nothing else, so that nothing here depends on
//! the network the tests are run on or is heard on it.

use std::{
    fs,
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    time::Duration,
};

use folio_core::Vault;
use folio_daemon::{Daemon, LinkOptions, NearOptions, Nearby, Options, pair};
use folio_ipc::{Client, SyncState, SyncStatus};
use folio_sync::{Config, Limits, Relay, VaultKey};
use tempfile::TempDir;

const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// Ports of this machine that nothing is listening on, for the machines of
/// a test to be heard on.
fn ports<const N: usize>() -> [u16; N] {
    let held: Vec<UdpSocket> = (0..N)
        .map(|_| UdpSocket::bind((HERE, 0)).unwrap())
        .collect();
    std::array::from_fn(|at| held[at].local_addr().unwrap().port())
}

fn options(listen: u16, others: &[u16]) -> Options {
    let to = others.iter().map(|port| SocketAddr::new(HERE, *port));
    Options {
        flush_delay: Duration::from_millis(20),
        fs_quiet: Duration::from_millis(30),
        fs_max_delay: Duration::from_millis(200),
        link: LinkOptions {
            retry: Duration::from_millis(50),
            retry_max: Duration::from_millis(300),
            connect: Duration::from_secs(5),
        },
        nearby: Nearby {
            look: true,
            near: NearOptions {
                listen: SocketAddr::new(HERE, listen),
                to: Some(to.collect()),
                here: false,
                every: Duration::from_millis(80),
                gone_after: Duration::from_millis(600),
            },
            carry_on: HERE,
            after: Duration::from_millis(150),
            settle: Duration::from_millis(300),
            patience: Duration::from_millis(1500),
            relay_every: Duration::from_millis(300),
            shun: Duration::from_millis(500),
            connect: Duration::from_secs(1),
        },
    }
}

/// Poll until `check` holds; panic with `what` if it does not within 20s.
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..1000 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting until {what}");
}

/// A machine: a folder that is a vault, its daemon, and someone writing.
struct Machine {
    name: &'static str,
    dir: TempDir,
    options: Options,
    daemon: Option<Daemon>,
    client: Option<Client>,
}

impl Machine {
    /// A machine whose vault is synced, through `relay` or (given none)
    /// with its other machines only, and whose daemon is running.
    async fn new(name: &'static str, key: &VaultKey, relay: &str, options: Options) -> Machine {
        let dir = TempDir::new().unwrap();
        Vault::init(dir.path()).unwrap();
        let config = Config {
            relay: relay.to_owned(),
            key: key.clone(),
            device: name.to_owned(),
        };
        config.save(dir.path()).unwrap();
        let mut machine = Machine {
            name,
            dir,
            options,
            daemon: None,
            client: None,
        };
        machine.start().await;
        machine
    }

    async fn start(&mut self) {
        self.daemon = Some(Daemon::start(self.dir.path(), self.options.clone()).unwrap());
        self.client = Some(Client::connect(self.dir.path(), "editor").await.unwrap());
    }

    async fn stop(&mut self) {
        self.client = None;
        self.daemon.take().unwrap().shutdown().await.unwrap();
    }

    fn client(&self) -> &Client {
        self.client.as_ref().unwrap()
    }

    fn file(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.file(path)).ok()
    }

    async fn status(&self) -> SyncStatus {
        self.client().sync_status().await.unwrap()
    }

    async fn append(&self, path: &str, text: &str) {
        let note = self.client().open(path).await.unwrap();
        note.append(text).await.unwrap();
    }

    /// Wait until a note's file here says this.
    async fn has(&self, path: &str, text: &str) {
        let wanted = Some(text.to_owned());
        let what = format!("{} has {path} as {text:?}", self.name);
        eventually(&what, || async { self.read(path) == wanted }).await;
    }

    /// Wait until this machine is in step with these others, on this
    /// network.
    async fn in_step_with(&self, others: &[&str]) {
        let what = format!("{} is in step with {others:?}", self.name);
        eventually(&what, || async {
            let status = self.status().await;
            let mut nearby = status.nearby.clone();
            nearby.sort();
            status.in_step() && nearby == others
        })
        .await;
    }

    /// The number this machine is known by to the others: the lowest of
    /// those that meet carries the vault.
    fn number(&self) -> u64 {
        let kept = fs::read_to_string(self.file(".folio/sync/host/id")).unwrap();
        u64::from_str_radix(kept.trim(), 16).unwrap()
    }
}

/// Every file under a folder, with how long each is.
fn sizes(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type().unwrap().is_dir() {
            true => out.extend(sizes(&entry.path())),
            false => out.push((entry.path(), entry.metadata().unwrap().len())),
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn machines_with_no_relay_find_each_other_and_stay_in_step() {
    let key = VaultKey::generate().unwrap();
    let [at_laptop, at_desk] = ports();
    let laptop = Machine::new("laptop", &key, "", options(at_laptop, &[at_desk])).await;
    laptop
        .client()
        .create("journal/monday.md", "# Monday\n")
        .await
        .unwrap();
    laptop.write_file("assets/map.png", b"a map");
    laptop
        .client()
        .create("trip.md", "![](assets/map.png)\n")
        .await
        .unwrap();

    // The desk has an empty folder and the vault's key, and nothing says
    // where the laptop is.
    let desk = Machine::new("desk", &key, "", options(at_desk, &[at_laptop])).await;
    desk.has("journal/monday.md", "# Monday\n").await;
    eventually("the desk has the map", || async {
        fs::read(desk.file("assets/map.png")).ok().as_deref() == Some(b"a map")
    })
    .await;

    // And back, in the same note: it is one note on both.
    desk.append("journal/monday.md", "Rain.\n").await;
    laptop.has("journal/monday.md", "# Monday\nRain.\n").await;
    laptop.append("journal/monday.md", "Then sun.\n").await;
    desk.has("journal/monday.md", "# Monday\nRain.\nThen sun.\n")
        .await;

    // Each says whom it is in step with, and that it is so here and not
    // through a relay.
    laptop.in_step_with(&["desk"]).await;
    desk.in_step_with(&["laptop"]).await;
    let status = desk.status().await;
    assert_eq!(status.said(), "in step nearby");
    assert!(status.looking && status.relay.is_empty());
    assert_eq!(status.state, SyncState::Connected);

    // What one of them carries for the other is sealed: nothing a note
    // says is in it.
    let carried: Vec<u8> = [&laptop, &desk]
        .iter()
        .flat_map(|machine| sizes(&machine.file(".folio/sync/host")))
        .flat_map(|(file, _)| fs::read(file).unwrap())
        .collect();
    assert!(carried.len() > 100, "something is carried");
    for plain in ["Monday", "Rain.", "a map", "journal"] {
        let found = carried
            .windows(plain.len())
            .any(|bytes| bytes == plain.as_bytes());
        assert!(!found, "{plain:?} is carried in the clear");
    }
}

impl Machine {
    fn write_file(&self, path: &str, bytes: &[u8]) {
        fs::create_dir_all(self.file(path).parent().unwrap()).unwrap();
        fs::write(self.file(path), bytes).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_is_alone_says_so_and_is_found_when_another_comes() {
    let key = VaultKey::generate().unwrap();
    let [at_laptop, at_desk] = ports();
    let laptop = Machine::new("laptop", &key, "", options(at_laptop, &[at_desk])).await;
    laptop.client().create("alone.md", "alone\n").await.unwrap();

    // It looks, and says so; and having looked, says it found nobody.
    let status = laptop.status().await;
    assert_eq!(
        (status.state, status.said().as_str()),
        (SyncState::Connecting, "looking nearby")
    );
    eventually("the laptop says nobody is near", || async {
        laptop.status().await.state == SyncState::Unreached
    })
    .await;
    let status = laptop.status().await;
    assert_eq!(status.said(), "no device nearby");
    assert!(!status.in_step() && status.nearby.is_empty());
    assert!(status.trouble.unwrap().contains("was found"));
    // Nothing is carried for anyone while nobody is there.
    assert!(sizes(&laptop.file(".folio/sync/host/rooms")).is_empty());

    // Whenever another comes, it is found.
    let desk = Machine::new("desk", &key, "", options(at_desk, &[at_laptop])).await;
    desk.has("alone.md", "alone\n").await;
    laptop.in_step_with(&["desk"]).await;

    // And when it goes, the laptop is alone again, and says so.
    let mut desk = desk;
    desk.stop().await;
    eventually("the laptop says nobody is near again", || async {
        let status = laptop.status().await;
        status.state != SyncState::Connected && status.nearby.is_empty()
    })
    .await;
    // What is written meanwhile is there for the desk when it is back.
    laptop.append("alone.md", "and again\n").await;
    desk.start().await;
    desk.has("alone.md", "alone\nand again\n").await;
    desk.in_step_with(&["laptop"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn when_the_machine_that_carries_goes_the_others_carry_on() {
    let key = VaultKey::generate().unwrap();
    let [one, two, three] = ports();
    let mut machines = vec![
        Machine::new("laptop", &key, "", options(one, &[two, three])).await,
        Machine::new("desk", &key, "", options(two, &[one, three])).await,
        Machine::new("tablet", &key, "", options(three, &[one, two])).await,
    ];
    machines[0]
        .client()
        .create("shared.md", "one\n")
        .await
        .unwrap();
    for machine in &machines {
        machine.has("shared.md", "one\n").await;
        let others: Vec<&str> = ["desk", "laptop", "tablet"]
            .into_iter()
            .filter(|name| *name != machine.name)
            .collect();
        machine.in_step_with(&others).await;
    }

    // Only one of them carries: the others have nothing in what they
    // would carry it in.
    let carrying: Vec<&str> = (machines.iter())
        .filter(|machine| !sizes(&machine.file(".folio/sync/host/rooms")).is_empty())
        .map(|machine| machine.name)
        .collect();
    assert_eq!(carrying.len(), 1, "{carrying:?}");

    // It goes. The two that are left find that out, one of them carries
    // instead, and what either writes the other has.
    let at = (machines.iter())
        .position(|machine| machine.name == carrying[0])
        .unwrap();
    let mut gone = machines.remove(at);
    gone.stop().await;
    let (first, second) = (&machines[0], &machines[1]);
    first.append("shared.md", "two\n").await;
    second.has("shared.md", "one\ntwo\n").await;
    second.append("shared.md", "three\n").await;
    first.has("shared.md", "one\ntwo\nthree\n").await;
    first.in_step_with(&[second.name]).await;
    second.in_step_with(&[first.name]).await;

    // The one that went comes back, and has what it missed. It does not
    // take the vault back: it joins what it finds.
    gone.start().await;
    gone.has("shared.md", "one\ntwo\nthree\n").await;
    let mut others = [first.name, second.name];
    others.sort();
    gone.in_step_with(&others).await;
    gone.append("shared.md", "four\n").await;
    first.has("shared.md", "one\ntwo\nthree\nfour\n").await;
    second.has("shared.md", "one\ntwo\nthree\nfour\n").await;
    // (Each has a number, and they are not the same one.)
    assert_ne!(first.number(), second.number());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_whose_relay_is_gone_is_kept_in_step_here_and_goes_back() {
    let data = TempDir::new().unwrap();
    let relay = Relay::start("127.0.0.1:0", data.path(), Limits::default())
        .await
        .unwrap();
    let address = relay.local_addr().to_string();
    let key = VaultKey::generate().unwrap();
    let [at_laptop, at_desk] = ports();
    let laptop = Machine::new("laptop", &key, &address, options(at_laptop, &[at_desk])).await;
    let desk = Machine::new("desk", &key, &address, options(at_desk, &[at_laptop])).await;
    for number in 0..20 {
        let path = format!("notes/{number:02}.md");
        let text = format!("note {number}, with enough said in it to be told from a little\n");
        laptop.client().create(&path, &text).await.unwrap();
    }
    desk.has(
        "notes/19.md",
        "note 19, with enough said in it to be told from a little\n",
    )
    .await;
    // Through the relay, and not looking anywhere else.
    for machine in [&laptop, &desk] {
        eventually("in step through the relay", || async {
            let status = machine.status().await;
            status.in_step() && !status.looking && status.nearby.is_empty()
        })
        .await;
        assert_eq!(machine.status().await.said(), "in step");
        // Nothing is carried, or even kept to carry by.
        assert!(!machine.file(".folio/sync/host").exists());
    }
    let kept_before: u64 = sizes(data.path()).iter().map(|(_, size)| size).sum();

    // The relay goes. They find each other, and go on.
    relay.shutdown().await;
    laptop.in_step_with(&["desk"]).await;
    desk.in_step_with(&["laptop"]).await;
    assert_eq!(laptop.status().await.said(), "in step nearby");
    laptop
        .append("notes/00.md", "written without the relay\n")
        .await;
    let without =
        "note 0, with enough said in it to be told from a little\nwritten without the relay\n";
    desk.has("notes/00.md", without).await;

    // The relay comes back. They go back to it, and stop looking.
    let relay = Relay::start(&address, data.path(), Limits::default())
        .await
        .unwrap();
    for machine in [&laptop, &desk] {
        eventually("back in step through the relay", || async {
            let status = machine.status().await;
            status.in_step() && !status.looking && status.nearby.is_empty()
        })
        .await;
    }
    // The relay is given what was written while it was away, and no more
    // than that: what a machine had sent it before is not sent again.
    let kept_after: u64 = sizes(data.path()).iter().map(|(_, size)| size).sum();
    assert!(kept_after > kept_before, "the relay has the new line");
    assert!(
        kept_after - kept_before < kept_before / 4,
        "the relay was sent {} bytes more, having held {kept_before}",
        kept_after - kept_before
    );
    // A machine that only ever reaches the relay has it all.
    let alone = Options {
        nearby: Nearby::as_told(Some("off")),
        ..options(0, &[])
    };
    let tablet = Machine::new("tablet", &key, &address, alone).await;
    tablet.has("notes/00.md", without).await;
    relay.shutdown().await;
}

/// A picture that both machines have, through the relay; then, with the
/// relay gone and the other machine off, one of them changes it. When they
/// meet on the network, where neither has been in step before, the changed
/// one is taken and nothing is kept beside it: there was only ever one
/// change.
async fn a_picture_changed_alone_is_taken_when_they_meet(
    changes: &'static str,
    stale: &'static str,
) {
    let data = TempDir::new().unwrap();
    let relay = Relay::start("127.0.0.1:0", data.path(), Limits::default())
        .await
        .unwrap();
    let address = relay.local_addr().to_string();
    let key = VaultKey::generate().unwrap();
    let [one, two] = ports();
    let changer = Machine::new(changes, &key, &address, options(one, &[two])).await;
    let mut other = Machine::new(stale, &key, &address, options(two, &[one])).await;
    changer.write_file("assets/map.png", b"the map");
    changer
        .client()
        .create("trip.md", "![](assets/map.png)\n")
        .await
        .unwrap();
    let map = |machine: &Machine| fs::read(machine.file("assets/map.png")).unwrap_or_default();
    eventually("the other has the map", || async {
        map(&other) == b"the map"
    })
    .await;
    for machine in [&changer, &other] {
        eventually("in step through the relay", || async {
            machine.status().await.in_step()
        })
        .await;
    }

    other.stop().await;
    relay.shutdown().await;
    changer.write_file("assets/map.png", b"the map, drawn again");
    other.start().await;
    eventually("the other has the map as it was drawn again", || async {
        map(&other) == b"the map, drawn again"
    })
    .await;
    changer.in_step_with(&[stale]).await;
    other.in_step_with(&[changes]).await;
    assert_eq!(map(&changer), b"the map, drawn again");
    let files = |machine: &Machine| {
        let listed = fs::read_dir(machine.file("assets")).unwrap().flatten();
        let mut names: Vec<String> = listed
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    assert_eq!(files(&changer), ["map.png"]);
    assert_eq!(files(&other), ["map.png"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_changed_while_apart_is_taken_cleanly_where_machines_first_meet() {
    // Whichever of the two would have its say stand, were they said at
    // once: the one that changed the picture, or the one that did not.
    a_picture_changed_alone_is_taken_when_they_meet("laptop", "desk").await;
    a_picture_changed_alone_is_taken_when_they_meet("desk", "laptop").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_vaults_machines_are_not_found() {
    let [one, two] = ports();
    let mine = VaultKey::generate().unwrap();
    let theirs = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &mine, "", options(one, &[two])).await;
    let stranger = Machine::new("stranger", &theirs, "", options(two, &[one])).await;
    laptop.client().create("mine.md", "mine\n").await.unwrap();
    // Each speaks to the other all the while, and neither hears a device
    // of its own vault.
    for machine in [&laptop, &stranger] {
        eventually("it says nobody is near", || async {
            machine.status().await.state == SyncState::Unreached
        })
        .await;
        assert!(machine.status().await.nearby.is_empty());
    }
    assert!(!stranger.file("mine.md").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_that_cannot_be_written_does_not_change_how_joining_went() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("joined");
    std::fs::create_dir_all(&root).unwrap();
    folio_core::Vault::init(&root).unwrap();
    {
        let mut vault = folio_core::Vault::open(&root).unwrap();
        let path = folio_core::NotePath::parse("stuck.md").unwrap();
        let id = vault.create(path, "one\n", "test").unwrap();
        let client =
            folio_core::NoteDoc::from_bytes(&vault.export_since(id, &[]).unwrap()).unwrap();
        std::fs::write(root.join("stuck.md"), [0xff, 0xfe, 0x00]).unwrap();
        vault
            .import(id, &client.append("client", "two\n").unwrap())
            .unwrap();
        assert!(vault.flush().is_err());
    }
    let code = folio_sync::code::encode(&VaultKey::generate().unwrap(), "");
    let (root, _) = pair::join(&code, &root, Some("desk")).unwrap();
    let refused = pair::joined(&root, "test", &mut |_| {}).await.unwrap_err();
    assert_eq!(
        refused.downcast_ref::<pair::Refused>(),
        Some(&pair::Refused::Nobody),
        "{refused:#}"
    );
    assert_eq!(Config::load(&root).unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_a_vault_that_has_no_relay_where_none_of_it_is_joins_nothing() {
    // (As the tests are run, nothing is looked for on the network: see
    // `.cargo/config.toml`. Run without that, this looks, and finds
    // nobody.)
    let key = VaultKey::generate().unwrap();
    let code = folio_sync::code::encode(&key, "");
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("joined");
    let (root, config) = pair::join(&code, &folder, Some("desk")).unwrap();
    assert_eq!(
        (config.relay.as_str(), config.device.as_str()),
        ("", "desk")
    );
    let refused = pair::joined(&root, "test", &mut |_| {}).await.unwrap_err();
    assert_eq!(
        refused.downcast_ref::<pair::Refused>(),
        Some(&pair::Refused::Nobody)
    );
    // The folder is left without settings it cannot sync by.
    assert_eq!(Config::load(&root).unwrap(), None);
    assert!(!root.join(".folio/sync").exists());
}
