//! What the application does about Typst notes. It typesets nothing itself:
//! that is the frontend's, which these tests stand in for. Driven by keys on
//! a real vault, with no screen.

use std::{fs, sync::Arc};

use folio_app::{Command, Options, Session, Workspace};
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
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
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
