//! Tests of the terminal on a real pseudo-terminal, opened by a workspace with
//! no screen. A Python script replaces the shell: it behaves the same on every
//! system. The tests check typed input, printed output, scrolling and the end
//! of the shell. A test returns early if Python is missing.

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

/// Python script that replaces the shell in the terminal. It prints `ready`,
/// answers each line it receives, and can write a rising count to a named file.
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

/// Returns the name of a Python program that can be started, or `None`.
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

/// Returns a vault and a workspace with a note open, whose terminal runs the
/// stand-in shell, or `None` without Python.
fn workspace() -> Option<(TempDir, Workspace)> {
    let python = python()?;
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    fs::write(dir.path().join("note.md"), "# Note\n").unwrap();
    // The script path is relative to the vault folder: only a shell started
    // there finds it.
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

/// Waits until `done` returns true, and calls `pump` on each pass. Fails after
/// 60 seconds.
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

/// Returns the text of the terminal screen, or an empty string if no terminal
/// is open.
fn screen(ws: &Workspace) -> String {
    ws.terminal()
        .map_or(String::new(), |terminal| terminal.text())
}

/// Waits until the screen contains `text`.
fn wait_for(ws: &mut Workspace, text: &str) {
    wait(ws, &format!("the screen holds {text:?}"), |ws| {
        screen(ws).contains(text)
    });
}

/// Returns true if the content of `file` changes within 600 milliseconds.
fn beating(file: &Path) -> bool {
    let read = || fs::read_to_string(file).unwrap_or_default();
    let before = read();
    std::thread::sleep(Duration::from_millis(600));
    read() != before
}

/// Returns true if `file` stops changing within 8 seconds.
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

    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    assert!(ws.view().terminal.is_some());
    wait_for(&mut ws, "ready");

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
    ws.feed("one twx<BS>o<CR>");
    wait_for(&mut ws, "got one two");
    ws.feed("three fou<C-w>four<CR>");
    wait(&mut ws, "the line with Ctrl-W in it is answered", |ws| {
        let screen = screen(ws);
        let answered = |line: &str| line.starts_with("got three") && line.ends_with("four");
        screen.lines().any(answered)
    });
    assert!(ws.in_terminal() && ws.view().terminal.is_some());
    ws.text_input("caf\u{e9}");
    ws.feed("<CR>");
    wait_for(&mut ws, "got caf\u{e9}");

    ws.feed("red<CR>");
    wait_for(&mut ws, "crimson");
    let terminal = ws.terminal().unwrap();
    let rows = (0..terminal.size().0).flat_map(|row| terminal.row(row));
    let coloured: Vec<_> = rows.filter(|run| run.text.contains("crimson")).collect();
    assert_eq!(coloured.len(), 1);
    assert_eq!(coloured[0].style.ink, Colour::Indexed(1));

    assert_eq!(terminal.size(), (24, 80));
    assert!(ws.resize_terminal(10, 60));
    assert!(!ws.resize_terminal(10, 60), "the same size is no change");
    assert_eq!(ws.terminal().unwrap().size(), (10, 60));
    ws.feed("size<CR>");
    wait_for(&mut ws, "size 10 60");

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

    ws.feed("<C-\\><C-n>");
    assert!(!ws.in_terminal());
    assert!(
        ws.view()
            .terminal
            .is_some_and(|terminal| !terminal.focused())
    );
    ws.feed("Goin the note<Esc>");
    assert_eq!(ws.tab().editor.text(), "# Note\nin the note\n");
    ws.feed("ohalf");
    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());
    ws.feed("still here<CR>");
    wait_for(&mut ws, "got still here");
    ws.click(Some(0));
    assert!(!ws.in_terminal());
    ws.feed("x");
    assert_eq!(ws.tab().editor.text(), " Note\nin the note\nhalf\n");
    ws.focus_terminal(true);
    assert!(ws.in_terminal());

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

    ws.feed("child<CR>");
    wait_for(&mut ws, "born");
    let child = dir.path().join("child.txt");
    // The shell prints "born" before the child is running: the child must start
    // Python first.
    wait(&mut ws, "what the shell started is running", |_| {
        beating(&child)
    });
    ws.feed("quit<CR>");
    wait(&mut ws, "the terminal closes", |ws| ws.terminal().is_none());
    assert!(!ws.in_terminal() && ws.view().terminal.is_none());
    assert!(stopped(&child), "what ran in the shell went on without it");
    ws.feed("Goand after<Esc>");
    assert!(ws.tab().editor.text().ends_with("and after\n"));

    ws.feed("<Space>wt");
    wait_for(&mut ws, "ready");
    ws.shutdown().unwrap();
}

#[test]
fn a_terminal_under_two_panes_gives_the_keys_back_to_the_pane_that_had_them() {
    let Some((_dir, mut ws)) = workspace() else {
        return;
    };
    ws.feed(":vs other<CR><Esc><C-w>l");
    /// Returns the note paths, with the keys pane first, and true if the other
    /// pane is to the left.
    fn panes(ws: &mut Workspace) -> (String, String, bool) {
        let view = ws.view();
        let other = view.other.as_ref().expect("the window is split");
        (view.path.to_owned(), other.path.to_owned(), other.left)
    }
    let keys_right = ("note.md".to_owned(), "other.md".to_owned(), true);
    let keys_left = ("other.md".to_owned(), "note.md".to_owned(), false);
    assert_eq!(panes(&mut ws), keys_right);

    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    wait_for(&mut ws, "ready");
    ws.feed("<C-w>whello<CR>");
    wait_for(&mut ws, "whello");
    assert!(ws.in_terminal() && ws.view().terminal.is_some());
    assert_eq!(panes(&mut ws), keys_right, "the panes are as they were");

    ws.feed("<C-\\><C-n>");
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_right);
    ws.feed("Goon the right<Esc>");
    assert_eq!(ws.tab().editor.text(), "# Note\non the right\n");
    assert!(ws.view().terminal.is_some(), "and it is still in sight");

    ws.feed("<C-w>h");
    assert_eq!(panes(&mut ws), keys_left);
    ws.feed("<Space>wt");
    assert!(ws.in_terminal());
    ws.feed("from the left<CR>");
    wait_for(&mut ws, "got from the left");
    ws.feed("<C-\\><C-n>");
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_left);

    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());
    ws.click(Some(0));
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_left);
    ws.run_command(Command::Terminal);
    assert!(ws.in_terminal());
    ws.other_pane();
    assert!(!ws.in_terminal());
    assert_eq!(panes(&mut ws), keys_right);
    ws.feed("gg0x");
    assert_eq!(ws.tab().editor.text(), " Note\non the right\n");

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
        Some("folio cannot find no-such-shell-anywhere. Make sure that it is on the PATH.")
    );
    ws.feed("Gohere<Esc>");
    assert!(ws.tab().editor.text().ends_with("here\n"));
    ws.shutdown().unwrap();
}
