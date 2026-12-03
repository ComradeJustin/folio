//! Tests for pages of output shown in the note: what the workspace gives to a
//! frontend that shows them there, and who has the keys. The tests run no code:
//! the notes contain kept output, as a note does when it is opened again after
//! its code ran.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use folio_app::{Options, Output, Session, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

/// Note text with two blocks: the first has a kept table page, the second
/// prints a line and has no page.
const NOTE: &str = "# Lab\n\n```python\ntable\n```\n```output\na table\n```\n\
                    [output](../assets/run-1.html)\n\nafter\n\n\
                    ```python\nprint(1)\n```\n```output\n1\n```\n";

/// Path of the page of the first block, relative to the vault.
const PAGE: &str = "assets/run-1.html";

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

/// Returns a vault that holds the note `lab/book.md` and its page with the
/// given `settings`, and a workspace on it.
fn lab(settings: &str) -> (TempDir, Workspace) {
    let dir = vault(&[
        (".folio/settings.json", settings),
        ("lab/book.md", NOTE),
        ("lab/other.md", "# Other\n"),
        (PAGE, "<table><tr><td>a cell</td></tr></table>"),
    ]);
    let workspace = open(&dir, "lab/book.md");
    (dir, workspace)
}

fn shown(ws: &mut Workspace) -> Vec<Output> {
    ws.view().outputs.to_vec()
}

fn said(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

/// Returns the page of the first block as an `Output` after line `after`.
fn page_under(after: usize) -> Output {
    Output {
        after,
        text: String::new(),
        pictures: Vec::new(),
        page: Some((PAGE.to_owned(), 0)),
    }
}

#[test]
fn kept_output_that_is_opened_again_still_has_its_page() {
    let (dir, mut ws) = lab("{}");
    assert_eq!(shown(&mut ws), []);
    ws.set_embedding(true);
    assert_eq!(shown(&mut ws), [page_under(8)]);
    ws.feed("ggOa line above<Esc>");
    assert_eq!(shown(&mut ws), [page_under(9)]);
    ws.feed("u");
    ws.feed("4G<Space>rc");
    assert_eq!(said(&ws), "folio cleared the output of this block");
    assert_eq!(shown(&mut ws), []);
    ws.feed("u");
    assert_eq!(shown(&mut ws), [page_under(8)]);
    ws.feed("<Space>rx");
    assert_eq!(shown(&mut ws), []);
    ws.feed("u");
    fs::remove_file(dir.path().join(PAGE)).unwrap();
    ws.feed("Go<Esc>");
    assert_eq!(shown(&mut ws), []);
    ws.shutdown().unwrap();
}

#[test]
fn what_is_only_shown_has_its_page_with_it() {
    let (_dir, mut ws) = lab("{}");
    ws.set_embedding(true);
    ws.feed("4G<Space>rk");
    let text = ws.tab().editor.text();
    assert!(
        text.contains("```python nosave\ntable\n```\n\nafter"),
        "{text}"
    );
    let only_shown = Output {
        after: 4,
        text: "a table".to_owned(),
        pictures: Vec::new(),
        page: Some((PAGE.to_owned(), 0)),
    };
    assert_eq!(shown(&mut ws), std::slice::from_ref(&only_shown));
    ws.set_embedding(false);
    let plain = Output {
        text: "a table\n[output](../assets/run-1.html)".to_owned(),
        page: None,
        ..only_shown.clone()
    };
    assert_eq!(shown(&mut ws), [plain]);
    ws.set_embedding(true);
    assert_eq!(shown(&mut ws), [only_shown]);
    ws.feed("<Space>ri");
    assert_eq!(ws.in_output(), Some(PAGE));
    ws.leave_output();
    ws.feed("<Space>rk");
    let text = ws.tab().editor.text();
    let link = text.lines().position(|line| line.starts_with("[output]("));
    let link = link.unwrap_or_else(|| panic!("no page linked in:\n{text}"));
    let [output] = shown(&mut ws).try_into().expect("one page");
    assert_eq!((output.after, output.text.as_str()), (link, ""));
    assert!(
        output
            .page
            .is_some_and(|(page, _)| page.starts_with("assets/run-"))
    );
    ws.shutdown().unwrap();
}

#[test]
fn space_r_i_gives_the_keys_to_a_page_and_ctrl_backslash_ctrl_n_gives_them_back() {
    let (_dir, mut ws) = lab("{}");
    ws.set_embedding(true);
    assert!(!ws.view().in_output && ws.in_output().is_none());
    ws.feed("4G<Space>ri");
    assert_eq!(ws.in_output(), Some(PAGE));
    assert!(ws.view().in_output);
    ws.feed("ihello<Esc>dd<Space>q:q<CR>");
    assert_eq!(ws.tab().editor.text(), NOTE);
    assert!(ws.view().in_output);
    ws.feed("<C-\\>x<C-n>");
    assert!(ws.view().in_output);
    ws.feed("<C-\\><C-n>");
    assert!(!ws.view().in_output && ws.in_output().is_none());
    ws.feed("x");
    assert!(ws.tab().editor.text().contains("```python\nable\n"));
    ws.feed("u");

    for line in ["3G", "7G", "9G"] {
        ws.feed(&format!("{line}<Space>ri"));
        assert_eq!(ws.in_output(), Some(PAGE), "{line}");
        ws.feed("<C-\\><C-n>");
        assert_eq!(ws.in_output(), None);
    }
    ws.feed("4GA");
    ws.feed("<Esc><Space>ri");
    assert!(ws.view().in_output);
    ws.click(Some(0));
    assert!(!ws.view().in_output);
    ws.feed("4G<Space>ri");
    ws.leave_output();
    assert!(!ws.view().in_output);

    ws.feed("14G<Space>ri");
    assert_eq!(said(&ws), "This block has no page");
    ws.feed("gg<Space>ri");
    assert_eq!(said(&ws), "There is no code block here");
    assert!(!ws.view().in_output);

    ws.feed("4G<Space>ri");
    assert!(ws.view().in_output);
    ws.run_command(folio_app::Command::ClearOutput);
    assert!(!ws.view().in_output && ws.in_output().is_none());
    ws.feed("u");
    ws.feed("4G<Space>ri");
    ws.open_path("lab/other.md", None);
    assert!(!ws.view().in_output);
    ws.feed("x");
    assert_eq!(
        ws.tab().editor.text(),
        " Other\n",
        "the keys are this note's"
    );
    ws.feed("u<Space>wp4G<Space>ri");
    assert_eq!(ws.in_output(), Some(PAGE));
    ws.set_embedding(false);
    assert!(!ws.view().in_output && ws.in_output().is_none());
    ws.shutdown().unwrap();
}

#[test]
fn with_the_setting_off_or_a_frontend_that_shows_no_pages_nothing_changes() {
    let look = |settings: &str, embeds: bool| {
        let (dir, mut ws) = lab(settings);
        ws.set_embedding(embeds);
        let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let noted = opened.clone();
        ws.set_opener(Arc::new(move |page: &Path| {
            noted.lock().unwrap().push(page.to_path_buf());
            true
        }));
        let outputs = shown(&mut ws);
        ws.feed("4G<Space>ri");
        let (keys, why) = (ws.view().in_output, said(&ws));
        ws.feed("x");
        let typed = ws.tab().editor.text() != NOTE;
        ws.leave_output();
        if typed {
            ws.feed("u");
        }
        ws.feed("<Space>ro");
        let browser = opened.lock().unwrap().clone();
        assert_eq!(said(&ws), "folio opened the page in the browser");
        assert_eq!(browser.len(), 1);
        assert!(browser[0].ends_with(Path::new(PAGE)), "{browser:?}");
        ws.feed("<Space>rk");
        let only_shown = shown(&mut ws);
        ws.shutdown().unwrap();
        drop(dir);
        (outputs, keys, why, typed, only_shown)
    };
    let text_only = [Output {
        after: 4,
        text: "a table\n[output](../assets/run-1.html)".to_owned(),
        pictures: Vec::new(),
        page: None,
    }];
    let not_here = "folio does not show output in the note here".to_owned();
    let off = look(r#"{"embed_output": false}"#, true);
    assert_eq!(off.0, []);
    assert_eq!(
        (off.1, off.2.clone(), off.3),
        (false, not_here.clone(), true)
    );
    assert_eq!(off.4, text_only);
    let none = look("{}", false);
    assert_eq!(none.0, []);
    assert_eq!((none.1, none.2, none.3), (false, not_here, true));
    assert_eq!(none.4, text_only);
    let both = look("{}", true);
    assert_eq!(both.0, [page_under(8)]);
    assert!(both.1 && !both.3);
    assert!(both.4[0].page.is_some());
}
