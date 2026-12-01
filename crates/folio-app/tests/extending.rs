//! What a vault adds to folio for itself: commands that run its own
//! programs, plugins that bring some, keys that do what it says, and the
//! colours of the window. Driven by keystrokes on a real vault.
//!
//! The commands here are small Python programs. A machine without Python
//! skips the tests that run them.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Options, Overlay, PickerKind, Session, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

fn vault(notes: &[(&str, &str)], settings: serde_json::Value) -> TempDir {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    for (path, text) in notes {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    fs::write(
        dir.path().join(".folio/settings.json"),
        settings.to_string(),
    )
    .unwrap();
    dir
}

fn open(dir: &TempDir, note: &str) -> Workspace {
    let session = Session::connect(dir.path(), "me").unwrap();
    let options = Options {
        actor: "me".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        // What the vault asks to run is allowed: these are about what its
        // commands and keys then do. (Whether it is allowed is `trust.rs`.)
        trust: folio_app::Trust::Given,
    };
    Workspace::open(session, note, options).unwrap()
}

fn python() -> Option<&'static str> {
    let programs: &[&'static str] = if cfg!(windows) {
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

/// Keep taking in what arrives until something is so.
fn wait(ws: &mut Workspace, what: &str, mut done: impl FnMut(&mut Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        ws.pump();
        if done(ws) {
            return;
        }
        assert!(Instant::now() < deadline, "waited too long until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait for the status line to say something other than that a command is
/// running, and give what it says.
fn said(ws: &mut Workspace) -> String {
    let running = |ws: &Workspace| {
        ws.tab()
            .editor
            .message()
            .is_some_and(|m| m.starts_with("Running"))
    };
    wait(ws, "the command finishes", |ws| !running(ws));
    ws.tab().editor.message().unwrap_or("").to_owned()
}

fn rows(ws: &Workspace) -> Vec<(String, String)> {
    match ws.overlay() {
        Overlay::Picker(picker) => picker
            .items
            .iter()
            .map(|item| (item.label.clone(), item.detail.clone()))
            .collect(),
        _ => panic!("no list is up"),
    }
}

#[test]
fn a_vault_has_commands_of_its_own() {
    let Some(python) = python() else {
        return;
    };
    let program = |code: &str| format!("{python} -c \"{code}\"");
    let settings = serde_json::json!({
        "commands": [
            {
                "name": "Shout",
                "key": "U",
                "run": program("import sys; print(sys.stdin.read().upper(), end='')"),
                "input": "selection",
                "output": "replace",
            },
            {
                "name": "Count",
                "key": "W",
                "run": program("import sys; print(len(sys.stdin.read().split()), 'words')"),
                "input": "note",
            },
            {
                "name": "Where",
                "run": program("import os; print(os.environ['FOLIO_NOTE'], os.environ['FOLIO_LINE'])"),
                "output": "append",
            },
            {
                "name": "Stamp",
                "run": program("print('[stamp]', end='')"),
                "output": "insert",
            },
            { "name": "Broken", "run": program("import sys; sys.exit('no good')") },
            { "name": "Missing", "run": "no-such-program-at-all --flag" },
            { "name": "", "run": "nothing" },
        ],
    });
    let dir = vault(&[("lab/note.md", "one two\nthree\n")], settings);
    let mut ws = open(&dir, "lab/note.md");

    // In the Space menu, on the key it asked for; and what it is given is
    // what is selected, or the cursor's line.
    ws.feed("<Space>U");
    assert_eq!(said(&mut ws), "Shout: done");
    assert_eq!(ws.tab().editor.text(), "ONE TWO\nthree\n");
    ws.feed("u");
    assert_eq!(
        ws.tab().editor.text(),
        "one two\nthree\n",
        "one step to undo"
    );
    ws.feed("Vj<Space>U");
    assert_eq!(said(&mut ws), "Shout: done");
    assert_eq!(ws.tab().editor.text(), "ONE TWO\nTHREE\n");
    ws.feed("<Esc>gg");

    // Given the whole note, and its answer said.
    ws.feed("<Space>W");
    assert_eq!(said(&mut ws), "Count: 3 words");
    assert_eq!(
        ws.tab().editor.text(),
        "ONE TWO\nTHREE\n",
        "nothing written"
    );

    // The rest are in the list of all commands, after those that come with
    // folio, each with the key it has.
    ws.feed("<Space>p");
    let listed = rows(&ws);
    let own: Vec<&(String, String)> = listed.iter().rev().take(6).rev().collect();
    let names: Vec<&str> = own.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["Shout", "Count", "Where", "Stamp", "Broken", "Missing"]
    );
    assert_eq!((own[0].1.as_str(), own[2].1.as_str()), ("Space U", ""));
    assert!(
        listed
            .iter()
            .any(|(name, keys)| name == "Find note" && keys == "Space f, Ctrl-P")
    );

    // It is told where it is; what it prints can go at the end of the note,
    ws.feed("where<CR>");
    assert_eq!(said(&mut ws), "Where: added to the end of the note");
    assert_eq!(ws.tab().editor.text(), "ONE TWO\nTHREE\nlab/note.md 1\n");
    // or in at the cursor.
    ws.feed("w<Space>pstamp<CR>");
    assert_eq!(said(&mut ws), "Stamp: put in at the cursor");
    assert!(
        ws.tab().editor.text().starts_with("ONE [stamp]TWO\n"),
        "{}",
        ws.tab().editor.text()
    );

    // One that fails says why, and one that is not there says so.
    ws.feed("<Space>pbroken<CR>");
    assert_eq!(said(&mut ws), "Broken failed: no good");
    ws.feed("<Space>pmissing<CR>");
    assert!(said(&mut ws).contains("no-such-program-at-all was not found"));
    ws.shutdown().unwrap();
}

#[test]
fn a_plugin_brings_commands_and_their_programs() {
    let Some(python) = python() else {
        return;
    };
    let dir = vault(&[("note.md", "some words here\n")], serde_json::json!({}));
    let plugin = dir.path().join(".folio/plugins/reverse");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("reverse.py"),
        "import sys\nprint(' '.join(reversed(sys.stdin.read().split())))\n",
    )
    .unwrap();
    let manifest = serde_json::json!({
        "name": "Reverse",
        "commands": [{
            "name": "Reverse words",
            "key": "V",
            "run": format!("{python} reverse.py"),
            "input": "selection",
            "output": "replace",
        }],
    });
    fs::write(plugin.join("plugin.json"), manifest.to_string()).unwrap();

    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>V");
    assert_eq!(said(&mut ws), "Reverse words: done");
    assert_eq!(ws.tab().editor.text(), "here words some\n");
    ws.shutdown().unwrap();
}

#[test]
fn keys_do_what_the_vault_says() {
    let settings = serde_json::json!({
        "keys": { "x": "find-note", "T": "trash", "z": "no-such-command" },
    });
    let dir = vault(&[("note.md", "- [ ] a task\n")], settings);
    let mut ws = open(&dir, "note.md");

    // `x` finds a note now, and no longer ticks a box.
    ws.feed("<Space>x");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Notes));
    assert_eq!(ws.tab().editor.text(), "- [ ] a task\n");
    ws.feed("<Esc><Space>");
    let Overlay::Menu(menu) = ws.overlay() else {
        panic!("no menu")
    };
    let shown: Vec<(&str, &str)> = menu
        .entries
        .iter()
        .map(|entry| (entry.key.as_str(), entry.label.as_str()))
        .collect();
    assert!(shown.contains(&("x", "Find note")));
    assert!(shown.contains(&("T", "Note: deleted notes")));
    assert!(!shown.iter().any(|(_, label)| *label == "Tick checkbox"));
    assert!(
        !shown.iter().any(|(key, _)| *key == "z"),
        "what means nothing is left out"
    );
    // What lost its key can still be found by name.
    ws.feed("<Esc><Space>ptick<CR>");
    assert_eq!(ws.tab().editor.text(), "- [x] a task\n");
    ws.feed("<Space>T");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Trash));
    ws.shutdown().unwrap();
}

#[test]
fn the_colours_of_the_window_are_chosen_in_the_settings() {
    let dir = vault(&[("note.md", "# Note\n")], serde_json::json!({}));
    fs::create_dir_all(dir.path().join(".folio/themes")).unwrap();
    fs::write(
        dir.path().join(".folio/themes/paper.json"),
        r##"{ "base": "light", "background": "#fbf7ee" }"##,
    )
    .unwrap();
    let mut ws = open(&dir, "note.md");
    assert_eq!(ws.view().theme.name, "dark");

    // The theme is the first thing on the page of settings.
    ws.feed("<Space>,<CR>");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Themes));
    let names: Vec<String> = rows(&ws).into_iter().map(|(name, _)| name).collect();
    // Those that come with folio, by the names they are known by; then
    // the vault's own.
    assert_eq!(
        names[..4],
        ["Dark", "Light", "Gruvbox Dark", "Gruvbox Light"]
    );
    assert!(names.contains(&"Nord".to_owned()) && names.contains(&"Dracula".to_owned()));
    assert_eq!(names.last().map(String::as_str), Some("paper"));
    // The one being looked at is shown before it is chosen, and leaving
    // without choosing leaves the colours as they were.
    ws.feed("<Down>");
    assert!(ws.view().theme.light);
    assert_eq!(ws.settings().theme, "dark");
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::Settings(_)));
    assert_eq!(ws.view().theme.name, "dark");
    ws.feed("<CR><Down><CR>");
    assert!(matches!(ws.overlay(), Overlay::Settings(_)));
    assert!(ws.view().theme.light && ws.view().theme.set.is_empty());
    // One that comes with its own colours has them all.
    ws.feed("<CR>nord<CR>");
    let view = ws.view();
    assert_eq!(
        (view.theme.name.as_str(), view.theme.light),
        ("nord", false)
    );
    assert_eq!(
        view.theme.set.get("background").map(String::as_str),
        Some("#2e3440")
    );
    // Left and Right on the row go from one to the next without the list.
    ws.feed("<Right>");
    assert_eq!(ws.settings().theme, "dracula");

    ws.feed("<CR>paper<CR><Esc>");
    let view = ws.view();
    assert_eq!(
        (view.theme.name.as_str(), view.theme.light),
        ("paper", true)
    );
    assert_eq!(
        view.theme.set.get("background").map(String::as_str),
        Some("#fbf7ee")
    );
    ws.shutdown().unwrap();

    // And it is the same the next time.
    let mut ws = open(&dir, "note.md");
    assert_eq!(ws.view().theme.name, "paper");
    ws.shutdown().unwrap();
}
