//! What a window shows of a vault that is synced with other machines: a
//! row of the settings, the pairing code, a word on the status line when
//! the relay is lost and when it is back, and what another machine wrote
//! marked as that machine's.
//!
//! The window is a workspace on a real vault, which runs the vault's
//! daemon itself; the relay is a real one on a port of this machine; and
//! the other machine is a second vault with a daemon of its own.

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use folio_app::{Options, Overlay, PickerKind, Session, Workspace, page::Control};
use folio_core::Vault;
use folio_editor::{Clipboard, Keymap};
use folio_sync::{Config, Limits, Relay, VaultKey};
use tempfile::TempDir;

/// What was last copied in the window under test.
#[derive(Clone, Default)]
struct Copied(Arc<Mutex<String>>);

impl Clipboard for Copied {
    fn get(&mut self) -> Option<String> {
        Some(self.0.lock().unwrap().clone())
    }

    fn set(&mut self, text: &str) {
        *self.0.lock().unwrap() = text.to_owned();
    }
}

fn vault(notes: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    for (path, text) in notes {
        fs::write(dir.path().join(path), text).unwrap();
    }
    dir
}

fn pair(dir: &TempDir, relay: &str, key: &VaultKey, device: &str) {
    let config = Config {
        relay: relay.to_owned(),
        key: key.clone(),
        device: device.to_owned(),
    };
    config.save(dir.path()).unwrap();
}

fn open(dir: &TempDir, note: &str, copied: &Copied) -> Workspace {
    let session = Session::connect(dir.path(), "editor").unwrap();
    let copied = copied.clone();
    let options = Options {
        actor: "editor".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: Some(Arc::new(move |_: &Path, _: &str| {
            Some(Box::new(copied.clone()) as Box<dyn Clipboard>)
        })),
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    Workspace::open(session, note, options).unwrap()
}

/// What the row of the settings called Sync says.
fn sync_row(ws: &Workspace) -> String {
    let Overlay::Settings(page) = ws.overlay() else {
        panic!("the settings are not up");
    };
    let row = page.rows().find(|row| row.name == "Sync");
    match &row.expect("a row for sync").control {
        Control::Go(said) => said.clone(),
        other => panic!("{other:?}"),
    }
}

fn message(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

/// Let the window take in what arrives until `check` holds of it.
fn until(ws: &mut Workspace, what: &str, check: impl Fn(&Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        ws.pump();
        if check(ws) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_vault_that_is_not_synced_says_so_and_has_no_code() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());
    ws.feed("<Space>,sync");
    assert_eq!(sync_row(&ws), "Off");
    // Choosing it says how syncing is started, and puts up nothing.
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::Settings(_)));
    assert_eq!(message(&ws), "Sync is started with: folio sync start");
    ws.shutdown();
}

#[test]
fn a_window_says_how_its_vault_stands_with_the_relay_and_shows_the_code() {
    let relay_data = TempDir::new().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let start = |address: &str| {
        let relay = Relay::start(address, relay_data.path(), Limits::default());
        runtime.block_on(relay).unwrap()
    };
    let relay = start("127.0.0.1:0");
    let address = relay.local_addr().to_string();
    let key = VaultKey::generate().unwrap();

    // The other machine: a vault with a daemon of its own, and someone
    // writing there.
    let desk = vault(&[]);
    pair(&desk, &address, &key, "desk");
    let (desk_daemon, desk_client) = runtime.block_on(async {
        let daemon = folio_daemon::Daemon::start(desk.path(), Default::default()).unwrap();
        let client = folio_ipc::Client::connect(desk.path(), "editor").await;
        (daemon, client.unwrap())
    });

    // This machine: a window, which runs its vault's daemon itself.
    let dir = vault(&[("index.md", "# Index\n")]);
    pair(&dir, &address, &key, "laptop");
    let copied = Copied::default();
    let mut ws = open(&dir, "index.md", &copied);
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in step", |ws| {
        sync_row(ws) == "In step"
    });
    assert_eq!(message(&ws), "", "nothing is said while all is well");

    // Chosen, the row shows the code: all of it, a few groups to a row,
    // in a list like the others.
    ws.feed("<CR>");
    let code = folio_sync::code::encode(&key, &address);
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    assert_eq!(
        (picker.kind, picker.heading().as_str()),
        (PickerKind::Pairing, "Pairing code")
    );
    let rows: Vec<&str> = picker
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(rows.join("-"), code);
    assert!(rows.iter().all(|row| row.len() <= 23), "{rows:?}");
    // Esc goes back to the settings; Enter does too, with the code where
    // it can be pasted from.
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "In step");
    ws.feed("<CR><Down><CR>");
    assert_eq!(sync_row(&ws), "In step");
    assert_eq!(*copied.0.lock().unwrap(), code);
    assert_eq!(message(&ws), "Pairing code copied");
    ws.feed("<Esc>");

    // What the other machine writes in the note that is open here is
    // marked as that machine's, as any other writer's is.
    until(&mut ws, "the desk has the note", |_| {
        desk.path().join("index.md").exists()
    });
    runtime.block_on(async {
        let note = desk_client.open("index.md").await.unwrap();
        note.append("written at the desk\n").await.unwrap();
    });
    until(&mut ws, "the window shows the desk's line", |ws| {
        ws.tab().editor.text() == "# Index\nwritten at the desk\n"
    });
    assert_eq!(message(&ws), "desk changed 2 lines");
    // And in the note's history it is the desk's, where what was written
    // here is this window's.
    ws.feed("<Space>nh");
    let Overlay::Picker(history) = ws.overlay() else {
        panic!("no history is up");
    };
    let latest = &history.items[0];
    let said = format!("{} {}", latest.label, latest.detail);
    assert!(said.contains("desk"), "{said}");
    ws.feed("<Esc>");

    // The relay is lost: said once, on the status line, and the row says
    // so for as long as it is so.
    runtime.block_on(relay.shutdown());
    until(&mut ws, "the window says the relay is lost", |ws| {
        message(ws) == "Sync: relay not reached"
    });
    ws.feed("ione<Esc>");
    assert_ne!(message(&ws), "Sync: relay not reached", "said once");
    ws.feed("<Space>,sync");
    assert_eq!(sync_row(&ws), "Relay not reached");
    ws.feed("<Esc>");
    for _ in 0..20 {
        ws.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_ne!(message(&ws), "Sync: relay not reached", "and not again");

    // It is back: said once, and what was written meanwhile goes.
    let relay = start(&address);
    until(&mut ws, "the window says the relay is back", |ws| {
        message(ws) == "Sync: relay reached again"
    });
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in step again", |ws| {
        sync_row(ws) == "In step"
    });
    ws.feed("<Esc>");
    until(&mut ws, "the desk has what was typed meanwhile", |_| {
        let text = fs::read_to_string(desk.path().join("index.md"));
        text.is_ok_and(|text| text.contains("one"))
    });

    ws.shutdown();
    runtime.block_on(async {
        drop(desk_client);
        desk_daemon.shutdown().await;
        relay.shutdown().await;
    });
}
