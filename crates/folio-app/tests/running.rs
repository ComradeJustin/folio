//! Running the code in a note, for real: these start Python (and Node, where
//! it is installed) and look at what ends up written in the note.
//!
//! A machine without an interpreter skips the tests that need it rather than
//! failing them.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Options, Session, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

fn workspace(note: &str) -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    // These are about code as folio runs it by itself, whether or not the
    // machine has Jupyter kernels: `kernels.rs` is about those.
    let settings = dir.path().join(".folio/settings.json");
    fs::write(settings, r#"{"kernels": false}"#).unwrap();
    fs::create_dir_all(dir.path().join("lab")).unwrap();
    fs::write(dir.path().join("lab/book.md"), note).unwrap();
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let workspace = Workspace::open(session, "lab/book.md", options).unwrap();
    (dir, workspace)
}

/// Type keys, then wait for whatever they set running to finish.
fn run(ws: &mut Workspace, keys: &str) -> String {
    ws.feed(keys);
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        ws.pump();
        if !ws.is_running() {
            return ws.tab().editor.text();
        }
        assert!(Instant::now() < deadline, "the code never finished");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether a run could not happen because the program for it is missing.
fn missing(text: &str) -> bool {
    text.contains("was not found") || text.contains("No module named")
}

#[test]
fn a_block_is_run_and_what_it_prints_goes_under_it() {
    let (_dir, mut ws) = workspace("# Lab\n\n```python\nprint(6 * 7)\n```\n\nAfter.\n");
    let text = run(&mut ws, "4G<Space>rr");
    if missing(&text) {
        return;
    }
    assert_eq!(
        text,
        "# Lab\n\n```python\nprint(6 * 7)\n```\n```output\n42\n```\n\nAfter.\n"
    );
    assert_eq!(
        ws.tab().editor.line_col().0,
        3,
        "the cursor stays where it was"
    );
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message.starts_with("Ran python"))
    );

    // Running it again replaces what was there, from anywhere in the block
    // or its output; and it is one step to undo.
    ws.feed("f6r7");
    let text = run(&mut ws, "3j<Space>rr");
    assert_eq!(
        text,
        "# Lab\n\n```python\nprint(7 * 7)\n```\n```output\n49\n```\n\nAfter.\n"
    );
    ws.feed("u");
    assert!(ws.tab().editor.text().contains("```output\n42\n```"));

    // A block that prints nothing loses its old output.
    ws.feed("4Gccpass<Esc>");
    let text = run(&mut ws, "<Space>rr");
    assert_eq!(text, "# Lab\n\n```python\npass\n```\n\nAfter.\n");

    // Where there is no code, nothing happens.
    ws.feed("G<Space>rr");
    assert!(!ws.is_running());
    assert_eq!(
        ws.tab().editor.message(),
        Some("There is no code block here")
    );
}

#[test]
fn blocks_of_python_share_what_they_define() {
    let note = "```python\nimport math\nradius = 2\n```\n\ntext\n\n```python\nround(math.pi * radius ** 2, 2)\n```\n";
    let (_dir, mut ws) = workspace(note);
    if missing(&run(&mut ws, "gg<Space>rr")) {
        return;
    }
    // The value of a block's last line is shown, as at a prompt.
    let text = run(&mut ws, "G<Space>rr");
    assert!(text.ends_with("```\n```output\n12.57\n```\n"), "{text}");

    // An error is output too, and the session lives on past it.
    ws.feed("Go<CR>```python<CR>1 / 0<CR>```<Esc>");
    let text = run(&mut ws, "k<Space>rr");
    assert!(
        text.contains("ZeroDivisionError: division by zero"),
        "{text}"
    );
    assert!(
        !text.contains("exec(compile"),
        "our own lines are not in the traceback: {text}"
    );
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message.contains("did not finish cleanly"))
    );
    ws.feed("ggjjoradius += 1<Esc>");
    assert!(run(&mut ws, "<Space>rr").contains("radius = 2\nradius += 1\n```"));
    let text = run(&mut ws, "10G<Space>rr");
    assert!(text.contains("```output\n28.27\n```"), "{text}");
}

#[test]
fn a_whole_note_is_run_from_the_top() {
    let note = "```python\ntotal = 1\n```\n```python\ntotal += 41\nprint(total)\n```\n\n```text\nnot code\n```\n```python\nprint(total * 2)\n```\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "<Space>ra");
    if missing(&text) {
        return;
    }
    // Each ran in turn, the later ones seeing what the earlier ones did.
    let expected = "```python\ntotal = 1\n```\n```python\ntotal += 41\nprint(total)\n```\n```output\n42\n```\n\n```text\nnot code\n```\n```python\nprint(total * 2)\n```\n```output\n84\n```\n";
    assert_eq!(text, expected);
}

#[test]
fn figures_are_saved_in_the_vault_and_shown_under_the_block() {
    let note = "```python\nimport matplotlib.pyplot as plt\nplt.plot([1, 4, 9])\nplt.show()\n```\n";
    let (dir, mut ws) = workspace(note);
    let text = run(&mut ws, "<Space>rr");
    if missing(&text) {
        return;
    }
    // The note is in a folder; the picture is in the vault's assets.
    let link = text
        .lines()
        .find(|line| line.starts_with("![output]("))
        .unwrap_or_else(|| panic!("no picture in:\n{text}"));
    assert!(
        link.starts_with("![output](../assets/run-") && link.ends_with(".png)"),
        "{link}"
    );
    let saved = dir.path().join("assets").read_dir().unwrap().count();
    assert_eq!(saved, 1);
    assert!(
        !text.contains("non-interactive"),
        "showing a figure is not something to warn about: {text}"
    );

    // Run again, the same figure is the same file and the same link.
    assert_eq!(run(&mut ws, "<Space>rr"), text);
    assert_eq!(dir.path().join("assets").read_dir().unwrap().count(), 1);
}

#[test]
fn running_code_can_be_stopped() {
    let note = "```python\nimport time\nprint('started', flush=True)\ntime.sleep(600)\n```\n";
    let (_dir, mut ws) = workspace(note);
    ws.feed("<Space>rr");
    if !ws.is_running() {
        return;
    }
    assert_eq!(ws.view().running, Some("python"));
    // A second run has to wait for the first.
    ws.feed("<Space>rr");
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message.contains("still running"))
    );

    std::thread::sleep(Duration::from_millis(1500));
    let started = Instant::now();
    let text = run(&mut ws, "<Space>rs");
    if missing(&text) {
        return;
    }
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(text.contains("the Python session ended"), "{text}");
    assert!(ws.view().running.is_none());

    // The next run starts a new session.
    ws.feed("ggjdGoprint('again')<Esc>");
    ws.feed("o```<Esc>");
    let text = run(&mut ws, "k<Space>rr");
    assert!(text.contains("```output\nagain\n```"), "{text}");
}

#[test]
fn other_languages_run_a_block_at_a_time() {
    let note = "```js\nconsole.log([1, 2, 3].map(n => n * 2).join(' '))\n```\n\n```cobol\nDISPLAY 'HI'.\n```\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "<Space>rr");
    if !missing(&text) {
        assert!(text.starts_with("```js\nconsole.log([1, 2, 3].map(n => n * 2).join(' '))\n```\n```output\n2 4 6\n```\n"), "{text}");
    }
    // A language nothing is known to run says so, and nothing is written.
    let before = ws.tab().editor.text();
    ws.feed("G<Space>rr");
    assert_eq!(ws.tab().editor.message(), Some("Nothing here runs cobol"));
    assert_eq!(ws.tab().editor.text(), before);
}

/// Whether a program can be run at all here.
fn have(program: &str, arg: &str) -> bool {
    let ran = std::process::Command::new(program).arg(arg).output();
    ran.is_ok_and(|ran| ran.status.success())
}

#[test]
fn blocks_of_javascript_share_what_they_define() {
    if !have("node", "--version") {
        return;
    }
    let note = "```js\nconst rate = 3;\nfunction twice(n) { return n * 2 }\n```\n\ntext\n\n```js\nconsole.log(twice(rate))\nrate + 1\n```\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "gg<Space>rr");
    assert!(!missing(&text), "{text}");
    // What the first block defined is there for the second; and the value
    // of a block's last line is shown, as at a prompt.
    let text = run(&mut ws, "G<Space>rr");
    assert!(text.ends_with("```\n```output\n6\n4\n```\n"), "{text}");
    // A block can be run again without tripping over what it declared.
    let text = run(&mut ws, "gg<Space>rr");
    assert!(!text.contains("already been declared"), "{text}");

    // An error is output, without the lines of what ran it, and the
    // session lives on past it.
    ws.feed("Go<CR>```js<CR>nothing.here<CR>```<Esc>");
    let text = run(&mut ws, "k<Space>rr");
    assert!(
        text.contains("ReferenceError: nothing is not defined"),
        "{text}"
    );
    assert!(!text.contains("node:"), "{text}");
    ws.feed("Go<CR>```js<CR>rate * 10<CR>```<Esc>");
    let text = run(&mut ws, "k<Space>rr");
    assert!(text.ends_with("```output\n30\n```\n"), "{text}");
    ws.shutdown().unwrap();
}

#[test]
fn blocks_of_shell_share_what_they_set() {
    // (A `bash` that is only the way into a Linux that is not installed
    // answers `--version` with an error, and is no shell to run.)
    if !have("bash", "--version") {
        return;
    }
    let note = "```bash\nname=folio\ngreet() { echo \"hello $1\"; }\n```\n\ntext\n\n```bash\ngreet $name\n```\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "gg<Space>rr");
    assert!(!missing(&text), "{text}");
    let text = run(&mut ws, "G<Space>rr");
    assert!(
        text.ends_with("```\n```output\nhello folio\n```\n"),
        "{text}"
    );
    // A command that fails says so, and the shell is still there after.
    ws.feed("Go<CR>```bash<CR>ls /no/such/place<CR>```<Esc>");
    let text = run(&mut ws, "k<Space>rr");
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message.contains("did not finish cleanly")),
        "{text}"
    );
    ws.feed("Go<CR>```bash<CR>echo $name again<CR>```<Esc>");
    let text = run(&mut ws, "k<Space>rr");
    assert!(text.ends_with("```output\nfolio again\n```\n"), "{text}");
    ws.shutdown().unwrap();
}

#[test]
fn what_is_running_is_stopped_when_the_window_goes() {
    // Code that takes its time, and then leaves a file to show it got
    // to the end.
    let note = "# Lab\n\n```python\nimport time\ntime.sleep(4)\nopen('late.txt', 'w').write('still going')\n```\n";
    let (dir, mut ws) = workspace(note);
    ws.feed("4G<Space>rr");
    std::thread::sleep(Duration::from_millis(1500));
    ws.pump();
    // (Where there is no Python it has stopped already, saying so.)
    if !ws.is_running() {
        return;
    }
    ws.shutdown().unwrap();
    std::thread::sleep(Duration::from_millis(4500));
    assert!(
        !dir.path().join("lab/late.txt").exists(),
        "the code went on running after the window had gone"
    );
}
