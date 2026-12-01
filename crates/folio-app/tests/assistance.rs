//! Help with writing: spelling, suggestions while typing, the reference of
//! how things are written, pictures dropped in, and the settings that switch
//! these on and off. Driven by keystrokes on a real vault, with no screen.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Numbers, Options, Overlay, PickerKind, Session, Workspace};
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
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    Workspace::open(session, note, options).unwrap()
}

/// Wait for the spelling dictionary, which is read off to one side.
fn with_dictionary(ws: &mut Workspace) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while ws.view().spelling.is_none() {
        assert!(Instant::now() < deadline, "the dictionary was never read");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What the suggestions showing are, by what they would put in.
fn offered(ws: &mut Workspace) -> Vec<String> {
    let view = ws.view();
    view.completion.map_or(Vec::new(), |completion| {
        completion.items.iter().map(|s| s.label.clone()).collect()
    })
}

#[test]
fn misspelled_words_can_be_found_fixed_and_accepted() {
    let dir = vault(&[(
        "note.md",
        "# Notes\n\nA frist line with a mistaek.\n\nAnd qwertzia is a place.\n",
    )]);
    let mut ws = open(&dir, "note.md");
    with_dictionary(&mut ws);

    // To each misspelling in turn, and round again.
    ws.feed("]s");
    assert_eq!(ws.tab().editor.line_col(), (2, 2));
    ws.feed("]s");
    assert_eq!(ws.tab().editor.line_col(), (2, 20));
    ws.feed("]s]s");
    assert_eq!(
        ws.tab().editor.line_col(),
        (2, 2),
        "past the last is the first"
    );
    ws.feed("[s");
    assert_eq!(ws.tab().editor.line_col(), (4, 4));

    // A word that is right for this vault is told so, and stays so.
    ws.feed("zg");
    assert_eq!(
        ws.tab().editor.message(),
        Some("\"qwertzia\" is a word in this vault now")
    );
    ws.feed("]s");
    assert_eq!(ws.tab().editor.line_col(), (2, 2));

    // Other spellings are offered; choosing one puts it in.
    ws.feed("z=");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no suggestions")
    };
    assert_eq!(picker.kind, PickerKind::Spelling);
    assert!(
        picker.items.iter().any(|item| item.label == "first"),
        "no \"first\" among the suggestions"
    );
    ws.feed("first<CR>");
    assert!(
        ws.tab()
            .editor
            .text()
            .contains("A first line with a mistaek.")
    );
    ws.feed("u");
    assert!(
        ws.tab().editor.text().contains("A frist line"),
        "one step to undo"
    );

    // On a word that is fine there is nothing to offer.
    ws.feed("ggz=");
    assert!(matches!(ws.overlay(), Overlay::None));
    assert_eq!(
        ws.tab().editor.message(),
        Some("Nothing here is misspelled")
    );
    ws.shutdown().unwrap();

    // The vault's own words are there the next time.
    let mut ws = open(&dir, "note.md");
    with_dictionary(&mut ws);
    ws.feed("G]s]s]s");
    assert_ne!(ws.tab().editor.line_col().0, 4, "qwertzia is still a word");
    ws.shutdown().unwrap();
}

#[test]
fn spell_check_can_be_switched_off_and_stays_off() {
    let dir = vault(&[("note.md", "A frist line.\n")]);
    let mut ws = open(&dir, "note.md");
    with_dictionary(&mut ws);
    ws.feed("<Space>ts");
    assert!(ws.view().spelling.is_none());
    ws.feed("]s");
    assert_eq!(ws.tab().editor.message(), Some("Spell check is off"));
    ws.feed("<Space>tn");
    assert_eq!(ws.view().numbers, Numbers::Relative);
    ws.shutdown().unwrap();

    let mut ws = open(&dir, "note.md");
    assert!(!ws.settings().spelling && ws.settings().numbers == Numbers::Relative);
    ws.feed("<Space>ts");
    with_dictionary(&mut ws);
    ws.shutdown().unwrap();
}

#[test]
fn commands_are_suggested_in_math_and_tab_takes_one() {
    let dir = vault(&[("note.md", "# Math\n\n")]);
    let mut ws = open(&dir, "note.md");
    ws.feed("Gi");
    ws.text_input("The ratio is $\\fr");
    assert_eq!(offered(&mut ws), ["\\frac"]);
    ws.feed("<Tab>");
    assert_eq!(ws.tab().editor.text(), "# Math\nThe ratio is $\\frac{}{}\n");
    // The cursor is in the first pair of braces, still typing.
    assert_eq!(
        (ws.tab().editor.mode(), ws.tab().editor.line_col()),
        (Mode::Insert, (1, 20))
    );
    assert!(offered(&mut ws).is_empty());
    ws.feed("a<Right><Right>b<Right>$");

    // Several to choose from: down and up move, Tab takes.
    ws.feed(" and $\\the");
    assert_eq!(offered(&mut ws), ["\\theta", "\\Theta"]);
    ws.feed("<Down><Tab>$");
    assert!(
        ws.tab()
            .editor
            .text()
            .ends_with("$\\frac{a}{b}$ and $\\Theta$\n"),
        "{}",
        ws.tab().editor.text()
    );

    // Outside math a backslash is just a backslash.
    ws.feed(" not \\al");
    assert!(offered(&mut ws).is_empty());

    // Escape waves the suggestions away, and still leaves Insert mode.
    ws.feed(" $\\al");
    assert!(!offered(&mut ws).is_empty());
    ws.feed("<Esc>");
    assert_eq!(ws.tab().editor.mode(), Mode::Normal);
    assert!(offered(&mut ws).is_empty());

    // Switched off, nothing is suggested.
    ws.feed("<Space>taa");
    assert!(offered(&mut ws).is_empty());
    ws.feed("<Esc><Space>taa");
    assert!(!offered(&mut ws).is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn notes_labels_and_languages_are_suggested() {
    let dir = vault(&[
        ("note.md", "# Here\n\n"),
        (
            "work/Project plan.md",
            "---\ntags: [planning, q4]\n---\n# Project plan\n",
        ),
        ("reading/papers.md", "On #physics.\n"),
    ]);
    let mut ws = open(&dir, "note.md");
    ws.feed("Gisee [[pla");
    assert_eq!(offered(&mut ws), ["Project plan"]);
    ws.feed("<Tab>");
    assert!(ws.tab().editor.text().ends_with("see [[Project plan]]\n"));

    ws.feed(" #p");
    assert_eq!(offered(&mut ws), ["#physics", "#planning"]);
    ws.feed("<Tab><CR>```py");
    assert_eq!(offered(&mut ws), ["python"]);
    ws.feed("<Tab>");
    assert!(
        ws.tab()
            .editor
            .text()
            .ends_with("see [[Project plan]] #physics\n```python\n"),
        "{}",
        ws.tab().editor.text()
    );
    ws.shutdown().unwrap();
}

#[test]
fn the_reference_shows_how_and_puts_it_in() {
    let dir = vault(&[("note.md", "# Here\n\n")]);
    let mut ws = open(&dir, "note.md");
    ws.feed("G<Space>?");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no reference")
    };
    assert_eq!(picker.kind, PickerKind::Reference);
    assert!(picker.items.len() > 20);

    // Found by typing what it is called; chosen, it is put in with the
    // cursor where the first thing goes.
    ws.feed("frac<CR>");
    assert_eq!(ws.tab().editor.text(), "# Here\n\\frac{}{}\n");
    assert_eq!(
        (ws.tab().editor.mode(), ws.tab().editor.line_col()),
        (Mode::Insert, (1, 6))
    );
    ws.feed("1<Esc>");
    assert!(ws.tab().editor.text().contains("\\frac{1}{}"));
    ws.shutdown().unwrap();
}

#[test]
fn a_picture_dropped_on_a_note_is_linked_from_it() {
    let dir = vault(&[
        ("lab/note.md", "# Lab\n\nSome text.\n"),
        ("other.md", "# Other\n"),
    ]);
    let outside = TempDir::new().unwrap();
    let picture = outside.path().join("My chart.png");
    fs::write(&picture, b"png bytes").unwrap();

    let mut ws = open(&dir, "lab/note.md");
    ws.feed("G");
    ws.drop_file(&picture);
    let text = ws.tab().editor.text();
    let link = text
        .lines()
        .nth(3)
        .unwrap_or_else(|| panic!("no new line in:\n{text}"));
    assert!(
        link.starts_with("![](../assets/My-chart-") && link.ends_with(".png)"),
        "{link}"
    );
    let copies: Vec<_> = dir
        .path()
        .join("assets")
        .read_dir()
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read(copies[0].path()).unwrap(), b"png bytes");

    // One that is in the vault already is linked where it is.
    ws.drop_file(&copies[0].path());
    assert_eq!(dir.path().join("assets").read_dir().unwrap().count(), 1);
    assert_eq!(
        ws.tab()
            .editor
            .text()
            .matches("![](../assets/My-chart-")
            .count(),
        2
    );

    // A note of the vault is opened; anything else is refused.
    ws.drop_file(&dir.path().join("other.md"));
    assert_eq!(ws.tab().path, "other.md");
    ws.drop_file(&outside.path().join("notes.txt"));
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message.starts_with("Only pictures"))
    );
    ws.shutdown().unwrap();
}

#[test]
fn what_is_suggested_is_for_where_the_cursor_was() {
    let dir = vault(&[
        ("note.md", "# Here\n\nfirst line\n\n"),
        ("work/Project plan.md", "# Project plan\n"),
    ]);
    let mut ws = open(&dir, "note.md");
    ws.feed("Gisee [[pla");
    assert_eq!(offered(&mut ws), ["Project plan"]);
    // The pointer puts the cursor somewhere else: nothing is on offer
    // there, and Tab does not put the note's name in over what is between.
    ws.click(Some(3));
    assert!(offered(&mut ws).is_empty());
    ws.feed("<Tab>");
    let text = ws.tab().editor.text();
    assert!(
        text.contains(
            "see [[pla
"
        ),
        "{text}"
    );
    assert!(!text.contains("Project plan"), "{text}");

    // The same if the cursor is moved by anything else that is not a key.
    ws.feed("<Esc>Go[[pla");
    assert_eq!(offered(&mut ws), ["Project plan"]);
    ws.tab_mut().editor.set_cursor(2);
    ws.feed("<Tab>");
    let text = ws.tab().editor.text();
    assert!(
        text.contains(
            "
[[pla
"
        ),
        "{text}"
    );
    assert!(!text.contains("[[Project plan]]"), "{text}");
    ws.shutdown().unwrap();
}
