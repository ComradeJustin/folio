//! Two panes side by side: the window split in two, each half showing a
//! note, one of them with the keys. Driven by keys on a real vault with no
//! screen, and looked at as a frontend looks at it, through the view.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Beside, Flow, Options, Session, Workspace};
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
    };
    Workspace::open(session, note, options).unwrap()
}

fn open(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Keymap::Modal)
}

/// The notes the panes show, from the left, and which of the panes has the
/// keys.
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

/// The line and column of the cursor in the pane that has not got the keys,
/// and the mode that pane is in.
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

/// Keep taking in what arrives until `done` holds.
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
    // The one note, in both; the keys are in the left-hand pane, the new
    // one, as in Vim; and both are where the cursor was.
    assert_eq!(shown(&mut ws), two("long.md", "long.md", 0));
    assert_eq!(paths(&ws), ["long.md"], "one tab still: it is one note");
    assert_eq!(ws.tab().editor.line_col(), (2, 0));
    assert_eq!(beside(&mut ws), ((2, 0), Mode::Normal));

    // What is typed in one is in the other at once, and each keeps its
    // cursor on the text it was on.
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
    // A line put in above where the other pane is: that pane's cursor goes
    // down the note with the line it is on.
    ws.feed("Ohere<Esc>");
    assert_eq!(ws.tab().editor.line_col(), (2, 3));
    assert_eq!(beside(&mut ws).0, (7, 4));
    ws.feed("<C-w>w");
    assert_eq!(ws.tab().editor.line_col(), (7, 4));
    assert!(ws.tab().editor.text().contains("here\nthree\n"));

    // It is one note with one history, as a buffer is in Vim whatever
    // windows show it: `u` undoes the last change, whichever pane made it.
    ws.feed("u");
    assert!(!ws.tab().editor.text().contains("here"));
    assert!(ws.tab().editor.text().contains("typed"));
    // And marks are the note's too: one set in a pane is gone to in the
    // other.
    ws.feed("ggjma<C-w>wG'a");
    assert_eq!(ws.tab().editor.line_col(), (1, 0));
    ws.shutdown();
}

#[test]
fn the_keys_go_from_pane_to_pane_as_in_vim() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    // With one pane there is nowhere for them to go.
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
    // With a count, the pane of that number.
    assert_eq!(keys_after(&mut ws, "1<C-w>w"), 0);
    assert_eq!(keys_after(&mut ws, "2<C-w>w"), 1);
    assert_eq!(keys_after(&mut ws, "2<C-w>w"), 1);
    // And from the menu.
    assert_eq!(keys_after(&mut ws, "<Space>wo"), 0);

    // The pane with the keys is the one that is typed in, and the status
    // line's: the other is left in Normal mode.
    assert_eq!(ws.tab().path, "other.md");
    ws.feed("Gohere");
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    // (In Insert mode Ctrl-W takes the word back, as ever.)
    ws.feed(" word<C-w>");
    assert_eq!(keys_after(&mut ws, ""), 0);
    assert!(ws.tab().editor.text().ends_with("here \n"));
    ws.feed("<Esc>vk<C-w>l");
    assert_eq!(ws.tab().path, "long.md");
    assert_eq!(beside(&mut ws).1, Mode::Normal);
    ws.shutdown();
}

#[test]
fn a_note_that_is_opened_goes_in_the_pane_with_the_keys() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    // `:vs` with a name: that note beside this one, with the keys.
    ws.feed("3j:vs other<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "long.md", 0));
    assert_eq!(paths(&ws), ["long.md", "other.md"]);
    assert_eq!(beside(&mut ws).0, (3, 0), "the first note is where it was");

    // By name, in the right-hand pane.
    ws.feed("<C-w>l:e third<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "third.md", 1));
    // By a link, in the left-hand one: the note the other shows, which is
    // then in both.
    ws.feed("<C-w>h2jf[<CR>");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    // Back, and through the tabs, and from a list, and by a click on a tab
    // or in the side panel: always in the pane with the keys, the other
    // staying as it is.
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

    // A pane that comes to show the note the other shows starts where the
    // other is, and from then on has its own place.
    ws.feed("<C-w>l:e long<CR>");
    assert_eq!(shown(&mut ws), two("long.md", "long.md", 1));
    assert_eq!(ws.tab().editor.line_col(), (3, 0));
    ws.feed("gg");
    assert_eq!(beside(&mut ws).0, (3, 0));
    // And when it goes on to another note, the other pane is where it was.
    ws.feed(":e other<CR>");
    assert_eq!(shown(&mut ws), two("long.md", "other.md", 1));
    assert_eq!(beside(&mut ws).0, (3, 0));

    // There are no more than two panes: splitting again starts from the
    // one that has the keys.
    ws.feed(":vs third<CR>");
    assert_eq!(shown(&mut ws), two("third.md", "other.md", 0));
    ws.feed("<C-w>s");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    ws.feed(":sp long<CR>");
    assert_eq!(shown(&mut ws), two("long.md", "third.md", 0));
    assert_eq!(paths(&ws), ["long.md", "third.md", "other.md"]);
    ws.shutdown();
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
        // The pane that had the keys has gone, and the other has them and
        // the room. The note is open still, in its tab.
        assert_eq!(shown(&mut ws), one("long.md"), "{keys}");
        assert_eq!(paths(&ws), ["long.md", "other.md"], "{keys}");
    }

    // Of one note shown twice, the pane that is left is where it was, and
    // not where the one that closed was.
    ws.feed("gg<C-w>vG");
    assert_eq!(ws.tab().editor.line_col(), (5, 0));
    ws.feed("<C-w>c");
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(ws.tab().editor.line_col(), (0, 0));

    // Closing a note's tab closes the pane that showed it.
    ws.feed(":vs other<CR><Space>q");
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(paths(&ws), ["long.md"]);
    ws.feed(":vs other<CR><C-w>l:bd<CR>");
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(paths(&ws), ["other.md"]);
    ws.shutdown();
}

#[test]
fn quitting_a_window_closes_a_pane_before_it_closes_a_tab() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed(":e other<CR><C-w>v");
    assert_eq!(shown(&mut ws), two("other.md", "other.md", 0));
    // With two panes, `:q` closes one, and every tab stays.
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(paths(&ws), ["long.md", "other.md"]);
    // With one, it closes the tab, as it did; and the last one quits.
    assert_eq!(ws.feed(":q<CR>"), Flow::Continue);
    assert_eq!(paths(&ws), ["long.md"]);

    // Closing the only pane closes its tab too, where there is another
    // tab: so the last window of a tab page goes, in Vim.
    for keys in ["<C-w>c", ":close<CR>", "<Space>wc"] {
        ws.feed(":e other<CR>");
        assert_eq!(paths(&ws), ["long.md", "other.md"], "{keys}");
        assert_eq!(ws.feed(keys), Flow::Continue, "{keys}");
        assert_eq!(paths(&ws), ["long.md"], "{keys}");
    }
    // But the last pane of the last tab is not closed as a pane, by the
    // keys or from the menu: that would be the way out, and Vim does not
    // go out that way.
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
    ws.shutdown();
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
    // Of one note shown twice, the pane that is left is where it was.
    ws.feed("gg<C-w>vG<C-w>o");
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(ws.tab().editor.line_col(), (5, 0));
    // With one pane there is nothing to close, and that is said.
    ws.feed("<C-w>o");
    assert_eq!(ws.tab().editor.message(), Some("Already only one window"));
    ws.shutdown();
}

#[test]
fn a_split_outlives_what_is_done_to_the_notes_in_it() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed(":vs other<CR>");
    assert_eq!(shown(&mut ws), two("other.md", "long.md", 0));

    // Someone else moves the note the other pane shows: the pane shows it
    // where it is now.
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
    // And writes in it: the pane shows what was written, and its cursor is
    // on the line it was on.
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

    // Someone else deletes it. Its tab is left as a tab is whose note has
    // gone, and the pane goes on showing it: what was there can still be
    // read, and copied out.
    outside.delete(long).unwrap();
    settle(&mut ws, "the note is known to be gone", |ws| {
        ws.tabs()[0].editor.message() == Some("This note was deleted")
    });
    assert_eq!(shown(&mut ws), two("other.md", "moved.md", 0));
    ws.feed("<C-w>l");
    assert_eq!(ws.tab().editor.line_col(), (4, 0));
    // Its tab is closed like any other, and the pane with it.
    ws.feed(":bd<CR>");
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(paths(&ws), ["other.md"]);

    // Deleted from here, a note takes with it the pane that showed it:
    // the other pane's note, from the list of notes;
    ws.feed(":vs third<CR>");
    assert_eq!(shown(&mut ws), two("third.md", "other.md", 0));
    ws.feed("<Space>gother<Del><Up><CR><Esc>");
    assert_eq!(shown(&mut ws), one("third.md"));
    assert_eq!(paths(&ws), ["third.md"]);
    assert!(!dir.path().join("other.md").exists());
    // and the note that is in both, which leaves one pane and the inbox,
    // there being no other note open.
    ws.feed("<C-w>v");
    assert_eq!(shown(&mut ws), two("third.md", "third.md", 0));
    ws.feed("<Space>nd<Up><CR>");
    assert_eq!(shown(&mut ws), one("inbox.md"));
    assert!(!ws.is_split());

    // A note in both panes that is renamed is the one note still.
    ws.feed("ione<Esc><C-w>v<Space>nr<C-u>kept<CR>");
    settle(&mut ws, "both panes show it by its new name", |ws| {
        shown(ws) == two("kept.md", "kept.md", 0)
    });
    assert_eq!(paths(&ws), ["kept.md"]);
    drop(outside);
    ws.shutdown();
}

#[test]
fn quitting_with_a_split_leaves_nothing_running() {
    let dir = vault(NOTES);
    let mut ws = open(&dir, "long.md");
    ws.feed("<C-w>vOleft<Esc><C-w>lGoright");
    // (Still typing, in one of two panes of one note beside another's.)
    assert_eq!(ws.tab().editor.mode(), Mode::Insert);
    assert_eq!(ws.feed("<Esc>:vs other<CR>:qa<CR>"), Flow::Quit);
    ws.shutdown();
    // What was typed in each pane is in the note; and the vault is free
    // for whoever comes next, who finds no daemon and so runs one.
    assert_eq!(
        fs::read_to_string(dir.path().join("long.md")).unwrap(),
        "left\none\ntwo\nthree\nfour\nfive\nsix\nright\n"
    );
    let next = Session::connect(dir.path(), "next").unwrap();
    assert!(next.is_host(), "nothing of the window was left running");
    next.shutdown();
}

#[test]
fn the_plain_keymap_has_panes_from_the_menu() {
    let dir = vault(NOTES);
    let mut ws = open_with(&dir, "long.md", Keymap::Plain);
    ws.feed("<C-p>other<CR><C-Space>ws");
    assert_eq!(shown(&mut ws), two("other.md", "other.md", 0));
    ws.feed("<C-Space>wo");
    assert_eq!(shown(&mut ws), two("other.md", "other.md", 1));
    // What is typed in one is in both, each from its own place.
    ws.feed("<Down><Down><End> more");
    assert!(ws.tab().editor.text().ends_with("See [[third]]. more\n"));
    assert_eq!(beside(&mut ws).0, (0, 0));
    ws.feed("<C-Space>wc");
    assert_eq!(shown(&mut ws), one("other.md"));
    assert_eq!(ws.tab().editor.line_col(), (0, 0));
    // Ctrl-W closes a tab there, as it did, whatever panes there are.
    ws.feed("<C-Space>ws");
    assert_eq!(ws.feed("<C-w>"), Flow::Continue);
    assert_eq!(shown(&mut ws), one("long.md"));
    assert_eq!(paths(&ws), ["long.md"]);
    assert_eq!(ws.feed("<C-w>"), Flow::Quit);
    ws.shutdown();
}
