//! Tests for the pages that look after a vault: all its notes, the presets that
//! new notes start from, and the settings. The tests send keys and pointer
//! clicks to a `Workspace` on a real vault and use no screen.

use std::{fs, sync::Arc};

use folio_app::{
    Command, Flow, Numbers, Options, Overlay, PickerKind, Session, Trust, Workspace, page::Control,
};
use folio_core::Vault;
use folio_editor::{Keymap, Mode};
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
    open_with(dir, note, Trust::Asked(None))
}

/// Returns a workspace with `note` open and the programs that the vault asks to
/// run allowed.
fn open_allowed(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Trust::Given)
}

fn open_with(dir: &TempDir, note: &str, trust: Trust) -> Workspace {
    let session = Session::connect(dir.path(), "test").unwrap();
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

/// Returns the labels of the rows of the open picker. Panics if no picker is
/// open.
fn rows(ws: &Workspace) -> Vec<String> {
    match ws.overlay() {
        Overlay::Picker(picker) => picker.items.iter().map(|item| item.label.clone()).collect(),
        _ => panic!("no list is up"),
    }
}

/// Waits until the text of the tab equals `expected`, for 10 seconds at most. A
/// note that the vault changes, for example a link after a move, reaches the
/// window a moment later.
fn reads(ws: &mut Workspace, expected: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ws.tab().editor.text() != expected {
        let now = ws.tab().editor.text();
        assert!(
            std::time::Instant::now() < deadline,
            "the note reads {now:?} and not {expected:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        ws.pump();
    }
}

fn kind(ws: &Workspace) -> Option<PickerKind> {
    match ws.overlay() {
        Overlay::Picker(picker) => Some(picker.kind),
        _ => None,
    }
}

const NOTES: &[(&str, &str)] = &[
    ("index.md", "# Index\n"),
    ("work/plan.md", "---\ntags: [work]\n---\n# Plan\n"),
    ("old.md", "# Old\n"),
];

#[test]
fn all_the_notes_are_on_one_page_to_open_rename_and_delete() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>g");
    assert_eq!(kind(&ws), Some(PickerKind::Manage));
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "work/", "index.md", "old.md"]
    );
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.items[2].detail, "1 note");
    let buttons = |row: usize| -> Vec<&str> {
        let buttons = picker.items[row].buttons.iter();
        buttons.map(|button| button.label).collect()
    };
    assert_eq!(buttons(2), ["rename", "delete"]);
    assert_eq!(buttons(4), ["rename", "move", "labels", "delete"]);

    ws.feed("<Down><Down><Down><Down><Del>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    ws.feed("<CR>");
    assert_eq!(
        rows(&ws).len(),
        5,
        "still there, and back on the page of notes"
    );
    assert!(dir.path().join("old.md").exists());
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.items[picker.selected].label, "old.md");

    ws.feed("<Del><Up><CR>");
    assert_eq!(
        rows(&ws),
        [
            "New note",
            "New folder",
            "Deleted notes",
            "work/",
            "index.md"
        ]
    );
    assert!(!dir.path().join("old.md").exists());

    ws.feed("<Up><Up><CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Trash));
    assert_eq!(rows(&ws), ["old.md"]);
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.items[0].detail, "just now");
    ws.feed("<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().path, "old.md");
    assert_eq!(ws.tab().editor.text(), "# Old\n");
    assert!(dir.path().join("old.md").exists());
    ws.feed("<Space>gold<Del><Up><CR>");
    assert_eq!(
        rows(&ws),
        [
            "New note",
            "New folder",
            "Deleted notes",
            "work/",
            "index.md"
        ]
    );

    ws.feed("plan");
    assert_eq!(rows(&ws), ["work/plan.md"]);
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.items[0].detail, "#work");

    ws.feed("<C-r>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked where to")
    };
    assert_eq!(
        (input.title.as_str(), input.text.as_str()),
        ("Rename work/plan.md", "work/plan.md")
    );
    ws.feed("<C-u>projects/roadmap<CR>");
    assert_eq!(
        rows(&ws),
        [
            "New note",
            "New folder",
            "Deleted notes",
            "projects/",
            "work/",
            "index.md"
        ]
    );
    assert!(
        dir.path().join("projects/roadmap.md").exists()
            && !dir.path().join("work/plan.md").exists()
    );

    ws.feed("roadmap<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().path, "projects/roadmap.md");
    ws.shutdown().unwrap();
}

#[test]
fn deleting_the_note_being_shown_leaves_something_to_show() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "old.md");
    ws.feed("<Space>gold<Del><Up><CR><Esc>");
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(ws.tab().path, "inbox.md", "the last tab turns to the inbox");
    ws.feed("<Esc>");

    ws.feed(":e index<CR>:e work/plan<CR>");
    assert_eq!(ws.tabs().len(), 3);
    ws.feed("<Space>gwork/plan<Del><Up><CR><Esc>");
    let open: Vec<&str> = ws.tabs().iter().map(|tab| tab.path.as_str()).collect();
    assert_eq!(open, ["inbox.md", "index.md"]);
    ws.shutdown().unwrap();
}

#[test]
fn folders_are_made_looked_round_moved_and_deleted() {
    let dir = vault(&[
        ("index.md", "# Index\n\n![chart](work/pics/chart.png)\n"),
        (
            "work/plan.md",
            "# Plan\n\n![chart](pics/chart.png)\n![logo](../assets/logo.png)\n",
        ),
        ("work/2026/goals.md", "# Goals\n"),
    ]);
    fs::create_dir_all(dir.path().join("work/pics")).unwrap();
    fs::write(dir.path().join("work/pics/chart.png"), "png").unwrap();
    let mut ws = open(&dir, "index.md");
    let heading = |ws: &Workspace| match ws.overlay() {
        Overlay::Picker(picker) => picker.heading(),
        _ => panic!("no list is up"),
    };

    ws.feed("<Space>g<Down><Down>");
    assert_eq!(rows(&ws), ["New note", "New folder", "work/", "index.md"]);
    ws.feed("<Right>");
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "..", "2026/", "pics/", "plan.md"]
    );
    assert_eq!(heading(&ws), "Notes and folders  in work/");
    ws.feed("<Left>");
    assert_eq!(heading(&ws), "Notes and folders");

    ws.feed("<Down><CR>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked for a name")
    };
    assert_eq!(input.title, "New folder");
    ws.feed("ideas/later<CR>");
    assert!(dir.path().join("ideas/later").is_dir());
    assert_eq!(heading(&ws), "Notes and folders  in ideas/later/");
    assert_eq!(rows(&ws), ["New note", "New folder", ".."]);
    ws.feed("<CR>plain<CR>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked for a name")
    };
    assert_eq!(input.text, "ideas/later/");
    ws.feed("Someday<CR><Esc>");
    assert_eq!(ws.tab().path, "ideas/later/Someday.md");

    ws.feed("<Space>g<BS><BS>");
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "ideas/", "work/", "index.md"]
    );
    ws.feed("<Down><Down><Down><C-r>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked where to")
    };
    assert_eq!(
        (input.title.as_str(), input.text.as_str()),
        ("Rename work/", "work")
    );
    ws.feed("<C-u>projects/client<CR>");
    for moved in ["plan.md", "2026/goals.md", "pics/chart.png"] {
        assert!(
            dir.path().join("projects/client").join(moved).exists(),
            "{moved}"
        );
    }
    assert!(!dir.path().join("work").exists());
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "ideas/", "projects/", "index.md"]
    );
    ws.open_path("index.md", None);
    reads(
        &mut ws,
        "# Index\n\n![chart](projects/client/pics/chart.png)\n",
    );
    ws.open_path("projects/client/plan.md", None);
    reads(
        &mut ws,
        "# Plan\n\n![chart](pics/chart.png)\n![logo](../../assets/logo.png)\n",
    );

    ws.feed("<Space>nm");
    assert_eq!(kind(&ws), Some(PickerKind::Folders));
    assert_eq!(rows(&ws)[0], "The top of the vault");
    assert!(rows(&ws).contains(&"projects/client/2026/".to_owned()));
    ws.feed("2026<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().path, "projects/client/2026/plan.md");
    reads(
        &mut ws,
        "# Plan\n\n![chart](../pics/chart.png)\n![logo](../../../assets/logo.png)\n",
    );

    let showing =
        |ws: &Workspace| -> Vec<String> { ws.tabs().iter().map(|tab| tab.path.clone()).collect() };
    assert!(showing(&ws).contains(&"ideas/later/Someday.md".to_owned()));
    ws.feed("<Space>g<Down><Down><Del>");
    assert_eq!(rows(&ws), ["Delete ideas and the note in it", "Keep it"]);
    ws.feed("<Up><CR>");
    assert!(!dir.path().join("ideas").exists());
    assert_eq!(
        rows(&ws),
        [
            "New note",
            "New folder",
            "Deleted notes",
            "projects/",
            "index.md"
        ]
    );
    assert!(!showing(&ws).contains(&"ideas/later/Someday.md".to_owned()));

    ws.feed("<Down><C-r>/inner<CR>");
    assert!(dir.path().join("projects/client").is_dir());
    assert_eq!(
        ws.tab().editor.message(),
        Some("You cannot move a folder into itself")
    );
    ws.shutdown().unwrap();
}

#[test]
fn folders_in_the_side_panel_open_and_close_and_stay_so() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>e");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ws.panel().is_none_or(|panel| panel.folders.is_empty()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the panel never heard"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        ws.pump();
    }
    assert_eq!(ws.panel().unwrap().folders, ["work"]);
    assert!(ws.panel().unwrap().folded.is_empty());

    ws.toggle_folder("work");
    assert_eq!(ws.panel().unwrap().folded, ["work"]);
    ws.shutdown().unwrap();

    let mut ws = open(&dir, "index.md");
    assert_eq!(ws.settings().folded, ["work"]);
    assert_eq!(
        ws.panel().unwrap().folded,
        ["work"],
        "the panel is up again"
    );
    ws.toggle_folder("work");
    assert!(ws.settings().folded.is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn the_side_panel_lists_the_notes_there_are() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>e");
    let listed = |ws: &Workspace| -> Vec<String> {
        let notes = ws.panel().map_or(&[][..], |panel| &panel.notes[..]);
        notes.iter().map(|note| note.path.to_string()).collect()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while listed(&ws).len() < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "the panel never heard"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        ws.pump();
    }

    ws.feed("<Space>nn<CR>old<CR>");
    assert_eq!(ws.tab().path, "old.md");
    ws.feed("<Space>nr<C-u>older<CR>");
    assert!(
        listed(&ws).contains(&"older.md".to_owned()),
        "{:?}",
        listed(&ws)
    );
    assert!(
        !listed(&ws).contains(&"old.md".to_owned()),
        "{:?}",
        listed(&ws)
    );
    ws.feed("<Space>ndy");
    assert!(
        !listed(&ws).contains(&"older.md".to_owned()),
        "{:?}",
        listed(&ws)
    );

    ws.open_path("older.md", None);
    assert_ne!(ws.tab().path, "older.md");
    assert_eq!(
        ws.tab().editor.message(),
        Some("older.md is no longer there")
    );
    assert!(!dir.path().join("older.md").exists());
    ws.shutdown().unwrap();
}

#[test]
fn a_new_note_starts_from_a_preset_with_its_labels() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>nn");
    assert_eq!(kind(&ws), Some(PickerKind::Presets));
    assert_eq!(
        rows(&ws),
        [
            "note", "meeting", "project", "reading", "lab", "daily", "plain"
        ]
    );

    ws.feed("meet<CR>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked for a name")
    };
    assert_eq!(input.title, "New note (meeting)");
    ws.feed("work/Weekly sync<CR>");
    assert_eq!(ws.tab().path, "work/Weekly sync.md");
    let text = ws.tab().editor.text();
    assert!(
        text.starts_with("---\ntags: [meeting]\n---\n# Weekly sync\n\n"),
        "{text}"
    );
    assert!(text.contains("## To do\n\n- [ ] \n"));
    assert_eq!(ws.tab().editor.mode(), Mode::Insert, "ready to write in");
    assert_eq!(ws.view().labels, ["meeting"]);

    ws.feed("<Esc><Space>nn<Down><Down>");
    ws.picker_click(2, Some(1));
    assert_eq!(ws.settings().preset, "project");
    ws.feed("<Esc><C-p>Garden<CR>");
    assert_eq!(ws.tab().path, "Garden.md");
    assert!(
        ws.tab()
            .editor
            .text()
            .starts_with("---\ntags: [project]\n---\n# Garden\n\n## Goal\n")
    );
    ws.shutdown().unwrap();

    let ws = open(&dir, "index.md");
    assert_eq!(ws.settings().preset, "project");
    ws.shutdown().unwrap();
}

#[test]
fn the_labels_of_a_vault_are_looked_after_in_one_list() {
    let dir = vault(&[
        (
            "index.md",
            "---\ntags: [home]\n---\n# Index\n\nSee #work and #reading.\n",
        ),
        (
            "work/plan.md",
            "---\ntags: [Work, plan]\n---\n# Plan\n\nA #plan for #work.\n",
        ),
        ("old.md", "# Old\n\nA #reading list.\n"),
    ]);
    let mut ws = open(&dir, "index.md");
    let listed = |ws: &Workspace| -> Vec<(String, String)> {
        let Overlay::Picker(picker) = ws.overlay() else {
            panic!("no list is up")
        };
        let row = |item: &folio_app::Item| (item.label.to_lowercase(), item.detail.clone());
        picker.items.iter().map(row).collect()
    };
    let row = |label: &str, notes: &str| (label.to_owned(), notes.to_owned());

    ws.feed("<Space>#");
    assert_eq!(kind(&ws), Some(PickerKind::VaultLabels));
    assert_eq!(
        listed(&ws),
        [
            row("home", "1 note"),
            row("plan", "1 note"),
            row("reading", "2 notes"),
            row("work", "2 notes"),
        ]
    );
    ws.feed("read<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Notes));
    let found = rows(&ws);
    assert!(found.contains(&"index.md".to_owned()) && found.contains(&"old.md".to_owned()));
    assert!(!found.contains(&"work/plan.md".to_owned()), "{found:?}");
    ws.feed("<Esc>");

    ws.feed("<Space>#read<C-r>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked what to call it")
    };
    assert_eq!(
        (input.title.as_str(), input.text.as_str()),
        ("Rename #reading", "reading")
    );
    ws.feed("<C-u>To Read<CR>");
    assert_eq!(
        ws.tab().editor.message(),
        Some("#reading is #To-Read in 2 notes")
    );
    assert!(ws.tab().editor.text().contains("See #work and #To-Read."));
    file_has(&dir, "old.md", "A #To-Read list.");
    assert_eq!(kind(&ws), Some(PickerKind::VaultLabels));
    assert!(
        listed(&ws).contains(&row("to-read", "2 notes")),
        "{:?}",
        listed(&ws)
    );
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up")
    };
    assert_eq!(picker.items[picker.selected].label, "To-Read");

    ws.feed("plan<C-r><C-u>work<CR>");
    file_has(
        &dir,
        "work/plan.md",
        "tags: [Work]\n---\n# Plan\n\nA #work for #work.",
    );
    assert_eq!(
        listed(&ws),
        [
            row("home", "1 note"),
            row("to-read", "2 notes"),
            row("work", "2 notes"),
        ]
    );
    ws.feed("home<C-r><C-u>house<Esc>");
    assert_eq!(kind(&ws), Some(PickerKind::VaultLabels));
    assert!(listed(&ws).contains(&row("home", "1 note")));

    ws.feed("home<Del>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    ws.feed("n");
    assert_eq!(kind(&ws), Some(PickerKind::VaultLabels));
    assert!(ws.tab().editor.text().starts_with("---\ntags: [home]"));
    ws.feed("home<Del>y");
    assert_eq!(
        ws.tab().editor.message(),
        Some("folio removed #home from 1 note")
    );
    assert!(
        ws.tab().editor.text().starts_with("# Index"),
        "{}",
        ws.tab().editor.text()
    );
    assert_eq!(
        listed(&ws),
        [row("to-read", "2 notes"), row("work", "2 notes")]
    );
    ws.feed("to-read<Del>y");
    assert!(ws.tab().editor.text().contains("See #work and To-Read."));
    file_has(&dir, "old.md", "A To-Read list.");

    assert!(listed(&ws).is_empty() || listed(&ws) == [row("work", "2 notes")]);
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.shutdown().unwrap();
}

#[test]
fn a_vault_keeps_labels_that_no_note_has_yet() {
    let dir = vault(&[
        ("index.md", "# Index\n\nSee #work.\n"),
        ("old.md", "# Old\n"),
    ]);
    let mut ws = open(&dir, "index.md");
    let listed = |ws: &Workspace| -> Vec<(String, String)> {
        let Overlay::Picker(picker) = ws.overlay() else {
            panic!("no list is up")
        };
        let row = |item: &folio_app::Item| (item.label.to_lowercase(), item.detail.clone());
        picker.items.iter().map(row).collect()
    };
    let row = |label: &str, notes: &str| (label.to_owned(), notes.to_owned());
    let chosen = |ws: &Workspace| -> String {
        let Overlay::Picker(picker) = ws.overlay() else {
            panic!("no list is up")
        };
        picker.items[picker.selected].label.clone()
    };
    let kept = || fs::read_to_string(dir.path().join(".folio/labels.json")).unwrap();

    ws.feed("<Space>#To Read");
    assert_eq!(listed(&ws), [row("new label: to-read", "")]);
    ws.feed("<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::VaultLabels));
    assert_eq!(
        listed(&ws),
        [row("to-read", "no notes"), row("work", "1 note")]
    );
    assert_eq!(chosen(&ws), "To-Read");
    assert_eq!(kept(), "[\n  \"To-Read\"\n]\n");
    assert_eq!(ws.tab().editor.text(), "# Index\n\nSee #work.\n");
    ws.feed("TO-READ");
    assert_eq!(listed(&ws), [row("to-read", "no notes")]);
    ws.feed("<Esc>");

    ws.feed("<Space>nl");
    assert_eq!(kind(&ws), Some(PickerKind::Labels));
    assert!(
        listed(&ws).contains(&row("to-read", "no notes")),
        "{:?}",
        listed(&ws)
    );
    ws.feed("to-read<CR><Esc>");
    assert!(
        ws.tab().editor.labels().contains(&"To-Read".to_owned()),
        "{}",
        ws.tab().editor.text()
    );
    ws.feed("Go#To");
    let view = ws.view();
    let suggested: Vec<String> = view.completion.map_or(Vec::new(), |completion| {
        completion.items.iter().map(|s| s.label.clone()).collect()
    });
    assert!(
        suggested.iter().any(|s| s.contains("To-Read")),
        "{suggested:?}"
    );
    ws.feed("<Esc>u");

    ws.feed("<Space>nlto-read<CR><Esc>");
    assert!(!ws.tab().editor.labels().contains(&"To-Read".to_owned()));
    ws.feed("<Space>#");
    assert!(
        listed(&ws).contains(&row("to-read", "no notes")),
        "{:?}",
        listed(&ws)
    );

    ws.feed("to-read<C-r><C-u>later<CR>");
    assert_eq!(ws.tab().editor.message(), Some("#To-Read is #later"));
    assert_eq!(
        listed(&ws),
        [row("later", "no notes"), row("work", "1 note")]
    );
    assert_eq!(kept(), "[\n  \"later\"\n]\n");
    ws.feed("later<Del>");
    assert_eq!(kind(&ws), Some(PickerKind::VaultLabels));
    assert_eq!(ws.tab().editor.message(), Some("folio deleted #later"));
    assert_eq!(listed(&ws), [row("work", "1 note")]);
    assert_eq!(kept(), "[]\n");

    fs::write(dir.path().join(".folio/labels.json"), "[\"Work\"]").unwrap();
    ws.feed("<Esc><Space>#");
    assert_eq!(listed(&ws), [row("work", "1 note")]);
    ws.feed("work<Del>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    ws.feed("y");
    assert_eq!(
        ws.tab().editor.message(),
        Some("folio removed #work from 1 note")
    );
    assert_eq!(kept(), "[]\n");
    assert!(listed(&ws).is_empty(), "{:?}", listed(&ws));
    ws.shutdown().unwrap();
}

#[test]
fn a_dot_in_a_notes_name_is_part_of_the_name() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>nn<CR>v1.2 plan<CR>");
    assert_eq!(ws.tab().path, "v1.2 plan.md");
    assert!(ws.tab().editor.text().contains("# v1.2 plan"));
    ws.feed("<Esc><C-p>notes of 3.5<CR>");
    assert_eq!(ws.tab().path, "notes of 3.5.md");
    ws.feed("<Esc><Space>nr<C-u>work/v2.0 plan<CR>");
    assert_eq!(ws.tab().path, "work/v2.0 plan.md");
    ws.feed("<Space>nr<C-u>work/paper.typ<CR>");
    assert_eq!(ws.tab().path, "work/paper.typ");
    ws.feed("<Space>nr<C-u>work/paper 1.1<CR>");
    assert_eq!(ws.tab().path, "work/paper 1.1.typ");

    let before = ws.tab().editor.text();
    ws.feed("<Space>nn<CR>old<CR>");
    assert_eq!(ws.tab().path, "old.md");
    assert_eq!(ws.tab().editor.text(), "# Old\n");
    assert_eq!(ws.tab().editor.message(), Some("old.md was there already"));
    assert_eq!(
        ws.tab().editor.mode(),
        Mode::Normal,
        "not opened to be typed in"
    );
    assert!(!before.is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn a_vault_can_change_its_presets_and_add_its_own() {
    let dir = vault(&[
        ("index.md", "# Index\n"),
        (
            "templates/recipe.md",
            "---\ntags: [food]\n---\n# {{title}}\n\nServes \n",
        ),
    ]);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>nn");
    assert_eq!(rows(&ws)[0], "recipe", "the vault's own come first");
    ws.feed("<CR>Soup<CR>");
    assert_eq!(
        ws.tab().editor.text(),
        "---\ntags: [food]\n---\n# Soup\n\nServes \n"
    );

    ws.feed("<Esc><Space>nnmeeting<C-e>");
    assert_eq!(ws.tab().path, "templates/meeting.md");
    assert!(ws.tab().editor.text().contains("tags: [meeting]"));
    ws.feed(":%s/meeting/standup/<CR>:w<CR>");
    ws.feed("<Space>nnmeeting<CR>Monday<CR>");
    assert!(
        ws.tab()
            .editor
            .text()
            .starts_with("---\ntags: [standup]\n---\n# Monday\n"),
        "{}",
        ws.tab().editor.text()
    );
    ws.shutdown().unwrap();
}

#[test]
fn settings_are_a_list_that_is_searched_like_the_others() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.set_fonts(vec!["Cascadia Mono".to_owned(), "Consolas".to_owned()]);
    ws.feed("<Space>,");
    let page = |ws: &Workspace| match ws.overlay() {
        Overlay::Settings(page) => page.clone(),
        _ => panic!("the settings went away"),
    };
    let control = |ws: &Workspace, name: &str| -> Control {
        let row = page(ws).rows().find(|row| row.name == name).cloned();
        row.unwrap_or_else(|| panic!("no {name}")).control
    };
    let chosen = |ws: &Workspace| page(ws).row().map_or("", |row| row.name);
    let listed =
        |ws: &Workspace| -> Vec<&'static str> { page(ws).rows().map(|row| row.name).collect() };
    assert_eq!(ws.view().tabs, ["index"]);
    assert_eq!(chosen(&ws), "Theme");
    assert_eq!(control(&ws, "Spell check"), Control::Switch(true));
    assert_eq!(control(&ws, "Text size"), Control::Number(15));
    assert_eq!(control(&ws, "Font"), Control::Value("Built in".into()));
    let titles: Vec<&str> = (page(&ws).sections.iter())
        .map(|section| section.title)
        .collect();
    assert_eq!(
        titles,
        ["Appearance", "Window", "Writing", "Code", "Agent", "Vault"]
    );
    assert_eq!(listed(&ws).len(), 24);

    ws.feed("spell");
    assert_eq!(listed(&ws), ["Spell check"]);
    assert_eq!(page(&ws).query, "spell");
    ws.feed("<CR>");
    assert_eq!(control(&ws, "Spell check"), Control::Switch(false));
    assert!(!ws.settings().spelling);
    assert_eq!(listed(&ws), ["Spell check"]);
    ws.feed("<Left>");
    assert!(!ws.settings().spelling, "off already");
    ws.feed("<Right>");
    assert!(ws.settings().spelling);
    ws.feed("<Left>");
    assert!(!ws.settings().spelling);

    ws.feed("<C-u>code");
    assert_eq!(
        listed(&ws),
        [
            "Suggestions",
            "Code checking",
            "Keep code output",
            "Run on open",
            "Jupyter kernels",
            "Output in the note"
        ]
    );
    ws.feed("<Down><C-n><Tab>");
    assert_eq!(chosen(&ws), "Run on open");
    ws.feed("<Up><C-p>");
    assert_eq!(chosen(&ws), "Code checking");
    ws.feed("<C-u>jupyter");
    assert_eq!(listed(&ws), ["Jupyter kernels"]);
    assert_eq!(control(&ws, "Jupyter kernels"), Control::Switch(true));
    ws.feed("<CR>");
    assert_eq!(control(&ws, "Jupyter kernels"), Control::Switch(false));
    assert!(!ws.settings().kernels);
    ws.feed("<Left>");
    assert!(!ws.settings().kernels, "off already");
    ws.feed("<Right>");
    assert!(ws.settings().kernels);
    ws.feed("<C-u>output in");
    assert_eq!(listed(&ws), ["Output in the note"]);
    assert_eq!(control(&ws, "Output in the note"), Control::Switch(true));
    ws.feed("<CR>");
    assert_eq!(control(&ws, "Output in the note"), Control::Switch(false));
    assert!(!ws.settings().embed_output);
    ws.feed("<Left>");
    assert!(!ws.settings().embed_output, "off already");
    ws.feed("<Right>");
    assert!(ws.settings().embed_output);
    ws.feed("<C-u>zzzz");
    assert!(page(&ws).is_empty());
    ws.feed("<CR><Left><Down>");
    ws.feed("<C-w>");
    assert_eq!(listed(&ws).len(), 24);

    ws.feed("size");
    assert_eq!(listed(&ws), ["Text size"]);
    ws.feed("<Right><Right><Left>");
    assert_eq!(control(&ws, "Text size"), Control::Number(16));
    assert_eq!(ws.view().font_size, 16.0);
    ws.settings_click(0, Some(0));
    assert_eq!(ws.settings().font_size, 15);

    ws.feed("<C-u>line");
    assert_eq!(chosen(&ws), "Line numbers");
    let numbers = |chosen: usize| Control::Choice {
        options: vec!["Off", "On", "Relative"],
        chosen,
    };
    assert_eq!(control(&ws, "Line numbers"), numbers(1));
    ws.feed("<Right>");
    assert_eq!(ws.settings().numbers, Numbers::Relative);
    ws.feed("<Right>");
    assert_eq!(control(&ws, "Line numbers"), numbers(2), "no further");
    ws.settings_click(0, Some(0));
    assert_eq!(ws.settings().numbers, Numbers::Off);

    ws.feed("<C-u>font<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Fonts));
    assert_eq!(rows(&ws), ["Built in", "Cascadia Mono", "Consolas"]);
    ws.feed("cons<CR>");
    assert_eq!((chosen(&ws), page(&ws).query.as_str()), ("Font", "font"));
    assert_eq!(ws.view().font, "Consolas");
    ws.feed("<CR><Esc>");
    assert_eq!(chosen(&ws), "Font");
    ws.feed("<Left>");
    assert_eq!(ws.settings().font, "Cascadia Mono");

    ws.feed("<C-u>");
    let preset = page(&ws)
        .rows()
        .position(|row| row.name == "New notes start from")
        .unwrap();
    ws.settings_click(preset, None);
    assert_eq!(kind(&ws), Some(PickerKind::DefaultPreset));
    ws.feed("project<CR>");
    assert_eq!(ws.settings().preset, "project");
    assert_eq!(chosen(&ws), "New notes start from");

    ws.settings_point(0);
    ws.settings_scroll(1);
    assert_eq!(chosen(&ws), "Font");

    assert!(!ws.fullscreen());
    ws.set_fullscreen(true);
    assert!(ws.take_fullscreen_request().is_none());
    ws.set_fullscreen(false);
    ws.toggle_fullscreen();
    assert_eq!(ws.take_fullscreen_request(), Some(true));
    assert!(ws.take_fullscreen_request().is_none());
    assert_eq!(control(&ws, "Full screen"), Control::Switch(true));
    ws.feed("full<CR>");
    assert!(!ws.fullscreen());
    assert_eq!(ws.take_fullscreen_request(), Some(false));

    ws.feed("<C-u>");
    ws.text_input("theme");
    assert_eq!(listed(&ws), ["Theme"]);

    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.feed("<Space>,");
    assert_eq!((chosen(&ws), page(&ws).query.as_str()), ("Theme", ""));
    assert_eq!(listed(&ws).len(), 24);
    ws.click(None);
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.shutdown().unwrap();

    let ws = open(&dir, "index.md");
    assert_eq!(
        (ws.settings().font.as_str(), ws.settings().spelling),
        ("Cascadia Mono", false)
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_pointer_can_do_what_keys_do() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");

    ws.feed("<Space>");
    let Overlay::Menu(menu) = ws.overlay() else {
        panic!("no menu")
    };
    let notes = menu
        .entries
        .iter()
        .position(|entry| entry.key == "g")
        .unwrap();
    assert_eq!(ws.menu_click(notes), Flow::Continue);
    assert_eq!(kind(&ws), Some(PickerKind::Manage));

    ws.picker_point(2);
    ws.picker_scroll(1);
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.selected, 3);
    ws.picker_click(4, Some(3));
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    ws.picker_click(0, None);
    assert_eq!(
        rows(&ws),
        [
            "New note",
            "New folder",
            "Deleted notes",
            "work/",
            "index.md"
        ]
    );
    ws.picker_click(3, None);
    assert_eq!(rows(&ws), ["New note", "New folder", "..", "plan.md"]);
    ws.picker_click(3, None);
    assert_eq!(ws.tab().path, "work/plan.md");

    ws.run_command(Command::Settings);
    assert!(matches!(ws.overlay(), Overlay::Settings(_)));
    ws.find_by_label("work");
    assert_eq!(rows(&ws), ["work/plan.md"]);
    ws.shutdown().unwrap();
}

#[test]
fn how_the_window_looks_is_the_same_in_every_vault() {
    let (one, two) = (vault(NOTES), vault(NOTES));
    let own = TempDir::new().unwrap();
    let open_as_user = |dir: &TempDir| {
        let session = Session::connect(dir.path(), "test").unwrap();
        let options = Options {
            actor: "test".into(),
            keymap: Keymap::Modal,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: Some(own.path().to_path_buf()),
            trust: folio_app::Trust::Asked(None),
        };
        Workspace::open(session, "index.md", options).unwrap()
    };
    fs::write(
        two.path().join(".folio/settings.json"),
        r#"{"theme": "light", "numbers": "off", "preset": "meeting", "run_on_open": true}"#,
    )
    .unwrap();

    let mut ws = open_as_user(&one);
    assert_eq!(ws.settings().theme, "dark");
    ws.feed("<Space>,<CR>nord<CR><Esc><Space>tn");
    assert_eq!(ws.settings().theme, "nord");
    assert_eq!(ws.settings().numbers, Numbers::Relative);
    ws.shutdown().unwrap();

    let mut ws = open_as_user(&two);
    assert_eq!(ws.view().theme.name, "nord");
    assert_eq!(ws.settings().numbers, Numbers::Relative);
    assert_eq!(ws.settings().preset, "meeting");
    // The vault file cannot set `run_on_open`: only the user can.
    assert!(!ws.settings().run_on_open);
    ws.feed("<Space>tn");
    assert_eq!(ws.settings().numbers, Numbers::Off);
    ws.run_command(Command::ToggleRunOnOpen);
    assert!(ws.settings().run_on_open);
    ws.shutdown().unwrap();
    let ws = open_as_user(&one);
    assert_eq!(ws.settings().numbers, Numbers::Off);
    assert_eq!(ws.settings().theme, "nord");
    assert!(
        ws.settings().run_on_open,
        "the user's choice, in every vault"
    );
    ws.shutdown().unwrap();

    // Opened without user settings, a vault uses only its own file.
    fs::write(
        two.path().join(".folio/settings.json"),
        r#"{"theme": "light"}"#,
    )
    .unwrap();
    let ws = open(&two, "index.md");
    assert_eq!(ws.settings().theme, "light");
    ws.shutdown().unwrap();
}

#[test]
fn what_is_selected_stays_selected_when_the_menu_is_asked_for_on_it() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "old.md");
    ws.feed("wviw");
    assert_eq!(ws.tab().editor.selection(), Some((2, 5)));
    ws.context_click(Some(3));
    assert!(matches!(ws.overlay(), Overlay::Menu(_)));
    assert_eq!(ws.tab().editor.selection(), Some((2, 5)));
    ws.feed("<Esc>");
    ws.context_click(Some(0));
    assert!(matches!(ws.overlay(), Overlay::Menu(_)));
    assert_eq!(ws.tab().editor.selection(), None);
    assert_eq!(ws.tab().editor.cursor(), 0);
    ws.shutdown().unwrap();
}

#[test]
fn a_question_is_answered_and_not_searched() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    let asked = |ws: &Workspace| -> (String, usize) {
        let Overlay::Picker(picker) = ws.overlay() else {
            panic!("nothing is asked")
        };
        (picker.query.clone(), picker.selected)
    };

    ws.feed("<Space>gold<Del>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    ws.feed("n");
    assert_eq!(kind(&ws), Some(PickerKind::Manage), "back at the notes");
    assert!(dir.path().join("old.md").exists());

    ws.feed("<Del>");
    ws.feed("xq zi<BS>");
    ws.text_input("in");
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    assert_eq!(asked(&ws), (String::new(), 1));
    ws.feed("k");
    assert_eq!(asked(&ws).1, 0);
    ws.feed("j");
    assert_eq!(asked(&ws).1, 1);
    ws.feed("<CR>");
    assert!(dir.path().join("old.md").exists());

    ws.feed("<Del>y");
    assert!(!dir.path().join("old.md").exists());
    assert_eq!(kind(&ws), Some(PickerKind::Manage));
    ws.shutdown().unwrap();
}

#[test]
fn the_inbox_can_be_deleted_while_it_is_the_only_note_open() {
    let dir = vault(&[]);
    let mut ws = open(&dir, "inbox.md");
    ws.feed("a thought to throw away<Esc>");
    assert!(ws.tab().editor.text().contains("a thought"));
    ws.feed("<Space>ginbox<Del>y<Esc>");
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(ws.tab().path, "inbox.md");
    ws.feed("<Esc>");
    assert!(!ws.tab().editor.text().contains("a thought"));
    ws.feed("<Space>nt");
    assert_eq!(rows(&ws), ["inbox.md"]);
    ws.feed("<Esc>");

    ws.feed(":e a<CR><Esc>:e b<CR><Esc>:e c<CR><Esc>");
    assert_eq!((ws.tabs().len(), ws.tab().path.as_str()), (4, "c.md"));
    ws.feed("<Space>ga.md<Del>y<Esc>");
    let open: Vec<&str> = ws.tabs().iter().map(|tab| tab.path.as_str()).collect();
    assert_eq!(open, ["inbox.md", "b.md", "c.md"]);
    assert_eq!(ws.tab().path, "c.md");
    ws.shutdown().unwrap();
}

#[test]
fn a_word_is_taken_off_a_line_being_typed_whatever_the_space_before_it() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    ws.feed("<Space>c\u{8cb7}\u{3044}\u{7269}\u{3000}\u{30ea}\u{30b9}\u{30c8}<C-w>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("nothing is being typed")
    };
    assert_eq!(input.text, "\u{8cb7}\u{3044}\u{7269}\u{3000}");
    ws.feed("<Esc><Space>fin\u{a0}dex<C-w>");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up")
    };
    assert_eq!(picker.query, "in\u{a0}");
    ws.feed("<C-w>");
    assert_eq!(rows(&ws).len(), 3, "nothing typed: every note");
    ws.shutdown().unwrap();
}

#[test]
fn a_line_of_the_windows_own_is_typed_in_wherever_its_cursor_is() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    assert!(!ws.in_field(), "what is typed is for the note");

    ws.feed("<Space>cmilk eggs<Home>buy <End>!<Left><Left><Left><Left><Left>");
    assert!(ws.in_field());
    ws.text_input("and\r\nsome ");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("nothing is being typed")
    };
    assert_eq!(input.text, "buy milk and some eggs!");
    assert_eq!(input.caret(), "buy milk and some ".len());
    ws.feed("<CR>");
    file_has(&dir, "inbox.md", "buy milk and some eggs!");

    ws.feed("<Space>fxpln<Home><Del><C-Right><Left>a");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up")
    };
    assert_eq!((picker.query.as_str(), picker.caret()), ("plan", 3));
    assert!(rows(&ws)[0].contains("plan"), "{:?}", rows(&ws));
    ws.feed("<C-u><End><C-u>");
    ws.text_input("old\n");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up")
    };
    assert_eq!(picker.query, "old");
    assert!(rows(&ws)[0].contains("old"), "{:?}", rows(&ws));

    ws.feed("<Esc><Space>,");
    ws.text_input("theme\r\n");
    let Overlay::Settings(page) = ws.overlay() else {
        panic!("the settings are not up")
    };
    assert_eq!(page.query, "theme");
    ws.shutdown().unwrap();
}

#[test]
fn a_settings_file_with_a_slip_in_it_is_said_and_not_lost() {
    let dir = vault(NOTES);
    let file = dir.path().join(".folio/settings.json");
    fs::write(
        &file,
        r#"{"numbers": "relativ", "spelling": true, "keys": {"z": "find-note"}}"#,
    )
    .unwrap();
    let mut ws = open_allowed(&dir, "index.md");
    let said = ws.tab().editor.message().unwrap_or_default().to_owned();
    assert!(
        said.contains("numbers") && said.contains("settings.unreadable.json"),
        "{said}"
    );
    assert_eq!(ws.settings().keys["z"], "find-note");
    ws.feed("<Space>ts");
    assert!(!ws.settings().spelling);
    assert!(fs::read_to_string(&file).unwrap().contains("find-note"));
    assert!(dir.path().join(".folio/settings.unreadable.json").exists());

    let written = fs::read_to_string(&file).unwrap();
    let changed = written.replace(r#""theme": "dark""#, r#""theme": "nord""#);
    assert_ne!(changed, written);
    fs::write(&file, changed).unwrap();
    ws.feed("<Space>tn");
    assert_eq!(ws.settings().theme, "nord");
    assert_eq!(ws.view().theme.name, "nord");
    let now = fs::read_to_string(&file).unwrap();
    assert!(now.contains(r#""theme": "nord""#) && now.contains(r#""numbers": "relative""#));
    ws.shutdown().unwrap();
}

/// Waits until the file `path` in `dir` contains `wanted`. A change in a note
/// reaches its file after a delay.
fn file_has(dir: &TempDir, path: &str, wanted: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let text = fs::read_to_string(dir.path().join(path)).unwrap_or_default();
        if text.contains(wanted) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{path} reads {text:?}, without {wanted:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn what_is_done_to_a_note_is_done_the_same_way_in_the_list_and_at_the_note() {
    let dir = vault(&[
        ("index.md", "# Index\n"),
        ("work/plan.md", "---\ntags: [work]\n---\n# Plan\n"),
        ("old.md", "# Old\n"),
        ("paper.typ", "= Paper\n"),
    ]);
    let mut ws = open(&dir, "index.md");
    let listed = |ws: &Workspace| -> (PickerKind, String, String, String) {
        let Overlay::Picker(picker) = ws.overlay() else {
            panic!("no list is up")
        };
        let chosen = picker.items.get(picker.selected);
        let chosen = chosen.map_or(String::new(), |item| item.label.clone());
        (picker.kind, picker.heading(), picker.query.clone(), chosen)
    };
    let buttons = |ws: &Workspace| -> Vec<&'static str> {
        let Overlay::Picker(picker) = ws.overlay() else {
            panic!("no list is up")
        };
        let chosen = &picker.items[picker.selected];
        chosen.buttons.iter().map(|button| button.label).collect()
    };
    let hint = |ws: &Workspace| match ws.overlay() {
        Overlay::Picker(picker) => picker.hint(),
        _ => "",
    };

    ws.feed("<Space>g");
    assert_eq!(hint(&ws), "", "nothing is done to the way to make a note");
    ws.feed("<Down><Down>");
    assert_eq!(buttons(&ws), ["rename", "delete"]);
    assert_eq!(hint(&ws), "Ctrl-R rename   Del delete");
    ws.feed("old");
    assert_eq!(buttons(&ws), ["rename", "move", "labels", "delete"]);
    assert_eq!(
        hint(&ws),
        "Ctrl-R rename   Ctrl-M move   Ctrl-L labels   Del delete"
    );

    ws.feed("<C-l>");
    assert_eq!(
        listed(&ws),
        (
            PickerKind::Labels,
            "Labels on old.md".to_owned(),
            String::new(),
            "work".to_owned()
        )
    );
    ws.feed("<CR>");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("the labels went away")
    };
    assert_eq!(picker.items[0].checked, Some(true), "and the list stays up");
    ws.feed("later<CR>");
    assert_eq!(ws.tabs().len(), 1, "the note was not opened to do it");
    file_has(&dir, "old.md", "tags: [work, later]");
    ws.feed("<Esc>");
    let (kind, _, typed, chosen) = listed(&ws);
    assert_eq!(
        (kind, typed.as_str(), chosen.as_str()),
        (PickerKind::Manage, "old", "old.md")
    );
    ws.feed("<C-l>");
    assert_eq!(rows(&ws)[..2], ["work", "later"]);
    ws.feed("<CR>");
    assert_eq!(rows(&ws)[..2], ["later", "work"]);
    assert_eq!(listed(&ws).3, "work");
    file_has(&dir, "old.md", "tags: [later]");
    ws.feed("<Esc>");

    ws.feed("<C-r>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked what to call it")
    };
    assert_eq!(
        (input.title.as_str(), input.text.as_str()),
        ("Rename old.md", "old.md")
    );
    ws.feed("<Esc>");
    assert_eq!(listed(&ws).3, "old.md");
    ws.feed("<C-m>");
    assert_eq!(listed(&ws).0, PickerKind::Folders);
    ws.feed("<Esc>");
    assert_eq!(listed(&ws).3, "old.md");
    ws.feed("<C-d>");
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    ws.feed("<Esc>");
    assert_eq!(listed(&ws).3, "old.md");
    assert!(dir.path().join("old.md").exists());
    // A Typst note has no labels: `#word` in it is code.
    ws.feed("<C-u>paper");
    assert_eq!(buttons(&ws), ["rename", "move", "delete"]);
    ws.feed("<C-l>");
    assert_eq!(listed(&ws).0, PickerKind::Manage);
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));

    ws.feed("<Space>nl");
    assert_eq!(
        listed(&ws).1,
        "Labels on this note",
        "its own labels, not the last note's"
    );
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None), "back at the note");
    ws.feed("<Space>nr");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked what to call it")
    };
    assert_eq!(
        (input.title.as_str(), input.text.as_str()),
        ("Rename index.md", "index.md")
    );
    ws.feed("<C-u>home<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ws.tab().path != "home.md" {
        assert!(std::time::Instant::now() < deadline, "{}", ws.tab().path);
        std::thread::sleep(std::time::Duration::from_millis(10));
        ws.pump();
    }
    ws.feed("<Space>nm");
    assert_eq!(listed(&ws).0, PickerKind::Folders);
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.feed("<Space>nd");
    assert_eq!(rows(&ws), ["Delete home.md", "Keep it"]);
    ws.feed("n");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(dir.path().join("home.md").exists());
    ws.feed("<Space>ndy");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert!(!dir.path().join("home.md").exists());
    assert_eq!(ws.tab().path, "inbox.md");
    ws.feed("<Esc>");
    ws.feed(":e paper.typ<CR><Space>nl");
    assert!(matches!(ws.overlay(), Overlay::None));
    ws.shutdown().unwrap();
}

#[test]
fn what_is_shown_says_enough_to_tell_things_apart() {
    let dir = vault(&[
        (
            "index.md",
            "# Index

the quick brown fox
",
        ),
        (
            "reading/list.md",
            "# Reading
",
        ),
        (
            "projects/list.md",
            "# Projects

A Quick note.
",
        ),
    ]);
    let mut ws = open(&dir, "index.md");

    ws.feed(":e reading/list<CR>");
    assert_eq!(ws.view().tabs, ["index", "list"]);
    ws.feed(":e projects/list<CR>");
    assert_eq!(ws.view().tabs, ["index", "reading/list", "projects/list"]);

    ws.feed("<Space>squick");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        ws.pump();
        if matches!(ws.overlay(), Overlay::Picker(picker) if !picker.loading && picker.items.len() == 2)
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "nothing was found");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    for item in &picker.items {
        let found: String = (item.detail.chars())
            .skip(item.found.start)
            .take(item.found.len())
            .collect();
        assert_eq!(found.to_lowercase(), "quick", "in {:?}", item.detail);
    }
    ws.feed("<Esc>");

    let on = |ws: &Workspace, label: &str| -> Option<bool> {
        let Overlay::Menu(menu) = ws.overlay() else {
            panic!("no menu is up")
        };
        let entry = menu.entries.iter().find(|entry| entry.label == label);
        entry.unwrap_or_else(|| panic!("no {label}")).on
    };
    ws.feed("<Space>");
    assert_eq!(on(&ws, "Side panel"), Some(false));
    assert_eq!(on(&ws, "Find note"), None, "not a switch");
    ws.feed("t");
    assert_eq!(on(&ws, "Spell check"), Some(true));
    assert_eq!(on(&ws, "Autocorrect"), Some(false));
    ws.feed("s<Space>t");
    assert_eq!(on(&ws, "Spell check"), Some(false));
    ws.feed("<Esc>");
    ws.shutdown().unwrap();
}
