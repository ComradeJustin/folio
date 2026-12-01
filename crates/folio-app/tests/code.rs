//! Help with the code in a note: what it prints shown without being kept,
//! mistakes found as it is written, names suggested while typing; and slips
//! in spelling put right. Driven by keystrokes on a real vault, with no
//! screen.
//!
//! Much of this starts Python. A machine without one skips those tests
//! rather than failing them.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use folio_app::{Command, Options, Output, Overlay, PickerKind, Session, Trust, Workspace};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

fn vault(notes: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    // These are about code as folio runs it by itself, whether or not the
    // machine has Jupyter kernels: `kernels.rs` is about those.
    fs::write(
        dir.path().join(".folio/settings.json"),
        r#"{"kernels": false}"#,
    )
    .unwrap();
    for (path, text) in notes {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    dir
}

fn open(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Trust::Asked(None))
}

/// The same, with what the vault asks to run allowed: a test of what a
/// vault's own programs do says so, as no window does unasked.
fn open_allowed(dir: &TempDir, note: &str) -> Workspace {
    open_with(dir, note, Trust::Given)
}

fn open_with(dir: &TempDir, note: &str, trust: Trust) -> Workspace {
    let session = Session::connect(dir.path(), "test").unwrap();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust,
    };
    Workspace::open(session, note, options).unwrap()
}

fn workspace(note: &str) -> (TempDir, Workspace) {
    let dir = vault(&[("lab/book.md", note)]);
    let workspace = open(&dir, "lab/book.md");
    (dir, workspace)
}

/// The Python there is to start, if there is one.
fn python_program() -> Option<&'static str> {
    let programs: &[&str] = if cfg!(windows) {
        &["python", "py"]
    } else {
        &["python3", "python"]
    };
    programs.iter().copied().find(|program| {
        let ran = std::process::Command::new(program)
            .arg("--version")
            .output();
        ran.is_ok_and(|ran| ran.status.success())
    })
}

/// Whether there is a Python to start.
fn python() -> bool {
    python_program().is_some()
}

/// Type keys, then wait for whatever they set running to finish.
fn run(ws: &mut Workspace, keys: &str) -> String {
    ws.feed(keys);
    wait(ws, "the code finishes", |ws| !ws.is_running());
    ws.tab().editor.text()
}

/// Keep taking in what arrives until something is so.
fn wait(ws: &mut Workspace, what: &str, mut done: impl FnMut(&mut Workspace) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        ws.pump();
        if done(ws) {
            return;
        }
        assert!(Instant::now() < deadline, "waited too long until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What is shown under blocks without being in the note.
fn shown(ws: &mut Workspace) -> Vec<Output> {
    ws.view().outputs.to_vec()
}

/// What the suggestions showing are.
fn offered(ws: &mut Workspace) -> Vec<String> {
    let view = ws.view();
    view.completion.map_or(Vec::new(), |completion| {
        completion.items.iter().map(|s| s.label.clone()).collect()
    })
}

/// What was found wrong, as the line, whether it only looks wrong, and what
/// is said of it.
fn problems(ws: &mut Workspace) -> Vec<(usize, bool, String)> {
    let view = ws.view();
    let found = view.problems.iter();
    found
        .map(|problem| (problem.line, problem.warning, problem.message.clone()))
        .collect()
}

#[test]
fn what_code_printed_can_be_cleared() {
    // Output that is written in the note, under two of its three blocks.
    let note = "# Lab\n\n```python\nprint(1)\n```\n\n```output\n1\n```\n\nBetween.\n\n\
                ```python\nprint(2)\n```\n\n```output\n2\n```\n\n```python\npass\n```\n\nAfter.\n";
    let (_dir, mut ws) = workspace(note);
    let said = |ws: &Workspace| ws.tab().editor.message().unwrap_or_default().to_owned();

    // Not in a block, there is nothing that is meant.
    ws.feed("gg<Space>rc");
    assert_eq!(said(&ws), "There is no code block here");
    assert_eq!(ws.tab().editor.text(), note);
    // In a block (or in what it printed), that block's output goes; the
    // code, and what the other block printed, stay.
    ws.feed("4G<Space>rc");
    assert_eq!(said(&ws), "Cleared this block's output");
    let cleared = ws.tab().editor.text();
    assert!(
        cleared.starts_with("# Lab\n\n```python\nprint(1)\n```\n\nBetween.\n"),
        "{cleared}"
    );
    assert!(cleared.contains("```output\n2\n```"));
    // It is one step to undo.
    ws.feed("u");
    assert_eq!(ws.tab().editor.text(), note);
    ws.feed("8G<Space>rc");
    assert_eq!(ws.tab().editor.text(), cleared);
    // A block that printed nothing has nothing to clear.
    ws.feed("<Space>rc");
    assert_eq!(said(&ws), "There is no output to clear");

    // Every block's output at once, wherever the cursor is.
    ws.feed("u");
    assert_eq!(ws.tab().editor.text(), note);
    ws.feed("gg<Space>rx");
    assert_eq!(said(&ws), "Cleared the output of 2 blocks");
    assert_eq!(
        ws.tab().editor.text(),
        "# Lab\n\n```python\nprint(1)\n```\n\nBetween.\n\n\
         ```python\nprint(2)\n```\n\n```python\npass\n```\n\nAfter.\n"
    );
    ws.feed("<Space>rx");
    assert_eq!(said(&ws), "There is no output to clear");
    ws.shutdown().unwrap();

    // Output that is only shown, and not in the note, is cleared the same
    // way: it is shown no longer.
    if !python() {
        return;
    }
    let note = "# Lab\n\n```python nosave\nprint(6 * 7)\n```\n\nAfter.\n";
    let (_dir, mut ws) = workspace(note);
    run(&mut ws, "4G<Space>rr");
    assert_eq!(shown(&mut ws).len(), 1);
    ws.feed("<Space>rc");
    assert!(shown(&mut ws).is_empty());
    assert_eq!(ws.tab().editor.text(), note);
    ws.shutdown().unwrap();
}

#[test]
fn what_a_block_prints_can_be_shown_without_being_kept() {
    if !python() {
        return;
    }
    let note = "# Lab\n\n```python nosave\nprint(6 * 7)\n```\n\nAfter.\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "4G<Space>rr");
    assert_eq!(text, note, "the note holds only what was typed into it");
    let output = |text: &str, after: usize| Output {
        after,
        text: text.to_owned(),
        pictures: Vec::new(),
        page: None,
    };
    assert_eq!(shown(&mut ws), [output("42", 4)]);

    // It stays under its block as the note changes round it, and running
    // the block again shows what it prints now.
    ws.feed("ggOA line above<Esc>");
    assert_eq!(shown(&mut ws), [output("42", 5)]);
    ws.feed("5G0f6r7");
    run(&mut ws, "<Space>rr");
    assert_eq!(shown(&mut ws), [output("49", 5)]);

    // The block can be told to keep it: then it is written in the note, and
    // the block says so.
    ws.feed("<Space>rk");
    assert_eq!(
        ws.tab().editor.text(),
        "A line above\n# Lab\n\n```python save\nprint(7 * 7)\n```\n```output\n49\n```\n\nAfter.\n"
    );
    assert!(shown(&mut ws).is_empty());
    // And told again not to: it is taken out of the note, and still shown.
    ws.feed("<Space>rk");
    assert_eq!(
        ws.tab().editor.text(),
        "A line above\n# Lab\n\n```python nosave\nprint(7 * 7)\n```\n\nAfter.\n"
    );
    assert_eq!(shown(&mut ws), [output("49", 5)]);

    // A block that is deleted takes what it showed with it.
    ws.feed("4Gd3j");
    assert!(shown(&mut ws).is_empty());
    ws.shutdown().unwrap();
}

/// Code that prints a line, waits until there is a file called `go` beside
/// the note, and prints another: so that what it has printed can be looked
/// at while it is known to be still running.
const TWO_LINES: &str = "import os, time\nprint('first')\nwhile not os.path.exists('go'):\n    time.sleep(0.02)\nprint('second')";

/// Whether what is shown under a block is exactly this.
fn shows(ws: &mut Workspace, text: &str) -> bool {
    shown(ws).iter().any(|output| output.text == text)
}

#[test]
fn what_a_block_prints_is_shown_while_it_runs() {
    if !python() {
        return;
    }
    let note = format!("# Lab\n\n```python\n{TWO_LINES}\n```\n\nAfter.\n");
    let (dir, mut ws) = workspace(&note);
    ws.feed("4G<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| shows(ws, "first"));
    assert!(ws.is_running(), "it is shown before the block has finished");
    assert_eq!(shown(&mut ws)[0].after, 8, "under the block");
    assert_eq!(ws.tab().editor.text(), note, "and is not in the note yet");

    // When the block has finished, what it printed is written in the note,
    // as it would have been, and shown no longer.
    fs::write(dir.path().join("lab/go"), "").unwrap();
    wait(&mut ws, "the code finishes", |ws| !ws.is_running());
    let text = ws.tab().editor.text();
    assert!(
        text.contains("```\n```output\nfirst\nsecond\n```\n\nAfter."),
        "{text}"
    );
    assert!(shown(&mut ws).is_empty());

    // A block whose output is only shown has it shown as it comes, and
    // then all of it. What it showed the last time gives way to it.
    fs::remove_file(dir.path().join("lab/go")).unwrap();
    ws.feed("3G<Space>rk");
    assert!(shows(&mut ws, "first\nsecond"));
    ws.feed("<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| shows(ws, "first"));
    assert!(ws.is_running());
    assert_eq!(shown(&mut ws).len(), 1, "in place of what was shown before");
    fs::write(dir.path().join("lab/go"), "").unwrap();
    wait(&mut ws, "the code finishes", |ws| !ws.is_running());
    assert!(shows(&mut ws, "first\nsecond"));
    assert_eq!(shown(&mut ws).len(), 1);
    assert!(!ws.tab().editor.text().contains("```output"));
    ws.shutdown().unwrap();
}

#[test]
fn stopping_a_block_keeps_what_it_had_printed() {
    if !python() {
        return;
    }
    let code = "import time\nprint('started')\ntime.sleep(600)\nprint('never')";
    let note = format!("```python nosave\n{code}\n```\n\n```python\n{code}\n```\n");
    let (_dir, mut ws) = workspace(&note);
    // Only shown, it stays shown.
    ws.feed("gg<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    let text = run(&mut ws, "<Space>rs");
    assert_eq!(text, note);
    let outputs = shown(&mut ws);
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let printed = &outputs[0].text;
    assert!(
        printed.starts_with("started\n") && !printed.contains("never"),
        "{printed}"
    );

    // Kept, it is written in the note.
    ws.feed("G<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    let text = run(&mut ws, "<Space>rs");
    let written = text
        .split_once("```\n```output\n")
        .map(|(_, written)| written);
    assert!(
        written
            .is_some_and(|written| written.starts_with("started\n") && !written.contains("never")),
        "{text}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn what_a_plain_command_prints_is_shown_while_it_runs() {
    let Some(program) = python_program() else {
        return;
    };
    // A language of the vault's own, run by a command a block at a time:
    // Python again, as any program might be, told not to hold back what it
    // prints.
    let settings = format!(r#"{{"kernels": false, "run": {{"slow": "{program} -u"}}}}"#);
    let note = format!("```slow nosave\n{TWO_LINES}\n```\n");
    let dir = vault(&[
        (".folio/settings.json", settings.as_str()),
        ("lab/book.md", note.as_str()),
    ]);
    let mut ws = open_allowed(&dir, "lab/book.md");
    ws.feed("<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| shows(ws, "first"));
    assert!(ws.is_running());
    fs::write(dir.path().join("lab/go"), "").unwrap();
    wait(&mut ws, "the code finishes", |ws| !ws.is_running());
    assert!(shows(&mut ws, "first\nsecond"));

    // Stopped, what it had printed by then is still shown.
    fs::remove_file(dir.path().join("lab/go")).unwrap();
    ws.feed("<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| shows(ws, "first"));
    run(&mut ws, "<Space>rs");
    assert!(shows(&mut ws, "first"), "{:?}", shown(&mut ws));
    ws.shutdown().unwrap();
}

#[test]
fn a_block_that_prints_a_great_deal_does_not_flood_the_window() {
    if !python() {
        return;
    }
    let note = "```python nosave\nfor n in range(40000):\n    print('line', n)\n```\n";
    let dir = vault(&[("lab/book.md", note)]);
    // How often the window is woken, which is how often it draws.
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = woken.clone();
    let options = Options {
        actor: "test".into(),
        keymap: Keymap::Modal,
        waker: Arc::new(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }),
        clipboard: None,
        own: None,
        trust: folio_app::Trust::Asked(None),
    };
    let session = Session::connect(dir.path(), "test").unwrap();
    let mut ws = Workspace::open(session, "lab/book.md", options).unwrap();
    let before = woken.load(std::sync::atomic::Ordering::Relaxed);
    let started = Instant::now();
    ws.feed("<Space>rr");
    // No more lines are shown meanwhile than are kept at the end.
    let mut most = 0;
    wait(&mut ws, "the code finishes", |ws| {
        let lines = shown(ws)
            .first()
            .map_or(0, |output| output.text.lines().count());
        most = most.max(lines);
        !ws.is_running()
    });
    let took = started.elapsed().as_millis() as usize;
    let outputs = shown(&mut ws);
    let text = &outputs[0].text;
    assert_eq!(text.lines().count(), 201, "{text}");
    assert!(text.contains("\n... 39800 more lines ...\n"), "{text}");
    assert!(text.starts_with("line 0\n") && text.ends_with("line 39999"));
    assert!(most <= 201, "{most} lines were shown at once");
    // It is woken every so often while lines come, not once for each. (And
    // a few times besides, for what else goes on: the code being looked
    // over, the dictionary read.)
    let woken = woken.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert!(woken <= took / 50 + 12, "woken {woken} times in {took} ms");
    ws.shutdown().unwrap();
}

#[test]
fn keeping_output_is_a_setting_that_a_block_can_go_against() {
    if !python() {
        return;
    }
    let note =
        "```python\nprint('one')\n```\n```output\nold\n```\n\n```python save\nprint('two')\n```\n";
    let (dir, mut ws) = workspace(note);
    assert!(ws.settings().keep_output, "kept, unless told otherwise");
    ws.run_command(Command::ToggleKeepOutput);
    assert!(!ws.settings().keep_output);

    // With keeping off, what was written before goes, and what is printed
    // is shown; but a block that says `save` has its output written.
    let text = run(&mut ws, "gg<Space>ra");
    assert_eq!(
        text,
        "```python\nprint('one')\n```\n\n```python save\nprint('two')\n```\n```output\ntwo\n```\n"
    );
    let outputs = shown(&mut ws);
    assert_eq!(outputs.len(), 1);
    assert_eq!((outputs[0].after, outputs[0].text.as_str()), (2, "one"));
    ws.shutdown().unwrap();

    // The setting is still off the next time; what was only shown is gone.
    let mut ws = open(&dir, "lab/book.md");
    assert!(!ws.settings().keep_output);
    assert!(shown(&mut ws).is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn pictures_that_are_only_shown_stay_out_of_the_notes() {
    if !python() {
        return;
    }
    let note =
        "```python nosave\nimport matplotlib.pyplot as plt\nplt.plot([1, 4, 9])\nplt.show()\n```\n";
    let (dir, mut ws) = workspace(note);
    let text = run(&mut ws, "<Space>rr");
    assert_eq!(text, note);
    let outputs = shown(&mut ws);
    if outputs
        .first()
        .is_some_and(|output| output.text.contains("No module named"))
    {
        return;
    }
    // The picture is in the vault's own folder, not among its assets; and
    // it is reached from the note, which is in a folder.
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let [picture] = outputs[0].pictures.as_slice() else {
        panic!("not one picture: {outputs:?}")
    };
    assert!(
        picture.starts_with("../.folio/run/run-") && picture.ends_with(".png"),
        "{picture}"
    );
    assert!(dir.path().join("lab").join(picture).is_file());
    assert!(!dir.path().join("assets").exists());

    // Kept after all, it is copied to where kept pictures go.
    ws.feed("<Space>rk");
    let text = ws.tab().editor.text();
    assert!(text.contains("```python save\n"), "{text}");
    assert!(text.contains("\n![output](../assets/run-"), "{text}");
    assert_eq!(dir.path().join("assets").read_dir().unwrap().count(), 1);
    ws.shutdown().unwrap();
}

#[test]
fn code_that_is_only_shown_can_run_when_its_note_opens() {
    if !python() {
        return;
    }
    let note = "```python\nbase = 40\nprint('kept')\n```\n```output\nfrom before\n```\n\n```python nosave\nprint(base + 2)\n```\n";
    let dir = vault(&[("lab/book.md", note), ("plain.md", "# Plain\n")]);

    // Not unless asked: opening a note runs nothing.
    let mut ws = open(&dir, "lab/book.md");
    assert!(!ws.is_running() && !ws.settings().run_on_open);
    ws.run_command(Command::ToggleRunOnOpen);
    assert!(ws.settings().run_on_open);
    ws.shutdown().unwrap();

    // Asked, the block that is only shown has something to show, having
    // run after the Python it builds on; and what is written in the note
    // is left as it was.
    let mut ws = open(&dir, "lab/book.md");
    assert!(ws.is_running());
    wait(&mut ws, "the code finishes", |ws| !ws.is_running());
    assert_eq!(ws.tab().editor.text(), note);
    let outputs = shown(&mut ws);
    assert_eq!(outputs.len(), 1);
    assert_eq!((outputs[0].after, outputs[0].text.as_str()), (10, "42"));

    // A note with nothing that is only shown is left alone.
    ws.feed(":e plain<CR>");
    assert!(!ws.is_running());
    ws.shutdown().unwrap();
}

#[test]
fn mistakes_in_code_are_found_as_it_is_written() {
    let note = "# Lab\n\n```python\nimport os\nimport math\nprint(math.pi, undefined_thing)\n```\n\n```python\nfor x in range(3)\n    print(x)\n```\n";
    let (_dir, mut ws) = workspace(note);
    if !python() {
        return;
    }
    wait(&mut ws, "the code is looked over", |ws| {
        !problems(ws).is_empty()
    });
    let found = problems(&mut ws);
    assert_eq!(found.len(), 3, "{found:?}");
    assert_eq!(
        (found[0].0, found[0].1, found[0].2.as_str()),
        (3, true, "'os' is imported and never used")
    );
    assert_eq!(
        (found[1].0, found[1].1, found[1].2.as_str()),
        (
            5,
            true,
            "'undefined_thing' is not defined anywhere in this note"
        )
    );
    assert_eq!((found[2].0, found[2].1), (9, false), "{found:?}");
    let columns = ws.view().problems[1].columns.clone();
    assert_eq!(columns, 15..30, "just the name");

    // From one to the next, and what is wrong is said where the cursor is.
    assert_eq!(ws.view().problem, None);
    ws.feed("]d");
    assert_eq!(ws.tab().editor.line_col(), (3, 0));
    assert_eq!(ws.view().problem, Some("'os' is imported and never used"));
    ws.feed("]d]d");
    assert_eq!(ws.tab().editor.line_col().0, 9);
    ws.feed("]d");
    assert_eq!(
        ws.tab().editor.line_col().0,
        3,
        "past the last is the first"
    );
    ws.feed("[d");
    assert_eq!(ws.tab().editor.line_col().0, 9);

    // They can be listed, to go to one.
    ws.feed("<Space>rp");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no list of problems")
    };
    assert_eq!(picker.kind, PickerKind::Problems);
    let listed: Vec<&str> = picker
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(listed, ["line 4", "line 6", "line 10"]);
    ws.feed("undefined<CR>");
    assert_eq!(ws.tab().editor.line_col(), (5, 15));

    // Putting it right clears it; a name another block defines is defined.
    ws.feed("4Gdd");
    ws.feed("Go<CR>```python<CR>undefined_thing = 1<CR>```<Esc>");
    ws.feed("9GA:<Esc>");
    wait(&mut ws, "it is looked over again", |ws| {
        problems(ws).is_empty()
    });

    // Switched off, nothing is said.
    ws.feed("9G$x");
    wait(&mut ws, "the mistake is back", |ws| {
        !problems(ws).is_empty()
    });
    ws.run_command(Command::ToggleChecking);
    assert!(problems(&mut ws).is_empty());
    ws.feed("]d");
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message == "Code checking is off")
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_block_left_open_is_found_without_any_python() {
    let (_dir, mut ws) = workspace("# Notes\n\n```text\nnever closed\n");
    wait(&mut ws, "the note is looked over", |ws| {
        !problems(ws).is_empty()
    });
    assert_eq!(
        problems(&mut ws),
        [(2, false, "This block of code is never closed".to_owned())]
    );
    ws.feed("Go```<Esc>");
    wait(&mut ws, "it is looked over again", |ws| {
        problems(ws).is_empty()
    });

    // A note with no code in it has nothing to find, and nothing is asked.
    ws.feed(":e plain<CR>Some words.<Esc>");
    assert!(problems(&mut ws).is_empty());
    ws.shutdown().unwrap();
}

#[test]
fn names_are_suggested_while_typing_code() {
    let note = "# Lab\n\n```python\nimport math\ntotal_cost = 1\n\n```\n\n```js\nlet answer = 42;\n\n```\n\nSome prose here.\n";
    let (_dir, mut ws) = workspace(note);

    // In Python: what the note's code has in it, and what comes with the
    // language.
    ws.feed("6Gito");
    assert_eq!(offered(&mut ws), ["total_cost"]);
    ws.feed("<Tab>");
    assert_eq!(ws.tab().editor.text().lines().nth(5), Some("total_cost"));
    ws.feed(" = pri");
    assert_eq!(offered(&mut ws), ["print"]);
    ws.feed("<Tab>(");
    assert_eq!(
        ws.tab().editor.text().lines().nth(5),
        Some("total_cost = print(")
    );
    // Not in a string, nor in a comment.
    ws.feed("\"tot");
    assert!(offered(&mut ws).is_empty());
    ws.feed("\")  # tot");
    assert!(offered(&mut ws).is_empty());

    // In another language, its own words and the note's.
    ws.feed("<Esc>11Gians");
    assert_eq!(offered(&mut ws), ["answer"]);
    ws.feed("<Esc>ccfunc");
    assert_eq!(offered(&mut ws), ["function"]);

    // And in prose, none of it.
    ws.feed("<Esc>GAtot");
    assert!(offered(&mut ws).is_empty());

    // What is in a thing that is imported, once Python has been asked.
    if python() {
        ws.feed("<Esc>6Gccmath.sq");
        wait(&mut ws, "math is looked into", |ws| !offered(ws).is_empty());
        // (Those that start as typed come before those that only have it.)
        assert_eq!(offered(&mut ws)[0], "sqrt");
        ws.feed("<Tab>");
        assert_eq!(ws.tab().editor.text().lines().nth(5), Some("math.sqrt"));
        // What the note defines is known for what it is.
        ws.feed("<Esc>cctotal");
        let view = ws.view();
        let hint = view
            .completion
            .map(|completion| completion.items[0].hint.clone());
        assert_eq!(hint.as_deref(), Some("variable"));
    }
    ws.shutdown().unwrap();
}

#[test]
fn typst_functions_are_suggested_in_typst() {
    let dir = vault(&[
        ("paper.typ", "= Paper\n\n"),
        ("note.md", "# Note\n\n```typst\n\n```\n"),
    ]);
    let mut ws = open(&dir, "paper.typ");
    ws.feed("Go#fig");
    assert_eq!(offered(&mut ws), ["#figure"]);
    ws.feed("<Tab>plot.png");
    assert_eq!(
        ws.tab().editor.text().lines().last(),
        Some("#figure(image(\"plot.png\"), caption: [])")
    );

    // In a block of Typst in a Markdown note too, where `#` would
    // otherwise start a label.
    ws.feed("<Esc>:e note<CR>4Gi#tab");
    assert_eq!(offered(&mut ws), ["#table"]);
    ws.shutdown().unwrap();
}

#[test]
fn slips_in_spelling_are_put_right_as_they_are_typed() {
    let dir = vault(&[("note.md", "# Notes\n\n")]);
    let mut ws = open(&dir, "note.md");
    wait(&mut ws, "the dictionary is read", |ws| {
        ws.view().spelling.is_some()
    });
    let last = |ws: &Workspace| ws.tab().editor.text().lines().last().unwrap().to_owned();

    // Not unless asked.
    ws.feed("Goteh cat ");
    assert_eq!(last(&ws), "teh cat ");
    assert!(!ws.settings().autocorrect);
    ws.feed("<Esc>");
    ws.run_command(Command::ToggleAutocorrect);
    assert!(ws.settings().autocorrect);

    // Asked: a word is put right as it is finished, by a space or a stop.
    ws.feed("ccteh ");
    assert_eq!(last(&ws), "the ");
    assert!(
        ws.tab()
            .editor
            .message()
            .is_some_and(|message| message.starts_with("teh \u{2192} the"))
    );
    ws.feed("cat sat on teh mat, adn taht was taht.");
    assert_eq!(last(&ws), "the cat sat on the mat, and that was that.");

    // Backspace, straight away, puts back what was typed; and then is
    // Backspace again.
    ws.feed("<Esc>ccteh ");
    assert_eq!(last(&ws), "the ");
    ws.feed("<BS>");
    assert_eq!(last(&ws), "teh ");
    ws.feed("<BS>");
    assert_eq!(last(&ws), "teh");

    // A word that could have been several is left for the writer.
    ws.feed("<Esc>ccwich one ");
    assert_eq!(last(&ws), "wich one ");

    // Code is not prose.
    ws.feed("<Esc>cc```<CR>teh = 1 <CR>```<Esc>");
    assert!(ws.tab().editor.text().contains("\nteh = 1 \n"));

    // It is part of the typing it was made in, which is one step to undo,
    // as any insert is.
    ws.feed("Goteh <Esc>");
    assert_eq!(last(&ws), "the ");
    ws.feed("u");
    assert_eq!(last(&ws), "```");
    ws.shutdown().unwrap();

    // It stays on.
    let ws = open(&dir, "note.md");
    assert!(ws.settings().autocorrect);
    ws.shutdown().unwrap();
}

#[test]
fn a_misspelled_word_can_be_kept_from_the_list_of_spellings() {
    let dir = vault(&[("note.md", "A frist qwertzia.\n")]);
    let mut ws = open(&dir, "note.md");
    wait(&mut ws, "the dictionary is read", |ws| {
        ws.view().spelling.is_some()
    });

    // The other button of the mouse, on a misspelled word, lists what it
    // may have been; anywhere else it brings the menu.
    ws.context_click(Some(3));
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("no spellings")
    };
    assert_eq!(picker.kind, PickerKind::Spelling);
    assert!(picker.items.iter().any(|item| item.label == "first"));
    assert_eq!(
        picker.items.last().map(|item| item.label.as_str()),
        Some("Keep \"frist\" as a word")
    );
    ws.context_click(None);
    assert!(matches!(ws.overlay(), Overlay::None), "a click away");
    ws.context_click(Some(0));
    assert!(matches!(ws.overlay(), Overlay::Menu(_)));
    ws.feed("<Esc>");

    // Keeping a word is the last thing on the list.
    ws.feed("fqz=");
    ws.feed("keep<CR>");
    assert_eq!(
        ws.tab().editor.message(),
        Some("\"qwertzia\" is a word in this vault now")
    );
    ws.feed("gg0wz=");
    let Overlay::Picker(picker) = ws.overlay() else {
        panic!("frist is still misspelled")
    };
    assert!(picker.items.iter().any(|item| item.label == "first"));
    ws.feed("<Esc>]s]s");
    assert_eq!(ws.tab().editor.line_col(), (0, 2), "only frist is left");
    ws.shutdown().unwrap();
}
