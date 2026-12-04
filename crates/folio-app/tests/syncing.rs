//! Syncing a vault with other machines, from a window: starting, joining
//! (the vault that is open, or a folder that becomes one), the pairing code,
//! stopping; a row of the settings that says how the vault stands; a word
//! on the status line when the relay is lost and when it is back; and what
//! another machine wrote marked as that machine's.
//!
//! The window is a workspace on a real vault, which runs the vault's
//! daemon itself; the relay is a real one on a port of this machine; and
//! the other machine is a second vault, with a window or a daemon of its
//! own.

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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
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

/// Which list is up, if one is.
fn kind(ws: &Workspace) -> Option<PickerKind> {
    match ws.overlay() {
        Overlay::Picker(picker) => Some(picker.kind),
        _ => None,
    }
}

/// The rows of the list that is up: what each is, and what is said of it.
fn rows(ws: &Workspace) -> Vec<(String, String)> {
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    let row = |item: &folio_app::Item| (item.label.clone(), item.detail.clone());
    picker.items.iter().map(row).collect()
}

/// The line that is asked for: what it is called, what is typed in it, and
/// what is said under it.
fn asked(ws: &Workspace) -> (String, String, &'static str) {
    let Overlay::Input(input) = ws.overlay() else {
        panic!("nothing is asked");
    };
    (input.title.clone(), input.text.clone(), input.hint())
}

/// The pairing code as the list of it shows it: every row but the last,
/// which stops syncing.
fn code_shown(ws: &Workspace) -> String {
    assert_eq!(kind(ws), Some(PickerKind::Pairing));
    let mut rows = rows(ws);
    let last = rows.pop().expect("a row to stop by");
    assert_eq!(
        last,
        ("Stop syncing".to_owned(), "on this machine".to_owned())
    );
    assert!(rows.iter().all(|(row, _)| row.len() <= 23), "{rows:?}");
    let groups: Vec<String> = rows.into_iter().map(|(row, _)| row).collect();
    groups.join("-")
}

/// Let the window take in what arrives until `check` holds of it.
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

/// Whether a row of the settings says the vault is on its way to being in
/// step: reaching its relay, or with something still to send or fetch.
fn on_its_way(row: &str) -> bool {
    row == "Connecting" || row.ends_with(" waiting")
}

/// The same for something that is not a window's to say.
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

/// A pairing code with one character of it typed wrong.
fn mistyped(code: &str) -> String {
    let mut letters = code.to_owned().into_bytes();
    letters[7] = if letters[7] == b'7' { b'8' } else { b'7' };
    String::from_utf8(letters).unwrap()
}

/// An address on this machine where something takes a connection and then
/// says nothing: a relay that is slow beyond all patience.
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

    // Chosen, the row lists the ways to sync it, and what this machine
    // would be called on the others. Esc goes back to the settings.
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
            ("This machine".to_owned(), machine.clone()),
        ]
    );
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "Off");

    // The machine can be called something else: the list is come back to,
    // saying so. No name at all is its own name again.
    ws.feed("<CR>machine<CR>");
    assert_eq!(asked(&ws), ("This machine".to_owned(), machine.clone(), ""));
    ws.feed("<C-u>lap/top<CR>");
    assert_eq!(
        rows(&ws)[3],
        ("This machine".to_owned(), "laptop".to_owned())
    );
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up");
    };
    assert_eq!(picker.selected, 3, "on the row that was changed");
    ws.feed("<CR><C-u><CR>");
    assert_eq!(rows(&ws)[3].1, machine);
    // (Still a list of the settings: Esc goes back to them.)
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "Off");
    ws.feed("<Esc>");

    // Each of the lines that are asked for, and what Esc does to one:
    // nothing is started and nothing is joined.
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

    // From the menu, the code of a vault that has none is the same list;
    // and there is nothing to stop.
    ws.feed("<Space>yc");
    assert_eq!(kind(&ws), Some(PickerKind::Sync));
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None), "not to the settings");
    ws.feed("<Space>yx");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(message(&ws), "This vault was not synced.");
    ws.shutdown().unwrap();
}

#[test]
fn syncing_is_in_the_menu_and_in_the_list_of_commands() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());

    // A group of its own on the Space menu.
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

    // And each is in the list of every command, with its keys.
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
    // Chosen there, one does what its key does.
    ws.feed("<C-u>sync: start with<CR>");
    assert_eq!(asked(&ws).0, "Relay");
    ws.feed("<Esc>");
    // By name, as a frontend's own menus and a vault's settings say them.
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

    // The machine that has the notes.
    let desk = vault(&[("index.md", "# Index\n"), ("plan.md", "the plan\n")]);
    let copied = Copied::default();
    let mut ws = open(&desk, "index.md", &copied);
    ws.feed("<Space>,sync<CR>machine<CR><C-u>desk<CR>");

    // Starting with a relay asks where the relay is. What is no address is
    // refused where it is typed: the line stays to be put right, nothing
    // is written, and what was typed is not said back.
    ws.feed("relay<CR>");
    assert_eq!(asked(&ws), ("Relay".to_owned(), String::new(), "host:port"));
    ws.feed("relay.example.org<CR>");
    assert_eq!(asked(&ws).1, "relay.example.org");
    assert_eq!(
        message(&ws),
        "That is not a relay's address: it is written host:port"
    );
    assert!(!Config::file(desk.path()).exists());

    // With an address, the vault has a key from then on, and its pairing
    // code is shown, to be copied.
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

    // How starting went is said when the relay has answered; and Esc goes
    // back to the settings, where the row says how the vault stands.
    let went = format!("In step with {address} as desk.");
    until(&mut ws, "starting says how it went", |ws| {
        message(ws) == went
    });
    assert_eq!(code_shown(&ws), shown, "the code is still shown");
    ws.feed("<Esc>");
    until(&mut ws, "the row says the vault is in step", |ws| {
        sync_row(ws) == "In step"
    });

    // The row now lists the code. Enter there copies it, and goes back.
    ws.feed("<CR>");
    assert_eq!(code_shown(&ws), shown);
    ws.feed("<Down><CR>");
    assert_eq!(sync_row(&ws), "In step");
    assert_eq!(*copied.0.lock().unwrap(), shown);
    assert_eq!(message(&ws), "Pairing code copied");
    ws.feed("<Esc>");
    // A vault that is synced is not started again, or made another: the
    // code it has is shown instead.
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

    // Another machine, which has a note of its own: its window joins the
    // vault that is open in it, by the code as it might be pasted, with
    // nothing between its groups but spaces and the lines it was read from.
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
    // Back at the settings, where the row is no longer off.
    assert_ne!(sync_row(&other), "Off");
    until(&mut other, "the laptop says it has joined", |ws| {
        message(ws).starts_with("Joined as ")
    });
    let joined = Config::load(laptop.path()).unwrap().expect("settings");
    assert_eq!((&joined.key, &joined.relay), (&config.key, &address));
    assert_eq!(joined.device, folio_sync::config::machine_name());
    until(&mut other, "the laptop's row says it is in step", |ws| {
        sync_row(ws) == "In step"
    });
    other.feed("<Esc>");
    // It has the desk's notes, and has kept its own, which the desk now
    // has too.
    assert_eq!(read(laptop.path(), "plan.md"), "the plan\n");
    assert_eq!(read(laptop.path(), "index.md"), "# Index\n");
    assert_eq!(read(laptop.path(), "own.md"), "written on the laptop\n");
    eventually("the desk has the laptop's note", || {
        read(desk.path(), "own.md") == "written on the laptop\n"
    });
    // Neither line that asked kept what was typed in it: asked again, each
    // is empty.
    other.feed("<Space>yf");
    assert_eq!(asked(&other).1, "");
    other.feed("<Esc>");

    // What is written in one window from then on is in the other.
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

    // The machine that has the notes, with a daemon of its own.
    let desk = vault(&[("index.md", "# Index\n"), ("plan.md", "the plan\n")]);
    pair(&desk, &address, &key, "desk");
    let desk_daemon = runtime
        .block_on(async { folio_daemon::Daemon::start(desk.path(), Default::default()).unwrap() });

    // The machine that has none of them yet: a window on the folder it
    // began in, which keeps a list of vaults.
    let began = vault(&[("inbox.md", "\n")]);
    let registry = Registry::at(dirs.path().join("config/vaults.json"));
    let mut ws = open(&began, "inbox.md", &Copied::default());
    ws.set_registry(Some(registry.clone()));
    assert!(!ws.take_vault_changed());
    let second = dirs.path().join("notes").join("second");

    // The list of vaults has a way to join one. It asks for the code, and
    // a code that was mistyped is refused in the words `folio sync join`
    // has for it, the line staying to be put right.
    ws.feed("<Space>vjoin<CR>");
    assert_eq!(asked(&ws).0, "Pairing code");
    ws.text_input(&mistyped(&pairing));
    ws.feed("<CR>");
    assert_eq!(
        message(&ws),
        "That is not a pairing code: it does not check out: a character of it was mistyped or \
         left out"
    );
    assert_eq!(
        asked(&ws),
        ("Pairing code".to_owned(), mistyped(&pairing), "")
    );
    // Then for the folder, as a vault's folder is asked for anywhere:
    // starting from the user's own, and carried on by Tab.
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
    // (No folder at all is refused, and the code is not lost with it.)
    ws.feed("<C-u><CR>");
    assert_eq!(message(&ws), "A vault needs a folder");
    assert_eq!(asked(&ws).0, "Join: its folder");
    ws.text_input(&second.to_string_lossy());
    assert!(!second.exists());
    ws.feed("<CR>");

    // The window goes on as it was while the vault is fetched, and then
    // goes to it: the folder was made, and is a vault with the notes in it.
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
        format!("Joined as {device}: {}", ws.session().root().display())
    );
    assert_eq!(read(&second, "index.md"), "# Index\n");
    assert_eq!(read(&second, "plan.md"), "the plan\n");
    // It opens at a note that was fetched: nothing was made to stand in
    // for one, to be sent to the others.
    assert!(["index.md", "plan.md"].contains(&ws.tab().path.as_str()));
    assert!(!second.join("inbox.md").exists());
    let joined = Config::load(&second).unwrap().expect("settings");
    assert_eq!((&joined.key, &joined.relay), (&key, &address));
    // It is on the list of vaults, and its row of the settings says how
    // it stands.
    assert!(registry.find(&second).is_some());
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in step", |ws| {
        sync_row(ws) == "In step"
    });
    ws.feed("<CR>");
    assert_eq!(code_shown(&ws), pairing);
    ws.feed("<Esc><Esc>");

    // What is written there is on the first machine.
    ws.feed(":e plan<CR>Gofrom the second<Esc>");
    until(&mut ws, "the desk has what was written", |_| {
        read(desk.path(), "plan.md") == "the plan\nfrom the second\n"
    });

    // A window that is typed in meanwhile is not taken from what is being
    // typed. The folder is joined all the same, and is on the list of
    // vaults, after this one, to be gone to from there.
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
    // (Nothing listens there.)
    let nowhere = "127.0.0.1:1";
    let not_reached = format!("The relay at {nowhere} was not reached (");

    // Started through a relay that is not there, the vault keeps its key
    // and its code: it will be sent when the relay is reached. That is
    // said once, by what was asked.
    ws.feed("<Space>ys");
    ws.text_input(nowhere);
    ws.feed("<CR>");
    let shown = code_shown(&ws);
    until(&mut ws, "starting says the relay was not reached", |ws| {
        message(ws).starts_with(&not_reached)
    });
    assert!(
        message(&ws).ends_with("). The vault will be sent when it is."),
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

    // Joined by a code whose relay is not there, the vault that is open is
    // left as it was: nothing was joined, and no key is kept.
    let key = VaultKey::generate().unwrap();
    let pairing = code::encode(&key, nowhere);
    ws.feed("<Space>yj");
    ws.text_input(&pairing);
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(message(&ws).starts_with("Joining "), "{}", message(&ws));
    until(&mut ws, "joining says the relay was not reached", |ws| {
        message(ws).starts_with(&not_reached)
    });
    assert!(
        message(&ws).ends_with("); nothing was joined"),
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

    // The same in a folder: it is not gone to, and it has no key.
    let third = dirs.path().join("third");
    ws.feed("<Space>yf");
    ws.text_input(&pairing);
    ws.feed("<CR><C-u>");
    ws.text_input(&third.to_string_lossy());
    ws.feed("<CR>");
    assert_eq!(message(&ws), "Joining third\u{2026}");
    until(&mut ws, "joining says the relay was not reached", |ws| {
        message(ws).starts_with(&not_reached)
    });
    assert!(
        message(&ws).ends_with("); nothing was joined"),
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

    // Started by the keys of the menu, which leave no settings to go back
    // to: the code is shown over the note.
    let dir = vault(&[("index.md", "# Index\n")]);
    let copied = Copied::default();
    let mut ws = open(&dir, "index.md", &copied);
    ws.feed("<Space>ys");
    ws.text_input(&address);
    ws.feed("<CR>");
    let shown = code_shown(&ws);
    until(&mut ws, "starting says how it went", |ws| {
        message(ws).starts_with(&format!("In step with {address} as "))
    });
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(*copied.0.lock().unwrap(), shown);
    assert_eq!(message(&ws), "Pairing code copied");

    // The list of the code has a row that stops syncing. It asks first,
    // and a stray Enter keeps syncing.
    let question = [
        ("Stop syncing on this machine", "the notes stay"),
        ("Keep syncing", ""),
    ]
    .map(|(label, detail)| (label.to_owned(), detail.to_owned()));
    ws.feed("<Space>,sync");
    until(&mut ws, "the row says the vault is in step", |ws| {
        sync_row(ws) == "In step"
    });
    ws.feed("<CR>stop<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    assert_eq!(rows(&ws), question);
    ws.feed("<CR>");
    assert_eq!(sync_row(&ws), "In step", "back at the settings, as it was");
    assert!(Config::file(dir.path()).exists());
    // So do Esc and `n`.
    ws.feed("<CR>stop<CR><Esc>");
    assert_eq!(sync_row(&ws), "In step");
    ws.feed("<CR>stop<CR>n");
    assert_eq!(sync_row(&ws), "In step");
    assert!(Config::file(dir.path()).exists());

    // Answered yes, it stops: the row says so, the key is forgotten here,
    // and the notes are as they were.
    ws.feed("<CR>stop<CR>y");
    assert_eq!(sync_row(&ws), "Off");
    assert_eq!(
        message(&ws),
        "Stopped syncing on this machine. The notes are as they were."
    );
    assert!(!Config::file(dir.path()).exists());
    assert!(!Config::state_dir(dir.path()).exists());
    assert_eq!(read(dir.path(), "index.md"), "# Index\n");
    assert_eq!(ws.tab().editor.text(), "# Index\n");
    // The row offers to start again.
    ws.feed("<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Sync));
    ws.feed("<Esc><Esc>");

    // Started again, it has another key; and the menu's key for stopping
    // asks the same question, over the note.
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
        "Stopped syncing on this machine. The notes are as they were."
    );

    ws.shutdown().unwrap();
    runtime.block_on(relay.shutdown());
}

#[test]
fn the_window_goes_on_working_while_the_relay_does_not_answer() {
    let dir = vault(&[("index.md", "# Index\n")]);
    let mut ws = open(&dir, "index.md", &Copied::default());
    // A relay that takes the connection and says nothing is waited for by
    // the vault's daemon for ten seconds, and by the command line for as
    // long. The window does not wait at all.
    let silent = silent_relay();
    let began = Instant::now();

    ws.feed("<Space>ys");
    ws.text_input(&silent);
    ws.feed("<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Pairing), "the code, at once");
    ws.feed("<Esc>");
    // It goes on taking keys: into the note, and round its lists.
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
    // Stopping does not wait on the relay either.
    ws.feed("<Space>yxy");
    assert_eq!(
        message(&ws),
        "Stopped syncing on this machine. The notes are as they were."
    );

    // Nor does joining: the vault that is open, by a code for that relay.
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
    // (The row may say for a moment how the vault stood when it was
    // stopped: the daemon has not been told of the joining yet.)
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
    // Esc goes back to the settings; Enter does too, with the code where
    // it can be pasted from.
    ws.feed("<Esc>");
    assert_eq!(sync_row(&ws), "In step");
    ws.feed("<CR><Down><CR>");
    assert_eq!(sync_row(&ws), "In step");
    assert_eq!(*copied.0.lock().unwrap(), pairing);
    assert_eq!(message(&ws), "Pairing code copied");
    ws.feed("<Esc>");
    // The menu's key lists it too, over the note.
    ws.feed("<Space>yc");
    assert_eq!(code_shown(&ws), pairing);
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));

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

    // An empty line is no relay's address, and starts nothing: a vault is
    // not started without a relay by leaving the address out.
    ws.feed("<Space>ys<CR>");
    assert_eq!(
        message(&ws),
        "That is not a relay's address: it is written host:port"
    );
    assert_eq!(asked(&ws).0, "Relay");
    assert_eq!(Config::load(dir.path()).unwrap(), None);
    ws.feed("<Esc>");

    // Asked for, it is: the first of the ways to sync a vault. Its key is
    // made, and its code is shown, which carries the key and no address.
    ws.feed("<Space>,sync<CR>");
    assert_eq!(rows(&ws)[0], ("Start nearby".to_owned(), String::new()));
    ws.feed("<CR>");
    let config = Config::load(dir.path()).unwrap().expect("settings");
    assert_eq!(config.relay, "");
    let (key, relay) = folio_sync::code::decode(&code_shown(&ws)).unwrap();
    assert_eq!((key, relay.as_str()), (config.key.clone(), ""));
    until(&mut ws, "starting says how the vault is synced", |ws| {
        message(ws).starts_with("Syncing as ")
    });
    assert!(
        message(&ws).contains("other machines on the same network"),
        "{}",
        message(&ws)
    );
    // The row says how it stands. (As the tests are run nothing is looked
    // for on the network, so nobody is found.)
    ws.feed("<Esc>");
    until(&mut ws, "the row says nobody is near", |ws| {
        sync_row(ws) == "No device nearby"
    });

    // It is not started twice, by the menu's key either: the code is
    // shown, and it is said how the vault syncs already.
    ws.feed("<Esc><Space>yn");
    assert_eq!(kind(&ws), Some(PickerKind::Pairing));
    assert_eq!(
        message(&ws),
        "This vault already syncs with its other machines on the same network"
    );
    assert_eq!(Config::load(dir.path()).unwrap(), Some(config));
    ws.shutdown().unwrap();
}
