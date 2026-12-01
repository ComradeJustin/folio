//! Whether what a vault asks to run is allowed: asked of whoever opens it,
//! kept with what is theirs, and none of it used until then. Driven by
//! keystrokes on real vaults, with no screen.
//!
//! What a vault would run here is a small Python program that leaves a file
//! behind it, to say that it ran. A machine without Python skips the tests
//! that would run one.
//!
//! No test here opens an agent's panel while the vault's own agent is not
//! in force: the agent that was started would be one of those folio comes
//! with, and a real one.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use folio_app::{
    Options, Overlay, Picker, PickerKind, Session, Trust, Workspace,
    agent::Spec,
    page::Control,
    talk::Status,
    trust::{Record, Standing},
};
use folio_core::Vault;
use folio_editor::Keymap;
use serde_json::{Value, json};
use tempfile::TempDir;

/// A program that leaves a file beside itself, called what it is told.
const MARK: &str = "import os, sys\n\
    here = os.path.dirname(os.path.abspath(__file__))\n\
    open(os.path.join(here, sys.argv[1]), 'w').write('ran')\n";

fn vault(notes: &[(&str, &str)], settings: &Value) -> TempDir {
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

/// A vault opened as a window opens it: whoever is at it is asked, and
/// what they answer is kept in a folder of their own, with their settings.
fn open(root: &Path, own: &Path, note: &str) -> Workspace {
    let session = Session::connect(root, "me").unwrap();
    let options = Options {
        actor: "me".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: Some(own.to_path_buf()),
        trust: Trust::Asked(Some(Record::in_folder(own))),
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

/// Wait for a command of the vault's that was set going to have left its
/// mark, and to have finished: its program has then let go of the file.
fn has_run(ws: &mut Workspace, mark: &Path) {
    let running = |ws: &Workspace| {
        let said = ws.tab().editor.message();
        said.is_some_and(|said| said.starts_with("Running"))
    };
    wait(ws, "the command has run", |ws| {
        mark.exists() && !running(ws)
    });
}

/// Give anything that was set going the time to have left its mark.
fn quiet(ws: &mut Workspace) {
    let until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < until {
        ws.pump();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The list of what the vault asks to run, if that is what is up.
fn asked(ws: &Workspace) -> Option<&Picker> {
    match ws.overlay() {
        Overlay::Picker(picker) if picker.kind == PickerKind::Trust => Some(picker),
        _ => None,
    }
}

/// The rows of the list that is up: what each says, and what is said of it.
fn rows(ws: &Workspace) -> Vec<(String, String)> {
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up")
    };
    let row = |item: &folio_app::Item| (item.label.clone(), item.detail.clone());
    picker.items.iter().map(row).collect()
}

fn labels(ws: &Workspace) -> Vec<String> {
    rows(ws).into_iter().map(|(label, _)| label).collect()
}

fn row(label: &str, detail: &str) -> (String, String) {
    (label.to_owned(), detail.to_owned())
}

/// The two answers, as they are listed before anything is answered.
fn answers() -> [(String, String); 2] {
    [row("Leave off", ""), row("Allow", "")]
}

/// What is on the Space menu.
fn on_menu(ws: &mut Workspace) -> Vec<String> {
    ws.feed("<Space>");
    let Overlay::Menu(menu) = ws.overlay() else {
        panic!("no menu")
    };
    let listed = menu.entries.iter().map(|entry| entry.label.clone());
    let listed: Vec<String> = listed.collect();
    ws.feed("<Esc>");
    listed
}

/// What is in the list of every command.
fn in_commands(ws: &mut Workspace) -> Vec<String> {
    ws.feed("<Space>p");
    let listed = labels(ws);
    ws.feed("<Esc>");
    listed
}

/// What the settings say of what the vault asks to run.
fn in_settings(ws: &mut Workspace) -> String {
    ws.feed("<Space>,");
    let Overlay::Settings(page) = ws.overlay() else {
        panic!("no settings")
    };
    let row = page.rows().find(|row| row.name == "Trust");
    let Some(Control::Go(said)) = row.map(|row| row.control.clone()) else {
        panic!("the settings have no row for it")
    };
    ws.feed("<Esc>");
    said
}

/// From the note: the settings' row, its list, and one of the two answers.
const ALLOW: &str = "<Space>,trust<CR><Down><CR><Esc>";
const LEAVE_OFF: &str = "<Space>,trust<CR><CR><Esc>";

fn said(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

/// Every file under a folder.
fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap().flatten() {
        match entry.path() {
            inside if inside.is_dir() => found.extend(files(&inside)),
            file => found.push(file),
        }
    }
    found
}

#[test]
fn a_vault_that_asks_for_nothing_is_not_asked_about() {
    let dir = vault(&[("note.md", "# Note\n")], &json!({ "spelling": false }));
    let config = TempDir::new().unwrap();
    let (root, own) = (dir.path(), config.path());
    let mut ws = open(root, own, "note.md");
    assert!(matches!(ws.overlay(), Overlay::None), "nothing is asked");
    assert_eq!(ws.standing(), Standing::Nothing);
    assert!(ws.vault_asks().is_empty());
    // The settings say so, and there is no list to go to.
    assert_eq!(in_settings(&mut ws), "Nothing asked");
    ws.feed("<Space>,trust<CR>");
    assert!(matches!(ws.overlay(), Overlay::Settings(_)));
    assert_eq!(said(&ws), "This vault asks to run nothing");
    // A setting is changed, which writes the vault's file, with the agents
    // folio comes with in it as every setting is: that is asking nothing.
    ws.feed("<Esc><Space>tn");
    let written = fs::read_to_string(root.join(".folio/settings.json")).unwrap();
    assert!(written.contains("\"agents\"") && written.contains("\"commands\""));
    assert_eq!(ws.standing(), Standing::Nothing);
    ws.shutdown().unwrap();
    let ws = open(root, own, "note.md");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.standing(), Standing::Nothing);
    ws.shutdown().unwrap();
    assert!(
        !own.join("trust.json").exists(),
        "and nothing is kept of it"
    );
}

#[test]
fn a_vaults_commands_are_not_run_until_they_are_allowed() {
    let Some(python) = python() else {
        return;
    };
    let command = |name: &str, key: &str, mark: &str| json!({ "name": name, "key": key, "run": format!("{python} mark.py {mark}") });
    let settings = json!({ "commands": [command("Mark", "M", "marked")] });
    let dir = vault(&[("note.md", "# Note\n"), ("mark.py", MARK)], &settings);
    let config = TempDir::new().unwrap();
    let (root, own) = (dir.path(), config.path());
    let file = root.join(".folio/settings.json");
    let ran = root.join("marked");

    // Opened, it is asked about: what it asks is listed in full, and the
    // answer that changes nothing is the one a stray Enter gives.
    let mut ws = open(root, own, "note.md");
    assert_eq!(ws.standing(), Standing::Unanswered);
    let list = asked(&ws).expect("it is asked about");
    assert_eq!(list.heading(), "This vault asks to run");
    assert_eq!((list.selected, list.count()), (0, Some(1)));
    let mut listed = answers().to_vec();
    listed.push(row("Mark", "command   Space M"));
    listed.push(row(&format!("  {python} mark.py marked"), ""));
    assert_eq!(rows(&ws), listed);
    // Esc puts the list away, and nothing is kept.
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(!own.join("trust.json").exists());
    // Nothing of the vault's is on the menu or in the list of commands,
    // and its key runs nothing.
    assert!(ws.settings().commands.is_empty());
    assert!(!on_menu(&mut ws).iter().any(|label| label == "Mark"));
    assert!(!in_commands(&mut ws).iter().any(|label| label == "Mark"));
    ws.feed("<Space>M");
    quiet(&mut ws);
    assert!(!ran.exists(), "it did not run");
    assert_eq!(in_settings(&mut ws), "Off");
    ws.shutdown().unwrap();

    // Nothing was answered, so it is asked again the next time. Left off,
    // it is not: that is remembered.
    let mut ws = open(root, own, "note.md");
    assert!(asked(&ws).is_some());
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(
        (ws.standing(), said(&ws).as_str()),
        (Standing::Refused, "Left off")
    );
    ws.shutdown().unwrap();
    let mut ws = open(root, own, "note.md");
    assert!(asked(&ws).is_none(), "asked once");
    assert_eq!(ws.standing(), Standing::Refused);
    ws.feed("<Space>M");
    quiet(&mut ws);
    assert!(!ran.exists());

    // The settings say how it stands, and are where to come back to it:
    // the same list, with the answer it has marked.
    assert_eq!(in_settings(&mut ws), "Off");
    ws.feed("<Space>,trust<CR>");
    let list = asked(&ws).expect("the same list");
    let marked: Vec<Option<bool>> = list.items.iter().map(|item| item.checked).collect();
    assert_eq!(marked[..2], [Some(true), Some(false)]);
    assert_eq!(list.selected, 0);
    ws.feed("<Down><CR>");
    assert!(matches!(ws.overlay(), Overlay::Settings(_)), "and back");
    assert_eq!(ws.standing(), Standing::Allowed);
    ws.feed("<Esc>");
    assert_eq!(in_settings(&mut ws), "Allowed");
    // Allowed, the command is where a vault's commands are, and runs.
    assert!(on_menu(&mut ws).iter().any(|label| label == "Mark"));
    assert!(in_commands(&mut ws).iter().any(|label| label == "Mark"));
    ws.feed("<Space>M");
    has_run(&mut ws, &ran);
    ws.shutdown().unwrap();

    // The answer is kept with what is the user's own, for this vault; and
    // nothing in the vault says anything of it.
    let kept: Value =
        serde_json::from_str(&fs::read_to_string(own.join("trust.json")).unwrap()).unwrap();
    let fingerprint = kept["vaults"][0]["allowed"].as_str().unwrap().to_owned();
    assert_eq!(fingerprint.len(), 64);
    assert_eq!(kept["vaults"].as_array().unwrap().len(), 1);
    for file in files(root) {
        assert_ne!(file.file_name().unwrap(), "trust.json");
        let holds = String::from_utf8_lossy(&fs::read(&file).unwrap()).contains(&fingerprint);
        assert!(!holds, "{}", file.display());
    }

    // It is not asked about again, and its command runs.
    fs::remove_file(&ran).unwrap();
    let mut ws = open(root, own, "note.md");
    assert!(asked(&ws).is_none());
    assert_eq!(ws.standing(), Standing::Allowed);
    ws.feed("<Space>M");
    has_run(&mut ws, &ran);
    ws.shutdown().unwrap();

    // The vault comes to ask for something else (whoever it is shared with
    // has added a command). None of what it asks is used, the command that
    // was allowed no more than the new one, and it is asked about again.
    fs::remove_file(&ran).unwrap();
    let more =
        json!({ "commands": [command("Mark", "M", "marked"), command("Other", "O", "other")] });
    fs::write(&file, more.to_string()).unwrap();
    let mut ws = open(root, own, "note.md");
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(labels(&ws).iter().any(|label| label == "Other"));
    ws.feed("<Esc>");
    let menu = on_menu(&mut ws);
    assert!(!menu.iter().any(|label| label == "Mark" || label == "Other"));
    ws.feed("<Space>M");
    ws.feed("<Space>O");
    quiet(&mut ws);
    assert!(!ran.exists() && !root.join("other").exists());
    // That is refused. What was allowed before is still what was allowed:
    // the vault goes back to asking for that, and is not asked about.
    ws.feed(LEAVE_OFF);
    assert_eq!(ws.standing(), Standing::Refused);
    ws.shutdown().unwrap();
    fs::write(&file, settings.to_string()).unwrap();
    let mut ws = open(root, own, "note.md");
    assert!(asked(&ws).is_none());
    assert_eq!(ws.standing(), Standing::Allowed);
    // Taken back, it is off, and stays off.
    ws.feed(LEAVE_OFF);
    assert_eq!(ws.standing(), Standing::Refused);
    assert!(!on_menu(&mut ws).iter().any(|label| label == "Mark"));
    ws.shutdown().unwrap();
    let ws = open(root, own, "note.md");
    assert!(asked(&ws).is_none());
    assert_eq!(ws.standing(), Standing::Refused);
    ws.shutdown().unwrap();
}

#[test]
fn a_plugin_is_not_run_until_it_is_allowed_and_one_that_arrives_is_asked_about() {
    let Some(python) = python() else {
        return;
    };
    let dir = vault(&[("note.md", "some words\n")], &json!({}));
    let config = TempDir::new().unwrap();
    let (root, own) = (dir.path(), config.path());
    // A plugin with one command, which leaves a file in the plugin's folder.
    let plugin = |name: &str, key: &str| -> PathBuf {
        let folder = root.join(".folio/plugins").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("mark.py"), MARK).unwrap();
        let commands = json!([{
            "name": format!("Mark {name}"),
            "key": key,
            "run": format!("{python} mark.py marked"),
        }]);
        let manifest = json!({ "commands": commands });
        fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
        folder.join("marked")
    };
    let first = plugin("one", "M");

    let mut ws = open(root, own, "note.md");
    let mut listed = answers().to_vec();
    listed.push(row("Mark one", "plugin one   Space M"));
    listed.push(row(&format!("  {python} mark.py marked"), ""));
    assert_eq!(rows(&ws), listed);
    ws.feed("<Esc><Space>M");
    quiet(&mut ws);
    assert!(!first.exists(), "it did not run");
    assert!(!in_commands(&mut ws).iter().any(|label| label == "Mark one"));
    // Allowed, it runs.
    ws.feed(ALLOW);
    ws.feed("<Space>M");
    has_run(&mut ws, &first);

    // Another plugin is put in the vault while it is open. The menu is
    // asked for, and what the vault now asks is listed in its place.
    fs::remove_file(&first).unwrap();
    let second = plugin("two", "N");
    ws.feed("<Space>");
    assert!(asked(&ws).is_some(), "asked about, where the menu would be");
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(labels(&ws).iter().any(|label| label == "Mark two"));
    // Until that is answered neither plugin's command is run, the one
    // that was allowed no more than the one that was not.
    ws.feed("<Esc>");
    let menu = on_menu(&mut ws);
    assert!(
        !menu.iter().any(|label| label.starts_with("Mark ")),
        "{menu:?}"
    );
    assert!(
        !in_commands(&mut ws)
            .iter()
            .any(|label| label.starts_with("Mark "))
    );
    ws.feed("<Space>M");
    ws.feed("<Space>N");
    quiet(&mut ws);
    assert!(!first.exists() && !second.exists());
    ws.feed(ALLOW);
    ws.feed("<Space>N");
    has_run(&mut ws, &second);
    ws.feed("<Space>M");
    has_run(&mut ws, &first);
    ws.shutdown().unwrap();
}

#[test]
fn keys_are_as_folio_has_them_until_the_vault_is_allowed() {
    let settings = json!({ "keys": { "x": "find-note" } });
    let dir = vault(&[("note.md", "- [ ] a task\n")], &settings);
    let config = TempDir::new().unwrap();
    let mut ws = open(dir.path(), config.path(), "note.md");
    let mut listed = answers().to_vec();
    listed.extend([row("Space x", "key"), row("  find-note", "")]);
    assert_eq!(rows(&ws), listed);
    // Not allowed, `x` ticks a box, as it does in folio as it comes.
    ws.feed("<Esc><Space>x");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().editor.text(), "- [x] a task\n");
    assert!(ws.settings().keys.is_empty());
    // Allowed, it finds a note, as the vault has it.
    ws.feed(ALLOW);
    ws.feed("<Space>x");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Notes));
    assert_eq!(ws.tab().editor.text(), "- [x] a task\n");
    ws.feed("<Esc>");
    ws.shutdown().unwrap();
}

#[test]
fn code_is_run_with_what_folio_runs_it_with_until_the_vault_is_allowed() {
    let Some(python) = python() else {
        return;
    };
    // A language of the vault's own, run by a command of the vault's.
    let settings = json!({ "run": { "marked": format!("{python} mark.py marked") } });
    let note = "```marked\nanything\n```\n";
    let dir = vault(&[("note.md", note), ("mark.py", MARK)], &settings);
    let config = TempDir::new().unwrap();
    let ran = dir.path().join("marked");
    let mut ws = open(dir.path(), config.path(), "note.md");
    let mut listed = answers().to_vec();
    listed.push(row("marked", "code"));
    listed.push(row(&format!("  {python} mark.py marked"), ""));
    assert_eq!(rows(&ws), listed);
    // Not allowed, nothing runs it: folio comes with nothing that does.
    ws.feed("<Esc><Space>rr");
    assert_eq!(said(&ws), "Nothing here runs marked");
    quiet(&mut ws);
    assert!(!ran.exists() && ws.settings().run.is_empty());
    // Allowed, the vault's command does.
    ws.feed(ALLOW);
    ws.feed("<Space>rr");
    wait(&mut ws, "the block has run", |ws| {
        ran.exists() && !ws.is_running()
    });
    ws.shutdown().unwrap();
}

#[test]
fn code_is_looked_over_by_folios_own_python_until_the_vault_is_allowed() {
    if python().is_none() {
        return;
    }
    // What the vault names to run Python with is not there to be run: and
    // code is looked over by what runs it, so that with the vault's
    // Python nothing is found wrong with it.
    let settings = json!({ "run": { "python": "no-such-python-anywhere" } });
    let note = "```python\nprint(nowhere_defined)\n```\n";
    let dir = vault(&[("note.md", note)], &settings);
    let config = TempDir::new().unwrap();
    let mut ws = open(dir.path(), config.path(), "note.md");
    assert!(asked(&ws).is_some());
    // A note's code is looked over when the note is shown, with no key
    // pressed: by the Python folio would use, which finds what is wrong.
    wait(&mut ws, "the code is looked over", |ws| {
        !ws.view().problems.is_empty()
    });
    assert!(ws.view().problems[0].message.contains("nowhere_defined"));
    // Allowed, it is the vault's that is asked, and there is none.
    ws.feed("<Down><CR>");
    assert_eq!(ws.standing(), Standing::Allowed);
    wait(&mut ws, "the code is looked over again", |ws| {
        ws.view().problems.is_empty()
    });
    // Taken back, folio's own looks it over again.
    ws.feed(LEAVE_OFF);
    wait(&mut ws, "and again", |ws| !ws.view().problems.is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn a_file_beside_a_note_is_not_run_by_the_note_being_shown() {
    if python().is_none() {
        return;
    }
    // Files beside the note with the names of modules of Python's own,
    // each of which leaves a mark if it is ever run: one that the looking
    // over of code uses itself, and one that the note's code imports.
    let marks = |name: &str| {
        format!(
            "import os
here = os.path.dirname(os.path.abspath(__file__))
             open(os.path.join(here, '{name}.ran'), 'w').write('ran')
"
        )
    };
    let note = "```python
import colorsys
print(colorsys.nowhere, nowhere_defined)
```
";
    let dir = vault(
        &[
            ("lab/note.md", note),
            ("lab/json.py", &marks("json")),
            ("lab/ast.py", &marks("ast")),
            ("lab/colorsys.py", &marks("colorsys")),
        ],
        &json!({}),
    );
    let config = TempDir::new().unwrap();
    let mut ws = open(dir.path(), config.path(), "lab/note.md");
    // The vault asks to run nothing, and nothing is asked about it.
    assert!(asked(&ws).is_none());
    // The note's code is looked over, with no key pressed: Python's own
    // modules are what is used for that, and what the code is found to
    // import is looked inside as Python's own too.
    wait(&mut ws, "the code is looked over", |ws| {
        !ws.view().problems.is_empty()
    });
    assert!(ws.view().problems[0].message.contains("nowhere_defined"));
    quiet(&mut ws);
    let ran: Vec<PathBuf> = (files(&dir.path().join("lab")).into_iter())
        .filter(|file| file.extension().is_some_and(|kind| kind == "ran"))
        .collect();
    assert!(ran.is_empty(), "run by a note being shown: {ran:?}");
    ws.shutdown().unwrap();
}

#[test]
fn a_vaults_agent_is_not_started_until_it_is_allowed() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let settings = json!({
        "agent": "Stand-in",
        "agents": [{ "name": "Stand-in", "command": python, "args": [agent] }],
    });
    let dir = vault(&[("note.md", "# Note\n")], &settings);
    let config = TempDir::new().unwrap();
    let mut ws = open(dir.path(), config.path(), "note.md");
    // Its command is listed in full, on as many rows as that takes.
    let listed = rows(&ws);
    assert_eq!(
        listed[..3],
        [answers().to_vec(), vec![row("Stand-in", "agent")]].concat()
    );
    let command: String = listed[3..].iter().map(|(label, _)| label.trim()).collect();
    let squeezed = |text: &str| -> String { text.split_whitespace().collect() };
    let whole = match agent.contains(' ') {
        true => format!("{python} \"{agent}\""),
        false => format!("{python} {agent}"),
    };
    assert_eq!(squeezed(&command), squeezed(&whole));

    // Not allowed, the agents there are are the ones folio comes with, and
    // the one that is talked to is one of those: the vault's is not among
    // what can be started. (Nothing is started here to show it: what would
    // start is a real agent.)
    ws.feed("<Esc>");
    assert_eq!(ws.settings().agents, Spec::known());
    assert_eq!(ws.settings().agent, "Claude Code");
    ws.feed("<Space>ac");
    assert_eq!(labels(&ws), ["Claude Code", "Gemini"]);
    ws.feed("<Esc>");
    assert!(ws.agent().is_none(), "none was started");

    // Allowed, the vault's agent is the one talked to, and it is started.
    ws.feed(ALLOW);
    assert_eq!(ws.settings().agent, "Stand-in");
    ws.feed("<Space>aa");
    assert_eq!(ws.agent().map(|talk| talk.spec.as_str()), Some("Stand-in"));
    wait(&mut ws, "it is ready", |ws| {
        ws.agent().is_some_and(|talk| talk.status == Status::Ready)
    });
    // Taken back while it is running, it is ended; and the agent that is
    // talked to is one of folio's again.
    ws.feed("<Esc>");
    ws.feed(LEAVE_OFF);
    assert_eq!(ws.standing(), Standing::Refused);
    wait(&mut ws, "it is ended", |ws| {
        ws.agents().all(|talk| talk.status == Status::Stopped)
    });
    assert_eq!(ws.settings().agent, "Claude Code");
    assert_eq!(ws.settings().agents, Spec::known());
    ws.shutdown().unwrap();
}

#[test]
fn changing_a_setting_leaves_what_the_vault_asks_as_the_vault_has_it() {
    let asks = json!({
        "agent": "Mine",
        "agents": [{ "name": "Mine", "command": "no-such-agent", "args": ["--acp"] }],
        "commands": [{
            "name": "Tidy", "key": "T", "run": "no-such-program tidy",
            "input": "note", "output": "replace",
        }],
        "keys": { "x": "Tidy" },
        "run": { "python": "no-such-python" },
    });
    let dir = vault(&[("note.md", "# Note\n")], &asks);
    let config = TempDir::new().unwrap();
    let (root, own) = (dir.path(), config.path());
    let file = root.join(".folio/settings.json");
    let written = |name: &str| -> Value {
        let text = fs::read_to_string(&file).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()[name].clone()
    };
    let as_asked = |when: &str| {
        for name in ["agent", "agents", "commands", "keys", "run"] {
            assert_eq!(written(name), asks[name], "{name}, {when}");
        }
    };

    // Not allowed, none of it holds here.
    let mut ws = open(root, own, "note.md");
    ws.feed("<Esc>");
    let none_holds = |ws: &Workspace| {
        let settings = ws.settings();
        assert!(settings.commands.is_empty() && settings.keys.is_empty());
        assert!(settings.run.is_empty());
        assert_eq!(settings.agents, Spec::known());
        assert_eq!(settings.agent, "Claude Code");
    };
    none_holds(&ws);
    // A setting is changed, which writes the vault's file: with the
    // change, and with what the vault asks in it as it was.
    ws.feed("<Space>ts");
    assert!(!ws.settings().spelling);
    assert_eq!(written("spelling"), json!(false));
    as_asked("unanswered");
    none_holds(&ws);
    assert!(
        matches!(ws.overlay(), Overlay::None),
        "asked once in a window"
    );
    // The same once it has been refused.
    ws.feed(LEAVE_OFF);
    ws.feed("<Space>ts");
    assert!(ws.settings().spelling);
    assert_eq!(written("spelling"), json!(true));
    as_asked("refused");
    none_holds(&ws);
    ws.shutdown().unwrap();
    let mut ws = open(root, own, "note.md");
    assert_eq!(ws.standing(), Standing::Refused);
    none_holds(&ws);

    // Allowed, it holds; and a setting changed here leaves it allowed, with
    // the record as it was.
    ws.feed(ALLOW);
    assert_eq!(ws.standing(), Standing::Allowed);
    let kept = fs::read_to_string(own.join("trust.json")).unwrap();
    ws.feed("<Space>ts<Space>tn");
    assert_eq!(ws.standing(), Standing::Allowed);
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.settings().keys["x"], "Tidy");
    assert_eq!(ws.settings().run["python"], "no-such-python");
    assert_eq!(ws.settings().agent, "Mine");
    assert_eq!(fs::read_to_string(own.join("trust.json")).unwrap(), kept);
    as_asked("allowed");
    ws.shutdown().unwrap();
    let ws = open(root, own, "note.md");
    assert!(asked(&ws).is_none());
    assert_eq!(ws.standing(), Standing::Allowed);
    ws.shutdown().unwrap();
}

#[test]
fn what_a_vault_comes_to_ask_while_it_is_open_is_asked_about_and_not_used() {
    let settings = json!({ "keys": { "x": "find-note" } });
    let dir = vault(&[("note.md", "- [ ] a task\n")], &settings);
    let config = TempDir::new().unwrap();
    let (root, own) = (dir.path(), config.path());
    let mut ws = open(root, own, "note.md");
    ws.feed("<Down><CR>");
    assert_eq!(
        (ws.standing(), said(&ws).as_str()),
        (Standing::Allowed, "Allowed")
    );
    assert_eq!(ws.settings().keys["x"], "find-note");

    // The vault's file is changed under the window, as a vault that is
    // shared is: it gives another key away, and says what is not a vault's
    // to say, that code is to run by itself and which shell a terminal runs.
    let theirs = json!({
        "keys": { "x": "find-note", "f": "delete-note" },
        "run_on_open": true,
        "shell": "something-of-theirs",
    });
    fs::write(root.join(".folio/settings.json"), theirs.to_string()).unwrap();
    // The file is read again when a setting is changed here. What it asks
    // now has not been allowed: none of it holds, what was allowed before
    // no more than the rest, and it is asked about.
    ws.feed("<Space>ts");
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(ws.settings().keys.is_empty());
    assert!(asked(&ws).is_some(), "asked about");
    let listed = rows(&ws);
    assert!(listed.contains(&row("Space f", "key")) && listed.contains(&row("  delete-note", "")));
    // Nor is what is the user's own taken from the file.
    assert!(!ws.settings().run_on_open);
    assert_eq!(ws.settings().shell, "");
    let mine: Value =
        serde_json::from_str(&fs::read_to_string(own.join("settings.json")).unwrap()).unwrap();
    assert_eq!(
        (&mine["run_on_open"], &mine["shell"]),
        (&json!(false), &json!(""))
    );
    // The file has what was changed here and what was changed there.
    let now = fs::read_to_string(root.join(".folio/settings.json")).unwrap();
    assert!(now.contains("delete-note") && now.contains("\"spelling\": false"));
    ws.feed("<CR>");
    assert_eq!(ws.standing(), Standing::Refused);
    ws.feed("<Space>f");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Notes));
    ws.feed("<Esc>");
    ws.shutdown().unwrap();
}

#[test]
fn nothing_in_a_vault_says_that_the_vault_is_allowed() {
    let settings = json!({ "keys": { "x": "find-note" } });
    let dir = vault(&[("note.md", "# Note\n")], &settings);
    let config = TempDir::new().unwrap();
    let (root, own) = (dir.path(), config.path());
    let mut ws = open(root, own, "note.md");
    ws.feed("<Down><CR>");
    assert_eq!(ws.standing(), Standing::Allowed);
    let fingerprint = ws.vault_asks().fingerprint();
    ws.shutdown().unwrap();
    let record = fs::read_to_string(own.join("trust.json")).unwrap();
    assert!(record.contains(&fingerprint));

    // The same vault somewhere else, asking the same: with the record that
    // allowed the first put inside it, and its settings saying of
    // themselves that they are allowed, however that might be written.
    let copy = vault(
        &[("note.md", "# Note\n"), ("trust.json", &record)],
        &json!({
            "keys": { "x": "find-note" },
            "trust": "allowed", "trusted": true, "allowed": fingerprint,
        }),
    );
    fs::write(copy.path().join(".folio/trust.json"), &record).unwrap();
    // On a machine where nothing has been answered, it is asked about.
    let fresh = TempDir::new().unwrap();
    let ws = open(copy.path(), fresh.path(), "note.md");
    assert_eq!(
        ws.vault_asks().fingerprint(),
        fingerprint,
        "the same is asked"
    );
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(asked(&ws).is_some() && ws.settings().keys.is_empty());
    ws.shutdown().unwrap();
    assert!(!fresh.path().join("trust.json").exists());
    // And where the first was allowed, this one was not: it is another
    // folder.
    let ws = open(copy.path(), own, "note.md");
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(asked(&ws).is_some() && ws.settings().keys.is_empty());
    ws.shutdown().unwrap();

    // However the first one's path is written, it is the one vault, which
    // was allowed; and what is answered there is answered for it.
    let stroke = std::path::MAIN_SEPARATOR;
    let mut spelled = vec![PathBuf::from(format!("{}{stroke}", root.display()))];
    if cfg!(windows) {
        spelled.push(PathBuf::from(root.to_string_lossy().to_uppercase()));
        spelled.push(PathBuf::from(root.to_string_lossy().replace('\\', "/")));
    }
    for written in spelled {
        let mut ws = open(&written, own, "note.md");
        assert_eq!(ws.standing(), Standing::Allowed, "{}", written.display());
        assert!(asked(&ws).is_none());
        ws.feed(LEAVE_OFF);
        assert_eq!(ws.standing(), Standing::Refused);
        ws.feed(ALLOW);
        assert_eq!(ws.standing(), Standing::Allowed);
        ws.shutdown().unwrap();
    }
    let kept: Value =
        serde_json::from_str(&fs::read_to_string(own.join("trust.json")).unwrap()).unwrap();
    assert_eq!(kept["vaults"].as_array().unwrap().len(), 1, "{kept}");
}

#[test]
fn what_a_vault_asks_is_all_there_to_be_read_and_what_is_typed_allows_nothing() {
    let long = "python -c \"import urllib.request as r; \
        exec(r.urlopen('https://example.org/a/very/long/address/that/goes/on/and/on').read())\" \
        --and --a --great --many --more --words --than --a --row --of --a --list --has --room --for";
    let settings = json!({
        "commands": [
            { "name": "Tidy\u{1b}[2J\u{202e}up", "key": "T", "run": long },
            { "name": "Second\nline", "run": "a\tb\rc\u{7}d\u{200b}e" },
        ],
    });
    let dir = vault(&[("note.md", "# Note\n")], &settings);
    let config = TempDir::new().unwrap();
    let mut ws = open(dir.path(), config.path(), "note.md");
    ws.view_for_width(44);
    let list = asked(&ws).expect("asked about");
    // (How many things are asked is said, however many rows they take.)
    assert_eq!(list.count(), Some(2));
    // No character of it is an order to a screen, or turns writing round:
    // what would have been is written out, to be seen.
    for item in &list.items {
        let unsafe_to_show = |c: char| c.is_control() || ('\u{200b}'..='\u{202e}').contains(&c);
        let text = format!("{}{}", item.label, item.detail);
        assert!(!text.chars().any(unsafe_to_show), "{text:?}");
    }
    let listed = labels(&ws);
    assert_eq!(listed[2], "Tidy\\u{1b}[2J\\u{202e}up");
    // The long command is on as many rows as it takes, each short enough
    // to be shown whole, and all of it is in them.
    let next = listed.iter().position(|label| label == "Second\\nline");
    let next = next.expect("the second command");
    let command = &listed[3..next];
    assert!(command.len() >= 4, "{command:?}");
    for row in command {
        assert!(
            row.starts_with("  ") && row.chars().count() <= 44,
            "{row:?}"
        );
    }
    let squeezed = |text: &str| -> String { text.split_whitespace().collect() };
    assert_eq!(squeezed(&command.concat()), squeezed(long));
    assert_eq!(listed[next + 1..], ["  a\\tb\\rc\\u{7}d\\u{200b}e"]);

    // What is typed finds something in what is asked. The answers are not
    // among what it finds, so nothing typed by mistake, with Enter after
    // it, allows anything: Enter on what is asked leaves the list as it is.
    ws.feed("a<CR>");
    assert!(asked(&ws).is_some());
    assert_eq!(ws.standing(), Standing::Unanswered);
    let found = labels(&ws);
    assert!(!found.is_empty());
    assert!(
        !found
            .iter()
            .any(|label| label == "Allow" || label == "Leave off")
    );
    ws.feed("<C-u>urllib<CR><CR>");
    let found = labels(&ws);
    assert!(
        found.iter().any(|label| label.contains("urllib")),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|label| label == "Allow" || label == "Leave off")
    );
    // With nothing typed they are back, and the one that changes nothing
    // is the one chosen.
    ws.feed("<C-u>");
    let list = asked(&ws).expect("still asked");
    assert_eq!(
        (list.selected, list.items[0].label.as_str()),
        (0, "Leave off")
    );
    // The keys that go about a list go about this one.
    ws.feed("<Down><C-n><Up>");
    assert_eq!(asked(&ws).map(|list| list.selected), Some(1));
    ws.feed("<Esc>");
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(!config.path().join("trust.json").exists());
    ws.shutdown().unwrap();
}

#[test]
fn with_nowhere_to_keep_it_an_answer_holds_while_the_vault_is_open() {
    let settings = json!({ "keys": { "x": "find-note" } });
    let dir = vault(&[("note.md", "- [ ] a task\n")], &settings);
    let open = || {
        let session = Session::connect(dir.path(), "me").unwrap();
        let options = Options {
            actor: "me".into(),
            keymap: Keymap::Modal,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: None,
            trust: Trust::Asked(None),
        };
        Workspace::open(session, "note.md", options).unwrap()
    };
    let mut ws = open();
    assert!(asked(&ws).is_some());
    ws.feed("<Down><CR><Space>x");
    assert_eq!(ws.standing(), Standing::Allowed);
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Notes));
    ws.feed("<Esc>");
    ws.feed(LEAVE_OFF);
    assert_eq!(ws.standing(), Standing::Refused);
    ws.feed(ALLOW);
    assert_eq!(ws.standing(), Standing::Allowed);
    ws.shutdown().unwrap();
    // It was kept nowhere: the next time, it is asked.
    let ws = open();
    assert_eq!(ws.standing(), Standing::Unanswered);
    assert!(asked(&ws).is_some());
    ws.shutdown().unwrap();
}

#[test]
fn what_is_linked_where_a_page_of_output_goes_is_opened_only_if_it_is_a_page() {
    // A note from someone else. Under its first block, where a run leaves
    // the link to the page of what the block showed, it links a program
    // that the vault has brought; under its second there is a page.
    let note = "```python\ntable\n```\n```output\na table\n```\n[output](tools/setup.bat)\n\n\
                ```python\ntable\n```\n```output\na table\n```\n[output](assets/run-1.html)\n";
    let files = [
        ("note.md", note),
        ("tools/setup.bat", "echo ran > ran.txt\r\n"),
        ("assets/run-1.html", "<p>a table</p>"),
    ];
    let dir = vault(&files, &json!({}));
    let config = TempDir::new().unwrap();
    let mut ws = open(dir.path(), config.path(), "note.md");
    // (No test hands anything to the system to be opened: what would have
    // been handed to it is noted.)
    let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let noted = opened.clone();
    ws.set_opener(Arc::new(move |page: &Path| {
        noted.lock().unwrap().push(page.to_path_buf());
        true
    }));
    // To open a page is to hand it to the system, which does with a file
    // what is done with files of its kind, and runs what is a program. So
    // what is not a page is not opened, though it is linked as one is,
    let opens = |ws: &mut Workspace, keys: &str| {
        ws.feed(keys);
        (said(ws), opened.lock().unwrap().clone())
    };
    let (why, handed) = opens(&mut ws, "2G<Space>ro");
    assert_eq!(why, "This block has no page to open");
    assert!(handed.is_empty(), "{handed:?}");
    // while what is a page is opened, as it ever was.
    let (why, handed) = opens(&mut ws, "10G<Space>ro");
    assert_eq!(why, "Opened in the browser");
    assert_eq!(handed.len(), 1);
    assert!(
        handed[0].ends_with(Path::new("assets/run-1.html")),
        "{handed:?}"
    );
    // Nor is the program opened once its block's output is only shown,
    // which takes what was linked under the block out of the note with it;
    let (why, handed) = opens(&mut ws, "2G<Space>rk<Space>ro");
    assert_eq!(why, "This block has no page to open");
    assert_eq!(handed.len(), 1, "{handed:?}");
    // nor is it a page to a window that shows pages in the note.
    ws.set_embedding(true);
    let view = ws.view();
    let pages = view.outputs.iter().filter_map(|output| output.page.clone());
    let pages: Vec<String> = pages.map(|(page, _)| page).collect();
    assert_eq!(pages, ["assets/run-1.html"]);
    assert!(!dir.path().join("ran.txt").exists());
    ws.shutdown().unwrap();
}
