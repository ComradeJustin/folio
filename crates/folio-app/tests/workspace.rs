//! The application driven by keystrokes, on a real vault with a real daemon,
//! and no screen anywhere.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Flow, Options, Overlay, PickerKind, Session, Workspace};
use folio_core::Vault;
use folio_editor::{Keymap, Mode};
use tempfile::TempDir;

/// A vault holding the given notes, with the first one open.
fn workspace(notes: &[(&str, &str)]) -> (TempDir, Workspace) {
    workspace_with(notes, Keymap::Modal)
}

fn workspace_with(notes: &[(&str, &str)], keymap: Keymap) -> (TempDir, Workspace) {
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
        keymap,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let workspace = Workspace::open(session, notes[0].0, options).unwrap();
    (dir, workspace)
}

fn stop_saving(dir: &TempDir) -> impl FnOnce() {
    let tmp = dir.path().join(".folio/tmp");
    let kept = dir.path().join(".folio/tmp-before-test");
    fs::rename(&tmp, &kept).unwrap();
    fs::write(&tmp, "cannot stage files here").unwrap();
    move || {
        fs::remove_file(&tmp).unwrap();
        fs::rename(&kept, &tmp).unwrap();
    }
}

fn said(workspace: &Workspace) -> &str {
    workspace.tab().editor.message().unwrap_or_default()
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

fn paths(workspace: &Workspace) -> Vec<&str> {
    workspace
        .tabs()
        .iter()
        .map(|tab| tab.path.as_str())
        .collect()
}

fn picker_labels(workspace: &Workspace) -> Vec<&str> {
    match workspace.overlay() {
        Overlay::Picker(picker) => picker
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect(),
        _ => panic!("no picker is open"),
    }
}

const NOTES: &[(&str, &str)] = &[
    ("index.md", "# Index\n\nSee [[plan]] and [[Ideas]].\n"),
    (
        "work/plan.md",
        "# Plan\n\nBack to [[index]].\nA zebra crossing.\n",
    ),
    ("journal.md", "Nothing about striped animals.\n"),
];

#[test]
fn close_keeps_edits_available_when_a_save_fails() {
    let (dir, mut ws) = workspace(NOTES);
    let tmp = dir.path().join(".folio/tmp");
    let kept = dir.path().join(".folio/tmp-before-test");
    ws.feed(":e work/plan.md<CR>");
    fs::rename(&tmp, &kept).unwrap();
    fs::write(&tmp, "cannot stage files here").unwrap();
    ws.feed("GoLatest edit<Esc>");
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(paths(&ws), ["index.md", "work/plan.md"]);
    assert!(
        ws.tab()
            .editor
            .message()
            .unwrap()
            .contains("Could not save edits")
    );
    assert_eq!(ws.request_quit(), Flow::Continue);
    let other = tempfile::tempdir().unwrap();
    ws.open_vault(other.path());
    assert_eq!(ws.session().root(), dir.path());
    fs::remove_file(&tmp).unwrap();
    fs::rename(&kept, &tmp).unwrap();
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(paths(&ws), ["index.md"]);
    assert!(
        fs::read_to_string(dir.path().join("work/plan.md"))
            .unwrap()
            .contains("Latest edit")
    );
    assert_eq!(ws.request_quit(), Flow::Quit);
    ws.shutdown().unwrap();
}

#[test]
fn what_cannot_be_saved_can_still_be_left() {
    let (dir, mut ws) = workspace(NOTES);
    ws.feed(":e work/plan.md<CR>");
    let save_again = stop_saving(&dir);
    ws.feed("GoLatest edit<Esc>");

    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert!(said(&ws).ends_with("(add ! to override)"), "{}", said(&ws));
    assert_eq!(ws.feed(":q<CR>:wq!<CR>ZZ"), Flow::Continue);
    assert_eq!(paths(&ws), ["index.md", "work/plan.md"]);
    assert_eq!(ws.feed("ZQ"), Flow::Continue);
    assert_eq!(paths(&ws), ["index.md"]);
    ws.feed(":e work/plan.md<CR>");
    assert_eq!(ws.feed(":q!<CR>"), Flow::Continue);
    assert_eq!(paths(&ws), ["index.md"]);

    assert_eq!(ws.request_quit(), Flow::Continue);
    assert!(said(&ws).ends_with("Close again to leave anyway."));
    ws.feed("j");
    assert_eq!(ws.request_quit(), Flow::Continue);
    assert_eq!(ws.request_quit(), Flow::Quit);
    assert_eq!(ws.feed(":qa<CR>"), Flow::Continue);
    assert_eq!(ws.feed(":qa!<CR>"), Flow::Quit);

    save_again();
    ws.shutdown().unwrap();
    let plan = fs::read_to_string(dir.path().join("work/plan.md")).unwrap();
    assert!(plan.contains("Latest edit"), "{plan}");
}

#[test]
fn the_plain_keymap_quits_when_asked_twice() {
    let (dir, mut ws) = workspace_with(NOTES, Keymap::Plain);
    let save_again = stop_saving(&dir);
    ws.feed("Latest edit");
    assert_eq!(ws.feed("<C-q>"), Flow::Continue);
    assert!(said(&ws).ends_with("Close again to leave anyway."));
    assert_eq!(ws.feed("x<C-q>"), Flow::Continue);
    assert_eq!(ws.feed("<C-q>"), Flow::Quit);
    save_again();
    ws.shutdown().unwrap();
}

#[test]
fn notes_open_in_tabs() {
    let (_dir, mut ws) = workspace(NOTES);
    assert_eq!((paths(&ws), ws.active()), (vec!["index.md"], 0));

    ws.feed(":e work/plan.md<CR>");
    assert_eq!(
        (paths(&ws), ws.active()),
        (vec!["index.md", "work/plan.md"], 1)
    );
    assert_eq!(ws.view().tabs, ["index", "plan"]);

    // Opening a note that is already open goes to its tab.
    ws.feed(":e index<CR>");
    assert_eq!((paths(&ws).len(), ws.active()), (2, 0));

    ws.feed("gt");
    assert_eq!(ws.active(), 1);
    ws.feed("gt");
    assert_eq!(ws.active(), 0);
    ws.feed("gT");
    assert_eq!(ws.active(), 1);
    ws.feed("1gt");
    assert_eq!(ws.active(), 0);
    ws.feed("<C-Tab>");
    assert_eq!(ws.active(), 1);
    ws.feed("9gt");
    assert_eq!(ws.tab().editor.message(), Some("There is no tab 9"));

    // `:q` closes a tab; closing the last one quits.
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(paths(&ws), ["index.md"]);
    assert_eq!(ws.feed(":q<CR>"), Flow::Quit);
    ws.shutdown().unwrap();
}

#[test]
fn each_tab_keeps_its_own_editor() {
    let (dir, mut ws) = workspace(NOTES);
    ws.feed("Gofirst<Esc>:e journal<CR>ggOsecond<Esc>");
    assert_eq!(
        ws.tab().editor.text(),
        "second\nNothing about striped animals.\n"
    );
    ws.feed("gT");
    assert!(ws.tab().editor.text().ends_with("first\n"));
    // Undo belongs to the tab it was done in.
    ws.feed("u");
    assert!(!ws.tab().editor.text().contains("first"));
    ws.feed("gt");
    assert!(ws.tab().editor.text().starts_with("second"));

    ws.feed(":w<CR>");
    assert_eq!(ws.tab().editor.message(), Some("Written to disk"));
    assert!(
        fs::read_to_string(dir.path().join("journal.md"))
            .unwrap()
            .starts_with("second\n")
    );
    ws.shutdown().unwrap();
}

#[test]
fn space_opens_a_menu_of_quick_actions() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed("<Space>");
    let Overlay::Menu(menu) = ws.overlay() else {
        panic!("Space should open the menu")
    };
    assert!(
        menu.entries
            .iter()
            .any(|entry| entry.key == "f" && entry.label.contains("note"))
    );
    assert!(menu.entries.iter().any(|entry| entry.key == "s"));

    // A key from the menu runs its action.
    ws.feed("f");
    assert!(matches!(ws.overlay(), Overlay::Picker(picker) if picker.kind == PickerKind::Notes));
    ws.feed("<Esc>");
    assert!(matches!(ws.overlay(), Overlay::None));

    // Any other key just closes it, and is not typed into the note.
    let before = ws.tab().editor.text();
    ws.feed("<Space>z");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().editor.text(), before);

    // Digits go to tabs.
    ws.feed(":e journal<CR><Space>1");
    assert_eq!(ws.active(), 0);
    ws.feed("<Space>wn");
    assert_eq!(ws.active(), 1);

    // The palette lists every command and runs the chosen one.
    ws.feed("<Space>p");
    assert!(picker_labels(&ws).len() > 8);
    ws.feed("close<CR>");
    assert_eq!(paths(&ws), ["index.md"]);
    ws.shutdown().unwrap();
}

#[test]
fn the_note_picker_filters_opens_and_creates() {
    let (dir, mut ws) = workspace(NOTES);
    ws.feed("<C-p>");
    assert_eq!(
        picker_labels(&ws),
        ["index.md", "journal.md", "work/plan.md"]
    );

    ws.feed("pl");
    assert_eq!(picker_labels(&ws), ["work/plan.md", "Create pl.md"]);
    ws.feed("<CR>");
    assert_eq!(ws.tab().path, "work/plan.md");

    // Moving the selection, then choosing "Create".
    ws.feed("<Space>fnew thought<Down><Up><C-n><C-p><CR>");
    assert_eq!(ws.tab().path, "new thought.md");
    assert_eq!(ws.tab().editor.message(), Some("Created new thought.md"));
    // A new note starts with its name as a heading, and is ready to type in.
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    ws.feed("hello<Esc>:w<CR>");
    assert_eq!(
        fs::read_to_string(dir.path().join("new thought.md")).unwrap(),
        "---\ntags: []\n---\n# new thought\n\nhello"
    );

    // Typing into the picker never reaches the note.
    ws.feed("<Space>fzzz<Esc>");
    assert_eq!(
        ws.tab().editor.text(),
        "---\ntags: []\n---\n# new thought\n\nhello"
    );
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);
    ws.shutdown().unwrap();
}

#[test]
fn links_can_be_followed_and_retraced() {
    let (dir, mut ws) = workspace(NOTES);
    // Onto the first link, then Enter.
    ws.feed("2jf[<CR>");
    assert_eq!(ws.tab().path, "work/plan.md");

    // Back lands on the link we left from; forward returns.
    ws.feed("<C-o>");
    assert_eq!(ws.tab().path, "index.md");
    assert_eq!(ws.tab().editor.line_col(), (2, 4));
    ws.feed("<C-i>");
    assert_eq!(ws.tab().path, "work/plan.md");
    ws.feed("<C-i>");
    assert_eq!(ws.tab().editor.message(), Some("Nowhere to go forward to"));

    // A link in the other direction, with `gd`.
    ws.feed("2jf[gd");
    assert_eq!(ws.tab().path, "index.md");

    // A link to a note that does not exist creates it beside this one.
    ws.feed("2j$F[gd");
    assert_eq!(ws.tab().path, "Ideas.md");
    assert_eq!(ws.tab().editor.message(), Some("Created Ideas.md"));
    ws.feed("<Esc>:w<CR>");
    assert!(dir.path().join("Ideas.md").exists());

    ws.feed("gd");
    assert_eq!(ws.tab().editor.message(), Some("No link under the cursor"));
    ws.shutdown().unwrap();
}

#[test]
fn jumps_within_a_note_can_be_retraced_too() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed("G");
    assert_eq!(ws.tab().editor.line_col().0, 2);
    ws.feed("<C-o>");
    assert_eq!(ws.tab().editor.line_col().0, 0);
    ws.feed("<C-i>");
    assert_eq!(ws.tab().editor.line_col().0, 2);
    ws.feed("gg<C-o><C-o><C-o>");
    assert_eq!(ws.tab().editor.message(), Some("Nowhere to go back to"));
    ws.shutdown().unwrap();
}

#[test]
fn backlinks_list_the_notes_that_link_here() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed("<Space>b");
    assert_eq!(picker_labels(&ws), ["work/plan.md:3"]);
    ws.feed("<CR>");
    assert_eq!(
        (ws.tab().path.as_str(), ws.tab().editor.line_col().0),
        ("work/plan.md", 2)
    );

    // A link typed a moment ago already counts.
    ws.feed(":e journal<CR>oalso see [[plan]]<Esc>:e work/plan<CR><Space>b");
    assert_eq!(picker_labels(&ws), ["index.md:3", "journal.md:2"]);
    ws.feed("<Esc>:e journal<CR><Space>b");
    assert_eq!(ws.tab().editor.message(), Some("No other note links here"));
    ws.shutdown().unwrap();
}

#[test]
fn search_lists_matching_lines_and_opens_them() {
    let (_dir, mut ws) = workspace(NOTES);
    ws.feed("<Space>s");
    assert!(
        matches!(ws.overlay(), Overlay::Picker(picker) if picker.empty_text().contains("two characters"))
    );

    ws.feed("zebra");
    settle(
        &mut ws,
        "the search answers",
        |ws| matches!(ws.overlay(), Overlay::Picker(p) if !p.loading),
    );
    assert_eq!(picker_labels(&ws), ["work/plan.md:4"]);

    ws.feed("<CR>");
    assert_eq!(ws.tab().path, "work/plan.md");
    assert_eq!(ws.tab().editor.line_col(), (3, 2));
    // The search carries into the note.
    assert_eq!(ws.tab().editor.highlights(3, 3).len(), 1);

    // Results follow the query as it changes.
    ws.feed("<Space>sstriped");
    settle(
        &mut ws,
        "the new search answers",
        |ws| matches!(ws.overlay(), Overlay::Picker(p) if !p.loading),
    );
    assert_eq!(picker_labels(&ws), ["journal.md:1"]);
    ws.feed("<C-u>qqqq");
    settle(
        &mut ws,
        "the empty search answers",
        |ws| matches!(ws.overlay(), Overlay::Picker(p) if !p.loading),
    );
    assert!(picker_labels(&ws).is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn edits_from_outside_reach_every_open_tab() {
    let (dir, mut ws) = workspace(NOTES);
    ws.feed(":e journal<CR>");

    // Another program appends to a note that is open in a background tab.
    let index = dir.path().join("index.md");
    let mut text = fs::read_to_string(&index).unwrap();
    text.push_str("added outside\n");
    fs::write(&index, text).unwrap();

    settle(&mut ws, "the background tab has the outside edit", |ws| {
        ws.tabs()[0].editor.text().ends_with("added outside\n")
    });
    assert_eq!(ws.active(), 1, "taking it in does not switch tabs");
    ws.shutdown().unwrap();
}
