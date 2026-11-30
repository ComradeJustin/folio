//! The pages for looking after a vault: all its notes, what new notes start
//! from, and the settings. Driven by keys, and by clicks as a pointer makes
//! them, on a real vault with no screen.

use std::{fs, sync::Arc};

use folio_app::{
    Command, Flow, Numbers, Options, Overlay, PickerKind, Session, Workspace, page::Control,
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
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
    };
    Workspace::open(session, note, options).unwrap()
}

/// The rows of the list that is up, by what they say.
fn rows(ws: &Workspace) -> Vec<String> {
    match ws.overlay() {
        Overlay::Picker(picker) => picker.items.iter().map(|item| item.label.clone()).collect(),
        _ => panic!("no list is up"),
    }
}

/// Wait for the note being shown to read as expected. What the vault
/// writes in a note (a link, when what it leads to has moved) reaches the
/// window a moment after the move itself.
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
    // The top of the vault: ways to make more, its folders, and the notes
    // that are in no folder.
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
    assert_eq!(buttons(4), ["rename", "move", "delete"]);

    // Deleting asks first, and the answer a stray Enter gives is no.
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

    ws.feed("<Down><Down><Down><Down><Del><Up><CR>");
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "Trash", "work/", "index.md"]
    );
    assert!(!dir.path().join("old.md").exists());

    // What was deleted can be brought back, from the trash.
    ws.feed("<Down><Down><CR>");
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
    // And deleted again, it is in the trash again.
    ws.feed("<Space>gold<Del><Up><CR>");
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "Trash", "work/", "index.md"]
    );

    // Typing finds a note wherever it is, by its path.
    ws.feed("plan");
    assert_eq!(rows(&ws), ["work/plan.md"]);
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.items[0].detail, "#work");

    // Renaming asks where to, with where it is now filled in.
    ws.feed("<C-r>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked where to")
    };
    assert_eq!(
        (input.title.as_str(), input.text.as_str()),
        ("Move work/plan.md to", "work/plan.md")
    );
    ws.feed("<C-u>projects/roadmap<CR>");
    // (The folder it left is still a folder, with nothing in it.)
    assert_eq!(
        rows(&ws),
        [
            "New note",
            "New folder",
            "Trash",
            "projects/",
            "work/",
            "index.md"
        ]
    );
    assert!(
        dir.path().join("projects/roadmap.md").exists()
            && !dir.path().join("work/plan.md").exists()
    );

    // Enter on a note opens it.
    ws.feed("roadmap<CR>");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().path, "projects/roadmap.md");
    ws.shutdown();
}

#[test]
fn deleting_the_note_being_shown_leaves_something_to_show() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "old.md");
    ws.feed("<Space>gold<Del><Up><CR><Esc>");
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(ws.tab().path, "inbox.md", "the last tab turns to the inbox");
    // (The inbox is new, and a new note opens ready to type in.)
    ws.feed("<Esc>");

    // With other tabs open, the deleted note's tab just goes.
    ws.feed(":e index<CR>:e work/plan<CR>");
    assert_eq!(ws.tabs().len(), 3);
    ws.feed("<Space>gwork/plan<Del><Up><CR><Esc>");
    let open: Vec<&str> = ws.tabs().iter().map(|tab| tab.path.as_str()).collect();
    assert_eq!(open, ["inbox.md", "index.md"]);
    ws.shutdown();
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

    // Into a folder and back out of it.
    ws.feed("<Space>g<Down><Down>");
    assert_eq!(rows(&ws), ["New note", "New folder", "work/", "index.md"]);
    ws.feed("<Right>");
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "..", "2026/", "pics/", "plan.md"]
    );
    assert_eq!(heading(&ws), "All notes  in work/");
    ws.feed("<Left>");
    assert_eq!(heading(&ws), "All notes");

    // A new folder is somewhere to be, and a note made there is in it.
    ws.feed("<Down><CR>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked for a name")
    };
    assert_eq!(input.title, "Name the new folder");
    ws.feed("ideas/later<CR>");
    assert!(dir.path().join("ideas/later").is_dir());
    assert_eq!(heading(&ws), "All notes  in ideas/later/");
    assert_eq!(rows(&ws), ["New note", "New folder", ".."]);
    ws.feed("<CR>plain<CR>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("not asked for a name")
    };
    assert_eq!(input.text, "ideas/later/");
    ws.feed("Someday<CR><Esc>");
    assert_eq!(ws.tab().path, "ideas/later/Someday.md");

    // Moving a folder takes its notes, the folders in it and its pictures;
    // and the pictures stay in view, from inside it and from outside.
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
        ("Move the folder work to", "work")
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

    // A note is put in another folder by choosing the folder.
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

    // Deleting a folder deletes the notes in it, after asking; a tab that
    // was showing one of them goes.
    let showing =
        |ws: &Workspace| -> Vec<String> { ws.tabs().iter().map(|tab| tab.path.clone()).collect() };
    assert!(showing(&ws).contains(&"ideas/later/Someday.md".to_owned()));
    ws.feed("<Space>g<Down><Down><Del>");
    assert_eq!(rows(&ws), ["Delete ideas and the note in it", "Keep it"]);
    ws.feed("<Up><CR>");
    assert!(!dir.path().join("ideas").exists());
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "Trash", "projects/", "index.md"]
    );
    assert!(!showing(&ws).contains(&"ideas/later/Someday.md".to_owned()));

    // A folder cannot go into itself, and needs a name a note could have.
    ws.feed("<Down><Down><Down><C-r>/inner<CR>");
    assert!(dir.path().join("projects/client").is_dir());
    assert_eq!(
        ws.tab().editor.message(),
        Some("A folder cannot be moved into itself")
    );
    ws.shutdown();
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
    ws.shutdown();

    let mut ws = open(&dir, "index.md");
    assert_eq!(ws.settings().folded, ["work"]);
    assert_eq!(
        ws.panel().unwrap().folded,
        ["work"],
        "the panel is up again"
    );
    ws.toggle_folder("work");
    assert!(ws.settings().folded.is_empty());
    ws.shutdown();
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

    // A note made any other way starts from the usual preset, which can be
    // another one.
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
    ws.shutdown();

    // And it is still the usual one next time.
    let ws = open(&dir, "index.md");
    assert_eq!(ws.settings().preset, "project");
    ws.shutdown();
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

    // Editing one that comes with the program makes it the vault's own.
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
    ws.shutdown();
}

#[test]
fn settings_are_changed_from_one_page() {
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
    // It is a page of its own, shown as a tab after the notes.
    assert_eq!(ws.view().tabs, ["index", "Settings"]);
    assert_eq!(ws.view().active, 1);
    assert_eq!(chosen(&ws), "Theme");
    assert_eq!(control(&ws, "Spell check"), Control::Switch(true));
    assert_eq!(control(&ws, "Text size"), Control::Number(15));
    assert_eq!(control(&ws, "Font"), Control::Value("Built in".into()));
    // Every row is in a section, and says what it is.
    let titles: Vec<&str> = page(&ws)
        .sections
        .iter()
        .map(|section| section.title)
        .collect();
    assert_eq!(
        titles,
        ["Appearance", "Window", "Writing", "Code", "Agent", "Vault"]
    );

    // Pressing a switch puts it over, and the page stays up to change
    // more. Left puts it off and Right on, whichever it was.
    ws.feed("}}");
    assert_eq!(chosen(&ws), "Spell check");
    ws.feed("<CR>");
    assert_eq!(control(&ws, "Spell check"), Control::Switch(false));
    assert!(!ws.settings().spelling);
    ws.feed("h");
    assert!(!ws.settings().spelling, "off already");
    ws.feed("l");
    assert!(ws.settings().spelling);
    ws.feed("<Left>");
    assert!(!ws.settings().spelling);

    // Text size goes down and up with the keys, or by its ends.
    ws.feed("ggjj");
    assert_eq!(chosen(&ws), "Text size");
    ws.feed("<Right>l<Left>");
    assert_eq!(control(&ws, "Text size"), Control::Number(16));
    assert_eq!(ws.view().font_size, 16.0);
    ws.settings_click(2, Some(0));
    assert_eq!(ws.settings().font_size, 15);

    // One of a few is chosen by going along them, or by clicking it.
    ws.feed("j");
    let numbers = |chosen: usize| Control::Choice {
        options: vec!["Off", "On", "Relative"],
        chosen,
    };
    assert_eq!(control(&ws, "Line numbers"), numbers(1));
    ws.feed("l");
    assert_eq!(ws.settings().numbers, Numbers::Relative);
    ws.feed("l");
    assert_eq!(control(&ws, "Line numbers"), numbers(2), "no further");
    ws.settings_click(3, Some(0));
    assert_eq!(ws.settings().numbers, Numbers::Off);

    // The font is chosen from a list of those there are, and the page
    // comes back where it was: when one is chosen, and when none is.
    ws.feed("kk<CR>");
    assert_eq!(kind(&ws), Some(PickerKind::Fonts));
    assert_eq!(rows(&ws), ["Built in", "Cascadia Mono", "Consolas"]);
    ws.feed("cons<CR>");
    assert_eq!(chosen(&ws), "Font");
    assert_eq!(ws.view().font, "Consolas");
    ws.feed("<CR><Esc>");
    assert_eq!(chosen(&ws), "Font");
    // Or the one before it, and the one after, without the list.
    ws.feed("h");
    assert_eq!(ws.settings().font, "Cascadia Mono");

    // What new notes start from is chosen here too.
    let preset = page(&ws)
        .rows()
        .position(|row| row.name == "New notes start from")
        .unwrap();
    ws.settings_click(preset, None);
    assert_eq!(kind(&ws), Some(PickerKind::DefaultPreset));
    ws.feed("project<CR>");
    assert_eq!(ws.settings().preset, "project");
    assert_eq!(chosen(&ws), "New notes start from");

    // Pointing at a row chooses it, and the wheel goes from row to row.
    ws.settings_point(0);
    ws.settings_scroll(1);
    assert_eq!(chosen(&ws), "Font");

    // The whole screen is a switch like the rest, and a key of its own.
    assert!(!ws.fullscreen());
    ws.toggle_fullscreen();
    assert_eq!(control(&ws, "Full screen"), Control::Switch(true));
    ws.feed("}");
    assert_eq!(chosen(&ws), "Full screen");
    ws.feed("<Space>");
    assert!(!ws.fullscreen());

    // The page is put away, and the note is there again.
    ws.feed("q");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.view().tabs, ["index"]);
    // A tab clicked while it is up is gone to.
    ws.feed(":e old.md<CR><Space>,");
    assert_eq!(ws.view().active, 2);
    ws.show_tab(0);
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(ws.tab().path, "index.md");
    ws.shutdown();

    let ws = open(&dir, "index.md");
    assert_eq!(
        (ws.settings().font.as_str(), ws.settings().spelling),
        ("Cascadia Mono", false)
    );
    ws.shutdown();
}

#[test]
fn a_pointer_can_do_what_keys_do() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");

    // The menu's entries can be clicked.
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

    // Pointing at a row selects it; the wheel moves the selection; a click
    // chooses the row, or presses one of its buttons.
    ws.picker_point(2);
    ws.picker_scroll(1);
    let Overlay::Picker(picker) = ws.overlay() else {
        unreachable!()
    };
    assert_eq!(picker.selected, 3);
    ws.picker_click(4, Some(2));
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    ws.picker_click(0, None);
    assert_eq!(
        rows(&ws),
        ["New note", "New folder", "Trash", "work/", "index.md"]
    );
    // A folder is gone into by clicking it, and a note opened.
    ws.picker_click(3, None);
    assert_eq!(rows(&ws), ["New note", "New folder", "..", "plan.md"]);
    ws.picker_click(3, None);
    assert_eq!(ws.tab().path, "work/plan.md");

    // A command can be asked for outright, and a label's notes listed.
    ws.run_command(Command::Settings);
    assert!(matches!(ws.overlay(), Overlay::Settings(_)));
    ws.find_by_label("work");
    assert_eq!(rows(&ws), ["work/plan.md"]);
    ws.shutdown();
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

    // What is typed at a question narrows nothing down: `n` is no, and the
    // note is still there.
    ws.feed("<Space>gold<Del>");
    assert_eq!(kind(&ws), Some(PickerKind::Confirm));
    assert_eq!(rows(&ws), ["Delete old.md", "Keep it"]);
    ws.feed("n");
    assert_eq!(kind(&ws), Some(PickerKind::Manage), "back at the notes");
    assert!(dir.path().join("old.md").exists());

    // Nothing else that is typed, or pasted, means anything; and the
    // answer a stray Enter gives is still the harmless one.
    ws.feed("old<Del>");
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

    // `y` is yes, wherever the choice was.
    ws.feed("old<Del>y");
    assert!(!dir.path().join("old.md").exists());
    assert_eq!(kind(&ws), Some(PickerKind::Manage));
    ws.shutdown();
}

#[test]
fn the_inbox_can_be_deleted_while_it_is_the_only_note_open() {
    let dir = vault(&[]);
    let mut ws = open(&dir, "inbox.md");
    ws.feed("a thought to throw away<Esc>");
    assert!(ws.tab().editor.text().contains("a thought"));
    ws.feed("<Space>ginbox<Del>y<Esc>");
    // There is still a note being shown: an inbox, and a new one.
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(ws.tab().path, "inbox.md");
    ws.feed("<Esc>");
    assert!(!ws.tab().editor.text().contains("a thought"));
    // The one that was deleted is in the trash, to be brought back.
    ws.feed("<Space>nt");
    assert_eq!(rows(&ws), ["inbox.md"]);
    ws.feed("<Esc>");

    // The note being shown is still the one shown when the note of a tab
    // before it is deleted.
    ws.feed(":e a<CR><Esc>:e b<CR><Esc>:e c<CR><Esc>");
    assert_eq!((ws.tabs().len(), ws.tab().path.as_str()), (4, "c.md"));
    ws.feed("<Space>ga.md<Del>y<Esc>");
    let open: Vec<&str> = ws.tabs().iter().map(|tab| tab.path.as_str()).collect();
    assert_eq!(open, ["inbox.md", "b.md", "c.md"]);
    assert_eq!(ws.tab().path, "c.md");
    ws.shutdown();
}

#[test]
fn a_word_is_taken_off_a_line_being_typed_whatever_the_space_before_it() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "index.md");
    // The wide space of a Japanese keyboard, in a thought being captured.
    ws.feed("<Space>c\u{8cb7}\u{3044}\u{7269}\u{3000}\u{30ea}\u{30b9}\u{30c8}<C-w>");
    let Overlay::Input(input) = ws.overlay() else {
        panic!("nothing is being typed")
    };
    assert_eq!(input.text, "\u{8cb7}\u{3044}\u{7269}\u{3000}");
    // A space that does not break, in what is typed to find a note.
    ws.feed("<Esc><Space>fin\u{a0}dex<C-w>");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list is up")
    };
    assert_eq!(picker.query, "in\u{a0}");
    ws.feed("<C-w>");
    assert_eq!(rows(&ws).len(), 3, "nothing typed: every note");
    ws.shutdown();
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
    let mut ws = open(&dir, "index.md");
    let said = ws.tab().editor.message().unwrap_or_default().to_owned();
    assert!(
        said.contains("numbers") && said.contains("settings.unreadable.json"),
        "{said}"
    );
    // What could be read is so, and a change of setting does not lose it.
    assert_eq!(ws.settings().keys["z"], "find-note");
    ws.feed("<Space>ts");
    assert!(!ws.settings().spelling);
    assert!(fs::read_to_string(&file).unwrap().contains("find-note"));
    assert!(dir.path().join(".folio/settings.unreadable.json").exists());

    // Nor does it lose what is changed in the file while the window is
    // open: the next change made here is added to it.
    let written = fs::read_to_string(&file).unwrap();
    let changed = written.replace(r#""theme": "dark""#, r#""theme": "nord""#);
    assert_ne!(changed, written);
    fs::write(&file, changed).unwrap();
    ws.feed("<Space>tn");
    assert_eq!(ws.settings().theme, "nord");
    assert_eq!(ws.view().theme.name, "nord");
    let now = fs::read_to_string(&file).unwrap();
    assert!(now.contains(r#""theme": "nord""#) && now.contains(r#""numbers": "relative""#));
    ws.shutdown();
}
