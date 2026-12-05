//! Tests of the switch from one vault to another, the list of vaults and the
//! groups of the Space menu. The Space menu leads to the list. The tests drive
//! real vaults by keys with no screen.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use folio_app::{
    Flow, Options, Overlay, PickerKind, Session, Trust, Workspace,
    vaults::{self, Registry},
};
use folio_core::Vault;
use folio_editor::{Keymap, Mode};
use tempfile::TempDir;

fn vault(root: &Path, notes: &[(&str, &str)]) {
    fs::create_dir_all(root).unwrap();
    Vault::init(root).unwrap();
    for (path, text) in notes {
        fs::write(root.join(path), text).unwrap();
    }
}

fn open(root: &Path, note: &str) -> Workspace {
    open_with(root, note, Trust::Asked(None))
}

/// Returns a workspace on `root` with `note` open and what the vault asks to
/// run allowed. A window never allows it unasked.
fn open_allowed(root: &Path, note: &str) -> Workspace {
    open_with(root, note, Trust::Given)
}

fn open_with(root: &Path, note: &str, trust: Trust) -> Workspace {
    let session = Session::connect(root, "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust,
    };
    Workspace::open(session, note, options).unwrap()
}

/// Returns the label and detail of each row of the open list, or an empty list
/// if none is open.
fn rows(ws: &Workspace) -> Vec<(String, String)> {
    let Overlay::Picker(picker) = ws.overlay() else {
        return Vec::new();
    };
    let row = |item: &folio_app::Item| (item.label.clone(), item.detail.clone());
    picker.items.iter().map(row).collect()
}

fn labels(ws: &Workspace) -> Vec<String> {
    rows(ws).into_iter().map(|(label, _)| label).collect()
}

fn kind(ws: &Workspace) -> Option<PickerKind> {
    match ws.overlay() {
        Overlay::Picker(picker) => Some(picker.kind),
        _ => None,
    }
}

fn said(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

fn known(registry: &Registry) -> Vec<String> {
    registry.list().iter().map(vaults::Known::name).collect()
}

/// Replaces the text of the open input line with `path`. Fails if no input line
/// is open.
fn type_path(ws: &mut Workspace, path: &Path) {
    assert!(matches!(ws.overlay(), Overlay::Input(_)), "nothing asks");
    ws.feed("<C-u>");
    ws.text_input(&path.to_string_lossy());
}

#[test]
fn another_vault_is_gone_to_and_come_back_to() {
    let dir = TempDir::new().unwrap();
    let (work, home) = (dir.path().join("Work"), dir.path().join("Home"));
    vault(&work, &[("plan.md", "# Plan\n"), ("ideas.md", "# Ideas\n")]);
    vault(
        &home,
        &[("inbox.md", "# Inbox\n"), ("garden.md", "# Garden\n")],
    );
    let registry = Registry::at(dir.path().join("config/vaults.json"));
    registry.remember(&home, None);

    let mut ws = open(&work, "plan.md");
    assert!(
        registry.find(&work).is_none(),
        "nothing keeps a list unasked"
    );
    ws.set_registry(Some(registry.clone()));
    assert_eq!(known(&registry), ["Work", "Home"]);
    ws.feed(":e ideas<CR>");

    ws.feed("<Space>v");
    assert_eq!(kind(&ws), Some(PickerKind::Vaults));
    assert_eq!(
        labels(&ws),
        [
            "Work",
            "Home",
            "Browse\u{2026}",
            "Open folder\u{2026}",
            "New vault\u{2026}",
            "Join by pairing code\u{2026}"
        ]
    );
    assert!(rows(&ws)[0].1.ends_with("Work"), "where it is");

    assert!(!ws.take_vault_changed());
    ws.feed("home<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(vaults::same(ws.session().root(), &home));
    assert_eq!(ws.tab().path, "inbox.md");
    assert_eq!(said(&ws), "Vault: Home");
    assert!(ws.take_vault_changed() && !ws.take_vault_changed());
    ws.feed(":e garden<CR>Gogrows<Esc>:w<CR>");
    assert_eq!(
        fs::read_to_string(home.join("garden.md")).unwrap(),
        "# Garden\ngrows\n"
    );
    assert_eq!(known(&registry), ["Home", "Work"]);

    ws.feed("<Space>vwork<CR>");
    assert!(vaults::same(ws.session().root(), &work));
    assert_eq!(ws.tab().path, "ideas.md");
    let left = registry.find(&home).unwrap();
    assert_eq!(left.note.as_deref(), Some("garden.md"));

    ws.take_vault_changed();
    ws.feed("<Space>v<CR>");
    assert_eq!(said(&ws), "Work is already open");
    assert!(!ws.take_vault_changed());

    ws.feed("<Space>vhome<Del>");
    assert_eq!(kind(&ws), Some(PickerKind::Vaults), "still choosing");
    assert!(!labels(&ws).contains(&"Home".to_owned()));
    assert_eq!(known(&registry), ["Work"]);
    assert!(home.join("garden.md").is_file());
    ws.feed("<Esc>");
    ws.shutdown().unwrap();
}

#[test]
fn a_folder_is_opened_as_a_vault_by_its_path() {
    let dir = TempDir::new().unwrap();
    let work = dir.path().join("Work");
    vault(&work, &[("plan.md", "# Plan\n")]);
    let loose = dir.path().join("Loose notes");
    fs::create_dir_all(&loose).unwrap();
    fs::write(loose.join("one.md"), "kept as it is\n").unwrap();
    let registry = Registry::at(dir.path().join("config/vaults.json"));
    let mut ws = open(&work, "plan.md");
    ws.set_registry(Some(registry.clone()));

    ws.feed("<Space>vopen<CR>");
    let stroke = std::path::MAIN_SEPARATOR;
    type_path(
        &mut ws,
        &PathBuf::from(format!("{}{stroke}Loo", dir.path().display())),
    );
    ws.feed("<Tab>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("nothing asks")
    };
    assert!(
        input.text.ends_with(&format!("Loose notes{stroke}")),
        "{}",
        input.text
    );
    ws.feed("<CR>");
    assert!(vaults::same(ws.session().root(), &loose));
    assert!(loose.join(".folio").is_dir());
    assert_eq!(ws.tab().path, "one.md");
    assert_eq!(ws.tab().editor.text(), "kept as it is\n");
    assert!(!loose.join("inbox.md").exists());
    assert_eq!(known(&registry), ["Loose notes", "Work"]);

    assert!(ws.take_vault_changed());
    let fresh = dir.path().join("deep").join("Fresh");
    ws.feed("<Space>vopen<CR>");
    type_path(&mut ws, &fresh);
    ws.feed("<CR>");
    assert!(said(&ws).starts_with("There is no folder"), "{}", said(&ws));
    assert!(!ws.take_vault_changed() && !fresh.exists());
    ws.feed("<Space>vnew<CR>");
    type_path(&mut ws, &fresh);
    ws.feed("<CR>");
    assert!(vaults::same(ws.session().root(), &fresh));
    assert_eq!(ws.tab().path, "inbox.md");
    assert!(ws.take_vault_changed());

    ws.drop_file(&work);
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    assert_eq!(labels(&ws), ["Open Work as a vault", "Stay here"]);
    ws.feed("<Down><CR>");
    assert!(vaults::same(ws.session().root(), &fresh));
    ws.drop_file(&work);
    ws.feed("<CR>");
    assert!(vaults::same(ws.session().root(), &work));
    assert_eq!(ws.tab().path, "plan.md", "where it was left");

    ws.shutdown().unwrap();
    assert_eq!(known(&registry), ["Work", "Fresh", "Loose notes"]);
    assert_eq!(registry.latest().unwrap().note.as_deref(), Some("plan.md"));
}

#[test]
fn the_space_menu_keeps_what_is_done_less_often_in_groups() {
    let dir = TempDir::new().unwrap();
    vault(
        dir.path(),
        &[("note.md", "- [ ] a task\n"), ("other.md", "# Other\n")],
    );
    let mut ws = open(dir.path(), "note.md");
    let shown = |ws: &Workspace| -> (String, Vec<(String, String)>) {
        let Overlay::Menu(menu) = ws.overlay() else {
            panic!("no menu")
        };
        let entry = |entry: &folio_app::MenuEntry| (entry.key.clone(), entry.label.clone());
        (menu.title.clone(), menu.entries.iter().map(entry).collect())
    };
    let has = |entries: &[(String, String)], key: &str, label: &str| {
        (entries.iter()).any(|(has, named)| has == key && named == label)
    };

    ws.feed("<Space>");
    let (title, entries) = shown(&ws);
    assert_eq!(title, "", "what Space opens needs no name");
    assert!(has(&entries, "f", "Find note"));
    assert!(has(&entries, "a", "Agent \u{2026}") && has(&entries, "t", "Toggle \u{2026}"));
    assert!(
        entries
            .iter()
            .all(|(key, _)| key == "1-9" || !key.chars().any(char::is_uppercase)),
        "no key of the menu needs Shift"
    );
    assert!(entries.len() < 30, "{} entries", entries.len());

    ws.feed("t");
    let (title, entries) = shown(&ws);
    assert_eq!(title, "Toggle");
    assert!(has(&entries, "n", "Line numbers"));
    assert!(!entries.iter().any(|(key, _)| key == "f"));
    ws.feed("<BS>");
    assert_eq!(shown(&ws).0, "");
    ws.feed("ts");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(!ws.settings().spelling);
    assert_eq!(said(&ws), "Spell check is off");

    ws.feed("<Space>nZ");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().editor.text(), "- [ ] a task\n");
    ws.feed(":e other<CR><Space>1");
    assert_eq!(ws.active(), 0);
    ws.feed("<Space>w2");
    assert_eq!(ws.active(), 0, "not from inside a group");
    ws.feed("<Space>wn");
    assert_eq!(ws.active(), 1);
    ws.feed("<Space>wp");
    assert_eq!(ws.active(), 0);

    ws.feed("<Space>");
    let (_, entries) = shown(&ws);
    let notes = entries.iter().position(|(key, _)| key == "n").unwrap();
    assert_eq!(ws.menu_click(notes), Flow::Continue);
    let (title, entries) = shown(&ws);
    assert_eq!(title, "Note");
    let trash = (entries.iter()).position(|(_, label)| label == "Deleted notes");
    ws.menu_click(trash.unwrap());
    assert_eq!(kind(&ws), Some(PickerKind::Trash));
    ws.feed("<Esc>");

    ws.feed("<Space>p");
    let listed = rows(&ws);
    let keys = |name: &str| -> String {
        let found = listed.iter().find(|(label, _)| label == name);
        found.map_or(String::new(), |(_, keys)| keys.clone())
    };
    assert_eq!(keys("Agent: talk"), "Space a a");
    assert_eq!(keys("Find note"), "Space f, Ctrl-P");
    assert_eq!(keys("Window: quit"), "Space w q, :qa");
    ws.feed("<Esc><Space>wq");
    ws.shutdown().unwrap();
}

#[test]
fn leaving_an_agents_panel_is_coming_back_to_normal_mode() {
    let dir = TempDir::new().unwrap();
    vault(dir.path(), &[("note.md", "some words\n")]);
    // The panel exists even if the agent program cannot be started.
    let settings = serde_json::json!({
        "agent": "Nobody",
        "agents": [{ "name": "Nobody", "command": "no-such-agent-program-at-all" }],
    });
    fs::write(
        dir.path().join(".folio/settings.json"),
        settings.to_string(),
    )
    .unwrap();
    let mut ws = open_allowed(dir.path(), "note.md");

    ws.feed("A more");
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    ws.run_command(folio_app::Command::Agent);
    let talk = ws.agent().expect("a panel");
    assert!(talk.focused && !talk.hidden);
    assert_eq!(
        (
            talk.keys.talk.as_str(),
            talk.keys.hide.as_str(),
            talk.keys.end.as_str()
        ),
        ("Space a a", "Space a h", "Space a e")
    );
    ws.feed("hello");
    assert_eq!(ws.agent().unwrap().input, "hello");
    assert_eq!(ws.tab().editor.text(), "some words more\n");

    ws.feed("<Esc>");
    assert!(!ws.agent().unwrap().focused);
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);
    ws.feed("x");
    assert_eq!(ws.tab().editor.text(), "some words mor\n");

    ws.feed("<Space>ah");
    assert!(ws.view().agent.is_none() && ws.agent().is_some());
    assert_eq!(said(&ws), "The agent panel is hidden");
    ws.feed("ix");
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    ws.run_command(folio_app::Command::HideAgent);
    assert!(ws.view().agent.is_some_and(|talk| talk.focused));
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);
    ws.feed("<Esc>i");
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    ws.focus_agent(true);
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);

    ws.feed("<Esc><Space>ae");
    assert!(ws.agent().is_none());
    assert_eq!(said(&ws), "folio stopped the session with Nobody");
    ws.shutdown().unwrap();
}

#[test]
fn labels_in_a_notes_header_are_offered_as_they_are_typed() {
    let dir = TempDir::new().unwrap();
    vault(
        dir.path(),
        &[
            ("a.md", "---\ntags: [project, reading]\n---\n# A\n"),
            ("b.md", "Some #prose and a #plan.\n"),
            ("new.md", "---\ntags: [reading, \n---\n# New\n"),
        ],
    );
    let mut ws = open(dir.path(), "new.md");
    let offered = |ws: &mut Workspace| -> Vec<String> {
        let view = ws.view();
        view.completion.map_or(Vec::new(), |completion| {
            completion
                .items
                .iter()
                .map(|item| item.insert.clone())
                .collect()
        })
    };

    ws.feed("ggjA");
    assert_eq!(offered(&mut ws), ["plan", "project", "prose"]);
    ws.feed("pr");
    assert_eq!(offered(&mut ws), ["project", "prose"]);
    ws.feed("<Tab>");
    assert_eq!(
        ws.tab().editor.text(),
        "---\ntags: [reading, project\n---\n# New\n"
    );
    ws.feed(", p");
    assert_eq!(
        offered(&mut ws),
        ["plan", "prose"],
        "not what it has already"
    );
    ws.feed("<Down><Tab>]");
    assert_eq!(
        ws.tab().editor.text(),
        "---\ntags: [reading, project, prose]\n---\n# New\n"
    );
    assert!(offered(&mut ws).is_empty(), "the list is closed");

    ws.feed("<Esc>Go#pl");
    assert_eq!(offered(&mut ws), ["#plan"]);
    ws.feed("<Esc>ggotitle: pr");
    assert!(offered(&mut ws).is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn the_folder_to_begin_in_is_not_kept_once_somewhere_else_is_chosen() {
    let dir = TempDir::new().unwrap();
    let registry = Registry::at(dir.path().join("config/vaults.json"));
    let mine = dir.path().join("Mine");
    vault(&mine, &[("a.md", "# A\n")]);

    let starter = vaults::prepare(&registry.starter()).unwrap();
    let note = "inbox.md";
    let mut ws = open(&starter, note);
    ws.set_registry(Some(registry.clone()));
    assert_eq!(known(&registry), ["notes"]);
    ws.open_vault(&mine);
    assert!(vaults::same(ws.session().root(), &mine));
    assert_eq!(known(&registry), ["Mine"]);
    ws.shutdown().unwrap();

    let mut ws = open(&starter, note);
    ws.set_registry(Some(registry.clone()));
    ws.feed("<Esc>Goa thought<Esc>");
    ws.open_vault(&mine);
    assert_eq!(known(&registry), ["Mine", "notes"]);
    ws.shutdown().unwrap();
}

#[test]
fn a_vault_whose_folder_has_gone_is_not_made_again_by_choosing_it() {
    let dir = TempDir::new().unwrap();
    let (work, gone) = (dir.path().join("Work"), dir.path().join("Gone"));
    vault(&work, &[("plan.md", "# Plan\n")]);
    vault(&gone, &[("a.md", "# A\n")]);
    let registry = Registry::at(dir.path().join("config/vaults.json"));
    registry.remember(&gone, None);
    let mut ws = open(&work, "plan.md");
    ws.set_registry(Some(registry.clone()));
    fs::remove_dir_all(&gone).unwrap();

    ws.feed("<Space>v");
    let listed = rows(&ws);
    assert_eq!(listed[1].0, "Gone");
    assert!(listed[1].1.starts_with("missing"), "{}", listed[1].1);
    ws.feed("<Down><CR>");
    assert!(!gone.exists(), "nothing is made where it was");
    assert!(vaults::same(ws.session().root(), &work));
    assert!(!ws.take_vault_changed());
    assert!(said(&ws).contains("does not exist"), "{}", said(&ws));
    assert_eq!(kind(&ws), Some(PickerKind::Vaults));
    ws.feed("<Down><Del><Esc>");
    assert_eq!(known(&registry), ["Work"]);
    ws.shutdown().unwrap();
}
