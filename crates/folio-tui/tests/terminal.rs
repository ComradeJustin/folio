//! `folio-tui` itself, run in a terminal: a pseudo-terminal of the test's
//! own, so that nobody's keyboard is taken, with what the program writes
//! read by a terminal emulator and keys typed into it.

use std::{
    fs,
    io::{Read, Write},
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

use folio_core::Vault;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tempfile::TempDir;

/// The program in a terminal 90 cells by 30, and what that terminal shows.
struct Run {
    shown: vt100::Parser,
    /// Everything the program has written, as it wrote it.
    written: Vec<u8>,
    /// How much of that has been looked through for questions.
    answered: usize,
    arriving: Receiver<Vec<u8>>,
    keys: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
}

/// What a terminal is asked, and what this one says to each: where its
/// cursor is, what kind of terminal it is (one that draws sixels), and
/// how many pixels a cell is.
const ANSWERS: [(&[u8], &[u8]); 3] = [
    (b"\x1b[6n", b"\x1b[1;1R"),
    (b"\x1b[c", b"\x1b[?62;4c"),
    (b"\x1b[16t", b"\x1b[6;18;9t"),
];

impl Run {
    fn start(dir: &TempDir, arguments: &[&str]) -> Run {
        let size = PtySize {
            rows: 30,
            cols: 90,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = native_pty_system().openpty(size).unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_folio-tui"));
        command.args(arguments);
        command.cwd(dir.path().join("vault"));
        // Its list of vaults, and what it warns of, are kept in a folder of
        // the test's own.
        command.env("FOLIO_CONFIG_DIR", dir.path().join("config"));
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let keys = pair.master.take_writer().unwrap();
        let (read, arriving) = channel();
        std::thread::spawn(move || {
            let mut piece = [0u8; 4096];
            while let Ok(count @ 1..) = reader.read(&mut piece) {
                if read.send(piece[..count].to_vec()).is_err() {
                    break;
                }
            }
        });
        Run {
            shown: vt100::Parser::new(cells(30), cells(90), 0),
            written: Vec::new(),
            answered: 0,
            arriving,
            keys,
            child,
            _master: pair.master,
        }
    }

    /// Take in what the program has written, for a moment, answering what
    /// it asks of the terminal.
    fn read(&mut self, wait: Duration) {
        let Ok(piece) = self.arriving.recv_timeout(wait) else {
            return;
        };
        self.shown.process(&piece);
        self.written.extend(piece);
        for (question, answer) in ANSWERS {
            let from = self.answered.saturating_sub(question.len());
            let asked = self.written[from..]
                .windows(question.len())
                .filter(|window| *window == question)
                .count();
            for _ in 0..asked {
                self.keys.write_all(answer).unwrap();
            }
        }
        self.keys.flush().unwrap();
        // (A question may be cut in two by where a piece ends: the end of
        // this piece is looked at again with the next.)
        self.answered = self.written.len().saturating_sub(2);
    }

    /// What the screen shows: its rows, a line each.
    fn screen(&self) -> String {
        let rows: Vec<String> = self.shown.screen().rows(0, 90).collect();
        rows.join("\n")
    }

    /// Go on reading until the screen shows something.
    fn until(&mut self, what: &str, shows: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let screen = self.screen();
            if shows(&screen) {
                return screen;
            }
            assert!(
                Instant::now() < deadline,
                "waited too long until {what}; the screen is:\n{screen}"
            );
            self.read(Duration::from_millis(50));
        }
    }

    /// Go on reading until the terminal is in some state.
    fn until_it(&mut self, what: &str, is: impl Fn(&vt100::Screen) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !is(self.shown.screen()) {
            assert!(Instant::now() < deadline, "waited too long until {what}");
            self.read(Duration::from_millis(50));
        }
    }

    fn type_keys(&mut self, keys: &str) {
        self.keys.write_all(keys.as_bytes()).unwrap();
        self.keys.flush().unwrap();
    }

    /// Wait for the program to end, reading what it writes on its way out.
    /// Whether it ended well.
    fn ended(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.read(Duration::from_millis(50));
            if let Ok(Some(status)) = self.child.try_wait() {
                // (And whatever it wrote last.)
                for _ in 0..10 {
                    self.read(Duration::from_millis(50));
                }
                return status.success();
            }
            assert!(Instant::now() < deadline, "the program did not end");
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// So many rows or columns, as the terminal emulator counts them.
fn cells(count: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(count).expect("more than none")
}

/// A folder with a vault in it, holding one note.
fn vault(text: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("vault");
    fs::create_dir_all(&root).unwrap();
    Vault::init(&root).unwrap();
    fs::write(root.join("note.md"), text).unwrap();
    dir
}

/// How often one stretch of bytes is in another.
fn count(bytes: &[u8], wanted: &[u8]) -> usize {
    bytes
        .windows(wanted.len())
        .filter(|window| *window == wanted)
        .count()
}

#[test]
fn it_starts_draws_takes_keys_and_gives_the_terminal_back() {
    let dir = vault("# In a terminal\n\nSome **bold** text.\n\n- [ ] a task\n\n$$\nx^2\n$$\n");
    let mut run = Run::start(&dir, &["note.md"]);

    // It takes the terminal over and draws the note, rendered, with the
    // status line along the foot.
    let screen = run.until("the note is drawn", |screen| {
        screen.contains("NORMAL") && screen.contains("Some bold text.")
    });
    assert!(screen.contains("# In a terminal"), "{screen}");
    assert!(screen.contains("\u{25a1}  a task"), "{screen}");
    assert!(screen.lines().last().unwrap().contains("note.md"));
    assert!(run.shown.screen().alternate_screen());
    // The cursor is the terminal's own, on the note's first character.
    // (It is out of sight while a frame is written, and put back after.)
    let at = screen.lines().next().unwrap().find('#').unwrap();
    run.until_it("the cursor is on the note", |screen| {
        !screen.hide_cursor() && screen.cursor_position() == (0, at as u16)
    });

    // A click puts the cursor where it is: on a word of the third line,
    // which is then shown as it is written. (The terminal says where the
    // pointer is counting from one.)
    let row = screen
        .lines()
        .position(|line| line.contains("Some bold text."));
    let row = row.expect("the line on screen");
    let column = screen.lines().nth(row).unwrap().find("bold").unwrap();
    let (x, y) = (column + 1, row + 1);
    run.type_keys(&format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m"));
    let screen = run.until("the click has landed", |screen| {
        screen.contains("Some **bold** text.")
    });
    assert!(screen.lines().last().unwrap().contains("3:8"), "{screen}");

    // Keys are typed into the note: a line opened under that one, text on
    // it, and back to Normal mode.
    run.type_keys("otyped here");
    run.until("the mode is said", |screen| screen.contains("INSERT"));
    run.type_keys("\x1b");
    let screen = run.until("what was typed is drawn", |screen| {
        screen.contains("typed here") && screen.contains("NORMAL")
    });
    // (The first line is rendered now that the cursor has left it.)
    assert!(!screen.contains("# In a terminal") && screen.contains("In a terminal"));

    // The Space menu comes up over it and goes again.
    run.type_keys(" ");
    run.until("the menu is up", |screen| screen.contains("Find note"));
    run.type_keys("\x1b");
    run.until("the menu has gone", |screen| !screen.contains("Find note"));

    // What was typed is written to the note's file, and `:q` ends it.
    run.type_keys(":w\r");
    let file = dir.path().join("vault/note.md");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fs::read_to_string(&file).unwrap().contains("typed here") {
        assert!(Instant::now() < deadline, "the note was not written");
        run.read(Duration::from_millis(50));
    }
    // (And nothing else was: what the terminal answered when it was asked
    // what it can do was not taken for typing.)
    let wrote = fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
    assert_eq!(
        wrote,
        "# In a terminal\n\nSome **bold** text.\ntyped here\n\n- [ ] a task\n\n$$\nx^2\n$$\n"
    );
    run.type_keys(":q\r");
    assert!(run.ended(), "it ended badly");

    // The terminal is as it was found: its own screen back, the cursor in
    // sight, and nothing asked of it that was not taken back.
    let screen = run.shown.screen();
    assert!(
        !screen.alternate_screen(),
        "the screen it took was not given back"
    );
    assert!(!screen.hide_cursor(), "the cursor was left out of sight");
    assert_eq!(
        screen.mouse_protocol_mode(),
        vt100::MouseProtocolMode::None,
        "the mouse was left reported"
    );
    assert!(!screen.bracketed_paste());
    let took = count(&run.written, b"\x1b[?1049h");
    assert_eq!((took, count(&run.written, b"\x1b[?1049l")), (1, 1));
    assert!(!run.screen().contains("NORMAL"));
}

#[test]
fn a_run_with_no_terminal_says_so_and_draws_nothing() {
    let dir = vault("# Note\n");
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_folio-tui"))
        .arg("note.md")
        .current_dir(dir.path().join("vault"))
        .env("FOLIO_CONFIG_DIR", dir.path().join("config"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!ran.status.success());
    assert!(ran.stdout.is_empty());
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(said.contains("not a terminal"), "{said}");
}

#[test]
fn a_frame_can_be_written_down_without_a_terminal() {
    let dir = vault("# Note\n\nEnergy is $E = mc^2$ here.\n\nlast\n");
    let out = dir.path().join("frames/shot");
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_folio-tui"))
        .args(["--dump", out.to_str().unwrap(), "--size", "60x12"])
        .args(["--live", "--keys", "G", "note.md"])
        .current_dir(dir.path().join("vault"))
        .env("FOLIO_CONFIG_DIR", dir.path().join("config"))
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    // The characters: a line to a row.
    let text = fs::read_to_string(dir.path().join("frames/shot.txt")).unwrap();
    let rows: Vec<&str> = text.lines().collect();
    assert_eq!(rows.len(), 12);
    assert!(
        rows[0].ends_with("Note") && rows[11].contains("NORMAL"),
        "{text}"
    );
    assert!(text.contains("Energy is") && !text.contains('$'), "{text}");
    // What a terminal would have been written: all of the frame, and the
    // math as a picture, by the kitty protocol unless told otherwise.
    let ansi = fs::read(dir.path().join("frames/shot.ansi")).unwrap();
    assert!(ansi.starts_with(b"\x1b[?2026h") && ansi.ends_with(b"\x1b[?2026l"));
    assert_eq!(count(&ansi, b"\x1b_Ga=t,"), 1);
    assert_eq!(count(&ansi, "Energy".as_bytes()), 1);
    // And a picture of it: ten pixels by twenty to a cell.
    let picture = fs::File::open(dir.path().join("frames/shot.png")).unwrap();
    let reader = png::Decoder::new(std::io::BufReader::new(picture))
        .read_info()
        .unwrap();
    assert_eq!((reader.info().width, reader.info().height), (600, 240));
}
