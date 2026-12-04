//! Machines kept in step through a relay: a real relay on a port of this
//! machine, and two or three vaults in folders of their own, each with its
//! own daemon, as each would have on a machine of its own.

use std::{
    fs,
    future::Future,
    path::{Path, PathBuf},
    time::Duration,
};

use folio_core::Vault;
use folio_daemon::{Daemon, LinkOptions, Nearby, Options};
use folio_ipc::{Client, SyncState};
use folio_sync::{Config, Limits, Relay, VaultKey};
use tempfile::TempDir;

fn options() -> Options {
    Options {
        flush_delay: Duration::from_millis(20),
        fs_quiet: Duration::from_millis(30),
        fs_max_delay: Duration::from_millis(200),
        link: LinkOptions {
            retry: Duration::from_millis(50),
            retry_max: Duration::from_millis(300),
            connect: Duration::from_secs(5),
        },
        // (Nothing here is to be said on the network this machine is on.)
        nearby: Nearby::as_told(Some("off")),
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

/// The relay, which can be stopped and started again where it was.
struct Hub {
    data: TempDir,
    relay: Option<Relay>,
    address: String,
}

impl Hub {
    async fn start() -> Hub {
        Hub::with(Limits::default()).await
    }

    async fn with(limits: Limits) -> Hub {
        let data = TempDir::new().unwrap();
        let relay = Relay::start("127.0.0.1:0", data.path(), limits)
            .await
            .unwrap();
        let address = relay.local_addr().to_string();
        Hub {
            data,
            relay: Some(relay),
            address,
        }
    }

    async fn stop(&mut self) {
        self.relay.take().unwrap().shutdown().await;
    }

    async fn start_again(&mut self) {
        let relay = Relay::start(&self.address, self.data.path(), Limits::default());
        self.relay = Some(relay.await.unwrap());
    }

    /// Every file the relay keeps, read whole.
    fn kept(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                match entry.file_type().unwrap().is_dir() {
                    true => walk(&entry.path(), out),
                    false => out.push((entry.path(), fs::read(entry.path()).unwrap())),
                }
            }
        }
        let mut out = Vec::new();
        walk(self.data.path(), &mut out);
        out
    }
}

/// A machine: a folder that is a vault, its daemon, and someone writing.
struct Machine {
    name: &'static str,
    dir: TempDir,
    daemon: Option<Daemon>,
    client: Option<Client>,
}

impl Machine {
    /// A folder that is a vault, not synced and with no daemon yet.
    fn folder(name: &'static str) -> Machine {
        let dir = TempDir::new().unwrap();
        Vault::init(dir.path()).unwrap();
        Machine {
            name,
            dir,
            daemon: None,
            client: None,
        }
    }

    /// Have the vault sync, as `folio sync start` and `join` do.
    fn pair(&self, hub: &Hub, key: &VaultKey) {
        let config = Config {
            relay: hub.address.clone(),
            key: key.clone(),
            device: self.name.to_owned(),
        };
        config.save(self.dir.path()).unwrap();
    }

    /// A machine with a synced vault and its daemon running.
    async fn new(name: &'static str, hub: &Hub, key: &VaultKey) -> Machine {
        let mut machine = Machine::folder(name);
        machine.pair(hub, key);
        machine.start().await;
        machine
    }

    async fn start(&mut self) {
        self.daemon = Some(Daemon::start(self.dir.path(), options()).unwrap());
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

    fn write(&self, path: &str, bytes: &[u8]) {
        fs::create_dir_all(self.file(path).parent().unwrap()).unwrap();
        fs::write(self.file(path), bytes).unwrap();
    }

    async fn paths(&self) -> Vec<String> {
        let notes = self.client().list().await.unwrap();
        notes
            .into_iter()
            .map(|note| note.path.to_string())
            .collect()
    }

    async fn append(&self, path: &str, text: &str) {
        let note = self.client().open(path).await.unwrap();
        note.append(text).await.unwrap();
    }

    /// Wait until this machine and the relay have nothing to tell each
    /// other.
    async fn in_step(&self) {
        eventually(&format!("{} is in step", self.name), || async {
            self.client().sync_status().await.unwrap().in_step()
        })
        .await;
    }

    /// Wait until a note's file here says this.
    async fn has(&self, path: &str, text: &str) {
        let wanted = Some(text.to_owned());
        let what = format!("{} has {path} as {text:?}", self.name);
        eventually(&what, || async { self.read(path) == wanted }).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_written_on_one_machine_appears_on_the_other() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;

    laptop
        .client()
        .create("journal/monday.md", "# Monday\n")
        .await
        .unwrap();
    desk.has("journal/monday.md", "# Monday\n").await;

    // And back, in the same note: it is one note on both.
    desk.append("journal/monday.md", "Rain.\n").await;
    laptop.has("journal/monday.md", "# Monday\nRain.\n").await;
    laptop.append("journal/monday.md", "Then sun.\n").await;
    desk.has("journal/monday.md", "# Monday\nRain.\nThen sun.\n")
        .await;

    // A window that has the note open on the desk sees what the laptop
    // types as it is typed, without doing anything.
    let open = desk.client().open("journal/monday.md").await.unwrap();
    laptop.append("journal/monday.md", "Evening.\n").await;
    eventually("the open note has the laptop's line", || async {
        open.text().ends_with("Evening.\n")
    })
    .await;

    laptop.in_step().await;
    desk.in_step().await;
    assert_eq!(desk.paths().await, ["journal/monday.md"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_another_device_wrote_is_that_devices_in_history() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;

    // Both write as "editor", as two windows on two machines do.
    laptop.client().create("a.md", "one\n").await.unwrap();
    desk.has("a.md", "one\n").await;
    let at_desk = desk.client().open("a.md").await.unwrap();
    at_desk.append("two\n").await.unwrap();
    // (One after the other: two lines added at one place at one time are
    // both kept, in an order that is not for this test to say.)
    laptop.has("a.md", "one\ntwo\n").await;
    laptop.append("a.md", "three\n").await;
    eventually("the desk's open note has all three", || async {
        at_desk.text() == "one\ntwo\nthree\n"
    })
    .await;

    // On the desk, what the laptop wrote is the laptop's, when it was
    // open as it arrived;
    let who = |note: &folio_ipc::Note| -> Vec<String> {
        let mut who: Vec<String> = (note.history().unwrap().into_iter())
            .filter_map(|change| change.actor)
            .collect();
        who.sort();
        who.dedup();
        who
    };
    assert_eq!(who(&at_desk), ["editor", "laptop"]);
    // and when it is opened afterwards, by anyone.
    let later = Client::connect(desk.dir.path(), "cli").await.unwrap();
    assert_eq!(
        who(&later.open("a.md").await.unwrap()),
        ["editor", "laptop"]
    );
    // On the laptop it is the other way about.
    laptop.has("a.md", "one\ntwo\nthree\n").await;
    let at_laptop = laptop.client().open("a.md").await.unwrap();
    assert_eq!(who(&at_laptop), ["desk", "editor"]);

    // It is still so after the desk's daemon has been stopped and started.
    let mut desk = desk;
    drop((at_desk, later));
    desk.in_step().await;
    desk.stop().await;
    desk.start().await;
    assert_eq!(
        who(&desk.client().open("a.md").await.unwrap()),
        ["editor", "laptop"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_copied_to_another_machine_with_its_history_keeps_whose_writing_is_whose() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let mut laptop = Machine::new("laptop", &hub, &key).await;
    laptop
        .client()
        .create("a.md", "written on the laptop\n")
        .await
        .unwrap();
    laptop.in_step().await;

    // The whole folder is copied to the desk, `.folio` and all but what
    // says who the machine is, while the laptop is switched off.
    laptop.stop().await;
    let desk = Machine::folder("desk");
    for file in ["a.md", ".folio/manifest.loro"] {
        fs::copy(laptop.file(file), desk.file(file)).unwrap();
    }
    for saved in fs::read_dir(laptop.file(".folio/docs")).unwrap().flatten() {
        let to = desk.file(".folio/docs").join(saved.file_name());
        fs::copy(saved.path(), to).unwrap();
    }
    desk.pair(&hub, &key);
    let mut desk = desk;
    desk.start().await;
    desk.in_step().await;
    desk.append("a.md", "written at the desk\n").await;
    laptop.start().await;
    laptop
        .has("a.md", "written on the laptop\nwritten at the desk\n")
        .await;

    // It is one note on both, not two; and on each machine what it wrote
    // itself is its own, and what the other wrote is the other's.
    let who = |machine: &Machine| {
        let client = machine.client().clone();
        async move {
            let history = client.open("a.md").await.unwrap().history().unwrap();
            let who: Vec<String> = history.into_iter().filter_map(|c| c.actor).collect();
            who
        }
    };
    assert_eq!(who(&laptop).await, ["desk", "editor"]);
    assert_eq!(who(&desk).await, ["editor", "laptop"]);
    assert_eq!(laptop.paths().await, ["a.md"]);
    assert_eq!(desk.paths().await, ["a.md"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_machine_wrote_is_never_taken_for_anothers_however_it_comes_back() {
    let mut hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    hub.stop().await;

    // The laptop writes a note that the relay never hears of, since the
    // relay is away; and the folder is copied to the desk as it is.
    let mut laptop = Machine::new("laptop", &hub, &key).await;
    laptop
        .client()
        .create("a.md", "written on the laptop\n")
        .await
        .unwrap();
    laptop.client().flush().await.unwrap();
    laptop.stop().await;
    let mut desk = Machine::folder("desk");
    for file in ["a.md", ".folio/manifest.loro"] {
        fs::copy(laptop.file(file), desk.file(file)).unwrap();
    }
    for saved in fs::read_dir(laptop.file(".folio/docs")).unwrap().flatten() {
        let to = desk.file(".folio/docs").join(saved.file_name());
        fs::copy(saved.path(), to).unwrap();
    }

    // The desk is first to the relay, and sends the note as what it has.
    hub.start_again().await;
    desk.pair(&hub, &key);
    desk.start().await;
    desk.append("a.md", "written at the desk\n").await;
    desk.in_step().await;

    // The laptop, coming after, is sent its own writing by the desk. It
    // is the laptop's still, and the desk's line is the desk's.
    laptop.start().await;
    laptop
        .has("a.md", "written on the laptop\nwritten at the desk\n")
        .await;
    laptop.in_step().await;
    let history = laptop
        .client()
        .open("a.md")
        .await
        .unwrap()
        .history()
        .unwrap();
    let who: Vec<String> = history.into_iter().filter_map(|c| c.actor).collect();
    assert_eq!(who, ["desk", "editor"]);
    assert_eq!(laptop.paths().await, ["a.md"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_written_while_the_relay_was_away_both_have_both() {
    let mut hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;
    laptop.client().create("list.md", "- milk\n").await.unwrap();
    desk.has("list.md", "- milk\n").await;
    laptop.in_step().await;
    desk.in_step().await;

    // The relay goes away. Both are told so, and both go on being written
    // in: editing does not wait for it.
    hub.stop().await;
    for machine in [&laptop, &desk] {
        eventually("the relay is known to be lost", || async {
            let status = machine.client().sync_status().await.unwrap();
            status.state == SyncState::Unreached && status.said() == "relay not reached"
        })
        .await;
    }
    laptop.append("list.md", "- bread\n").await;
    desk.append("list.md", "- eggs\n").await;
    laptop
        .client()
        .create("laptop only.md", "made offline\n")
        .await
        .unwrap();
    desk.write("desk only.md", b"dropped in by another program\n");
    eventually("what was written is counted as waiting", || async {
        let status = laptop.client().sync_status().await.unwrap();
        status.waiting >= 2 && status.trouble.is_some()
    })
    .await;
    desk.has("list.md", "- milk\n- eggs\n").await;
    assert!(desk.read("laptop only.md").is_none());

    // It comes back, and nobody has to do anything.
    hub.start_again().await;
    for machine in [&laptop, &desk] {
        eventually("both have all of the list", || async {
            let text = machine.read("list.md").unwrap_or_default();
            ["- milk", "- bread", "- eggs"]
                .iter()
                .all(|line| text.matches(line).count() == 1)
        })
        .await;
        machine.has("laptop only.md", "made offline\n").await;
        machine
            .has("desk only.md", "dropped in by another program\n")
            .await;
        machine.in_step().await;
    }
    assert_eq!(laptop.read("list.md"), desk.read("list.md"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_renamed_on_one_and_edited_on_the_other_keeps_the_edit_under_the_new_name() {
    let mut hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;
    let id = (laptop.client().create("draft.md", "first\n").await).unwrap();
    laptop
        .client()
        .create("index.md", "See [[draft]].\n")
        .await
        .unwrap();
    desk.has("draft.md", "first\n").await;
    desk.has("index.md", "See [[draft]].\n").await;
    laptop.in_step().await;
    desk.in_step().await;

    hub.stop().await;
    laptop.client().rename(id, "essays/final.md").await.unwrap();
    desk.append("draft.md", "second, at the desk\n").await;
    hub.start_again().await;

    for machine in [&laptop, &desk] {
        machine
            .has("essays/final.md", "first\nsecond, at the desk\n")
            .await;
        // The link that named it follows it, on both.
        machine.has("index.md", "See [[final]].\n").await;
        eventually("the old name is gone", || async {
            !machine.file("draft.md").exists()
        })
        .await;
        assert_eq!(machine.paths().await, ["essays/final.md", "index.md"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_deleted_on_one_machine_is_deleted_on_the_other_and_comes_back_on_both() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;
    let id = (laptop.client().create("old.md", "kept after all\n").await).unwrap();
    laptop.client().create("other.md", "stays\n").await.unwrap();
    desk.has("old.md", "kept after all\n").await;
    desk.has("other.md", "stays\n").await;
    let open = desk.client().open("old.md").await.unwrap();

    laptop.client().delete(id).await.unwrap();
    eventually("the note is gone from the desk", || async {
        !desk.file("old.md").exists() && open.is_removed()
    })
    .await;
    assert_eq!(desk.paths().await, ["other.md"]);
    // It is in the desk's trash, where it can be brought back from.
    let trashed = desk.client().trash().await.unwrap();
    assert_eq!(trashed.len(), 1);
    assert_eq!((trashed[0].id, trashed[0].path.as_str()), (id, "old.md"));

    desk.client().restore(id).await.unwrap();
    laptop.has("old.md", "kept after all\n").await;
    eventually("it is out of the laptop's trash", || async {
        laptop.client().trash().await.unwrap().is_empty()
    })
    .await;
    assert_eq!(laptop.paths().await, ["old.md", "other.md"]);
    // The same note, with its history: it can be written in from either.
    laptop.append("old.md", "and more\n").await;
    desk.has("old.md", "kept after all\nand more\n").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_linked_from_a_note_arrives_with_it() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;

    // A picture pasted into a note, a file linked to from a folder, and a
    // file nothing links to.
    let pixels: Vec<u8> = (0..20_000u32).map(|n| (n % 251) as u8).collect();
    laptop.write("assets/chart-1a2b.png", &pixels);
    laptop.write("work/data/table.csv", b"a,b\n1,2\n");
    laptop.write("assets/unlinked.png", b"nobody links here");
    laptop
        .client()
        .create(
            "work/report.md",
            "![chart](../assets/chart-1a2b.png)\n\n[The numbers](data/table.csv)\n",
        )
        .await
        .unwrap();

    desk.has(
        "work/report.md",
        "![chart](../assets/chart-1a2b.png)\n\n[The numbers](data/table.csv)\n",
    )
    .await;
    eventually("the picture and the table are on the desk", || async {
        fs::read(desk.file("assets/chart-1a2b.png")).ok().as_ref() == Some(&pixels)
            && desk.read("work/data/table.csv").as_deref() == Some("a,b\n1,2\n")
    })
    .await;
    desk.in_step().await;
    assert!(!desk.file("assets/unlinked.png").exists());
    // (It is not a note there: only the report is.)
    assert_eq!(desk.paths().await, ["work/report.md"]);

    // The picture is drawn again on the desk: the laptop gets the new one.
    desk.write("assets/chart-1a2b.png", b"a better chart");
    eventually("the laptop has the new picture", || async {
        fs::read(laptop.file("assets/chart-1a2b.png"))
            .ok()
            .as_deref()
            == Some(b"a better chart")
    })
    .await;

    // A link written before there is a file: the file is carried when it
    // is put there.
    desk.append("work/report.md", "\n![later](later.png)\n")
        .await;
    desk.in_step().await;
    desk.write("work/later.png", b"it came later");
    eventually("the laptop has the file that came later", || async {
        fs::read(laptop.file("work/later.png")).ok().as_deref() == Some(b"it came later")
    })
    .await;
    laptop.in_step().await;
    desk.in_step().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_changed_on_both_machines_while_apart_is_kept_on_the_one_that_gives_way() {
    let mut hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;
    laptop.write("assets/map.png", b"the first map");
    laptop
        .client()
        .create("trip.md", "![](assets/map.png)\n")
        .await
        .unwrap();
    eventually("the desk has the first map", || async {
        fs::read(desk.file("assets/map.png")).ok().as_deref() == Some(b"the first map")
    })
    .await;
    laptop.in_step().await;
    desk.in_step().await;

    // Each draws the map again while the relay is away.
    hub.stop().await;
    laptop.write("assets/map.png", b"the laptop's map");
    desk.write("assets/map.png", b"the desk's map");
    tokio::time::sleep(Duration::from_millis(300)).await;
    hub.start_again().await;

    // One of the two is the map from here on, on both machines alike:
    // whichever was said to the room first.
    let map = |machine: &Machine| fs::read(machine.file("assets/map.png")).unwrap_or_default();
    eventually("both have the same one of the two maps", || async {
        let (one, other) = (map(&laptop), map(&desk));
        one == other && (one == b"the laptop's map" || one == b"the desk's map")
    })
    .await;
    laptop.in_step().await;
    desk.in_step().await;
    // The other is still on the machine that drew it, beside the one that
    // took its place; and the machine whose map it is has nothing beside.
    let (gave_way, kept, theirs) = match map(&laptop) == b"the laptop's map" {
        true => (&desk, &laptop, &b"the desk's map"[..]),
        false => (&laptop, &desk, &b"the laptop's map"[..]),
    };
    let beside = format!("assets/map (from {}).png", gave_way.name);
    assert_eq!(fs::read(gave_way.file(&beside)).unwrap(), theirs);
    let files = |machine: &Machine| fs::read_dir(machine.file("assets")).unwrap().count();
    assert_eq!((files(kept), files(gave_way)), (1, 2));

    // A map drawn after that, by a machine that has the one there is,
    // takes its place everywhere and leaves nothing beside it.
    desk.write("assets/map.png", b"a third map");
    eventually("the laptop has the third map", || async {
        fs::read(laptop.file("assets/map.png")).ok().as_deref() == Some(b"a third map")
    })
    .await;
    laptop.in_step().await;
    assert_eq!((files(kept), files(gave_way)), (1, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_room_that_is_full_takes_no_more_and_the_machine_says_so() {
    let limits = Limits {
        room_bytes: 3000,
        ..Limits::default()
    };
    let hub = Hub::with(limits).await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    laptop.client().create("small.md", "fits\n").await.unwrap();
    laptop.in_step().await;

    let long = "more than the room has left\n".repeat(200);
    laptop.client().create("large.md", &long).await.unwrap();
    eventually("the machine says the room is full", || async {
        let status = laptop.client().sync_status().await.unwrap();
        let full = status
            .trouble
            .as_deref()
            .is_some_and(|why| why.contains("full"));
        full && status.waiting >= 1 && status.said().ends_with("waiting")
    })
    .await;
    // Nothing is lost by it: the note is where it was written, and can be
    // written in still.
    assert_eq!(laptop.read("large.md").unwrap(), long);
    laptop.append("small.md", "and still written in\n").await;
    laptop.has("small.md", "fits\nand still written in\n").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_joins_late_gets_everything() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;

    // A vault with some history: notes made, written in, moved, deleted.
    for number in 0..30 {
        let path = format!("notes/{number:02}.md");
        let text = format!("note {number}\n");
        laptop.client().create(&path, &text).await.unwrap();
    }
    let moved = laptop.client().open("notes/03.md").await.unwrap().id();
    laptop.client().rename(moved, "moved.md").await.unwrap();
    let gone = laptop.client().open("notes/04.md").await.unwrap().id();
    laptop.client().delete(gone).await.unwrap();
    laptop.append("notes/05.md", "and more\n").await;
    laptop.write("assets/photo.jpg", b"jpeg bytes");
    laptop
        .client()
        .create("album.md", "![](assets/photo.jpg)\n")
        .await
        .unwrap();
    laptop.in_step().await;
    let expected = laptop.paths().await;
    assert_eq!(expected.len(), 30);

    // Days later, another machine: an empty folder and the pairing code.
    let desk = Machine::new("desk", &hub, &key).await;
    desk.in_step().await;
    eventually("the desk has every note", || async {
        desk.paths().await == expected
    })
    .await;
    for path in &expected {
        assert_eq!(desk.read(path), laptop.read(path), "{path}");
    }
    desk.has("notes/05.md", "note 5\nand more\n").await;
    desk.has("moved.md", "note 3\n").await;
    assert!(!desk.file("notes/04.md").exists());
    eventually("the desk has the photo", || async {
        fs::read(desk.file("assets/photo.jpg")).ok().as_deref() == Some(b"jpeg bytes")
    })
    .await;
    // A third, while the first is switched off: the relay has it all.
    let mut laptop = laptop;
    laptop.stop().await;
    let phone = Machine::new("phone", &hub, &key).await;
    phone.in_step().await;
    eventually("the phone has every note", || async {
        phone.paths().await == expected
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_was_switched_off_catches_up_and_sends_what_it_wrote_meanwhile() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let mut desk = Machine::new("desk", &hub, &key).await;
    laptop.client().create("a.md", "one\n").await.unwrap();
    desk.has("a.md", "one\n").await;
    desk.in_step().await;

    // The desk is switched off. Its files are still edited (by another
    // program), and the laptop goes on.
    desk.stop().await;
    desk.write("a.md", b"one\nwritten at the desk with nothing running\n");
    desk.write("b.md", b"made at the desk with nothing running\n");
    laptop.append("a.md", "two, on the laptop\n").await;
    laptop.client().create("c.md", "three\n").await.unwrap();
    laptop.in_step().await;
    // (What it kept count of says so, for whoever asks meanwhile.)
    let kept = folio_daemon::kept_status(desk.dir.path()).unwrap();
    assert_eq!((kept.device.as_str(), kept.waiting), ("desk", 0));
    assert!(kept.in_step_at.is_some());

    desk.start().await;
    desk.has("c.md", "three\n").await;
    laptop
        .has("b.md", "made at the desk with nothing running\n")
        .await;
    for machine in [&laptop, &desk] {
        eventually("both have both lines", || async {
            let text = machine.read("a.md").unwrap_or_default();
            text.contains("written at the desk with nothing running\n")
                && text.contains("two, on the laptop\n")
        })
        .await;
        machine.in_step().await;
    }
    assert_eq!(laptop.read("a.md"), desk.read("a.md"));
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_a_folder_that_has_notes_merges_them_in() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    for (path, text) in [
        ("recipes/bread.md", "Flour, water, salt.\n"),
        ("inbox.md", "the laptop's inbox\n"),
        ("laptop.md", "only on the laptop\n"),
    ] {
        laptop.client().create(path, text).await.unwrap();
    }
    laptop.in_step().await;

    // The desk's folder had notes before it joined: a copy of one of the
    // laptop's, one of the same name that says something else, and one of
    // its own.
    let mut desk = Machine::folder("desk");
    desk.write("recipes/bread.md", b"Flour, water, salt.\n");
    desk.write("inbox.md", b"the desk's inbox\n");
    desk.write("desk.md", b"only on the desk\n");
    desk.pair(&hub, &key);
    desk.start().await;

    let expected = [
        "desk.md",
        "inbox (from desk).md",
        "inbox.md",
        "laptop.md",
        "recipes/bread.md",
    ];
    for machine in [&laptop, &desk] {
        eventually("both have the notes of both", || async {
            machine.paths().await == expected
        })
        .await;
        // The copy is one note. The two inboxes are two, and neither is
        // lost: the one made first keeps the name.
        machine
            .has("recipes/bread.md", "Flour, water, salt.\n")
            .await;
        machine.has("inbox.md", "the laptop's inbox\n").await;
        machine
            .has("inbox (from desk).md", "the desk's inbox\n")
            .await;
        machine.has("desk.md", "only on the desk\n").await;
        machine.has("laptop.md", "only on the laptop\n").await;
        machine.in_step().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_relay_holds_nothing_that_can_be_read() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop-of-ana", &hub, &key).await;
    let desk = Machine::new("desk-of-ana", &hub, &key).await;

    laptop.write("assets/okapi-photo.png", b"OKAPI PIXELS OKAPI PIXELS");
    laptop
        .client()
        .create(
            "secret-plans/zanzibar.md",
            "---\ntags: [confidential]\n---\nThe giraffe eats at midnight.\n\n![](../assets/okapi-photo.png)\n",
        )
        .await
        .unwrap();
    let id = laptop
        .client()
        .open("secret-plans/zanzibar.md")
        .await
        .unwrap()
        .id();
    eventually("the desk has the note and its picture", || async {
        desk.read("secret-plans/zanzibar.md")
            .is_some_and(|text| text.contains("giraffe"))
            && desk.file("assets/okapi-photo.png").exists()
    })
    .await;
    desk.append("secret-plans/zanzibar.md", "The heron agrees.\n")
        .await;
    laptop
        .client()
        .rename(id, "secret-plans/madagascar.md")
        .await
        .unwrap();
    eventually("the desk has the move", || async {
        desk.read("secret-plans/madagascar.md")
            .is_some_and(|text| text.contains("heron"))
    })
    .await;
    laptop.in_step().await;
    desk.in_step().await;

    // Every file the relay keeps is searched for what the notes say, what
    // they are called, where they are, how they are labelled, what the
    // picture is and is called, what the devices are called, and the key.
    let kept = hub.kept();
    assert!(
        kept.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() > 500,
        "the relay kept what it was sent"
    );
    let plain: Vec<Vec<u8>> = [
        "giraffe",
        "midnight",
        "heron",
        "zanzibar",
        "madagascar",
        "secret-plans",
        "confidential",
        "OKAPI",
        "okapi-photo",
        "assets",
        "laptop-of-ana",
        "desk-of-ana",
        ".md",
    ]
    .iter()
    .map(|plain| plain.as_bytes().to_vec())
    .chain([key.as_bytes().to_vec(), key.to_hex().into_bytes()])
    .collect();
    for (file, bytes) in &kept {
        for plain in &plain {
            assert!(
                !bytes.windows(plain.len()).any(|window| window == plain),
                "{} holds {:?}",
                file.display(),
                String::from_utf8_lossy(plain)
            );
        }
        let name = file.to_string_lossy().to_lowercase();
        assert!(!name.contains("zanzibar") && !name.contains("okapi"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_with_another_key_gets_none_of_it() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    laptop
        .client()
        .create("mine.md", "private\n")
        .await
        .unwrap();
    laptop.in_step().await;

    // The same relay, a key that is not the vault's: it is in a room of
    // its own, which is empty, and stays in step with nothing.
    let stranger = Machine::new("stranger", &hub, &VaultKey::generate().unwrap()).await;
    stranger.in_step().await;
    laptop.append("mine.md", "more\n").await;
    laptop.in_step().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(stranger.paths().await.is_empty());
    assert!(!stranger.file("mine.md").exists());
    // And what the stranger writes reaches nobody.
    stranger
        .client()
        .create("theirs.md", "elsewhere\n")
        .await
        .unwrap();
    stranger.in_step().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(laptop.paths().await, ["mine.md"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn syncing_starts_and_stops_when_the_daemon_is_told_the_settings_changed() {
    let hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    laptop.client().create("a.md", "one\n").await.unwrap();

    // A vault that is not synced says so.
    let mut desk = Machine::folder("desk");
    desk.start().await;
    let status = desk.client().sync_status().await.unwrap();
    assert_eq!(
        (status.state, status.said().as_str()),
        (SyncState::Off, "off")
    );
    assert_eq!(folio_daemon::pairing_code(desk.dir.path()), None);

    // Paired while its daemon runs: the daemon is told, and takes it up.
    let mut events = desk.client().events();
    desk.pair(&hub, &key);
    let status = desk.client().sync_reload().await.unwrap();
    assert_ne!(status.state, SyncState::Off);
    assert_eq!(
        (status.relay.as_str(), status.device.as_str()),
        (hub.address.as_str(), "desk")
    );
    desk.has("a.md", "one\n").await;
    desk.in_step().await;
    // Whoever is connected is told as it happens: that it is being
    // reached, and then that it is in step.
    let mut told = Vec::new();
    eventually("the client is told the vault is in step", || {
        while let Ok(event) = events.try_recv() {
            if let folio_ipc::Event::Sync(status) = event {
                told.push((status.state, status.said()));
            }
        }
        let last = told.last().cloned();
        async move { last == Some((SyncState::Connected, "in step".to_owned())) }
    })
    .await;
    assert_eq!(told[0].0, SyncState::Connecting, "{told:?}");
    // The code that would take the vault to a third machine is the code
    // for this key and this relay.
    let code = folio_daemon::pairing_code(desk.dir.path()).unwrap();
    let (carried, relay) = folio_sync::code::decode(&code).unwrap();
    assert_eq!((carried, relay), (key.clone(), hub.address.clone()));

    // Stopped: the relay and the key are forgotten, the notes stay, and
    // nothing more comes or goes.
    assert!(Config::remove(desk.dir.path()).unwrap());
    let status = desk.client().sync_reload().await.unwrap();
    assert_eq!(status.state, SyncState::Off);
    assert!(!desk.file(".folio/sync.json").exists());
    assert!(!desk.file(".folio/sync").exists());
    laptop.append("a.md", "two\n").await;
    laptop.in_step().await;
    desk.append("a.md", "written after stopping\n").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(desk.read("a.md").unwrap(), "one\nwritten after stopping\n");
    assert_eq!(laptop.read("a.md").unwrap(), "one\ntwo\n");

    // Joined again later, it has what both wrote meanwhile.
    desk.pair(&hub, &key);
    desk.client().sync_reload().await.unwrap();
    for machine in [&laptop, &desk] {
        eventually("both have all three lines", || async {
            let text = machine.read("a.md").unwrap_or_default();
            text.contains("two\n") && text.contains("written after stopping\n")
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_lost_what_it_kept_is_given_it_again() {
    let mut hub = Hub::start().await;
    let key = VaultKey::generate().unwrap();
    let laptop = Machine::new("laptop", &hub, &key).await;
    let desk = Machine::new("desk", &hub, &key).await;
    laptop.write("assets/a.png", b"a picture");
    laptop
        .client()
        .create("a.md", "one\n![](assets/a.png)\n")
        .await
        .unwrap();
    desk.has("a.md", "one\n![](assets/a.png)\n").await;
    laptop.in_step().await;
    desk.in_step().await;

    // The relay's disk is lost, and a relay with nothing is started in its
    // place.
    hub.stop().await;
    fs::remove_dir_all(hub.data.path().join("rooms")).unwrap();
    hub.start_again().await;
    laptop.in_step().await;
    desk.in_step().await;

    // The devices have filled it again between them: a machine that joins
    // now gets the vault from it.
    let phone = Machine::new("phone", &hub, &key).await;
    phone.has("a.md", "one\n![](assets/a.png)\n").await;
    eventually("the phone has the picture", || async {
        fs::read(phone.file("assets/a.png")).ok().as_deref() == Some(b"a picture")
    })
    .await;
    // And nothing was made twice on the way.
    for machine in [&laptop, &desk, &phone] {
        assert_eq!(machine.paths().await, ["a.md"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_never_waits_for_a_relay_that_is_not_there() {
    // An address nothing listens on.
    let nowhere = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    };
    let mut machine = Machine::folder("laptop");
    let config = Config {
        relay: nowhere,
        key: VaultKey::generate().unwrap(),
        device: "laptop".to_owned(),
    };
    config.save(machine.dir.path()).unwrap();
    machine.start().await;

    let started = std::time::Instant::now();
    machine.client().create("a.md", "one\n").await.unwrap();
    for line in 0..50 {
        machine.append("a.md", &format!("line {line}\n")).await;
    }
    machine.client().flush().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(machine.read("a.md").unwrap().lines().count(), 51);

    eventually("it says the relay is not reached", || async {
        let status = machine.client().sync_status().await.unwrap();
        status.state == SyncState::Unreached && status.waiting >= 1
    })
    .await;
    // What is waiting is still known after the daemon is started again.
    machine.stop().await;
    let kept = folio_daemon::kept_status(machine.dir.path()).unwrap();
    assert!(kept.waiting >= 1, "{kept:?}");
    machine.start().await;
    eventually("it is still waiting", || async {
        machine.client().sync_status().await.unwrap().waiting >= 1
    })
    .await;
}
