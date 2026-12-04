//! The terminal, for real: a workspace with no screen opens one on a real
//! pseudo-terminal, with a small program standing in for the shell, and
//! what is typed, printed, scrolled and ended is looked at from outside.
//!
//! The stand-in is a Python script, so that it is the same on every system.
//! A machine without Python skips these tests rather than failing them.

use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Command, Options, Overlay, Session, Workspace, terminal::Colour};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

/// What is run in the terminal in place of a shell. It says `ready`, then
/// answers each line it is sent: with the line, or with what the line asks
/// for. Given a file's name, it is instead something that goes on running:
/// it writes a number to that file, one more each time, until it is ended.
const SHELL: &str = r#"
import os, subprocess, sys, threading, time

def beat(name):
    count = 0
    while True:
        count += 1
        with open(name, "w") as file:
            file.write(str(count))
        time.sleep(0.05)

if len(sys.argv) > 1:
    beat(sys.argv[1])

print("ready", flush=True)
while True:
    try:
        word = input().strip()
    except EOFError:
        break
    if word == "quit":
        break
    elif word == "\x1b":
        print("got Escape", flush=True)
    elif word == "size":
        size = os.get_terminal_size()
        print("size", size.lines, size.columns, flush=True)
    elif word == "red":
        print("\x1b[31mcrimson\x1b[0m", flush=True)
    elif word == "count":
        print("\n".join("row %d" % n for n in range(1, 201)), flush=True)
    elif word == "beat":
        threading.Thread(target=beat, args=("shell.txt",), daemon=True).start()
        print("beating", flush=True)
    elif word == "child":
        subprocess.Popen([sys.executable, sys.argv[0], "child.txt"])
        print("born", flush=True)
    else:
        print("got", word, flush=True)
"#;

/// The Python there is to start, if there is one.
fn python() -> Option<&'static str> {
    let programs: &[&str] = if cfg!(windows) {
        &["python", "py"]
    } else {
        &["python3", "python"]
    };
    programs.iter().copied().find(|program| {
        let ran = std::process::Command::new(program)
            .arg("--version")
            .output();
        ran.is_ok_and(|ran| ran.status.success())
    })
}

/// A vault whose terminal runs the stand-in, with a note open in it; or
/// nothing, where there is no Python to run it with.
fn workspace() -> Option<(TempDir, Workspace)> {
    let python = python()?;
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    fs::write(dir.path().join("note.md"), "# Note\n").unwrap();
    // The script is named as it is from the vault's folder: it is found
    // only by a shell that was started there.
    fs::write(dir.path().join("shell.py"), SHELL).unwrap();
    let settings = format!(r#"{{"shell": "{python} -u shell.py"}}"#);
    fs::write(dir.path().join(".folio/settings.json"), settings).unwrap();
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let workspace = Workspace::open(session, "note.md", options).unwrap();
    Some((dir, workspace))
}

/// Keep taking in what arrives until something is so.
fn wait(ws: &mut Workspace, what: &str, mut done: impl FnMut(&mut Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        ws.pump();
        if done(ws) {
            return;
        }
        let screen = ws.terminal().map(|terminal| terminal.text());
        let said = ws.tab().editor.message();
        assert!(
            Instant::now() < deadline,
            "waited too long until {what}; the screen holds {screen:?}, and {said:?} is said"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What the terminal's screen holds.
fn screen(ws: &Workspace) -> String {
    ws.terminal()
        .map_or(String::new(), |terminal| terminal.text())
}

/// Wait until the screen holds something.
fn wait_for(ws: &mut Workspace, text: &str) {
    wait(ws, &format!("the screen holds {text:?}"), |ws| {
        screen(ws).contains(text)
    });
}

/// Whether something that writes a number to a file, over and over, is
/// still doing so.
fn beating(file: &Path) -> bool {
    let read = || fs::read_to_string(file).unwrap_or_default();
    let before = read();
    std::thread::sleep(Duration::from_millis(600));
    read() != before
}

/// Wait for something that was beating to have stopped.
fn stopped(file: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if !beating(file) {
            return true;
        }
    }
    false
}

#[test]
fn a_shell_runs_in_the_terminal_and_has_every_key_until_it_is_left() {
    let Some((dir, mut ws)) = workspace() else {
        return;
    };
    assert!(ws.terminal().is_none() && !ws.in_terminal());

    // The command opens one, in the vault's folder, and gives it the keys.
    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    assert!(ws.view().terminal.is_some());
    wait_for(&mut ws, "ready");

    // What is typed is the shell's: letters, Space, which opens no menu,
    // and Esc, which leaves nothing.
    ws.feed("hello there<CR>");
    wait_for(&mut ws, "got hello there");
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.feed("<Esc><CR>");
    #[cfg(unix)]
    wait_for(&mut ws, "got Escape");
    assert!(ws.in_terminal());
    assert_eq!(
        ws.tab().editor.text(),
        "# Note\n",
        "none of it is the note's"
    );
    // (Backspace takes back what it took back, on the shell's own line.)
    ws.feed("one twx<BS>o<CR>");
    wait_for(&mut ws, "got one two");
    // Ctrl-W, which puts an agent's panel away, is the shell's here: it
    // takes back a word where the system has that, and is typed where it
    // has not.
    ws.feed("three fou<C-w>four<CR>");
    wait(&mut ws, "the line with Ctrl-W in it is answered", |ws| {
        let screen = screen(ws);
        let answered = |line: &str| line.starts_with("got three") && line.ends_with("four");
        screen.lines().any(answered)
    });
    assert!(ws.in_terminal() && ws.view().terminal.is_some());
    // What is committed whole by an input method is typed too.
    ws.text_input("caf\u{e9}");
    ws.feed("<CR>");
    wait_for(&mut ws, "got caf\u{e9}");

    // Each cell has the colours the program asked for.
    ws.feed("red<CR>");
    wait_for(&mut ws, "crimson");
    let terminal = ws.terminal().unwrap();
    let rows = (0..terminal.size().0).flat_map(|row| terminal.row(row));
    let coloured: Vec<_> = rows.filter(|run| run.text.contains("crimson")).collect();
    assert_eq!(coloured.len(), 1);
    assert_eq!(coloured[0].style.ink, Colour::Indexed(1));

    // The screen is as large as the window says there is room for, and the
    // program is told.
    assert_eq!(terminal.size(), (24, 80));
    assert!(ws.resize_terminal(10, 60));
    assert!(!ws.resize_terminal(10, 60), "the same size is no change");
    assert_eq!(ws.terminal().unwrap().size(), (10, 60));
    ws.feed("size<CR>");
    wait_for(&mut ws, "size 10 60");

    // What has gone off the top is gone back to, and typing is at the
    // latest again.
    ws.feed("count<CR>");
    wait_for(&mut ws, "row 200");
    ws.scroll_terminal(-30);
    assert_eq!(ws.terminal().unwrap().scrolled_back(), 30);
    let earlier = screen(&ws);
    let numbered = |line: &str| line.trim().strip_prefix("row ")?.parse::<u32>().ok();
    let seen: Vec<u32> = earlier.lines().filter_map(numbered).collect();
    assert!(
        !seen.is_empty() && seen.iter().all(|row| (150..195).contains(row)),
        "{earlier}"
    );
    ws.scroll_terminal(4);
    assert_eq!(ws.terminal().unwrap().scrolled_back(), 26);
    ws.feed("x<BS>");
    assert_eq!(ws.terminal().unwrap().scrolled_back(), 0);

    // Ctrl-\ and then Ctrl-N gives the keys back to the note, in Normal
    // mode; the terminal stays in sight, with its shell.
    ws.feed("<C-\\><C-n>");
    assert!(!ws.in_terminal());
    assert!(
        ws.view()
            .terminal
            .is_some_and(|terminal| !terminal.focused())
    );
    ws.feed("Goin the note<Esc>");
    assert_eq!(ws.tab().editor.text(), "# Note\nin the note\n");
    // The command gives them to the terminal again, and typing in the note
    // is left off; a click on the note takes them back, in Normal mode.
    ws.feed("ohalf");
    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());
    ws.feed("still here<CR>");
    wait_for(&mut ws, "got still here");
    ws.click(Some(0));
    assert!(!ws.in_terminal());
    ws.feed("x");
    assert_eq!(ws.tab().editor.text(), " Note\nin the note\nhalf\n");
    // And a click on the pane gives them to the terminal.
    ws.focus_terminal(true);
    assert!(ws.in_terminal());

    // While it has the keys the command puts it out of sight, and the shell
    // goes on running; so does Ctrl-W after Ctrl-\.
    ws.run_command(Command::Terminal);
    assert!(!ws.in_terminal() && ws.view().terminal.is_none());
    assert!(ws.terminal().is_some());
    ws.feed("<Esc><Space>wt");
    assert!(ws.in_terminal() && ws.view().terminal.is_some());
    ws.feed("back again<CR>");
    wait_for(&mut ws, "got back again");
    ws.feed("<C-\\><C-w>");
    assert!(!ws.in_terminal() && ws.view().terminal.is_none());
    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());

    // When the shell ends, the pane closes and the note has the keys; and
    // what the shell had started ends with it.
    ws.feed("child<CR>");
    wait_for(&mut ws, "born");
    let child = dir.path().join("child.txt");
    // (It is born before it is running: it has a Python to start first.)
    wait(&mut ws, "what the shell started is running", |_| {
        beating(&child)
    });
    ws.feed("quit<CR>");
    wait(&mut ws, "the terminal closes", |ws| ws.terminal().is_none());
    assert!(!ws.in_terminal() && ws.view().terminal.is_none());
    assert!(stopped(&child), "what ran in the shell went on without it");
    ws.feed("Goand after<Esc>");
    assert!(ws.tab().editor.text().ends_with("and after\n"));

    // Another can be opened after it.
    ws.feed("<Space>wt");
    wait_for(&mut ws, "ready");
    ws.shutdown().unwrap();
}

#[test]
fn a_terminal_under_two_panes_gives_the_keys_back_to_the_pane_that_had_them() {
    let Some((_dir, mut ws)) = workspace() else {
        return;
    };
    // Two notes side by side, the keys in the right-hand one.
    ws.feed(":vs other<CR><Esc><C-w>l");
    /// The note in the pane with the keys, the note in the other, and
    /// whether that other is to the left.
    fn panes(ws: &mut Workspace) -> (String, String, bool) {
        let view = ws.view();
        let other = view.other.as_ref().expect("the window is split");
        (view.path.to_owned(), other.path.to_owned(), other.left)
    }
    let keys_right = ("note.md".to_owned(), "other.md".to_owned(), true);
    let keys_left = ("other.md".to_owned(), "note.md".to_owned(), false);
    assert_eq!(panes(&mut ws), keys_right);

    // The terminal is asked for from the right-hand pane. It has every
    // key: Ctrl-W and a letter are the shell's, and no way to a pane.
    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    wait_for(&mut ws, "ready");
    ws.feed("<C-w>whello<CR>");
    wait_for(&mut ws, "whello");
    assert!(ws.in_terminal() && ws.view().terminal.is_some());
    assert_eq!(panes(&mut ws), keys_right, "the panes are as they were");

    // Ctrl-\ and Ctrl-N give the keys back to the pane that had them.
    ws.feed("<C-\\><C-n>");
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_right);
    ws.feed("Goon the right<Esc>");
    assert_eq!(ws.tab().editor.text(), "# Note\non the right\n");
    assert!(ws.view().terminal.is_some(), "and it is still in sight");

    // From the other pane it is the same: asked for there, the keys come
    // back there.
    ws.feed("<C-w>h");
    assert_eq!(panes(&mut ws), keys_left);
    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    ws.feed("from the left<CR>");
    wait_for(&mut ws, "got from the left");
    ws.feed("<C-\\><C-n>");
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_left);

    // A click in a pane takes the keys from the terminal: in the pane
    // that had them, which has them again;
    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());
    ws.click(Some(0));
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_left);
    // and in the other pane, which has them now.
    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());
    ws.other_pane();
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_right);
    ws.feed("gg0x");
    assert_eq!(ws.tab().editor.text(), " Note\non the right\n");

    // The terminal is neither pane's: closing one leaves it, and so does
    // closing the other's note.
    ws.feed("<C-w>c");
    assert!(!ws.is_split());
    assert!(ws.view().terminal.is_some());
    assert_eq!(ws.tab().path, "other.md");
    ws.feed(":vs note<CR><Space>q");
    assert!(!ws.is_split());
    assert!(ws.view().terminal.is_some());
    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    ws.feed("still here<CR>");
    wait_for(&mut ws, "got still here");
    ws.shutdown().unwrap();
}

#[test]
fn a_shell_and_what_runs_in_it_do_not_outlive_the_window() {
    let Some((dir, mut ws)) = workspace() else {
        return;
    };
    ws.feed("<Space>wt");
    wait_for(&mut ws, "ready");
    ws.feed("beat<CR>child<CR>");
    wait_for(&mut ws, "born");
    let (shell, child) = (dir.path().join("shell.txt"), dir.path().join("child.txt"));
    wait(&mut ws, "the shell and what it started are running", |_| {
        beating(&shell) && beating(&child)
    });

    ws.shutdown().unwrap();
    assert!(stopped(&shell), "the shell went on after the window");
    assert!(stopped(&child), "what ran in the shell went on after it");
}

#[test]
fn a_shell_is_ended_when_its_vault_is_left_for_another() {
    let Some((dir, mut ws)) = workspace() else {
        return;
    };
    let other = TempDir::new().unwrap();
    Vault::init(other.path()).unwrap();
    ws.feed("<Space>wt");
    wait_for(&mut ws, "ready");
    ws.feed("beat<CR>");
    wait_for(&mut ws, "beating");
    let shell = dir.path().join("shell.txt");
    assert!(beating(&shell));
    // (Hidden or not: it is the shell that is ended.)
    ws.run_command(Command::Terminal);

    ws.open_vault(other.path());
    assert!(ws.session().root() != dir.path());
    assert!(ws.terminal().is_none() && !ws.in_terminal());
    assert!(
        stopped(&shell),
        "the shell went on in a vault that was left"
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_shell_that_cannot_be_started_is_said_on_the_status_line() {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    fs::write(dir.path().join("note.md"), "# Note\n").unwrap();
    let settings = r#"{"shell": "no-such-shell-anywhere --flag"}"#;
    fs::write(dir.path().join(".folio/settings.json"), settings).unwrap();
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let mut ws = Workspace::open(session, "note.md", options).unwrap();
    ws.feed("<Space>wt");
    assert!(ws.terminal().is_none() && !ws.in_terminal());
    assert_eq!(
        ws.tab().editor.message(),
        Some("no-such-shell-anywhere was not found: is it on the PATH?")
    );
    // The note still has the keys.
    ws.feed("Gohere<Esc>");
    assert!(ws.tab().editor.text().ends_with("here\n"));
    ws.shutdown().unwrap();
}
