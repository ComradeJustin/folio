//! What the application does about Typst notes. It typesets nothing itself:
//! that is the frontend's, which these tests stand in for. Driven by keys on
//! a real vault, with no screen.

use std::{fs, sync::Arc};

use folio_app::{Command, Options, Overlay, Session, Workspace, page::Control};
use folio_core::Vault;
use folio_editor::{Keymap, Mode, Scroll};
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
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    Workspace::open(session, note, options).unwrap()
}

/// What the status line says.
fn said(ws: &Workspace) -> &str {
    ws.tab().editor.message().unwrap_or_default()
}

#[test]
fn the_pdf_of_a_typst_note_is_asked_for_and_what_came_of_it_is_said() {
    let dir = vault(&[
        ("work/paper.typ", "= Paper\n\nSome text.\n"),
        ("index.md", "# Index\n"),
    ]);
    let mut ws = open(&dir, "work/paper.typ");
    assert!(ws.take_export().is_none() && !ws.is_exporting());

    // It is in the menu's group for the note, and asks for the note as it
    // is now to be written beside itself, by its own name.
    ws.feed("Gothe last line<Esc>");
    ws.feed("<Space>ne");
    assert!(ws.is_exporting());
    let export = ws.take_export().expect("a PDF was asked for");
    assert_eq!(export.path, "work/paper.typ");
    assert_eq!(export.text, "= Paper\n\nSome text.\nthe last line\n");
    assert_eq!(export.file, ws.session().root().join("work/paper.pdf"));
    assert!(ws.take_export().is_none(), "it is taken once");

    // It is made off to one side, and when it has been the status line
    // says where it is.
    std::thread::spawn(move || export.done(Ok(())))
        .join()
        .unwrap();
    assert!(ws.is_exporting(), "until it is heard of");
    ws.pump();
    assert_eq!(said(&ws), "Wrote work/paper.pdf");
    assert!(!ws.is_exporting());

    // One that could not be made says why.
    ws.run_command(Command::ExportPdf);
    let export = ws.take_export().expect("asked for again");
    export.done(Err("line 3: unknown variable: nothing".to_owned()));
    ws.pump();
    assert_eq!(said(&ws), "line 3: unknown variable: nothing");
    assert!(!ws.is_exporting());

    // A Markdown note has no pages to export.
    ws.open_path("index.md", None);
    ws.feed("<Space>ne");
    assert_eq!(said(&ws), "Only a Typst note can be exported");
    assert!(ws.take_export().is_none() && !ws.is_exporting());
}

#[test]
fn the_cursor_is_put_where_something_on_a_page_was_written() {
    // (With letters of more than one byte in it, since where something was
    // written is said in bytes and the cursor counts characters.)
    let text = "= Paper\n\nna\u{ef}ve caf\u{e9}s\n\nThe last line.\n";
    let dir = vault(&[("work/paper.typ", text), ("index.md", "# Index\n")]);
    let mut ws = open(&dir, "work/paper.typ");
    let chars = |byte: usize| text[..byte].chars().count();
    assert_eq!(ws.tab().editor.cursor(), 0);
    ws.take_scroll();

    // The cursor goes there, and the view with it.
    let last = text.find("last").unwrap();
    assert!(ws.show_written("work/paper.typ", last));
    assert_eq!(ws.tab().editor.cursor(), chars(last));
    assert_ne!(chars(last), last, "bytes are not characters");
    assert_eq!(ws.take_scroll(), Some(Scroll::Center));
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);
    // It is a going like any other: Ctrl-O comes back from it.
    ws.feed("<C-o>");
    assert_eq!(ws.tab().editor.cursor(), 0);
    // (In the middle of typing, too: nothing is typed by it.)
    ws.feed("i");
    assert!(ws.show_written("work/paper.typ", text.find("caf").unwrap()));
    ws.feed("<Esc>");
    assert_eq!(ws.tab().editor.text(), text);
    // What is past the end of the text is its end.
    assert!(ws.show_written("work/paper.typ", text.len() + 40));
    let (line, _) = ws.tab().editor.line_col();
    assert!(line >= 4, "on line {line}");

    // The answer may come when something else is being looked at: a list
    // that is up, or another note. Then nothing is done.
    let before = ws.tab().editor.cursor();
    ws.feed("<Space>");
    assert!(!ws.show_written("work/paper.typ", 2));
    ws.feed("<Esc>");
    assert_eq!(ws.tab().editor.cursor(), before);
    ws.open_path("index.md", None);
    assert!(!ws.show_written("work/paper.typ", 2));
    assert_eq!(
        (ws.tab().path.as_str(), ws.tab().editor.cursor()),
        ("index.md", 0)
    );
    ws.shutdown().unwrap();
}

#[test]
fn whether_packages_are_fetched_is_a_switch_of_the_users_own() {
    let (one, two) = (
        vault(&[("index.md", "# Index\n")]),
        vault(&[("index.md", "# Index\n")]),
    );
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
    // The switch as the settings show it: the section it is in, and which
    // way it is.
    let shown = |ws: &Workspace| match ws.overlay() {
        Overlay::Settings(page) => {
            let mut rows = page.sections.iter().flat_map(|section| {
                let titled = |row| (section.title, row);
                section.rows.iter().map(titled)
            });
            let found = rows.find(|(_, row)| row.name == "Fetch Typst packages");
            found.map(|(section, row)| (section, row.control.clone()))
        }
        _ => panic!("the settings are not up"),
    };

    // They are fetched unless it is said that they are not to be.
    let mut ws = open_as_user(&one);
    assert!(ws.settings().fetch_packages);
    // It is among the settings, found by what it is about, and Enter puts
    // it over.
    ws.feed("<Space>,typst pack");
    assert_eq!(shown(&ws), Some(("Writing", Control::Switch(true))));
    ws.feed("<CR>");
    assert_eq!(shown(&ws), Some(("Writing", Control::Switch(false))));
    assert!(!ws.settings().fetch_packages);
    ws.feed("<Esc>");
    // It has a key of its own, with the other switches.
    ws.feed("<Space>tp");
    assert!(ws.settings().fetch_packages);
    assert_eq!(said(&ws), "Typst packages are fetched");
    ws.run_command(Command::ToggleFetchPackages);
    assert_eq!(said(&ws), "Typst packages are not fetched");
    ws.shutdown().unwrap();

    // It is the user's, and not a vault's: switched off in one vault, it
    // is off in the next, whatever that vault's own file says.
    fs::write(
        two.path().join(".folio/settings.json"),
        r#"{"fetch_packages": true}"#,
    )
    .unwrap();
    let ws = open_as_user(&two);
    assert!(!ws.settings().fetch_packages);
    ws.shutdown().unwrap();
}
