//! Tests for a window that shares a vault with other writers, agents among
//! them. The tests cover the end of the daemon and the display of the writes of
//! the others.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{
    Command, Options, Session, Workspace,
    talk::{Entry, Status},
};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

fn vault(notes: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    for (path, text) in notes {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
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
        // Without `Trust::Given`, the workspace starts a built-in agent, which
        // no test starts: see `trust.rs`.
        trust: folio_app::Trust::Given,
    };
    Workspace::open(session, note, options).unwrap()
}

/// Calls `pump` on `ws` until `done` returns true, for 30 seconds at most.
fn wait(ws: &mut Workspace, what: &str, mut done: impl FnMut(&mut Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        ws.pump();
        if done(ws) {
            return;
        }
        assert!(Instant::now() < deadline, "waited too long until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_window_takes_the_vault_over_when_whoever_was_running_it_goes() {
    let dir = vault(&[("note.md", "# Note\n")]);
    let host = tokio::runtime::Runtime::new().unwrap();
    let daemon = host
        .block_on(async { folio_daemon::Daemon::start(dir.path(), Default::default()) })
        .unwrap();
    let mut ws = open(&dir, "note.md");
    ws.feed("Gofirst<Esc>:w<CR>");
    assert!(ws.view().connected);
    assert_eq!(
        fs::read_to_string(dir.path().join("note.md")).unwrap(),
        "# Note\nfirst\n"
    );

    host.block_on(daemon.shutdown()).unwrap();
    wait(&mut ws, "the window notices", |ws| {
        !ws.view().connected || ws.session().is_connected()
    });
    ws.feed("osecond<Esc>");
    wait(&mut ws, "the window has the vault", |ws| {
        ws.view().connected
    });
    ws.feed("othird<Esc>:w<CR>");
    assert_eq!(ws.tab().editor.text(), "# Note\nfirst\nsecond\nthird\n");
    wait(&mut ws, "it is written down", |_| {
        fs::read_to_string(dir.path().join("note.md")).unwrap() == "# Note\nfirst\nsecond\nthird\n"
    });

    ws.feed("<Space>g");
    assert!(matches!(ws.overlay(), folio_app::Overlay::Picker(_)));
    ws.shutdown().unwrap();
}

/// Returns the name of a Python program that runs the stand-in agent, if one
/// exists.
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

/// Writes settings that make the vault in `dir` use `command` with `args` as
/// the agent `Stand-in`.
fn with_agent(dir: &TempDir, command: &str, args: &[&str]) {
    let settings = serde_json::json!({
        "agent": "Stand-in",
        "agents": [{ "name": "Stand-in", "command": command, "args": args }],
    });
    fs::write(
        dir.path().join(".folio/settings.json"),
        settings.to_string(),
    )
    .unwrap();
}

/// Returns the `Entry::Agent` texts of the agent talk as one string.
fn said(ws: &Workspace) -> String {
    let entries = ws.agent().map_or(&[][..], |talk| &talk.entries[..]);
    let texts = entries.iter().filter_map(|entry| match entry {
        Entry::Agent(text) => Some(text.as_str()),
        _ => None,
    });
    texts.collect()
}

fn status(ws: &Workspace) -> Option<Status> {
    ws.agent().map(|talk| talk.status)
}

#[test]
fn an_agent_is_talked_to_in_the_window() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n\nSome words.\n")]);
    with_agent(&dir, python, &[agent]);
    let mut ws = open(&dir, "note.md");
    assert!(ws.agent().is_none() && ws.view().agent.is_none());

    ws.feed("<Space>aa");
    assert_eq!(status(&ws), Some(Status::Starting));
    assert!(ws.agent().unwrap().focused);
    ws.feed("hello there<CR>");
    assert_eq!(ws.agent().unwrap().input, "");
    assert_eq!(
        ws.tab().editor.text(),
        "# Note\n\nSome words.\n",
        "not typed in the note"
    );
    wait(&mut ws, "it answers", |ws| {
        status(ws) == Some(Status::Ready) && !said(ws).is_empty()
    });
    assert_eq!(
        ws.agent().unwrap().agent,
        "Fake Agent",
        "it says what it is called"
    );
    assert_eq!(said(&ws), "You said: hello there (about note.md)");
    assert!(matches!(&ws.agent().unwrap().entries[0], Entry::You(text) if text == "hello there"));

    ws.feed("edit<CR>");
    wait(&mut ws, "it asks leave", |ws| {
        ws.agent().is_some_and(|talk| talk.asking.is_some())
    });
    let talk = ws.agent().unwrap();
    let asking = talk.asking.as_ref().unwrap();
    assert_eq!(asking.title, "Edit note.md");
    let offered: Vec<&str> = asking
        .choices
        .iter()
        .map(|choice| choice.name.as_str())
        .collect();
    assert_eq!(offered, ["Allow", "Reject"]);
    assert_eq!(
        talk.plan,
        [("Rewrite the note".to_owned(), "in_progress".to_owned())]
    );
    assert_eq!(talk.status, Status::Working);
    ws.feed("y");
    wait(&mut ws, "it finishes", |ws| {
        status(ws) == Some(Status::Ready)
    });

    assert_eq!(
        ws.tab().editor.text(),
        "# Note\n\nSome words.\nAdded by the agent.\n"
    );
    assert!(
        said(&ws).ends_with("Wrote it; first line: # Note; outside: refused"),
        "{}",
        said(&ws)
    );
    assert!(
        !dir.path()
            .parent()
            .unwrap()
            .join("outside-the-vault.txt")
            .exists()
    );
    let tool = ws
        .agent()
        .unwrap()
        .entries
        .iter()
        .find_map(|entry| match entry {
            Entry::Tool {
                title,
                kind,
                status,
                paths,
                ..
            } => Some((title, kind, status, paths.len())),
            _ => None,
        });
    let expected = (
        "Edit note.md".to_owned(),
        "edit".to_owned(),
        "completed".to_owned(),
    );
    assert_eq!(tool, Some((&expected.0, &expected.1, &expected.2, 1)));
    ws.feed("<Esc>:w<CR>");
    wait(&mut ws, "it is written down", |_| {
        fs::read_to_string(dir.path().join("note.md"))
            .unwrap()
            .ends_with("Added by the agent.\n")
    });
    ws.feed("u");
    assert!(ws.tab().editor.text().contains("Added by the agent."));

    assert!(!ws.agent().unwrap().focused);
    ws.feed("<Space>aa");
    assert!(ws.agent().unwrap().focused);

    ws.feed("edit<CR>");
    wait(&mut ws, "it asks leave", |ws| {
        ws.agent().is_some_and(|talk| talk.asking.is_some())
    });
    ws.feed("n");
    wait(&mut ws, "it finishes", |ws| {
        status(ws) == Some(Status::Ready)
    });
    assert!(
        said(&ws).ends_with("Not allowed: selected"),
        "{}",
        said(&ws)
    );

    ws.feed("slow<CR>");
    wait(&mut ws, "it starts thinking", |ws| {
        ws.agent()
            .is_some_and(|talk| matches!(talk.entries.last(), Some(Entry::Thought(_))))
    });
    ws.feed("<C-c>");
    wait(&mut ws, "it stops", |ws| status(ws) == Some(Status::Ready));
    assert!(
        matches!(ws.agent().unwrap().entries.last(), Some(Entry::Note(note)) if note == "Stopped.")
    );

    ws.run_command(Command::HideAgent);
    assert!(ws.view().agent.is_none() && ws.agent().is_some());
    ws.feed("ix<Esc>");
    assert!(
        ws.tab().editor.text().starts_with("x# Note"),
        "the keys are the note's"
    );
    ws.run_command(Command::HideAgent);
    assert!(ws.view().agent.is_some());
    ws.run_command(Command::StopAgent);
    assert!(ws.agent().is_none());
    ws.shutdown().unwrap();
}

#[test]
fn an_agent_that_is_not_there_says_so() {
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, "no-such-agent-program", &[]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aa");
    wait(&mut ws, "it is known to be missing", |ws| {
        status(ws) == Some(Status::Stopped)
    });
    let last = ws.agent().unwrap().entries.last().cloned();
    assert!(
        matches!(&last, Some(Entry::Note(note)) if note.contains("folio cannot find")),
        "{last:?}"
    );
    ws.feed("hello<CR>");
    let last = ws.agent().unwrap().entries.last().cloned();
    assert!(
        matches!(&last, Some(Entry::Note(note)) if note.contains("There is no agent")),
        "{last:?}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn what_another_writer_changes_is_shown_and_can_be_put_back() {
    let dir = vault(&[("note.md", "# Note\n\nfirst line\nsecond line\nthird line\n")]);
    let mut ws = open(&dir, "note.md");
    assert!(ws.view().others.is_empty());

    let other = Session::connect(dir.path(), "ana").unwrap();
    let (theirs, _) = other.open("note.md", String::new).unwrap();
    let at = "# Note\n\nfirst line\n".chars().count();
    other
        .runtime()
        .block_on(theirs.splice(at, "second".chars().count(), "2nd"))
        .unwrap();
    wait(&mut ws, "their change arrives", |ws| {
        ws.tab().editor.text().contains("2nd line")
    });
    assert_eq!(ws.tab().editor.message(), Some("ana changed a line"));
    assert_eq!(ws.view().others, [(3, 3)]);

    ws.feed("u");
    assert!(ws.tab().editor.text().contains("2nd line"));
    ws.feed("<Space>au");
    assert_eq!(
        ws.tab().editor.text(),
        "# Note\n\nfirst line\nsecond line\nthird line\n"
    );
    assert_eq!(
        ws.tab().editor.message(),
        Some("folio restored the text that ana changed")
    );
    assert!(ws.view().others.is_empty());
    ws.feed("u");
    assert!(ws.tab().editor.text().contains("2nd line"));
    ws.feed("<C-r>");

    other
        .runtime()
        .block_on(theirs.append("fourth line\n"))
        .unwrap();
    wait(&mut ws, "their line arrives", |ws| {
        ws.tab().editor.text().ends_with("fourth line\n")
    });
    assert_eq!(ws.view().others, [(5, 5)]);
    ws.feed("GA!<Esc>");
    assert!(
        ws.view().others.is_empty(),
        "it is no longer as they left it"
    );
    ws.feed("<Space>au");
    assert!(ws.tab().editor.text().ends_with("fourth line!\n"));
    assert_eq!(
        ws.tab().editor.message(),
        Some("There is no change from another writer to undo")
    );
    other.close(theirs);
    other.shutdown().unwrap();
    ws.shutdown().unwrap();
}

/// Returns true if the process with number `id` is running.
fn running(id: u32) -> bool {
    let (program, args) = match cfg!(windows) {
        true => (
            "tasklist",
            vec!["/NH".to_owned(), "/FI".to_owned(), format!("PID eq {id}")],
        ),
        false => ("kill", vec!["-0".to_owned(), id.to_string()]),
    };
    let Ok(ran) = std::process::Command::new(program).args(args).output() else {
        return false;
    };
    match cfg!(windows) {
        true => String::from_utf8_lossy(&ran.stdout).contains(&format!(" {id} ")),
        false => ran.status.success(),
    }
}

#[test]
fn ending_an_agent_ends_what_it_started() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent]);
    let mut ws = open(&dir, "note.md");

    ws.feed("<Space>aaspawn<CR>");
    wait(&mut ws, "it has started another program", |ws| {
        status(ws) == Some(Status::Ready) && said(ws).starts_with("started ")
    });
    let other: u32 = said(&ws)["started ".len()..].trim().parse().unwrap();
    assert!(running(other), "the other program is running");

    ws.run_command(Command::StopAgent);
    assert!(ws.agent().is_none());
    let deadline = Instant::now() + Duration::from_secs(20);
    while running(other) {
        assert!(
            Instant::now() < deadline,
            "what the agent started outlived it"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    ws.shutdown().unwrap();
}

/// Returns the label, the detail text and the mark of each row of the open
/// picker.
fn rows(ws: &Workspace) -> Vec<(String, String, Option<bool>)> {
    let folio_app::Overlay::Picker(picker) = ws.overlay() else {
        return Vec::new();
    };
    let row = |item: &folio_app::Item| (item.label.clone(), item.detail.clone(), item.checked);
    picker.items.iter().map(row).collect()
}

fn heading(ws: &Workspace) -> String {
    match ws.overlay() {
        folio_app::Overlay::Picker(picker) => picker.heading(),
        _ => String::new(),
    }
}

/// Returns the name of the current value of the agent setting `kind`, if there
/// is one.
fn chosen(ws: &Workspace, kind: &str) -> Option<String> {
    let setting = ws.agent()?.setting(kind)?;
    Some(setting.value_name().to_owned())
}

fn message(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

#[test]
fn an_agents_model_is_chosen_and_stays_chosen() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent]);
    let mut ws = open(&dir, "note.md");

    ws.feed("<Space>am");
    assert_eq!(message(&ws), "There is no agent session");
    ws.feed("<Space>aa");
    wait(&mut ws, "it is ready", |ws| {
        status(ws) == Some(Status::Ready)
    });
    assert_eq!(chosen(&ws, "model").as_deref(), Some("Small"));

    ws.feed("<Esc><Space>am");
    assert_eq!(heading(&ws), "Model");
    let listed = rows(&ws);
    assert_eq!(
        listed,
        [
            ("Small".to_owned(), "Small it is".to_owned(), Some(true)),
            ("Big".to_owned(), "Big it is".to_owned(), Some(false)),
        ]
    );
    ws.feed("big<CR>");
    assert_eq!(message(&ws), "Model: Big");
    wait(&mut ws, "it has the model", |ws| {
        chosen(ws, "model").as_deref() == Some("Big")
    });

    ws.feed("<Space>ao");
    let listed: Vec<(String, String)> = rows(&ws)
        .into_iter()
        .map(|(name, value, _)| (name, value))
        .collect();
    assert_eq!(
        listed,
        [
            ("Model".to_owned(), "Big".to_owned()),
            ("Effort".to_owned(), "Low".to_owned())
        ]
    );
    ws.feed("effort<CR>");
    assert_eq!(heading(&ws), "Effort");
    ws.feed("high<CR>");
    wait(&mut ws, "it has the effort", |ws| {
        chosen(ws, "thought_level").as_deref() == Some("High")
    });
    ws.feed("<Space>aawhich<CR>");
    wait(&mut ws, "it says which", |ws| !said(ws).is_empty());
    assert_eq!(said(&ws), "model big, effort high");
    ws.shutdown().unwrap();

    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aawhich<CR>");
    wait(&mut ws, "it says which", answered);
    assert_eq!(
        spoken(&ws).last().map(String::as_str),
        Some("agent: model big, effort high")
    );
    assert_eq!(chosen(&ws, "model").as_deref(), Some("Big"));
    ws.shutdown().unwrap();
}

/// Returns one line per entry of the agent talk, with the speaker and the text.
fn spoken(ws: &Workspace) -> Vec<String> {
    let entries = ws.agent().map_or(&[][..], |talk| &talk.entries[..]);
    let line = |entry: &Entry| match entry {
        Entry::You(text) => format!("you: {text}"),
        Entry::Agent(text) => format!("agent: {text}"),
        Entry::Thought(text) => format!("thought: {text}"),
        Entry::Tool { title, .. } => format!("tool: {title}"),
        Entry::Note(text) => format!("note: {text}"),
    };
    entries.iter().map(line).collect()
}

/// Returns true if the agent is ready and the last entry of its talk is an
/// answer.
fn answered(ws: &mut Workspace) -> bool {
    let last = ws.agent().and_then(|talk| talk.entries.last());
    status(ws) == Some(Status::Ready) && matches!(last, Some(Entry::Agent(_)))
}

#[test]
fn a_conversation_is_kept_and_the_agent_takes_its_session_up_again() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aafirst<CR>");
    wait(&mut ws, "it answers", answered);
    let before = spoken(&ws);
    assert_eq!(
        before,
        ["you: first", "agent: You said: first (about note.md)"]
    );
    ws.shutdown().unwrap();
    assert!(dir.path().join(".folio/talks/stand-in.json").is_file());

    let mut ws = open(&dir, "note.md");
    assert!(ws.agent().is_none());
    ws.feed("<Space>aa");
    assert_eq!(spoken(&ws), before);
    assert_eq!(status(&ws), Some(Status::Starting));
    assert_eq!(ws.agent().unwrap().agent, "Fake Agent");

    ws.feed("remember<CR>");
    wait(&mut ws, "it answers", answered);
    let mut after = before.clone();
    after.extend(["you: remember", "agent: I was told: first"].map(str::to_owned));
    assert_eq!(spoken(&ws), after);

    ws.run_command(Command::StopAgent);
    assert!(ws.agent().is_none());
    ws.feed("<Space>aaremember<CR>");
    wait(&mut ws, "it answers", answered);
    assert_eq!(spoken(&ws).len(), after.len() + 2);
    assert_eq!(
        spoken(&ws).last().map(String::as_str),
        Some("agent: I was told: first; remember")
    );
    ws.shutdown().unwrap();
}

#[test]
fn an_agent_that_cannot_take_a_session_up_again_starts_one_under_the_old_conversation() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent, "forgetful"]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aafirst<CR>");
    wait(&mut ws, "it answers", answered);
    ws.shutdown().unwrap();

    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aaremember<CR>");
    wait(&mut ws, "it answers", answered);
    assert_eq!(
        spoken(&ws),
        [
            "you: first",
            "agent: You said: first (about note.md)",
            "note: The agent has context from this point only.",
            "you: remember",
            "agent: I was told nothing",
        ]
    );
    let marks = |ws: &Workspace| {
        let all = spoken(ws);
        all.iter().filter(|line| line.starts_with("note: ")).count()
    };
    for _ in 0..2 {
        ws.run_command(Command::StopAgent);
        ws.feed("<Space>aa");
        wait(&mut ws, "it is ready", |ws| {
            status(ws) == Some(Status::Ready)
        });
        assert_eq!(marks(&ws), 2, "{:?}", spoken(&ws));
    }
    ws.shutdown().unwrap();
}

#[test]
fn a_session_the_agent_no_longer_has_is_a_new_one_under_the_old_conversation() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent]);
    let talks = dir.path().join(".folio/talks");
    fs::create_dir_all(&talks).unwrap();
    let kept = serde_json::json!({
        "agent": "Fake Agent",
        "session": "session-lost",
        "entries": [{ "you": "long ago" }, { "agent": "Indeed." }],
    });
    fs::write(talks.join("stand-in.json"), kept.to_string()).unwrap();

    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aaremember<CR>");
    wait(&mut ws, "it answers", answered);
    assert_eq!(
        spoken(&ws),
        [
            "you: long ago",
            "agent: Indeed.",
            "note: The agent has context from this point only.",
            "you: remember",
            "agent: I was told nothing",
        ]
    );
    ws.shutdown().unwrap();
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aaremember<CR>");
    wait(&mut ws, "it answers", answered);
    assert_eq!(
        spoken(&ws)[5..],
        ["you: remember", "agent: I was told: remember"]
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_new_conversation_puts_the_old_one_away() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aafirst<CR>");
    wait(&mut ws, "it answers", answered);

    ws.feed("<Esc><Space>an");
    let talk = ws.agent().expect("a panel");
    assert!(talk.entries.is_empty() && talk.focused);
    let talks = dir.path().join(".folio/talks");
    let put_away: Vec<_> = fs::read_dir(talks.join("kept"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(put_away.len(), 1, "{put_away:?}");
    let kept = fs::read_to_string(&put_away[0]).unwrap();
    assert!(kept.contains("You said: first"), "{kept}");
    assert!(!talks.join("stand-in.json").exists());

    ws.feed("second<CR>");
    wait(&mut ws, "it answers", answered);
    ws.feed("remember<CR>");
    wait(&mut ws, "it answers", answered);
    assert_eq!(
        spoken(&ws).last().map(String::as_str),
        Some("agent: I was told: second")
    );
    ws.shutdown().unwrap();
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aa");
    assert_eq!(spoken(&ws)[0], "you: second");
    ws.run_command(Command::StopAgent);
    fs::remove_file(talks.join("stand-in.json")).unwrap();
    ws.run_command(Command::NewConversation);
    assert!(ws.agent().is_some_and(|talk| talk.entries.is_empty()));
    ws.shutdown().unwrap();
}

#[test]
fn a_kept_conversation_that_cannot_be_read_is_passed_over() {
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, "no-such-agent-program", &[]);
    let talks = dir.path().join(".folio/talks");
    fs::create_dir_all(&talks).unwrap();
    fs::write(talks.join("stand-in.json"), "{ this is not a conversation").unwrap();
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aa");
    assert!(ws.agent().is_some_and(|talk| talk.entries.is_empty()));
    assert_eq!(
        fs::read_to_string(talks.join("stand-in.unreadable.json")).unwrap(),
        "{ this is not a conversation"
    );
    ws.shutdown().unwrap();

    let kept = serde_json::json!({
        "agent": "Somebody",
        "session": "s1",
        "entries": [{ "you": "hello" }, { "something_new": 3 }, { "agent": "Hello." }],
    });
    fs::write(talks.join("stand-in.json"), kept.to_string()).unwrap();
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aa");
    assert_eq!(spoken(&ws)[..2], ["you: hello", "agent: Hello."]);
    assert_eq!(ws.agent().unwrap().agent, "Somebody");
    ws.shutdown().unwrap();
}

#[test]
fn models_said_the_older_way_are_chosen_the_same() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n")]);
    with_agent(&dir, python, &[agent, "older"]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aa");
    wait(&mut ws, "it is ready", |ws| {
        status(ws) == Some(Status::Ready)
    });
    assert_eq!(chosen(&ws, "model").as_deref(), Some("Small"));
    ws.feed("<Esc><Space>ambig<CR>");
    wait(&mut ws, "it has the model", |ws| {
        chosen(ws, "model").as_deref() == Some("Big")
    });
    ws.feed("<Space>aawhich<CR>");
    wait(&mut ws, "it says which", |ws| !said(ws).is_empty());
    assert!(said(&ws).starts_with("model big"), "{}", said(&ws));
    ws.feed("<Esc><Space>ao");
    assert_eq!(rows(&ws).len(), 1);
    ws.feed("<Esc>");
    ws.shutdown().unwrap();
}

/// Writes settings that define two agents, both the stand-in: `One`, the agent
/// in use, which also gets the arguments in `one_is`, and `Other`.
fn with_two_agents(dir: &TempDir, python: &str, one_is: &[&str]) {
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let mut one = vec![agent];
    one.extend(one_is);
    let settings = serde_json::json!({
        "agent": "One",
        "agents": [
            { "name": "One", "command": python, "args": one },
            { "name": "Other", "command": python, "args": [agent, "older"] },
        ],
    });
    fs::write(
        dir.path().join(".folio/settings.json"),
        settings.to_string(),
    )
    .unwrap();
}

/// Returns the name, the activity and the chosen flag of each agent in the open
/// list.
fn agents_listed(ws: &Workspace) -> Vec<(String, String, bool)> {
    let listed = rows(ws).into_iter();
    listed
        .map(|(name, doing, marked)| (name, doing, marked == Some(true)))
        .collect()
}

/// Returns the talk with the agent `spec`, whether it is shown or not.
fn talk_with<'a>(ws: &'a Workspace, spec: &str) -> Option<&'a folio_app::talk::Talk> {
    ws.agents().find(|talk| talk.spec == spec)
}

#[test]
fn another_agent_is_another_conversation_and_both_go_on() {
    let Some(python) = python() else {
        return;
    };
    let dir = vault(&[("note.md", "# Note\n")]);
    with_two_agents(&dir, python, &["held"]);
    let mut ws = open(&dir, "note.md");
    // The agent is held until the list shows "starting". Without the hold, the
    // agent can be ready before the list opens.
    ws.feed("<Space>aa<Esc><Space>ac");
    assert_eq!(agents_listed(&ws)[0].1, "starting");
    fs::write(dir.path().join(".folio/let-go"), "").unwrap();
    wait(&mut ws, "it is ready", |ws| {
        agents_listed(ws)[0].1 == "idle"
    });
    assert_eq!(agents_listed(&ws)[1].1, "");
    ws.feed("<Esc><Space>aahello<CR>");
    wait(&mut ws, "it answers", answered);
    assert_eq!(ws.agent().unwrap().spec, "One");
    ws.feed("slow<CR>");
    wait(
        &mut ws,
        "it starts thinking",
        |ws| matches!(spoken(ws).last(), Some(line) if line.starts_with("thought: ")),
    );

    ws.feed("<Esc><Space>ac");
    assert_eq!(
        agents_listed(&ws),
        [
            ("One".to_owned(), "working".to_owned(), true),
            ("Other".to_owned(), String::new(), false)
        ]
    );
    ws.feed("other<CR>");
    let talk = ws.agent().expect("a panel");
    assert_eq!((talk.spec.as_str(), talk.entries.len()), ("Other", 0));
    assert!(talk.focused && ws.settings().agent == "Other");
    assert!(ws.view().agent.is_some_and(|talk| talk.spec == "Other"));
    assert_eq!(ws.agents().count(), 2);
    let first = talk_with(&ws, "One").unwrap();
    assert_eq!(first.status, Status::Working);
    assert!(!first.focused);

    ws.feed("again<CR>");
    wait(&mut ws, "the other answers", answered);
    assert_eq!(
        spoken(&ws),
        ["you: again", "agent: You said: again (about note.md)"]
    );
    ws.feed("<Esc><Space>ac");
    assert_eq!(
        agents_listed(&ws),
        [
            ("One".to_owned(), "working".to_owned(), false),
            ("Other".to_owned(), "idle".to_owned(), true)
        ]
    );
    ws.feed("other<CR>");
    assert_eq!(spoken(&ws).len(), 2, "the conversation is as it was");

    ws.feed("<Esc><Space>acone<CR>");
    let talk = ws.agent().unwrap();
    assert_eq!((talk.spec.as_str(), talk.status), ("One", Status::Working));
    assert!(talk.focused && ws.settings().agent == "One");
    assert_eq!(
        spoken(&ws)[..3],
        [
            "you: hello",
            "agent: You said: hello (about note.md)",
            "you: slow"
        ]
    );
    assert_ne!(
        talk.version >> 32,
        talk_with(&ws, "Other").unwrap().version >> 32
    );
    ws.feed("<C-c>");
    wait(&mut ws, "it stops", |ws| status(ws) == Some(Status::Ready));
    assert_eq!(spoken(&ws).last().unwrap(), "note: Stopped.");

    ws.feed("<Esc><Space>ae");
    assert_eq!(message(&ws), "folio stopped the session with One");
    let talk = ws.agent().expect("the other");
    assert_eq!(talk.spec, "Other");
    assert!(!talk.focused && !talk.hidden);
    assert_eq!(ws.settings().agent, "Other");
    assert_eq!(ws.agents().count(), 1);
    assert_eq!(spoken(&ws).len(), 2);
    ws.feed("<Space>aa");
    assert!(
        ws.agent()
            .is_some_and(|talk| talk.focused && talk.spec == "Other")
    );
    ws.feed("<Esc><Space>ae");
    assert!(ws.agent().is_none() && ws.agents().count() == 0);
    ws.shutdown().unwrap();

    for kept in ["one.json", "other.json"] {
        assert!(
            dir.path().join(".folio/talks").join(kept).is_file(),
            "{kept}"
        );
    }
}

#[test]
fn an_agent_that_is_out_of_sight_has_the_vault_and_is_not_missed_when_it_asks() {
    let Some(python) = python() else {
        return;
    };
    let dir = vault(&[("note.md", "# Note\n")]);
    with_two_agents(&dir, python, &[]);
    let mut ws = open(&dir, "note.md");

    ws.feed("<Space>aalater<CR>");
    ws.focus_agent(false);
    ws.feed("<Space>acother<CR>");
    assert_eq!(ws.agent().unwrap().spec, "Other");
    wait(&mut ws, "the first has written", |ws| {
        talk_with(ws, "One").is_some_and(|talk| talk.status == Status::Ready)
            && ws.tab().editor.text().ends_with("Added later.\n")
    });
    let first = talk_with(&ws, "One").unwrap();
    assert!(
        matches!(first.entries.last(), Some(Entry::Agent(said)) if said == "Wrote it later"),
        "{:?}",
        first.entries
    );
    assert!(message(&ws).starts_with("one changed "), "{}", message(&ws));
    assert!(ws.view().problem.is_none());

    ws.feed("<Esc><Space>acone<CR>edit<CR>");
    ws.focus_agent(false);
    ws.feed("<Space>acother<CR>");
    wait(&mut ws, "the first asks leave", |ws| {
        talk_with(ws, "One").is_some_and(|talk| talk.asking.is_some())
    });
    assert_eq!(ws.view().problem, Some("One asks: Edit note.md"));
    ws.feed("<Esc>jk");
    assert_eq!(ws.view().problem, Some("One asks: Edit note.md"));
    wait(&mut ws, "the other is ready", |ws| {
        status(ws) == Some(Status::Ready)
    });
    ws.feed("<Space>ac");
    assert_eq!(
        agents_listed(&ws),
        [
            ("One".to_owned(), "asking".to_owned(), false),
            ("Other".to_owned(), "idle".to_owned(), true)
        ]
    );
    ws.feed("one<CR>");
    assert!(ws.agent().is_some_and(|talk| talk.asking.is_some()));
    assert!(ws.view().problem.is_none(), "it can be seen to be asking");
    ws.feed("y");
    wait(&mut ws, "it finishes", |ws| {
        status(ws) == Some(Status::Ready)
    });
    assert!(
        ws.tab()
            .editor
            .text()
            .ends_with("Added later.\nAdded by the agent.\n")
    );

    ws.feed("edit<CR>");
    ws.run_command(Command::HideAgent);
    wait(&mut ws, "it asks leave", |ws| {
        ws.agent().is_some_and(|talk| talk.asking.is_some())
    });
    assert_eq!(ws.view().problem, Some("One asks: Edit note.md"));
    ws.feed("<Space>acother<CR>");
    ws.run_command(Command::StopAgent);
    let talk = ws.agent().expect("the one that is going");
    assert_eq!(talk.spec, "One");
    assert!(talk.asking.is_some() && !talk.hidden);
    assert!(ws.view().problem.is_none());
    ws.shutdown().unwrap();
}

#[test]
fn a_note_can_be_made_what_it_was() {
    let dir = vault(&[("note.md", "one\n")]);
    let mut ws = open(&dir, "note.md");
    ws.feed("Gotwo<Esc>");
    let theirs = ws.session().runtime().block_on(async {
        let client = folio_ipc::Client::connect(dir.path(), "ana").await.unwrap();
        client.open("note.md").await.unwrap()
    });
    wait(&mut ws, "they have what was typed", |_| {
        theirs.doc().text() == "one\ntwo\n"
    });
    ws.session()
        .runtime()
        .block_on(theirs.append("three\n"))
        .unwrap();
    wait(&mut ws, "their line arrives", |ws| {
        ws.tab().editor.text().ends_with("three\n")
    });
    ws.feed("Gofour<Esc>");
    assert_eq!(ws.tab().editor.text(), "one\ntwo\nthree\nfour\n");
    wait(&mut ws, "the peer receives the fourth line", |_| {
        theirs.text() == "one\ntwo\nthree\nfour\n"
    });

    ws.feed("<Space>nh");
    assert_eq!(heading(&ws), "History");
    let listed = rows(&ws);
    let who: Vec<&str> = listed
        .iter()
        .map(|(row, ..)| row.rsplit("  ").next().unwrap_or(""))
        .collect();
    assert_eq!(who[..3], ["me", "ana", "me"], "{listed:?}");
    assert!(listed.iter().all(|(row, ..)| row.starts_with("just now")));
    assert_eq!(listed[0].1, "+1", "the latest added a line");
    assert_eq!(listed[1].1, "+1");

    ws.feed("ana<CR>");
    assert_eq!(ws.tab().editor.text(), "one\ntwo\nthree\n");
    assert_eq!(message(&ws), "Restored");
    wait(&mut ws, "they see it", |_| {
        theirs.doc().text() == "one\ntwo\nthree\n"
    });
    ws.feed("u");
    assert_eq!(ws.tab().editor.text(), "one\ntwo\nthree\nfour\n");
    ws.feed("<Space>nh<CR>");
    assert_eq!(message(&ws), "The note is the same as it was then");
    ws.session().runtime().block_on(theirs.close()).unwrap();
    ws.shutdown().unwrap();
}

/// Sleeps 1.1 seconds, because the window tells the changes of others by the
/// second of the change.
fn a_second_later() {
    std::thread::sleep(Duration::from_millis(1100));
}

/// Returns the hint text under the open picker, or an empty string.
fn hint(ws: &Workspace) -> &'static str {
    match ws.overlay() {
        folio_app::Overlay::Picker(picker) => picker.hint(),
        _ => "",
    }
}

/// Returns the path and the detail text of each row of the open picker.
fn changed(ws: &Workspace) -> Vec<(String, String)> {
    let mut listed: Vec<(String, String)> = rows(ws)
        .into_iter()
        .map(|(path, said, _)| (path, said))
        .collect();
    listed.sort();
    listed
}

fn on_disk(dir: &TempDir, path: &str) -> String {
    fs::read_to_string(dir.path().join(path)).unwrap_or_default()
}

#[test]
fn what_others_changed_in_notes_that_are_not_open_is_listed_and_put_back() {
    let dir = vault(&[
        ("note.md", "# Note\n"),
        ("a.md", "# A\n\nfirst\nsecond\n"),
        ("work/b.md", "# B\n\nalpha\nbeta\n"),
        ("mine.md", "# Mine\n"),
    ]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aw");
    assert_eq!(heading(&ws), "What they changed");
    assert!(rows(&ws).is_empty(), "{:?}", rows(&ws));
    ws.feed("<Esc>");
    a_second_later();

    let ana = Session::connect(dir.path(), "ana").unwrap();
    let (a, _) = ana.open("a.md", String::new).unwrap();
    ana.runtime().block_on(a.append("third\n")).unwrap();
    ana.runtime().block_on(a.append("fourth\n")).unwrap();
    ana.close(a);
    let (made, created) = ana.open("made.md", || "# Made\n".to_owned()).unwrap();
    assert!(created);
    ana.close(made);
    let bot = Session::connect(dir.path(), "bot").unwrap();
    let (b, _) = bot.open("work/b.md", String::new).unwrap();
    let at = "# B\n\n".chars().count();
    bot.runtime()
        .block_on(b.splice(at, "alpha".chars().count(), "ALPHA"))
        .unwrap();
    bot.close(b);
    bot.shutdown().unwrap();
    ws.open_path("mine.md", None);
    ws.feed("Gomore<Esc>");
    ws.open_path("note.md", None);
    assert_eq!(ws.tabs().len(), 2);

    ws.feed("<Space>aw");
    assert_eq!(
        changed(&ws),
        [
            ("a.md".to_owned(), "ana  just now".to_owned()),
            ("made.md".to_owned(), "ana  just now  new".to_owned()),
            ("work/b.md".to_owned(), "bot  just now".to_owned()),
        ]
    );
    ws.feed("a.md");
    assert_eq!(rows(&ws)[0].0, "a.md");
    assert_eq!(hint(&ws), "Ctrl-Z undo");

    ws.feed("<C-z>");
    assert_eq!(
        message(&ws),
        "folio restored the text that ana changed in a.md"
    );
    assert_eq!(ws.tabs().len(), 2, "it was not opened");
    assert_eq!(changed(&ws).len(), 1, "{:?}", changed(&ws));
    wait(&mut ws, "it is written down", |_| {
        on_disk(&dir, "a.md") == "# A\n\nfirst\nsecond\n"
    });
    ws.feed("<C-u>");
    assert_eq!(changed(&ws).len(), 2);

    ws.feed("b.md<CR>");
    assert_eq!(ws.tab().path, "work/b.md");
    assert_eq!(ws.tab().editor.text(), "# B\n\nALPHA\nbeta\n");
    assert_eq!(ws.view().others, [(2, 2)]);
    assert_eq!(ws.tab().editor.line_col().0, 2);
    ws.feed("<Space>au");
    assert_eq!(ws.tab().editor.text(), "# B\n\nalpha\nbeta\n");
    assert_eq!(message(&ws), "folio restored the text that bot changed");
    ws.feed("u");
    assert_eq!(ws.tab().editor.text(), "# B\n\nALPHA\nbeta\n");
    ws.feed("<C-r>");

    ws.feed("<Space>aw");
    assert_eq!(
        changed(&ws),
        [("made.md".to_owned(), "ana  just now  new".to_owned())]
    );
    assert_eq!(hint(&ws), "Del delete");
    ws.feed("<Del>");
    assert_eq!(heading(&ws), "Are you sure?");
    ws.feed("y");
    assert_eq!(
        message(&ws),
        "folio deleted made.md (it is in the deleted notes)"
    );
    ws.feed("<Space>aw");
    assert!(rows(&ws).is_empty(), "{:?}", rows(&ws));
    ws.feed("<Esc>");

    ws.open_path("a.md", None);
    assert_eq!(ws.tab().editor.text(), "# A\n\nfirst\nsecond\n");
    ws.feed("<Space>nh");
    let listed = rows(&ws);
    assert_eq!(listed[0].0, "just now  me", "{listed:?}");
    assert_eq!(listed[0].1, "\u{2212}2", "two lines went");
    assert!(listed[1].0.ends_with("ana"), "{listed:?}");
    ws.feed("<Esc>");

    let (mine, _) = ana.open("mine.md", String::new).unwrap();
    ana.runtime().block_on(mine.append("theirs\n")).unwrap();
    let tab = |ws: &Workspace| {
        let found = ws.tabs().iter().find(|tab| tab.path == "mine.md");
        found.map_or(String::new(), |tab| tab.editor.text())
    };
    wait(&mut ws, "their line arrives", |ws| {
        tab(ws).ends_with("theirs\n")
    });
    ws.feed("<Space>aw");
    assert_eq!(
        changed(&ws),
        [("mine.md".to_owned(), "ana  just now".to_owned())]
    );
    ws.feed("<C-z><Esc>");
    assert_eq!(tab(&ws), "# Mine\nmore\n");
    ws.open_path("mine.md", None);
    ws.feed("u");
    assert_eq!(tab(&ws), "# Mine\nmore\ntheirs\n");
    ana.close(mine);
    ana.shutdown().unwrap();

    fs::write(dir.path().join("a.md"), "# A\n\nfirst\nsecond\nby hand\n").unwrap();
    wait(&mut ws, "what it wrote is taken in", |ws| {
        ws.run_command(Command::TheirChanges);
        changed(ws).contains(&("a.md".to_owned(), "fs  just now".to_owned()))
    });
    ws.shutdown().unwrap();
}

#[test]
fn what_an_agent_changed_in_other_notes_is_listed_under_its_name() {
    let Some(python) = python() else {
        return;
    };
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.py");
    let dir = vault(&[("note.md", "# Note\n"), ("other.md", "# Other\n")]);
    with_agent(&dir, python, &[agent]);
    let mut ws = open(&dir, "note.md");
    ws.feed("<Space>aaelsewhere<CR><Esc><Space>aw");
    assert!(rows(&ws).is_empty(), "{:?}", rows(&ws));
    wait(&mut ws, "it has finished", |ws| {
        answered(ws) && !rows(ws).is_empty()
    });
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(
        changed(&ws),
        [
            ("made.md".to_owned(), "stand-in  just now  new".to_owned()),
            ("other.md".to_owned(), "stand-in  just now".to_owned()),
        ]
    );
    ws.feed("other");
    let folio_app::Overlay::Picker(picker) = ws.overlay() else {
        panic!("the list is up");
    };
    let buttons: Vec<&str> = (picker.items[0].buttons.iter())
        .map(|button| button.label)
        .collect();
    assert_eq!(buttons, ["undo"]);
    ws.picker_click(0, Some(0));
    assert_eq!(
        message(&ws),
        "folio restored the text that stand-in changed in other.md"
    );
    wait(&mut ws, "it is written down", |_| {
        on_disk(&dir, "other.md") == "# Other\n"
    });
    assert_eq!(ws.tabs().len(), 1, "it was not opened");
    assert!(matches!(ws.overlay(), folio_app::Overlay::Picker(_)));
    ws.shutdown().unwrap();
}
