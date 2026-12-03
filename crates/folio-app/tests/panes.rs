//! Tests of two panes side by side. Each pane shows a note, and one pane has
//! the keys. The tests send keys to a real vault with no screen. They read the
//! result through the view, as a frontend does.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Beside, Flow, Options, Output, Session, Workspace};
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

fn open_with(dir: &TempDir, note: &str, keymap: Keymap) -> Workspace {
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    Workspace::open(session, note, options).unwrap()
}

fn open(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Keymap::Modal)
}

/// Returns the note paths of the panes, from the left, and the index of the
/// pane that has the keys.
fn shown(ws: &mut Workspace) -> (Vec<String>, usize) {
    let view = ws.view();
    let here = view.path.to_owned();
    match &view.other {
        None => (vec![here], 0),
        Some(other) if other.left => (vec![other.path.to_owned(), here], 1),
        Some(other) => (vec![here, other.path.to_owned()], 0),
    }
}

fn two(left: &str, right: &str, keys: usize) -> (Vec<String>, usize) {
    (vec![left.to_owned(), right.to_owned()], keys)
}

fn one(path: &str) -> (Vec<String>, usize) {
    (vec![path.to_owned()], 0)
}

/// Returns the line and column of the cursor in the pane without the keys, and
/// the mode of that pane.
fn beside(ws: &mut Workspace) -> ((usize, usize), Mode) {
    let view = ws.view();
    let other = view.other.expect("the window is split");
    match other.note {
        Beside::Note(editor) => (editor.line_col(), editor.mode()),
        Beside::Same(aside) => {
            view.editor.swap_view(aside);
            let at = (view.editor.line_col(), view.editor.mode());
            view.editor.swap_view(aside);
            at
        }
    }
}

fn paths(ws: &Workspace) -> Vec<&str> {
    ws.tabs().iter().map(|tab| tab.path.as_str()).collect()
}

/// Waits until `done` returns true, and calls `pump` on each pass. Fails after
/// 10 seconds.
fn settle(ws: &mut Workspace, what: &str, mut done: impl FnMut(&mut Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        ws.pump();
        if done(ws) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

const NOTES: &[(&str, &str)] = &[
    ("long.md", "one\ntwo\nthree\nfour\nfive\nsix\n"),
    ("other.md", "# Other\n\nSee [[third]].\n"),
    ("third.md", "# Third\n"),
];

#[test]
fn a_split_shows_the_note_twice_with_a_cursor_in_each() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    assert!(!ws.is_split());
    ws.feed("jj<C-w>v");
    assert!(ws.is_split());
    assert_eq!(shown(&mut ws), two("long.md", "long.md", 0));
    assert_eq!(paths(&ws), ["long.md"], "one tab still: it is one note");
    assert_eq!(ws.tab().editor.line_col(), (2, 0));
    assert_eq!(beside(&mut ws), ((2, 0), Mode::Normal));

    ws.feed("Gotyped<Esc>");
    assert_eq!(ws.tab().editor.line_col(), (6, 4));
    assert_eq!(beside(&mut ws).0, (2, 0));
    ws.feed("<C-w>w");
    assert_eq!(shown(&mut ws), two("long.md", "long.md", 1));
    assert_eq!(
        ws.tab().editor.text(),
        "one\ntwo\nthree\nfour\nfive\nsix\ntyped\n"
    );
    assert_eq!(ws.tab().editor.line_col(), (2, 0));
    ws.feed("Ohere<Esc>");
    assert_eq!(ws.tab().editor.line_col(), (2, 3));
    assert_eq!(beside(&mut ws).0, (7, 4));
    ws.feed("<C-w>w");
    assert_eq!(ws.tab().editor.line_col(), (7, 4));
    assert!(ws.tab().editor.text().contains("here\nthree\n"));

    ws.feed("u");
    assert!(!ws.tab().editor.text().contains("here"));
    assert!(ws.tab().editor.text().contains("typed"));
    ws.feed("ggjma<C-w>wG'a");
    assert_eq!(ws.tab().editor.line_col(), (1, 0));
    ws.shutdown().unwrap();
}

#[test]
fn the_keys_go_from_pane_to_pane_as_in_vim() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed("<C-w>w<C-w>l");
    assert_eq!(shown(&mut ws), one("long.md"));

    ws.feed(":vs other<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "long.md", 0));
    let keys_after = |ws: &mut Workspace, keys: &str| {
        ws.feed(keys);
        let (notes, keys) = shown(ws);
        assert_eq!(notes, ["other.md", "long.md"], "the panes stay as they are");
        keys
    };
    assert_eq!(keys_after(&mut ws, "<C-w>l"), 1);
    assert_eq!(keys_after(&mut ws, "<C-w>l"), 1, "there is none further");
    assert_eq!(keys_after(&mut ws, "<C-w>h"), 0);
    assert_eq!(keys_after(&mut ws, "<C-w>h"), 0);
    assert_eq!(keys_after(&mut ws, "<C-w>w"), 1);
    assert_eq!(keys_after(&mut ws, "<C-w><C-w>"), 0);
    assert_eq!(keys_after(&mut ws, "<C-w>p"), 1);
    assert_eq!(keys_after(&mut ws, "<C-w><Left>"), 0);
    assert_eq!(keys_after(&mut ws, "<C-w><Right>"), 1);
    assert_eq!(keys_after(&mut ws, "<C-w>t"), 0);
    assert_eq!(keys_after(&mut ws, "<C-w>b"), 1);
    assert_eq!(keys_after(&mut ws, "1<C-w>w"), 0);
    assert_eq!(keys_after(&mut ws, "2<C-w>w"), 1);
    assert_eq!(keys_after(&mut ws, "2<C-w>w"), 1);
    assert_eq!(keys_after(&mut ws, "<Space>wo"), 0);

    assert_eq!(ws.tab().path, "other.md");
    ws.feed("Gohere");
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    ws.feed(" word<C-w>");
    assert_eq!(keys_after(&mut ws, ""), 0);
    assert!(ws.tab().editor.text().ends_with("here \n"));
    ws.feed("<Esc>vk<C-w>l");
    assert_eq!(ws.tab().path, "long.md");
    assert_eq!(beside(&mut ws).1, Mode::Normal);
    ws.shutdown().unwrap();
}

#[test]
fn a_note_that_is_opened_goes_in_the_pane_with_the_keys() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed("3j:vs other<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "long.md", 0));
    assert_eq!(paths(&ws), ["long.md", "other.md"]);
    assert_eq!(beside(&mut ws).0, (3, 0), "the first note is where it was");

    ws.feed("<C-w>l:e third<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "third.md", 1));
    ws.feed("<C-w>h2jf[<CR>");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    ws.feed("<C-o>");
    assert_eq!(shown(&mut ws), two("other.md", "third.md", 0));
    assert_eq!(paths(&ws), ["long.md", "third.md", "other.md"]);
    ws.feed("gt");
    assert_eq!(shown(&mut ws), two("long.md", "third.md", 0));
    assert_eq!(ws.tab().editor.line_col(), (3, 0), "where it was left");
    ws.feed("gt");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    ws.feed("gT");
    assert_eq!(shown(&mut ws), two("long.md", "third.md", 0));
    ws.feed("<Space>fother<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "third.md", 0));
    ws.show_tab(0);
    assert_eq!(shown(&mut ws), two("long.md", "third.md", 0));
    ws.open_path("other.md", None);
    assert_eq!(shown(&mut ws), two("other.md", "third.md", 0));
    ws.feed("<Space>1");
    assert_eq!(shown(&mut ws), two("long.md", "third.md", 0));

    ws.feed("<C-w>l:e long<CR>");
    assert_eq!(shown(&mut ws), two("long.md", "long.md", 1));
    assert_eq!(ws.tab().editor.line_col(), (3, 0));
    ws.feed("gg");
    assert_eq!(beside(&mut ws).0, (3, 0));
    ws.feed(":e other<CR>");
    assert_eq!(shown(&mut ws), two("long.md", "other.md", 1));
    assert_eq!(beside(&mut ws).0, (3, 0));

    ws.feed(":vs third<CR>");
    assert_eq!(shown(&mut ws), two("third.md", "other.md", 0));
    ws.feed("<C-w>s");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    ws.feed(":sp long<CR>");
    assert_eq!(shown(&mut ws), two("long.md", "third.md", 0));
    assert_eq!(paths(&ws), ["long.md", "third.md", "other.md"]);
    ws.shutdown().unwrap();
}

#[test]
fn a_pane_is_closed_by_each_of_the_keys_that_close_a_window() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    for keys in [
        "<C-w>c",
        "<C-w>q",
        ":clo<CR>",
        ":close<CR>",
        ":q<CR>",
        "ZZ",
        "<Space>wc",
    ] {
        ws.feed(":vs other<CR>");
        assert_eq!(shown(&mut ws), two("other.md", "long.md", 0), "{keys}");
        assert_eq!(ws.feed(keys), Flow::Continue, "{keys}");
        assert_eq!(shown(&mut ws), one("long.md"), "{keys}");
        assert_eq!(paths(&ws), ["long.md", "other.md"], "{keys}");
    }

    ws.feed("gg<C-w>vG");
    assert_eq!(ws.tab().editor.line_col(), (5, 0));
    ws.feed("<C-w>c");
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(ws.tab().editor.line_col(), (0, 0));

    ws.feed(":vs other<CR><Space>q");
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(paths(&ws), ["long.md"]);
    ws.feed(":vs other<CR><C-w>l:bd<CR>");
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(paths(&ws), ["other.md"]);
    ws.shutdown().unwrap();
}

#[test]
fn quitting_a_window_closes_a_pane_before_it_closes_a_tab() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed(":e other<CR><C-w>v");
    assert_eq!(shown(&mut ws), two("other.md", "other.md", 0));
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(paths(&ws), ["long.md", "other.md"]);
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(paths(&ws), ["long.md"]);

    for keys in ["<C-w>c", ":close<CR>", "<Space>wc"] {
        ws.feed(":e other<CR>");
        assert_eq!(paths(&ws), ["long.md", "other.md"], "{keys}");
        assert_eq!(ws.feed(keys), Flow::Continue, "{keys}");
        assert_eq!(paths(&ws), ["long.md"], "{keys}");
    }
    for keys in ["<C-w>c", ":close<CR>", "<Space>wc"] {
        assert_eq!(ws.feed(keys), Flow::Continue, "{keys}");
        assert_eq!(
            ws.tab().editor.message(),
            Some("E444: Cannot close last window"),
            "{keys}"
        );
    }
    assert_eq!(paths(&ws), ["long.md"]);
    assert_eq!(ws.feed(":q<CR>"), Flow::Quit);
    ws.shutdown().unwrap();
}

#[test]
fn only_closes_the_other_pane() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    for keys in ["<C-w>o", "<C-w><C-o>", ":on<CR>", ":only<CR>"] {
        ws.feed(":vs other<CR>");
        assert_eq!(shown(&mut ws), two("other.md", "long.md", 0), "{keys}");
        ws.feed(keys);
        assert_eq!(shown(&mut ws), one("other.md"), "{keys}");
        assert_eq!(paths(&ws), ["long.md", "other.md"], "{keys}");
        ws.feed("gT");
        assert_eq!(shown(&mut ws), one("long.md"), "{keys}");
    }
    ws.feed("gg<C-w>vG<C-w>o");
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(ws.tab().editor.line_col(), (5, 0));
    ws.feed("<C-w>o");
    assert_eq!(ws.tab().editor.message(), Some("Already only one window"));
    ws.shutdown().unwrap();
}

#[test]
fn a_split_outlives_what_is_done_to_the_notes_in_it() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed(":vs other<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "long.md", 0));

    let outside = Session::connect(dir.path(), "outside").unwrap();
    let id_of = |path: &str| {
        let notes = outside.overview().unwrap();
        let found = notes.into_iter().find(|note| note.path.as_str() == path);
        found.unwrap().id
    };
    let long = id_of("long.md");
    outside.rename(long, "moved.md").unwrap();
    settle(&mut ws, "the pane shows the note where it now is", |ws| {
        shown(ws) == two("other.md", "moved.md", 0)
    });
    ws.feed("<C-w>l3j<C-w>h");
    assert_eq!(beside(&mut ws).0, (3, 0));
    fs::write(
        dir.path().join("moved.md"),
        "zero\none\ntwo\nthree\nfour\nfive\nsix\n",
    )
    .unwrap();
    settle(&mut ws, "the pane has what was written outside", |ws| {
        ws.tabs()[0].editor.text().starts_with("zero\n")
    });
    assert_eq!(beside(&mut ws).0, (4, 0));

    outside.delete(long).unwrap();
    settle(&mut ws, "the note is known to be gone", |ws| {
        ws.tabs()[0].editor.message() == Some("This note was deleted")
    });
    assert_eq!(shown(&mut ws), two("other.md", "moved.md", 0));
    ws.feed("<C-w>l");
    assert_eq!(ws.tab().editor.line_col(), (4, 0));
    ws.feed(":bd<CR>");
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(paths(&ws), ["other.md"]);

    ws.feed(":vs third<CR>");
    assert_eq!(shown(&mut ws), two("third.md", "other.md", 0));
    ws.feed("<Space>gother<Del><Up><CR><Esc>");
    assert_eq!(shown(&mut ws), one("third.md"));
    assert_eq!(paths(&ws), ["third.md"]);
    assert!(!dir.path().join("other.md").exists());
    ws.feed("<C-w>v");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    ws.feed("<Space>nd<Up><CR>");
    assert_eq!(shown(&mut ws), one("inbox.md"));
    assert!(!ws.is_split());

    ws.feed("ione<Esc><C-w>v<Space>nr<C-u>kept<CR>");
    settle(&mut ws, "both panes show it by its new name", |ws| {
        shown(ws) == two("kept.md", "kept.md", 0)
    });
    assert_eq!(paths(&ws), ["kept.md"]);
    drop(outside);
    ws.shutdown().unwrap();
}

#[test]
fn quitting_with_a_split_leaves_nothing_running() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed("<C-w>vOleft<Esc><C-w>lGoright");
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    assert_eq!(ws.feed("<Esc>:vs other<CR>:qa<CR>"), Flow::Quit);
    ws.shutdown().unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("long.md")).unwrap(),
        "left\none\ntwo\nthree\nfour\nfive\nsix\nright\n"
    );
    let next = Session::connect(dir.path(), "next").unwrap();
    assert!(next.is_host(), "nothing of the window was left running");
    next.shutdown().unwrap();
}

#[test]
fn the_plain_keymap_has_panes_from_the_menu() {
    let dir = vault(NOTES);
    let mut ws = open_with(&dir, "long.md", Keymap::Plain);
    ws.feed("<C-p>other<CR><C-Space>ws");
    assert_eq!(shown(&mut ws), two("other.md", "other.md", 0));
    ws.feed("<C-Space>wo");
    assert_eq!(shown(&mut ws), two("other.md", "other.md", 1));
    ws.feed("<Down><Down><End> more");
    assert!(ws.tab().editor.text().ends_with("See [[third]]. more\n"));
    assert_eq!(beside(&mut ws).0, (0, 0));
    ws.feed("<C-Space>wc");
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(ws.tab().editor.line_col(), (0, 0));
    ws.feed("<C-Space>ws");
    assert_eq!(ws.feed("<C-w>"), Flow::Continue);
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(paths(&ws), ["long.md"]);
    assert_eq!(ws.feed("<C-w>"), Flow::Quit);
    ws.shutdown().unwrap();
}

/// Returns true if a Python interpreter can be started. A test that runs code
/// returns early if there is none.
fn python() -> bool {
    let programs: &[&str] = if cfg!(windows) {
        &["python", "py"]
    } else {
        &["python3", "python"]
    };
    programs.iter().any(|program| {
        let ran = std::process::Command::new(program)
            .arg("--version")
            .output();
        ran.is_ok_and(|ran| ran.status.success())
    })
}

/// Python code that prints a line, waits for the file `go` beside the note, and
/// prints a second line.
const TWO_LINES: &str = "import os, time\nprint('first')\nwhile not os.path.exists('go'):\n    time.sleep(0.02)\nprint('second')";

#[test]
fn what_a_block_prints_is_shown_as_it_prints_in_whichever_pane_shows_it() {
    if !python() {
        return;
    }
    let note = format!("# Lab\n\n```python\n{TWO_LINES}\n```\n\nAfter.\n");
    let dir = vault(&[("lab/book.md", &note), ("other.md", "# Other\n")]);
    // The `kernels` setting is false: folio runs the code itself, on any
    // device.
    fs::write(
        dir.path().join(".folio/settings.json"),
        r#"{"kernels": false}"#,
    )
    .unwrap();
    let mut ws = open(&dir, "lab/book.md");
    fn printed(ws: &mut Workspace) -> (Vec<String>, Vec<String>) {
        let view = ws.view();
        let texts = |outputs: &[Output]| -> Vec<String> {
            outputs.iter().map(|output| output.text.clone()).collect()
        };
        let other = view.other.as_ref();
        (
            texts(view.outputs),
            other.map_or(Vec::new(), |other| texts(other.outputs)),
        )
    }
    let first = || vec!["first".to_owned()];

    ws.feed("4G:vs other<CR><C-w>l<Space>rr<C-w>h");
    assert_eq!(shown(&mut ws), two("other.md", "lab/book.md", 0));
    settle(&mut ws, "the first line is shown beside the keys", |ws| {
        printed(ws) == (Vec::new(), first())
    });
    assert!(ws.is_running(), "it is shown before the block has finished");
    assert_eq!(ws.tabs()[0].editor.text(), note, "and is not in the note");

    ws.feed("<C-w>l<C-w>v");
    assert_eq!(shown(&mut ws), two("lab/book.md", "lab/book.md", 0));
    assert_eq!(printed(&mut ws), (first(), first()));
    assert!(ws.is_running());

    fs::write(dir.path().join("lab/go"), "").unwrap();
    settle(&mut ws, "the code finishes", |ws| !ws.is_running());
    let text = ws.tab().editor.text();
    assert!(
        text.contains("```\n```output\nfirst\nsecond\n```\n\nAfter."),
        "{text}"
    );
    assert_eq!(printed(&mut ws), (Vec::new(), Vec::new()));

    fs::remove_file(dir.path().join("lab/go")).unwrap();
    ws.feed("3G<Space>rk<Space>rr");
    settle(&mut ws, "the first line is shown in both", |ws| {
        printed(ws) == (first(), first())
    });
    assert!(ws.is_running());
    fs::write(dir.path().join("lab/go"), "").unwrap();
    settle(&mut ws, "the code finishes", |ws| !ws.is_running());
    let all = vec!["first\nsecond".to_owned()];
    assert_eq!(printed(&mut ws), (all.clone(), all));
    assert!(!ws.tab().editor.text().contains("```output"));
    ws.shutdown().unwrap();
}

#[test]
fn a_typst_note_is_exported_from_the_pane_that_has_the_keys() {
    let dir = vault(&[
        ("paper.typ", "= Paper\n"),
        ("work/report.typ", "= Report\n"),
        ("index.md", "# Index\n"),
    ]);
    let mut ws = open(&dir, "paper.typ");
    ws.feed(":vs work/report.typ<CR>");
    assert_eq!(shown(&mut ws), two("work/report.typ", "paper.typ", 0));
    for (keys, path, file) in [
        ("<Space>ne", "work/report.typ", "work/report.pdf"),
        ("<C-w>l<Space>ne", "paper.typ", "paper.pdf"),
    ] {
        ws.feed(keys);
        let export = ws.take_export().expect("a PDF was asked for");
        assert_eq!(export.path, path);
        assert_eq!(export.file, ws.session().root().join(file));
        export.done(Ok(()));
        ws.pump();
        assert_eq!(
            ws.tab().editor.message(),
            Some(format!("folio wrote {file}").as_str())
        );
    }
    ws.feed(":e index<CR><Space>ne");
    assert_eq!(shown(&mut ws), two("work/report.typ", "index.md", 1));
    assert!(ws.take_export().is_none());
    assert_eq!(
        ws.tab().editor.message(),
        Some("folio can export only a Typst note")
    );
    ws.shutdown().unwrap();
}
