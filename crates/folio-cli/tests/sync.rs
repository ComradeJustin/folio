//! `folio relay` and `folio sync`, as they are typed: the real program,
//! run as separate processes, as on separate machines.

use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use tempfile::TempDir;

/// A process that is ended when the test is.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start a relay on a port of its choosing. Returns it and where it is.
fn relay(data: &Path) -> (Running, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_folio"))
        .args(["relay", "--listen", "127.0.0.1:0", "--data"])
        .arg(data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Running(child), address.trim().to_owned())
}

/// Run a command to its end: whether it succeeded, what it printed, and
/// what it said beside.
fn folio(args: &[&str]) -> (bool, String, String) {
    let ran = Command::new(env!("CARGO_BIN_EXE_folio"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (ran.status.success(), text(&ran.stdout), text(&ran.stderr))
}

/// Run a vault's daemon, as a machine that is switched on has one, and
/// wait until it answers.
fn daemon(vault: &str) -> Running {
    let child = Command::new(env!("CARGO_BIN_EXE_folio"))
        .args(["--vault", vault, "daemon"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let running = Running(child);
    eventually("the daemon answers", || folio(&["--vault", vault, "ls"]).0);
    running
}

fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(30) {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting until {what}");
}

#[test]
fn a_vault_is_started_joined_and_stopped_from_the_command_line() {
    let dirs = TempDir::new().unwrap();
    let path = |name: &str| dirs.path().join(name).to_string_lossy().into_owned();
    let (first, second) = (path("first"), path("second"));
    let (_relay, address) = relay(&dirs.path().join("relay"));

    assert!(folio(&["init", &first]).0);
    fs::write(
        Path::new(&first).join("hello.md"),
        "hello from the first machine\n\n![](assets/dot.png)\n",
    )
    .unwrap();
    fs::create_dir_all(Path::new(&first).join("assets")).unwrap();
    fs::write(Path::new(&first).join("assets/dot.png"), b"a dot").unwrap();
    let (_, said, _) = folio(&["--vault", &first, "sync", "status"]);
    assert_eq!(said, "Sync: off\n");
    let (ok, _, why) = folio(&["--vault", &first, "sync", "code"]);
    assert!(!ok && why.contains("not synced"), "{why}");

    // Started: the code is printed, alone, and the vault is sent.
    let started = ["--vault", &first, "sync", "start", "--relay", &address];
    let (ok, code, said) = folio(&[&started[..], &["--name", "first"]].concat());
    assert!(ok, "{said}");
    assert!(said.contains("In step"), "{said}");
    let code = code.trim().to_owned();
    assert!(
        code.len() > 60
            && code
                .split('-')
                .all(|group| !group.is_empty() && group.len() <= 5),
        "{code}"
    );
    let (key, relay) = folio_sync::code::decode(&code).unwrap();
    assert_eq!(relay, address);
    // The code is the one it prints again when asked, and is not made
    // anew by starting twice.
    assert_eq!(folio(&["--vault", &first, "sync", "code"]).1.trim(), code);
    let (ok, _, why) = folio(&started);
    assert!(!ok && why.contains("already syncs"), "{why}");
    // What is kept is the key, for the user alone where the system has a
    // way to say so.
    let kept = fs::read_to_string(Path::new(&first).join(".folio/sync.json")).unwrap();
    assert!(kept.contains(&key.to_hex()) && kept.contains("\"first\""));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = Path::new(&first).join(".folio/sync.json");
        let mode = fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Nothing that is started says the key, or the code, beside the code.
    assert!(!said.contains(&key.to_hex()) && !said.contains(&code));

    // A code that was mistyped is caught before anything is made.
    let mut mistyped = code.clone().into_bytes();
    mistyped[7] = if mistyped[7] == b'7' { b'8' } else { b'7' };
    let mistyped = String::from_utf8(mistyped).unwrap();
    let third = path("third");
    let (ok, _, why) = folio(&["sync", "join", &mistyped, &third]);
    assert!(!ok && why.contains("not a pairing code"), "{why}");
    assert!(!Path::new(&third).exists());
    // A code for a relay that is not there joins nothing, and leaves no
    // key behind.
    let nowhere = folio_sync::code::encode(&key, "127.0.0.1:1");
    let (ok, _, why) = folio(&["sync", "join", &nowhere, &third]);
    assert!(!ok && why.contains("was not reached"), "{why}");
    assert!(!Path::new(&third).join(".folio/sync.json").exists());

    // Joined, in a folder that is made for it: typed loosely, as a code
    // read off a screen might be.
    let loosely = code.to_lowercase().replace('0', "o");
    let (ok, _, said) = folio(&["sync", "join", &loosely, &second, "--name", "second"]);
    assert!(ok, "{said}");
    assert!(said.contains("Joined as second"), "{said}");
    assert_eq!(
        fs::read_to_string(Path::new(&second).join("hello.md")).unwrap(),
        "hello from the first machine\n\n![](assets/dot.png)\n"
    );
    assert_eq!(
        fs::read(Path::new(&second).join("assets/dot.png")).unwrap(),
        b"a dot"
    );
    let (_, said, _) = folio(&["--vault", &second, "sync", "status"]);
    assert!(
        said.starts_with("Sync: the vault's daemon is not running\n"),
        "{said}"
    );
    assert!(said.contains(&format!("relay    {address}\n")), "{said}");
    assert!(
        said.contains("device   second\n") && said.contains("in step  20"),
        "{said}"
    );

    // With both machines switched on, what is written on one is on the
    // other, and its history there says which machine wrote it.
    {
        let (_one, _two) = (daemon(&first), daemon(&second));
        let append = ["--vault", &first, "--as", "ana", "append", "hello.md"];
        assert!(folio(&[&append[..], &["- added on the first\n"]].concat()).0);
        eventually("the second machine has the line", || {
            let text = fs::read_to_string(Path::new(&second).join("hello.md"));
            text.is_ok_and(|text| text.ends_with("- added on the first\n"))
        });
        let (_, log, _) = folio(&["--vault", &second, "log", "hello.md"]);
        assert!(log.lines().next().unwrap().contains(" first "), "{log}");
        let (_, log, _) = folio(&["--vault", &first, "log", "hello.md"]);
        assert!(log.lines().next().unwrap().contains(" ana "), "{log}");
        eventually("the second says it is in step", || {
            folio(&["--vault", &second, "sync", "status"])
                .1
                .starts_with("Sync: in step\n")
        });

        // Stopped while its daemon runs: the daemon is told.
        let (ok, said, _) = folio(&["--vault", &second, "sync", "stop"]);
        assert!(ok && said.contains("The notes are as they were"), "{said}");
        assert_eq!(
            folio(&["--vault", &second, "sync", "status"]).1,
            "Sync: off\n"
        );
        assert!(!Path::new(&second).join(".folio/sync.json").exists());
        assert!(!Path::new(&second).join(".folio/sync").exists());
        assert!(Path::new(&second).join("hello.md").exists());
        let (_, said, _) = folio(&["--vault", &second, "sync", "stop"]);
        assert_eq!(said, "This vault was not synced.\n");
    }

    // The relay kept none of it readable.
    for entry in walk(&dirs.path().join("relay")) {
        let bytes = fs::read(&entry).unwrap();
        for plain in ["hello", "first machine", "added on", "dot.png", "ana"] {
            let plain = plain.as_bytes();
            assert!(
                !bytes.windows(plain.len()).any(|window| window == plain),
                "{} holds {:?}",
                entry.display(),
                String::from_utf8_lossy(plain)
            );
        }
    }
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        match entry.file_type().unwrap().is_dir() {
            true => found.extend(walk(&entry.path())),
            false => found.push(entry.path()),
        }
    }
    found
}

#[test]
fn a_relays_address_is_checked_where_it_is_typed() {
    let dir = TempDir::new().unwrap();
    let vault = dir.path().to_string_lossy().into_owned();
    assert!(folio(&["init", &vault]).0);
    for wrong in ["relay.example.org", "host:port", ":7878", ""] {
        let (ok, _, why) = folio(&["--vault", &vault, "sync", "start", "--relay", wrong]);
        assert!(!ok && why.contains("HOST:PORT"), "{wrong:?}: {why}");
        assert!(!dir.path().join(".folio/sync.json").exists());
    }
    // With none given at all the vault is started without a relay: its
    // code is printed, and it is said how it is synced.
    let (ok, code, said) = folio(&["--vault", &vault, "sync", "start", "--name", "desk"]);
    assert!(ok, "{said}");
    assert!(
        said.contains("Syncing as desk with this vault's other machines on the same network"),
        "{said}"
    );
    let (_, relay) = folio_sync::code::decode(code.trim()).unwrap();
    assert_eq!(relay, "");
    // How it stands is said without a relay to name. (As the tests are
    // run, nothing is looked for on the network.)
    let (ok, status, _) = folio(&["--vault", &vault, "sync", "status"]);
    assert!(ok && status.contains("device   desk"), "{status}");
    assert!(!status.contains("relay"), "{status}");
    // And a folder that is no vault is not made one by starting.
    let other = TempDir::new().unwrap();
    let folder = other.path().to_string_lossy().into_owned();
    let (ok, _, why) = folio(&["--vault", &folder, "sync", "start", "--relay", "host:1"]);
    assert!(!ok && why.contains("not a vault"), "{why}");
}
