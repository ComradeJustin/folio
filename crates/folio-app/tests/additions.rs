//! The things folio does that a text editor does not: labels, an outline,
//! today's note, quick capture, checkboxes, and a panel of what surrounds the
//! current note. Driven by keystrokes on a real vault, with no screen.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Options, Overlay, PickerKind, Session, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

/// A vault holding the given notes, with the first one open.
fn workspace(notes: &[(&str, &str)]) -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    for (path, text) in notes {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let workspace = Workspace::open(session, notes[0].0, options).unwrap();
    (dir, workspace)
}

/// Keep taking in what arrives until `done` holds.
fn settle(workspace: &mut Workspace, what: &str, done: impl Fn(&Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        workspace.pump();
        if done(workspace) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The picker's rows as (label, ticked).
fn rows(workspace: &Workspace) -> Vec<(String, Option<bool>)> {
    match workspace.overlay() {
        Overlay::Picker(picker) => picker
            .items
            .iter()
            .map(|item| (item.label.clone(), item.checked))
            .collect(),
        _ => panic!("no picker is open"),
    }
}

fn row(label: &str, checked: Option<bool>) -> (String, Option<bool>) {
    (label.to_owned(), checked)
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

const NOTES: &[(&str, &str)] = &[
    (
        "index.md",
        "# Index\n\nSee [[plan]].\n\n## Later\n\n- [ ] call the bank\n",
    ),
    (
        "work/plan.md",
        "---\ntags: [work, q4]\n---\n\n# Plan\n\nBack to [[index]]. Also #urgent.\n",
    ),
    ("journal.md", "Nothing here. #work\n"),
];

#[test]
fn labels_are_put_on_and_taken_off_with_the_picker() {
    let (dir, mut ws) = workspace(NOTES);
    assert!(ws.view().labels.is_empty());

    // Every label in the vault is offered, most used first.
    ws.feed("<Space>nl");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Labels));
    assert_eq!(
        rows(&ws),
        [
            row("work", Some(false)),
            row("q4", Some(false)),
            row("urgent", Some(false))
        ]
    );

    // Choosing one puts it on the note; the picker stays open and shows it.
    ws.feed("<CR>");
    assert_eq!(ws.view().labels, ["work"]);
    assert!(
        ws.tab()
            .editor
            .text()
            .starts_with("---\ntags: [work]\n---\n\n# Index\n")
    );
    assert_eq!(rows(&ws)[0], row("work", Some(true)));

    // A name that does not exist yet becomes a new label.
    ws.feed("side project");
    assert_eq!(rows(&ws), [row("New label: side-project", None)]);
    ws.feed("<CR><Esc>");
    assert_eq!(ws.view().labels, ["work", "side-project"]);

    // It is in the file, where any other tool can read it.
    ws.feed(":w<CR>");
    let on_disk = fs::read_to_string(dir.path().join("index.md")).unwrap();
    assert!(on_disk.starts_with("---\ntags: [work, side-project]\n---\n"));

    // Taking both off again removes the front matter that was added for
    // them. (The one that is chosen stays the one chosen when it moves down
    // among those the note has not: a second Enter would put it back.)
    ws.feed("<Space>nl<CR>");
    assert_eq!(ws.view().labels, ["side-project"]);
    ws.feed("<CR>");
    assert_eq!(ws.view().labels, ["side-project", "work"], "put back");
    ws.feed("<CR><Up><CR><Esc>");
    assert!(ws.view().labels.is_empty());
    assert!(ws.tab().editor.text().starts_with("# Index\n"));

    // One undo per change.
    ws.feed("u");
    assert_eq!(ws.view().labels.len(), 1);
    ws.shutdown().unwrap();
}

#[test]
fn labels_written_by_hand_count_too() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed(":e work/plan<CR>");
    assert_eq!(ws.view().labels, ["work", "q4", "urgent"]);

    // An inline label is part of the text; the picker says so rather than
    // rewriting the sentence it is in.
    ws.feed("<Space>nlurgent<CR><Esc>");
    assert_eq!(
        ws.tab().editor.message(),
        Some("#urgent is written in the text; remove it there")
    );
    assert_eq!(ws.view().labels, ["work", "q4", "urgent"]);

    // Typed a moment ago, already a label.
    ws.feed("Go#fresh<Esc>");
    assert_eq!(ws.view().labels, ["work", "q4", "urgent", "fresh"]);
    ws.shutdown().unwrap();
}

#[test]
fn notes_can_be_found_by_their_labels() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed("<C-p>#q4");
    assert_eq!(rows(&ws), [row("work/plan.md", None)]);
    ws.feed("<C-u>#work");
    let found: Vec<String> = rows(&ws).into_iter().map(|(label, _)| label).collect();
    assert_eq!(found, ["journal.md", "work/plan.md"]);
    ws.feed("<CR>");
    assert_eq!(ws.tab().path, "journal.md");
    ws.shutdown().unwrap();
}

#[test]
fn headings_can_be_jumped_to() {
    let (_dir, mut ws) = workspace(NOTES);
    assert_eq!(ws.view().outline.len(), 2);
    ws.feed("<Space>h");
    assert_eq!(rows(&ws), [row("Index", None), row("  Later", None)]);
    ws.feed("lat<CR>");
    assert_eq!(ws.tab().editor.line_col(), (4, 0));
    // And back to where we were.
    ws.feed("<C-o>");
    assert_eq!(ws.tab().editor.line_col().0, 0);

    ws.feed(":e journal<CR><Space>h");
    assert_eq!(ws.tab().editor.message(), Some("This note has no headings"));
    ws.shutdown().unwrap();
}

#[test]
fn todays_note_is_one_key_away() {
    let (dir, mut ws) = workspace(NOTES);
    let today = today();
    ws.feed("<Space>d");
    assert_eq!(ws.tab().path, format!("daily/{today}.md"));
    assert_eq!(
        ws.tab().editor.text(),
        format!("---\ntags: [daily]\n---\n# {today}\n\n"),
        "it starts from the preset for a day's note, labelled as one"
    );
    assert_eq!(
        ws.tab().editor.line_col().0,
        5,
        "ready to type under the heading"
    );

    // The second visit opens the same note.
    ws.feed("first thing<Esc>gT<Space>d");
    assert_eq!(ws.tabs().len(), 2);
    assert!(ws.tab().editor.text().ends_with("first thing"));
    ws.feed(":w<CR>");
    assert!(
        dir.path()
            .join("daily")
            .join(format!("{today}.md"))
            .exists()
    );
    ws.shutdown().unwrap();
}

#[test]
fn new_notes_start_from_the_vaults_templates() {
    let (_dir, mut ws) = workspace(&[
        ("index.md", "# Index\n"),
        ("templates/daily.md", "# {{title}}\n\n## Done\n\n## Next\n"),
        ("templates/note.md", "# {{title}}\n\nCreated {{date}}.\n"),
    ]);
    let today = today();
    ws.feed("<Space>d");
    assert_eq!(
        ws.tab().editor.text(),
        format!("# {today}\n\n## Done\n\n## Next\n")
    );

    ws.feed("<Esc>:e ideas/kites<CR>");
    assert_eq!(
        ws.tab().editor.text(),
        format!("# kites\n\nCreated {today}.\n")
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_thought_is_captured_without_leaving_the_note() {
    let (dir, mut ws) = workspace(NOTES);
    ws.feed("<Space>c");
    assert!(matches!(ws.overlay(), Overlay::Input(input) if input.title == "Capture to inbox"));
    ws.feed("buy milkk<BS><CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().editor.message(), Some("Captured to inbox.md"));
    assert_eq!(ws.tab().path, "index.md", "still where we were");

    ws.feed("<Space>cwater the plants<CR>:w<CR>");
    let inbox = fs::read_to_string(dir.path().join("inbox.md")).unwrap();
    assert_eq!(inbox, "# Inbox\n\n- buy milk\n- water the plants\n");

    // With the inbox open in a tab, a capture shows up in it and can be undone there.
    ws.feed(":e inbox<CR>gT<Space>cthird<CR>gt");
    assert!(
        ws.tab()
            .editor
            .text()
            .ends_with("- water the plants\n- third\n")
    );
    ws.feed("u");
    assert!(ws.tab().editor.text().ends_with("- water the plants\n"));

    // An empty capture, or Escape, captures nothing.
    ws.feed("<Space>c<CR><Space>cnever mind<Esc>");
    assert!(ws.tab().editor.text().ends_with("- water the plants\n"));
    ws.shutdown().unwrap();
}

#[test]
fn checkboxes_are_ticked_from_the_menu() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed("G<Space>x");
    assert!(ws.tab().editor.text().ends_with("- [x] call the bank\n"));
    ws.feed("<Space>x");
    assert!(ws.tab().editor.text().ends_with("- [ ] call the bank\n"));

    // Clicking a checkbox does the same.
    let pos = ws.tab().editor.cursor();
    ws.feed("gg");
    ws.toggle_checkbox_at(pos);
    assert!(ws.tab().editor.text().ends_with("- [x] call the bank\n"));
    assert_eq!(
        ws.tab().editor.line_col().0,
        0,
        "ticking a box leaves the cursor where it was"
    );
    ws.shutdown().unwrap();
}

#[test]
fn the_side_panel_follows_the_current_note() {
    let (_dir, mut ws) = workspace(NOTES);
    assert!(ws.panel().is_none());
    ws.feed("<Space>e");
    settle(&mut ws, "the panel hears from the vault", |ws| {
        ws.panel().is_some_and(|panel| !panel.notes.is_empty())
    });

    let panel = ws.panel().unwrap();
    let paths: Vec<&str> = panel.notes.iter().map(|note| note.path.as_str()).collect();
    assert_eq!(paths, ["index.md", "journal.md", "work/plan.md"]);
    assert_eq!(panel.notes[2].labels, ["work", "q4", "urgent"]);
    assert_eq!(panel.notes[2].title.as_deref(), Some("Plan"));
    let linking: Vec<&str> = panel
        .backlinks
        .iter()
        .map(|link| link.path.as_str())
        .collect();
    assert_eq!(linking, ["work/plan.md"]);

    // Another note, another set of backlinks.
    ws.feed(":e journal<CR>");
    settle(&mut ws, "the panel catches up with the new tab", |ws| {
        ws.panel().is_some_and(|p| p.backlinks.is_empty())
    });

    // Choosing something in the panel goes there.
    ws.open_path("work/plan.md", None);
    assert_eq!(ws.tab().path, "work/plan.md");
    assert_eq!(
        ws.tab().editor.line_col().0,
        3,
        "a note opens below its front matter"
    );
    ws.goto_line(4);
    assert_eq!(ws.tab().editor.line_col().0, 4);

    ws.feed("<Space>e");
    assert!(ws.panel().is_none());
    ws.shutdown().unwrap();
}
