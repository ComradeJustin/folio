//! Tests of how the application handles Typst notes. The application does not
//! typeset: the frontend does that, and the tests stand in for the frontend.
//! The tests drive a real vault by keys with no screen.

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

/// Returns the message on the status line, or an empty string if there is none.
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

    ws.feed("Gothe last line<Esc>");
    ws.feed("<Space>ne");
    assert!(ws.is_exporting());
    let export = ws.take_export().expect("a PDF was asked for");
    assert_eq!(export.path, "work/paper.typ");
    assert_eq!(export.text, "= Paper\n\nSome text.\nthe last line\n");
    assert_eq!(export.file, ws.session().root().join("work/paper.pdf"));
    assert!(ws.take_export().is_none(), "it is taken once");

    std::thread::spawn(move || export.done(Ok(())))
        .join()
        .unwrap();
    assert!(ws.is_exporting(), "until it is heard of");
    ws.pump();
    assert_eq!(said(&ws), "folio wrote work/paper.pdf");
    assert!(!ws.is_exporting());

    ws.run_command(Command::ExportPdf);
    let export = ws.take_export().expect("asked for again");
    export.done(Err("line 3: unknown variable: nothing".to_owned()));
    ws.pump();
    assert_eq!(said(&ws), "line 3: unknown variable: nothing");
    assert!(!ws.is_exporting());

    ws.open_path("index.md", None);
    ws.feed("<Space>ne");
    assert_eq!(said(&ws), "folio can export only a Typst note");
    assert!(ws.take_export().is_none() && !ws.is_exporting());
}

#[test]
fn the_cursor_is_put_where_something_on_a_page_was_written() {
    // The text has multi-byte letters: written positions are in bytes and
    // cursor positions are in characters.
    let text = "= Paper\n\nna\u{ef}ve caf\u{e9}s\n\nThe last line.\n";
    let dir = vault(&[("work/paper.typ", text), ("index.md", "# Index\n")]);
    let mut ws = open(&dir, "work/paper.typ");
    let chars = |byte: usize| text[..byte].chars().count();
    assert_eq!(ws.tab().editor.cursor(), 0);
    ws.take_scroll();

    let last = text.find("last").unwrap();
    assert!(ws.show_written("work/paper.typ", last));
    assert_eq!(ws.tab().editor.cursor(), chars(last));
    assert_ne!(chars(last), last, "bytes are not characters");
    assert_eq!(ws.take_scroll(), Some(Scroll::Center));
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);
    ws.feed("<C-o>");
    assert_eq!(ws.tab().editor.cursor(), 0);
    ws.feed("i");
    assert!(ws.show_written("work/paper.typ", text.find("caf").unwrap()));
    ws.feed("<Esc>");
    assert_eq!(ws.tab().editor.text(), text);
    assert!(ws.show_written("work/paper.typ", text.len() + 40));
    let (line, _) = ws.tab().editor.line_col();
    assert!(line >= 4, "on line {line}");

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

    let mut ws = open_as_user(&one);
    assert!(ws.settings().fetch_packages);
    ws.feed("<Space>,typst pack");
    assert_eq!(shown(&ws), Some(("Writing", Control::Switch(true))));
    ws.feed("<CR>");
    assert_eq!(shown(&ws), Some(("Writing", Control::Switch(false))));
    assert!(!ws.settings().fetch_packages);
    ws.feed("<Esc>");
    ws.feed("<Space>tp");
    assert!(ws.settings().fetch_packages);
    assert_eq!(said(&ws), "folio fetches Typst packages");
    ws.run_command(Command::ToggleFetchPackages);
    assert_eq!(said(&ws), "folio does not fetch Typst packages");
    ws.shutdown().unwrap();

    // The setting belongs to the user, so the value in the vault file is
    // ignored.
    fs::write(
        two.path().join(".folio/settings.json"),
        r#"{"fetch_packages": true}"#,
    )
    .unwrap();
    let ws = open_as_user(&two);
    assert!(!ws.settings().fetch_packages);
    ws.shutdown().unwrap();
}
