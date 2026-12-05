//! Tests of sync from a window: start, join, pairing code and stop. They also
//! cover the Sync settings row, the relay status messages and marks on text
//! from another device. The window is a workspace on a real vault and runs the
//! daemon of that vault. The relay is real and uses a local port, and the other
//! device is a second vault.

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use folio_app::{
    Command, Options, Overlay, PickerKind, Session, Workspace,
    page::Control,
    vaults::{self, Registry},
};
use folio_core::Vault;
use folio_editor::{Clipboard, Keymap};
use folio_sync::{Config, Limits, Relay, VaultKey, code};
use tempfile::TempDir;

/// The last text copied in the window under test.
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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// Returns the text of the `Sync` row of the settings. Panics if the settings
/// are not open.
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

/// Returns the kind of the open list, or `None` if no list is open.
fn kind(ws: &Workspace) -> Option<PickerKind> {
    match ws.overlay() {
        Overlay::Picker(picker) => Some(picker.kind),
        _ => None,
    }
}

/// Returns the label and the detail text of each row of the open list. Panics
/// if no list is open.
fn rows(ws: &Workspace) -> Vec<(String, String)> {
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    let row = |item: &folio_app::Item| (item.label.clone(), item.detail.clone());
    picker.items.iter().map(row).collect()
}

/// Returns the title, the typed text and the hint of the open input line.
/// Panics if there is none.
fn asked(ws: &Workspace) -> (String, String, &'static str) {
    let Overlay::Input(input) = ws.overlay() else {
        panic!("nothing is asked");
    };
    (input.title.clone(), input.text.clone(), input.hint())
}

/// Returns the pairing code from the rows of the pairing list, without the last
/// row, which stops syncing.
fn code_shown(ws: &Workspace) -> String {
    assert_eq!(kind(ws), Some(PickerKind::Pairing));
    let mut rows = rows(ws);
    let last = rows.pop().expect("a row to stop by");
    assert_eq!(
        last,
        ("Stop syncing".to_owned(), "on this device".to_owned())
    );
    assert!(rows.iter().all(|(row, _)| row.len() <= 23), "{rows:?}");
    let groups: Vec<String> = rows.into_iter().map(|(row, _)| row).collect();
    groups.join("-")
}

/// Waits until `check` returns true, and calls `pump` on each pass. Fails after
/// 30 seconds.
fn until(ws: &mut Workspace, what: &str, check: impl Fn(&Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        ws.pump();
        if check(ws) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting until {what}; the status line says {:?}, and the vault's daemon {:?}",
            message(ws),
            ws.session().sync_status()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Returns true if the row says that the vault is connecting or has updates
/// waiting.
fn on_its_way(row: &str) -> bool {
    row == "Connecting" || row.ends_with(" waiting")
}

/// Waits until `check` returns true and does not pump a window. Fails after 30
/// seconds.
fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn read(dir: &Path, note: &str) -> String {
    fs::read_to_string(dir.join(note)).unwrap_or_default()
}

/// Returns `code` with the byte at index 7 replaced by a different digit.
fn mistyped(code: &str) -> String {
    let mut letters = code.to_owned().into_bytes();
    letters[7] = if letters[7] == b'7' { b'8' } else { b'7' };
    String::from_utf8(letters).unwrap()
}

/// Returns a local address that accepts connections and never replies, like a
/// relay that is too slow.
fn silent_relay() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for taken in listener.incoming() {
            held.extend(taken);
        }
    });
    address
}

#[test]
fn a_vault_that_is_not_synced_offers_to_start_or_to_join() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());
    let machine = folio_sync::config::machine_name();
    ws.feed("<Space>,sync");
    assert_eq!(sync_row(&ws), "Off");

    ws.feed("<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Sync));
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    assert_eq!(picker.heading(), "Sync");
    assert_eq!(picker.count(), Some(0), "nothing in it is counted");
    assert_eq!(
        rows(&ws),
        [
            ("Start nearby".to_owned(), String::new()),
            ("Start with a relay\u{2026}".to_owned(), String::new()),
            ("Join\u{2026}".to_owned(), String::new()),
            ("This device".to_owned(), machine.clone()),
        ]
    );
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "Off");

    ws.feed("<CR>device<CR>");
    assert_eq!(asked(&ws), ("This device".to_owned(), machine.clone(), ""));
    ws.feed("<C-u>lap/top<CR>");
    assert_eq!(
        rows(&ws)[3],
        ("This device".to_owned(), "laptop".to_owned())
    );
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    assert_eq!(picker.selected, 3, "on the row that was changed");
    ws.feed("<CR><C-u><CR>");
    assert_eq!(rows(&ws)[3].1, machine);
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "Off");
    ws.feed("<Esc>");

    ws.feed("<Space>ys");
    assert_eq!(asked(&ws), ("Relay".to_owned(), String::new(), "host:port"));
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.feed("<Space>yj");
    assert_eq!(asked(&ws).0, "Pairing code");
    ws.feed("<Esc><Space>yf");
    assert_eq!(asked(&ws).0, "Pairing code");
    ws.feed("<Esc>");
    assert!(!Config::file(dir.path()).exists());

    ws.feed("<Space>yc");
    assert_eq!(kind(&ws), Some(PickerKind::Sync));
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None), "not to the settings");
    ws.feed("<Space>yx");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(message(&ws), "Syncing was off for this vault.");
    ws.shutdown().unwrap();
}

#[test]
fn syncing_is_in_the_menu_and_in_the_list_of_commands() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());

    ws.feed("<Space>");
    let Overlay::Menu(menu) = ws.overlay() else {
        panic!("no menu");
    };
    let group = menu.entries.iter().find(|entry| entry.key == "y");
    let group = group.expect("a key for sync");
    assert!(group.group && group.label == "Sync \u{2026}");
    ws.feed("y");
    let Overlay::Menu(menu) = ws.overlay() else {
        panic!("no menu");
    };
    let shown: Vec<(&str, &str)> = menu
        .entries
        .iter()
        .map(|entry| (entry.key.as_str(), entry.label.as_str()))
        .collect();
    assert_eq!(menu.title, "Sync");
    assert_eq!(
        shown,
        [
            ("n", "Start nearby"),
            ("s", "Start with a relay"),
            ("j", "Join"),
            ("f", "Join in a folder"),
            ("c", "Pairing code"),
            ("x", "Stop"),
        ]
    );
    ws.feed("<Esc>");

    ws.feed("<Space>psync:");
    let mut listed = rows(&ws);
    listed.sort();
    assert_eq!(
        listed,
        [
            ("Sync: join", "Space y j"),
            ("Sync: join in a folder", "Space y f"),
            ("Sync: pairing code", "Space y c"),
            ("Sync: start nearby", "Space y n"),
            ("Sync: start with a relay", "Space y s"),
            ("Sync: stop", "Space y x"),
        ]
        .map(|(name, keys)| (name.to_owned(), keys.to_owned()))
    );
    ws.feed("<C-u>sync: start with<CR>");
    assert_eq!(asked(&ws).0, "Relay");
    ws.feed("<Esc>");
    assert_eq!(Command::named("sync-start"), Some(Command::SyncStart));
    assert_eq!(Command::SyncJoinFolder.id(), "sync-join-folder");
    ws.run_command(Command::SyncJoin);
    assert_eq!(asked(&ws).0, "Pairing code");
    ws.shutdown().unwrap();
}

#[test]
fn a_vault_is_started_from_the_settings_and_joined_by_the_code_it_shows() {
    let relay_data = TempDir::new().unwrap();
    let runtime = runtime();
    let relay = Relay::start("127.0.0.1:0", relay_data.path(), Limits::default());
    let relay = runtime.block_on(relay).unwrap();
    let address = relay.local_addr().to_string();

    let desk = vault(&[("index.md", "# Index\n"), ("plan.md", "the plan\n")]);
    let copied = Copied::default();
    let mut ws = open(&desk, "index.md", &copied);
    ws.feed("<Space>,sync<CR>device<CR><C-u>desk<CR>");

    ws.feed("relay<CR>");
    assert_eq!(asked(&ws), ("Relay".to_owned(), String::new(), "host:port"));
    ws.feed("relay.example.org<CR>");
    assert_eq!(asked(&ws).1, "relay.example.org");
    assert_eq!(
        message(&ws),
        "That is not the address of a relay. Write it as host:port."
    );
    assert!(!Config::file(desk.path()).exists());

    ws.feed("<C-u>");
    ws.text_input(&format!(" {address}\n"));
    ws.feed("<CR>");
    let shown = code_shown(&ws);
    let config = Config::load(desk.path()).unwrap().expect("settings");
    assert_eq!(
        (config.relay.as_str(), config.device.as_str()),
        (address.as_str(), "desk")
    );
    assert_eq!(shown, config.code());
    assert_eq!(
        code::decode(&shown).unwrap(),
        (config.key.clone(), address.clone())
    );

    let went = format!("This vault is in sync with {address} as desk.");
    until(&mut ws, "starting says how it went", |ws| {
        message(ws) == went
    });
    assert_eq!(code_shown(&ws), shown, "the code is still shown");
    ws.feed("<Esc>");
    until(&mut ws, "the row says the vault is in sync", |ws| {
        sync_row(ws) == "In sync"
    });

    ws.feed("<CR>");
    assert_eq!(code_shown(&ws), shown);
    ws.feed("<Down><CR>");
    assert_eq!(sync_row(&ws), "In sync");
    assert_eq!(*copied.0.lock().unwrap(), shown);
    assert_eq!(message(&ws), "folio copied the pairing code");
    ws.feed("<Esc>");
    for keys in ["<Space>ys", "<Space>yj"] {
        ws.feed(keys);
        assert_eq!(code_shown(&ws), shown, "{keys}");
        assert_eq!(
            message(&ws),
            format!("This vault already syncs through {address}")
        );
        ws.feed("<Esc>");
        assert!(matches!(ws.overlay(), Overlay::None));
    }

    let laptop = vault(&[("own.md", "written on the laptop\n")]);
    let mut other = open(&laptop, "own.md", &Copied::default());
    other.feed("<Space>,sync<CR>join<CR>");
    assert_eq!(
        asked(&other),
        ("Pairing code".to_owned(), String::new(), "")
    );
    let pasted = shown.to_lowercase().replace('0', "o").replace('-', " ");
    other.text_input(&format!("  {pasted}\r\n"));
    other.feed("<CR>");
    assert_ne!(sync_row(&other), "Off");
    until(&mut other, "the laptop says it has joined", |ws| {
        message(ws).starts_with("folio joined the vault as ")
    });
    let joined = Config::load(laptop.path()).unwrap().expect("settings");
    assert_eq!((&joined.key, &joined.relay), (&config.key, &address));
    assert_eq!(joined.device, folio_sync::config::machine_name());
    until(&mut other, "the laptop's row says it is in sync", |ws| {
        sync_row(ws) == "In sync"
    });
    other.feed("<Esc>");
    assert_eq!(read(laptop.path(), "plan.md"), "the plan\n");
    assert_eq!(read(laptop.path(), "index.md"), "# Index\n");
    assert_eq!(read(laptop.path(), "own.md"), "written on the laptop\n");
    eventually("the desk has the laptop's note", || {
        read(desk.path(), "own.md") == "written on the laptop\n"
    });
    other.feed("<Space>yf");
    assert_eq!(asked(&other).1, "");
    other.feed("<Esc>");

    other.feed(":e plan<CR>Goand more<Esc>");
    until(&mut ws, "the desk has what the laptop wrote", |_| {
        read(desk.path(), "plan.md") == "the plan\nand more\n"
    });

    ws.shutdown().unwrap();
    other.shutdown().unwrap();
    runtime.block_on(relay.shutdown());
}

#[test]
fn a_vault_is_joined_in_a_new_folder_from_the_list_of_vaults() {
    let dirs = TempDir::new().unwrap();
    let runtime = runtime();
    let relay_data = dirs.path().join("relay");
    let relay = Relay::start("127.0.0.1:0", &relay_data, Limits::default());
    let relay = runtime.block_on(relay).unwrap();
    let address = relay.local_addr().to_string();
    let key = VaultKey::generate().unwrap();
    let pairing = code::encode(&key, &address);

    let desk = vault(&[("index.md", "# Index\n"), ("plan.md", "the plan\n")]);
    pair(&desk, &address, &key, "desk");
    let desk_daemon = runtime
        .block_on(async { folio_daemon::Daemon::start(desk.path(), Default::default()).unwrap() });

    let began = vault(&[("inbox.md", "\n")]);
    let registry = Registry::at(dirs.path().join("config/vaults.json"));
    let mut ws = open(&began, "inbox.md", &Copied::default());
    ws.set_registry(Some(registry.clone()));
    assert!(!ws.take_vault_changed());
    let second = dirs.path().join("notes").join("second");

    ws.feed("<Space>vjoin<CR>");
    assert_eq!(asked(&ws).0, "Pairing code");
    ws.text_input(&mistyped(&pairing));
    ws.feed("<CR>");
    assert_eq!(
        message(&ws),
        "That is not a pairing code: it is not correct: a character in it is wrong or missing"
    );
    assert_eq!(
        asked(&ws),
        ("Pairing code".to_owned(), mistyped(&pairing), "")
    );
    ws.feed("<C-u>");
    ws.text_input(&pairing);
    ws.feed("<CR>");
    let (title, from, hint) = asked(&ws);
    assert_eq!(
        (title.as_str(), hint),
        ("Join: its folder", "Tab completes")
    );
    if let Some(home) = vaults::home() {
        assert!(from.starts_with(&*home.to_string_lossy()), "{from}");
    }
    fs::create_dir_all(dirs.path().join("notes")).unwrap();
    ws.feed("<C-u>");
    ws.text_input(&dirs.path().join("no").to_string_lossy());
    ws.feed("<Tab>");
    let stroke = std::path::MAIN_SEPARATOR;
    let completed = format!("{}{stroke}", dirs.path().join("notes").display());
    assert_eq!(asked(&ws).1, completed);
    ws.feed("<C-u><CR>");
    assert_eq!(message(&ws), "A vault must have a folder");
    assert_eq!(asked(&ws).0, "Join: its folder");
    ws.text_input(&second.to_string_lossy());
    assert!(!second.exists());
    ws.feed("<CR>");

    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(message(&ws), "Joining second\u{2026}");
    assert!(vaults::same(ws.session().root(), began.path()));
    until(
        &mut ws,
        "the window is in the vault that was joined",
        |ws| vaults::same(ws.session().root(), &second),
    );
    assert!(ws.take_vault_changed());
    let device = folio_sync::config::machine_name();
    assert_eq!(
        message(&ws),
        format!(
            "folio joined the vault as {device}: {}",
            ws.session().root().display()
        )
    );
    assert_eq!(read(&second, "index.md"), "# Index\n");
    assert_eq!(read(&second, "plan.md"), "the plan\n");
    assert!(["index.md", "plan.md"].contains(&ws.tab().path.as_str()));
    assert!(!second.join("inbox.md").exists());
    let joined = Config::load(&second).unwrap().expect("settings");
    assert_eq!((&joined.key, &joined.relay), (&key, &address));
    assert!(registry.find(&second).is_some());
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in sync", |ws| {
        sync_row(ws) == "In sync"
    });
    ws.feed("<CR>");
    assert_eq!(code_shown(&ws), pairing);
    ws.feed("<Esc><Esc>");

    ws.feed(":e plan<CR>Gofrom the second<Esc>");
    until(&mut ws, "the desk has what was written", |_| {
        read(desk.path(), "plan.md") == "the plan\nfrom the second\n"
    });

    let third = dirs.path().join("notes").join("third");
    ws.feed("<Space>yf");
    ws.text_input(&pairing);
    ws.feed("<CR><C-u>");
    ws.text_input(&third.to_string_lossy());
    ws.feed("<CR>Goand typed on<Esc>");
    until(&mut ws, "the third folder has been joined", |_| {
        registry.find(&third).is_some()
    });
    assert!(vaults::same(ws.session().root(), &second), "not gone to");
    assert!(!ws.take_vault_changed());
    assert!(ws.tab().editor.text().ends_with("and typed on\n"));
    assert_eq!(read(&third, "index.md"), "# Index\n");
    let listed: Vec<String> = registry.list().iter().map(vaults::Known::name).collect();
    assert_eq!(listed[..2], ["second", "third"]);
    ws.feed("<Space>vthird<CR>");
    assert!(vaults::same(ws.session().root(), &third));
    assert!(ws.take_vault_changed());

    ws.shutdown().unwrap();
    runtime.block_on(async {
        desk_daemon.shutdown().await.unwrap();
        relay.shutdown().await;
    });
}

#[test]
fn a_relay_that_is_not_there_is_said_and_only_starting_keeps_its_settings() {
    let dirs = TempDir::new().unwrap();
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());
    // Nothing listens on port 1.
    let nowhere = "127.0.0.1:1";
    let not_reached = format!("folio cannot reach the relay at {nowhere} (");
    let not_joined = format!("Cannot reach the relay at {nowhere} (");

    ws.feed("<Space>ys");
    ws.text_input(nowhere);
    ws.feed("<CR>");
    let shown = code_shown(&ws);
    until(&mut ws, "starting says the relay was not reached", |ws| {
        message(ws).starts_with(&not_reached)
    });
    assert!(
        message(&ws).ends_with("). It will send the vault when it can reach the relay."),
        "{}",
        message(&ws)
    );
    for _ in 0..20 {
        ws.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(message(&ws).starts_with(&not_reached), "said once, and so");
    let config = Config::load(dir.path())
        .unwrap()
        .expect("the settings stay");
    assert_eq!(config.code(), shown);
    ws.feed("<Esc><Space>,sync");
    assert_eq!(sync_row(&ws), "Relay not reached");
    ws.feed("<Esc><Space>yxy");
    assert!(!Config::file(dir.path()).exists());

    let key = VaultKey::generate().unwrap();
    let pairing = code::encode(&key, nowhere);
    ws.feed("<Space>yj");
    ws.text_input(&pairing);
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(message(&ws).starts_with("Joining "), "{}", message(&ws));
    until(&mut ws, "joining says the relay was not reached", |ws| {
        message(ws).starts_with(&not_joined)
    });
    assert!(
        message(&ws).ends_with("): folio did not join the vault"),
        "{}",
        message(&ws)
    );
    assert!(!message(&ws).contains(&pairing));
    assert!(!Config::file(dir.path()).exists());
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is not synced", |ws| {
        sync_row(ws) == "Off"
    });
    ws.feed("<Esc>");
    assert_eq!(read(dir.path(), "index.md"), "# Index\n");

    let third = dirs.path().join("third");
    ws.feed("<Space>yf");
    ws.text_input(&pairing);
    ws.feed("<CR><C-u>");
    ws.text_input(&third.to_string_lossy());
    ws.feed("<CR>");
    assert_eq!(message(&ws), "Joining third\u{2026}");
    until(&mut ws, "joining says the relay was not reached", |ws| {
        message(ws).starts_with(&not_joined)
    });
    assert!(
        message(&ws).ends_with("): folio did not join the vault"),
        "{}",
        message(&ws)
    );
    assert!(vaults::same(ws.session().root(), dir.path()));
    assert!(!ws.take_vault_changed());
    assert!(!Config::file(&third).exists());
    ws.shutdown().unwrap();
}

#[test]
fn stopping_asks_first_and_the_notes_stay() {
    let relay_data = TempDir::new().unwrap();
    let runtime = runtime();
    let relay = Relay::start("127.0.0.1:0", relay_data.path(), Limits::default());
    let relay = runtime.block_on(relay).unwrap();
    let address = relay.local_addr().to_string();

    let dir = vault(&[("index.md", "# Index\n")]);
    let copied = Copied::default();
    let mut ws = open(&dir, "index.md", &copied);
    ws.feed("<Space>ys");
    ws.text_input(&address);
    ws.feed("<CR>");
    let shown = code_shown(&ws);
    until(&mut ws, "starting says how it went", |ws| {
        message(ws).starts_with(&format!("This vault is in sync with {address} as "))
    });
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(*copied.0.lock().unwrap(), shown);
    assert_eq!(message(&ws), "folio copied the pairing code");

    let question = [
        ("Stop syncing on this device", "the notes stay"),
        ("Keep syncing", ""),
    ]
    .map(|(label, detail)| (label.to_owned(), detail.to_owned()));
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in sync", |ws| {
        sync_row(ws) == "In sync"
    });
    ws.feed("<CR>stop<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    assert_eq!(rows(&ws), question);
    ws.feed("<CR>");
    assert_eq!(sync_row(&ws), "In sync", "back at the settings, as it was");
    assert!(Config::file(dir.path()).exists());
    ws.feed("<CR>stop<CR><Esc>");
    assert_eq!(sync_row(&ws), "In sync");
    ws.feed("<CR>stop<CR>n");
    assert_eq!(sync_row(&ws), "In sync");
    assert!(Config::file(dir.path()).exists());

    ws.feed("<CR>stop<CR>y");
    assert_eq!(sync_row(&ws), "Off");
    assert_eq!(
        message(&ws),
        "folio stopped syncing on this device. The notes are as they were."
    );
    assert!(!Config::file(dir.path()).exists());
    assert!(!Config::state_dir(dir.path()).exists());
    assert_eq!(read(dir.path(), "index.md"), "# Index\n");
    assert_eq!(ws.tab().editor.text(), "# Index\n");
    ws.feed("<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Sync));
    ws.feed("<Esc><Esc>");

    ws.feed("<Space>ys");
    ws.text_input(&address);
    ws.feed("<CR>");
    assert_ne!(code_shown(&ws), shown);
    ws.feed("<Esc><Space>yx");
    assert_eq!(rows(&ws), question);
    ws.feed("n");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(Config::file(dir.path()).exists());
    ws.feed("<Space>yxy");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(!Config::file(dir.path()).exists());
    assert_eq!(
        message(&ws),
        "folio stopped syncing on this device. The notes are as they were."
    );

    ws.shutdown().unwrap();
    runtime.block_on(relay.shutdown());
}

#[test]
fn the_window_goes_on_working_while_the_relay_does_not_answer() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());
    // The daemon and the command line wait ten seconds for a relay that accepts
    // a connection and sends nothing. The window does not wait.
    let silent = silent_relay();
    let began = Instant::now();

    ws.feed("<Space>ys");
    ws.text_input(&silent);
    ws.feed("<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Pairing), "the code, at once");
    ws.feed("<Esc>");
    ws.feed("Gowritten meanwhile<Esc>");
    assert_eq!(ws.tab().editor.text(), "# Index\nwritten meanwhile\n");
    ws.feed("<Space>,sync");
    assert!(on_its_way(&sync_row(&ws)), "{}", sync_row(&ws));
    ws.feed("<Esc><Space>f");
    assert_eq!(kind(&ws), Some(PickerKind::Notes));
    ws.feed("<Esc>");
    for _ in 0..10 {
        ws.pump();
        ws.feed("Goand more<Esc>u");
    }
    ws.feed("<Space>yxy");
    assert_eq!(
        message(&ws),
        "folio stopped syncing on this device. The notes are as they were."
    );

    let pairing = code::encode(&VaultKey::generate().unwrap(), &silent);
    ws.feed("<Space>yj");
    ws.text_input(&pairing);
    ws.feed("<CR>");
    assert!(message(&ws).starts_with("Joining "), "{}", message(&ws));
    ws.feed("Goand after<Esc>");
    assert_eq!(
        ws.tab().editor.text(),
        "# Index\nwritten meanwhile\nand after\n"
    );
    // The row can show "Off" for a moment after the stop, until the daemon knows
    // about the join.
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is on its way", |ws| {
        on_its_way(&sync_row(ws))
    });
    ws.feed("<Esc>");
    let took = began.elapsed();
    assert!(took < Duration::from_secs(5), "the window waited: {took:?}");
    ws.shutdown().unwrap();
}

#[test]
fn a_window_says_how_its_vault_stands_with_the_relay_and_shows_the_code() {
    let relay_data = TempDir::new().unwrap();
    let runtime = runtime();
    let start = |address: &str| {
        let relay = Relay::start(address, relay_data.path(), Limits::default());
        runtime.block_on(relay).unwrap()
    };
    let relay = start("127.0.0.1:0");
    let address = relay.local_addr().to_string();
    let key = VaultKey::generate().unwrap();

    let desk = vault(&[]);
    pair(&desk, &address, &key, "desk");
    let (desk_daemon, desk_client) = runtime.block_on(async {
        let daemon = folio_daemon::Daemon::start(desk.path(), Default::default()).unwrap();
        let client = folio_ipc::Client::connect(desk.path(), "editor").await;
        (daemon, client.unwrap())
    });

    let dir = vault(&[("index.md", "# Index\n")]);
    pair(&dir, &address, &key, "laptop");
    let copied = Copied::default();
    let mut ws = open(&dir, "index.md", &copied);
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in sync", |ws| {
        sync_row(ws) == "In sync"
    });
    assert_eq!(message(&ws), "", "nothing is said while all is well");

    ws.feed("<CR>");
    let pairing = code::encode(&key, &address);
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    assert_eq!(
        (picker.kind, picker.heading().as_str()),
        (PickerKind::Pairing, "Pairing code")
    );
    assert_eq!(picker.count(), Some(0), "a code is not so many things");
    assert_eq!(code_shown(&ws), pairing);
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "In sync");
    ws.feed("<CR><Down><CR>");
    assert_eq!(sync_row(&ws), "In sync");
    assert_eq!(*copied.0.lock().unwrap(), pairing);
    assert_eq!(message(&ws), "folio copied the pairing code");
    ws.feed("<Esc>");
    ws.feed("<Space>yc");
    assert_eq!(code_shown(&ws), pairing);
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));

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
    ws.feed("<Space>nh");
    let Overlay::Picker(history) = ws.overlay() else {
        panic!("no history is up");
    };
    let latest = &history.items[0];
    let said = format!("{} {}", latest.label, latest.detail);
    assert!(said.contains("desk"), "{said}");
    ws.feed("<Esc>");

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

    let relay = start(&address);
    until(&mut ws, "the window says the relay is back", |ws| {
        message(ws) == "Sync: folio connected to the relay again"
    });
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in sync again", |ws| {
        sync_row(ws) == "In sync"
    });
    ws.feed("<Esc>");
    until(&mut ws, "the desk has what was typed meanwhile", |_| {
        let text = fs::read_to_string(desk.path().join("index.md"));
        text.is_ok_and(|text| text.contains("one"))
    });

    ws.shutdown().unwrap();
    runtime.block_on(async {
        drop(desk_client);
        desk_daemon.shutdown().await.unwrap();
        relay.shutdown().await;
    });
}

#[test]
fn a_vault_is_started_with_no_relay_when_that_is_asked_for() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());

    ws.feed("<Space>ys<CR>");
    assert_eq!(
        message(&ws),
        "That is not the address of a relay. Write it as host:port."
    );
    assert_eq!(asked(&ws).0, "Relay");
    assert_eq!(Config::load(dir.path()).unwrap(), None);
    ws.feed("<Esc>");

    ws.feed("<Space>,sync<CR>");
    assert_eq!(rows(&ws)[0], ("Start nearby".to_owned(), String::new()));
    ws.feed("<CR>");
    let config = Config::load(dir.path()).unwrap().expect("settings");
    assert_eq!(config.relay, "");
    let (key, relay) = folio_sync::code::decode(&code_shown(&ws)).unwrap();
    assert_eq!((key, relay.as_str()), (config.key.clone(), ""));
    until(&mut ws, "starting says how the vault is synced", |ws| {
        message(ws).starts_with("This vault syncs as ")
    });
    assert!(
        message(&ws).contains("other devices on the same network"),
        "{}",
        message(&ws)
    );
    ws.feed("<Esc>");
    until(&mut ws, "the row says nobody is near", |ws| {
        sync_row(ws) == "No device nearby"
    });

    ws.feed("<Esc><Space>yn");
    assert_eq!(kind(&ws), Some(PickerKind::Pairing));
    assert_eq!(
        message(&ws),
        "This vault already syncs with its other devices on the same network"
    );
    assert_eq!(Config::load(dir.path()).unwrap(), Some(config));
    ws.shutdown().unwrap();
}
