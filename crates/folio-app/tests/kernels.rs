//! Running the code in a note in a Jupyter kernel, for real: these start the
//! machine's kernel for Python and look at what comes of it.
//!
//! A machine with no such kernel skips them rather than failing them.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use folio_app::{Options, Output, Session, Trust, Workspace, kernel};
use folio_core::Vault;
use folio_editor::Keymap;
use tempfile::TempDir;

/// Whether there is a kernel for Python to start.
fn python_kernel() -> bool {
    kernel::find("python").is_some()
}

#[test]
fn the_kernel_found_is_the_one_jupyter_would_start() {
    let Some(found) = kernel::find("python") else {
        return;
    };
    // Of the folders kernels are kept in, the first that has a kernel of
    // the name is the one whose kernel it is: the user's own before one
    // that came with a Python, as `jupyter kernelspec list` has it.
    let has = |folder: &PathBuf| {
        let inside = kernel::specs_in(std::slice::from_ref(folder));
        inside.iter().any(|spec| spec.name == found.name)
    };
    let folders = kernel::folders();
    let first = folders.iter().find(|folder| has(folder));
    assert_eq!(found.folder.parent(), first.map(PathBuf::as_path));
    assert!(!found.argv.is_empty() && !found.language.is_empty());
}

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

/// Type keys, then wait for whatever they set running to finish.
fn run(ws: &mut Workspace, keys: &str) -> String {
    ws.feed(keys);
    wait(ws, "the code finishes", |ws| !ws.is_running());
    ws.tab().editor.text()
}

/// What is shown under blocks without being in the note.
fn shown(ws: &mut Workspace) -> Vec<Output> {
    ws.view().outputs.to_vec()
}

/// Whether what is shown under a block is exactly this.
fn shows(ws: &mut Workspace, text: &str) -> bool {
    shown(ws).iter().any(|output| output.text == text)
}

fn said(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

/// What is written under the block that starts on a line of the note.
fn output_under(text: &str, line: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let found = folio_app::run::blocks(&lines);
    let block = found.iter().find(|found| found.open == line);
    let block = block.unwrap_or_else(|| panic!("no block on line {line} of:\n{text}"));
    folio_app::run::written_output(&lines, block).0
}

#[test]
fn blocks_run_in_a_kernel_share_what_they_define() {
    if !python_kernel() {
        return;
    }
    let note = "```python\nimport sys\ntotal = 40\n```\n\n```python\ntotal + 2\n```\n\n\
                ```python\nprint('ipykernel' in sys.modules)\n```\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "gg<Space>rr");
    assert_eq!(
        text,
        note,
        "nothing printed, nothing written: {}",
        said(&ws)
    );
    assert!(said(&ws).starts_with("Ran python in"), "{}", said(&ws));
    // What the first block defined is there for the second; and the value
    // of a block's last line is shown, as at a prompt.
    let text = run(&mut ws, "6G<Space>rr");
    assert_eq!(output_under(&text, 5), "42", "{text}");
    // It is a kernel that they ran in.
    let text = run(&mut ws, "G<Space>rr");
    assert!(text.ends_with("```\n```output\nTrue\n```\n"), "{text}");

    // A whole note is run from the top, a block after another.
    ws.feed("ggjjcctotal = 1<Esc>");
    let text = run(&mut ws, "<Space>ra");
    assert_eq!(output_under(&text, 5), "3", "{text}");
    ws.shutdown().unwrap();
}

/// Code that prints a line, waits until there is a file called `go` beside
/// the note, and prints another.
const TWO_LINES: &str = "import os, time\nprint('first')\nwhile not os.path.exists('go'):\n    time.sleep(0.02)\nprint('second')";

#[test]
fn what_a_kernel_prints_is_shown_before_the_block_ends() {
    if !python_kernel() {
        return;
    }
    let note = format!("```python\n{TWO_LINES}\n```\n");
    let (dir, mut ws) = workspace(&note);
    ws.feed("<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| shows(ws, "first"));
    assert!(ws.is_running(), "it is shown before the block has finished");
    assert_eq!(ws.tab().editor.text(), note, "and is not in the note yet");
    fs::write(dir.path().join("lab/go"), "").unwrap();
    wait(&mut ws, "the code finishes", |ws| !ws.is_running());
    let text = ws.tab().editor.text();
    assert!(
        text.ends_with("```\n```output\nfirst\nsecond\n```\n"),
        "{text}"
    );
    assert!(shown(&mut ws).is_empty());
    ws.shutdown().unwrap();
}

/// Code that makes a picture two dots square, out of nothing but what
/// comes with Python, and shows it as a kernel shows a picture.
const A_PICTURE: &str = "import base64, struct, zlib
from IPython.display import display
def chunk(kind, data):
    check = zlib.crc32(kind + data) & 0xffffffff
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', check)
rows = b'\\x00' + b'\\xff\\x00\\x00' * 2 + b'\\x00' + b'\\x00\\x00\\xff' * 2
png = (b'\\x89PNG\\r\\n\\x1a\\n'
       + chunk(b'IHDR', struct.pack('>IIBBBBB', 2, 2, 8, 2, 0, 0, 0))
       + chunk(b'IDAT', zlib.compress(rows))
       + chunk(b'IEND', b''))
print('before')
display({'image/png': base64.b64encode(png).decode(), 'text/plain': '<a picture>'}, raw=True)";

#[test]
fn a_picture_a_kernel_shows_is_saved_and_linked() {
    if !python_kernel() {
        return;
    }
    let note = format!("```python\n{A_PICTURE}\n```\n");
    let (dir, mut ws) = workspace(&note);
    let text = run(&mut ws, "<Space>rr");
    // What was printed is there, the picture is linked under it, and what
    // the kernel sent to be shown where a picture cannot be is not.
    assert_eq!(output_under(&text, 0), "before", "{text}");
    let link = text.lines().find(|line| line.starts_with("![output]("));
    let link = link.unwrap_or_else(|| panic!("no picture in:\n{text}"));
    assert!(
        link.starts_with("![output](../assets/run-") && link.ends_with(".png)"),
        "{link}"
    );
    // It is the picture that was sent: it reads as one, two dots square.
    let saved: Vec<PathBuf> = (dir.path().join("assets").read_dir().unwrap())
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    let bytes = fs::read(&saved[0]).unwrap();
    let reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info();
    let reader = reader.expect("what was saved is a PNG");
    assert_eq!((reader.info().width, reader.info().height), (2, 2));

    // Only shown, it is out of the way of the notes.
    ws.feed("<Space>rk");
    let outputs = shown(&mut ws);
    let [picture] = outputs[0].pictures.as_slice() else {
        panic!("not one picture: {outputs:?}")
    };
    assert!(picture.ends_with(".png"), "{picture}");
    run(&mut ws, "<Space>rr");
    let outputs = shown(&mut ws);
    assert_eq!(outputs.len(), 1, "what it showed before has given way");
    assert_eq!(outputs[0].text, "before");
    let [picture] = outputs[0].pictures.as_slice() else {
        panic!("not one picture: {outputs:?}")
    };
    assert!(
        picture.starts_with("../.folio/run/run-") && picture.ends_with(".png"),
        "{picture}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn what_goes_wrong_in_a_kernel_is_shown_as_its_traceback() {
    if !python_kernel() {
        return;
    }
    let note = "```python\nkept = 'still here'\n1 / 0\n```\n\n```python\nprint(kept)\n```\n";
    let (_dir, mut ws) = workspace(note);
    let text = run(&mut ws, "<Space>rr");
    let traceback = output_under(&text, 0);
    assert!(
        traceback.contains("ZeroDivisionError: division by zero"),
        "{traceback}"
    );
    assert!(
        traceback.contains("1 / 0"),
        "the line it was on: {traceback}"
    );
    // With the colours a terminal would have shown it in taken out.
    assert!(
        !traceback.contains('\u{1b}') && !traceback.contains("[0m"),
        "{traceback:?}"
    );
    assert!(
        said(&ws).contains("did not finish cleanly"),
        "{}",
        said(&ws)
    );
    // The kernel is still there, with what was defined before it went wrong.
    let text = run(&mut ws, "G<Space>rr");
    assert!(
        text.ends_with("```\n```output\nstill here\n```\n"),
        "{text}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_block_in_a_kernel_is_interrupted_and_the_kernel_lives_on() {
    if !python_kernel() {
        return;
    }
    // (A minute of short sleeps, not one long one: see the next test.)
    let note = "```python\nkept = 'still here'\n```\n\n\
                ```python\nimport time\nprint('started')\nfor _ in range(6000):\n    \
                time.sleep(0.01)\nprint('never')\n```\n\n\
                ```python\nprint(kept)\n```\n";
    let (_dir, mut ws) = workspace(note);
    run(&mut ws, "gg<Space>rr");
    ws.feed("6G<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    let stopped = Instant::now();
    let text = run(&mut ws, "<Space>rs");
    assert!(
        said(&ws).contains("did not finish cleanly"),
        "{}",
        said(&ws)
    );
    assert!(
        stopped.elapsed() < Duration::from_secs(4),
        "it was not told to leave off, or did not: {:?}",
        stopped.elapsed()
    );
    // It left off where it was: what it had printed is kept, with what
    // stopped it, and not what it would have printed next.
    let printed = output_under(&text, 4);
    assert!(printed.starts_with("started\n"), "{printed}");
    assert!(printed.contains("KeyboardInterrupt"), "{printed}");
    assert!(!printed.lines().any(|line| line == "never"), "{printed}");
    // The kernel was not ended to stop it: what was defined is still there.
    assert!(!printed.contains("kernel ended"), "{printed}");
    let text = run(&mut ws, "G<Space>rr");
    assert!(
        text.ends_with("```\n```output\nstill here\n```\n"),
        "{text}"
    );
    ws.shutdown().unwrap();
}

#[test]
fn a_block_that_does_not_leave_off_has_its_kernel_ended() {
    if !python_kernel() {
        return;
    }
    // One long sleep. Where a kernel is interrupted by a signal, this
    // leaves off at once, like anything else. On Windows it does not: a
    // kernel for Python is told to leave off in a way that a sleep (or
    // anything else that waits in the system) does not hear until it is
    // over. Either way the block is stopped: by ending the kernel, if it
    // has to be.
    let note = "```python\nimport time\nprint('started')\ntime.sleep(60)\nprint('never')\n```\n\n\
                ```python\nprint('again')\n```\n";
    let (_dir, mut ws) = workspace(note);
    ws.feed("<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    let stopped = Instant::now();
    let text = run(&mut ws, "<Space>rs");
    assert!(
        stopped.elapsed() < Duration::from_secs(30),
        "it slept on: {:?}",
        stopped.elapsed()
    );
    let printed = output_under(&text, 0);
    assert!(printed.starts_with("started\n"), "{printed}");
    assert!(!printed.lines().any(|line| line == "never"), "{printed}");
    assert!(
        printed.contains("KeyboardInterrupt") || printed.contains("kernel ended"),
        "{printed}"
    );
    // The next block runs: in the kernel that was, or in a new one.
    let text = run(&mut ws, "G<Space>rr");
    assert!(text.ends_with("```\n```output\nagain\n```\n"), "{text}");

    // Told twice, it is not waited on: the kernel is ended at once.
    ws.feed("gg<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    let stopped = Instant::now();
    ws.feed("<Space>rs");
    let text = run(&mut ws, "<Space>rs");
    if output_under(&text, 0).contains("kernel ended") {
        assert!(
            stopped.elapsed() < Duration::from_secs(4),
            "{:?}",
            stopped.elapsed()
        );
    }
    ws.shutdown().unwrap();
}

#[test]
fn restarting_forgets_what_was_defined() {
    if !python_kernel() {
        return;
    }
    let note = "```python\nvalue = 6 * 7\n```\n\n```python\nprint(value)\n```\n";
    let (_dir, mut ws) = workspace(note);
    // With nothing started there is nothing to restart.
    ws.feed("<Space>rt");
    assert_eq!(said(&ws), "Nothing to restart");
    run(&mut ws, "gg<Space>rr");
    let text = run(&mut ws, "G<Space>rr");
    assert_eq!(output_under(&text, 4), "42");

    ws.feed("<Space>rt");
    assert_eq!(said(&ws), "Restarted");
    let text = run(&mut ws, "<Space>rr");
    let printed = output_under(&text, 4);
    assert!(
        printed.contains("NameError") && printed.contains("'value' is not defined"),
        "{printed}"
    );
    // And it is defined again by running what defines it.
    run(&mut ws, "gg<Space>rr");
    let text = run(&mut ws, "G<Space>rr");
    assert_eq!(output_under(&text, 4), "42");

    // A block that is running when its kernel is restarted is stopped.
    ws.feed("ggjccimport time; time.sleep(60)<Esc>");
    ws.feed("<Space>rr");
    wait(&mut ws, "the kernel is busy", |ws| ws.is_running());
    std::thread::sleep(Duration::from_millis(500));
    let stopped = Instant::now();
    run(&mut ws, "<Space>rt");
    assert!(stopped.elapsed() < Duration::from_secs(30));
    ws.shutdown().unwrap();
}

/// Code that leaves something going in the kernel after the block has
/// ended: a file beside the note that is written over and over, for as
/// long as the kernel's process lasts.
fn beating(file: &str) -> String {
    format!(
        "import itertools, threading, time\n\
         def beat():\n    for n in itertools.count():\n        \
         open('{file}', 'w').write(str(n))\n        time.sleep(0.05)\n\
         threading.Thread(target=beat, daemon=True).start()"
    )
}

/// What is in a file just now. (Read between its being emptied and its
/// being written, there is nothing in it: that is not what it says.)
fn read(file: &Path) -> String {
    for _ in 0..50 {
        match fs::read_to_string(file) {
            Ok(text) if !text.is_empty() => return text,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    String::new()
}

/// Whether a file is still being written over.
fn beats(file: &Path) -> bool {
    let was = read(file);
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if read(file) != was {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn a_kernel_ends_when_its_note_is_closed_or_the_window_goes() {
    if !python_kernel() {
        return;
    }
    let book = format!("```python\n{}\n```\n", beating("book.txt"));
    let other = format!("```python\n{}\n```\n", beating("other.txt"));
    let dir = vault(&[("lab/book.md", &book), ("lab/other.md", &other)]);
    let mut ws = open(&dir, "lab/book.md");
    let (book, other) = (
        dir.path().join("lab/book.txt"),
        dir.path().join("lab/other.txt"),
    );
    // Two notes, each with a kernel of its own that is left running when
    // its block has ended.
    run(&mut ws, "<Space>rr");
    run(&mut ws, ":e lab/other<CR><Space>rr");
    assert_eq!(ws.tabs().len(), 2);
    assert!(beats(&book) && beats(&other), "both kernels are running");

    // Closing a note's tab ends its kernel, and not the other note's.
    ws.feed(":q<CR>");
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(ws.tab().path, "lab/book.md");
    assert!(!beats(&other), "the kernel outlived its note's tab");
    assert!(beats(&book));

    // And when the window goes (or the vault is left), so do the rest.
    ws.shutdown().unwrap();
    assert!(!beats(&book), "the kernel outlived the window");
}

#[test]
fn a_block_running_in_a_kernel_is_stopped_when_the_window_goes() {
    if !python_kernel() {
        return;
    }
    // Code that takes its time, and then leaves a file to show it got to
    // the end.
    let note = "```python\nimport time\nprint('started')\ntime.sleep(4)\n\
                open('late.txt', 'w').write('still going')\n```\n";
    let (dir, mut ws) = workspace(note);
    ws.feed("<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    ws.shutdown().unwrap();
    std::thread::sleep(Duration::from_millis(5000));
    assert!(
        !dir.path().join("lab/late.txt").exists(),
        "the code went on running after the window had gone"
    );
}

#[test]
fn a_block_stopped_before_its_kernel_has_started_does_not_run() {
    if !python_kernel() {
        return;
    }
    let note = "```python\nopen('ran.txt', 'w').write('it ran')\nprint('ran')\n```\n";
    let (dir, mut ws) = workspace(note);
    // Stopped at once: before there is a kernel to stop, or as near to it
    // as keys can be pressed.
    let text = run(&mut ws, "<Space>rr<Space>rs");
    let printed = output_under(&text, 0);
    // It says so, and not that the kernel would not start.
    assert!(
        printed.starts_with("(the ") && printed.ends_with(" kernel was stopped as it started)"),
        "{printed}"
    );
    assert!(!dir.path().join("lab/ran.txt").exists(), "the code ran");
    // The next time, it runs.
    let text = run(&mut ws, "<Space>rr");
    assert_eq!(output_under(&text, 0), "ran");
    ws.shutdown().unwrap();
}

/// The Python there is to start by its name, if there is one.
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

#[test]
fn with_kernels_off_or_a_command_named_code_runs_as_it_did() {
    let Some(program) = python_program().filter(|_| python_kernel()) else {
        return;
    };
    let note = "```python\nimport sys\nprint('ipykernel' in sys.modules)\n```\n";
    let in_kernel = |settings: &str| {
        let dir = vault(&[(".folio/settings.json", settings), ("lab/book.md", note)]);
        let mut ws = open_allowed(&dir, "lab/book.md");
        let text = run(&mut ws, "<Space>rr");
        ws.shutdown().unwrap();
        output_under(&text, 0)
    };
    assert_eq!(in_kernel("{}"), "True", "in a kernel, as it comes");
    // Switched off, Python runs in the session it ran in before there
    // were kernels.
    assert_eq!(in_kernel(r#"{"kernels": false}"#), "False");
    // And a command the vault names for a language is what runs it,
    // whatever kernels there are.
    let named = format!(r#"{{"run": {{"python": "{program}"}}}}"#);
    assert_eq!(in_kernel(&named), "False");
}

#[test]
fn html_a_kernel_shows_is_saved_as_a_page_to_open() {
    if !python_kernel() {
        return;
    }
    let code = "from IPython.display import HTML, display\nprint('a table:')\n\
                display(HTML('<table><tr><td>a cell</td></tr></table>'))\n\
                display(HTML('<p>and a line</p>'))";
    let note = format!("# Lab\n\n```python\n{code}\n```\n\n```python\nprint(1)\n```\n");
    let (dir, mut ws) = workspace(&note);
    // (No browser is brought up by a test: what would have been shown in
    // one is noted.)
    let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let noted = opened.clone();
    ws.set_opener(Arc::new(move |page: &Path| {
        noted.lock().unwrap().push(page.to_path_buf());
        true
    }));

    // What it printed is what is written; the HTML is a page in the
    // vault, linked under the output; and the line the kernel sends to
    // stand for the HTML, which only names it, is not there.
    let text = run(&mut ws, "4G<Space>rr");
    assert_eq!(output_under(&text, 2), "a table:", "{text}");
    let link = text.lines().find(|line| line.starts_with("[output]("));
    let link = link.unwrap_or_else(|| panic!("no page linked in:\n{text}"));
    assert!(
        link.starts_with("[output](../assets/run-") && link.ends_with(".html)"),
        "{link}"
    );
    let saved = dir
        .path()
        .join("lab")
        .join(&link["[output](".len()..link.len() - 1]);
    let page = fs::read_to_string(&saved).unwrap();
    assert!(
        page.contains("<table><tr><td>a cell</td></tr></table>"),
        "{page}"
    );
    assert!(
        page.contains("<p>and a line</p>"),
        "all of it is one page: {page}"
    );

    // It is opened from anywhere in the block or its output.
    ws.feed("<Space>ro");
    assert_eq!(said(&ws), "Opened in the browser");
    let same =
        |one: &Path, other: &Path| one.canonicalize().unwrap() == other.canonicalize().unwrap();
    assert!(same(&opened.lock().unwrap()[0], &saved));
    // A block that showed nothing of the kind has no page; and where
    // there is no block there is nothing to ask for.
    ws.feed("G<Space>ro");
    assert_eq!(said(&ws), "This block has no page to open");
    ws.feed("gg<Space>ro");
    assert_eq!(said(&ws), "There is no code block here");
    assert_eq!(opened.lock().unwrap().len(), 1);

    // The link is part of the block's output: it is replaced by the next
    // run, and goes when the output is cleared.
    let again = run(&mut ws, "4G<Space>rr");
    assert_eq!(again, text);
    ws.feed("<Space>rc");
    assert_eq!(ws.tab().editor.text(), note);

    // Only shown, the page is out of the way of the notes, and is opened
    // the same way; kept after all, it is linked from the note again.
    ws.feed("3G<Space>rk");
    let text = run(&mut ws, "<Space>rr");
    assert!(!text.contains("[output]("), "{text}");
    // (Where pages are not shown in the note, it is named under what the
    // block printed as it would have been linked: nothing else says it is
    // there.)
    let [output] = shown(&mut ws).try_into().expect("one output");
    assert!(
        output
            .text
            .starts_with("a table:\n[output](../.folio/run/run-")
            && output.text.ends_with(".html)"),
        "{}",
        output.text
    );
    ws.feed("<Space>ro");
    let shown_page = opened.lock().unwrap()[1].clone();
    let inside = shown_page.strip_prefix(dir.path().canonicalize().unwrap());
    let inside = inside.or_else(|_| shown_page.strip_prefix(dir.path()));
    assert!(
        inside.is_ok_and(|inside| inside.starts_with(".folio/run")),
        "{}",
        shown_page.display()
    );
    ws.feed("<Space>rk");
    let text = ws.tab().editor.text();
    assert!(text.contains("\n[output](../assets/run-"), "{text}");
    ws.shutdown().unwrap();
}

#[test]
fn a_page_a_kernel_made_is_given_to_a_frontend_that_shows_pages() {
    if !python_kernel() {
        return;
    }
    let code = "from IPython.display import HTML\nHTML('<b>shown</b>')";
    let note = format!("```python\n{code}\n```\n");
    let (dir, mut ws) = workspace(&note);
    // (A window that shows pages in the note says that it does.)
    ws.set_embedding(true);
    let page_of = |ws: &mut Workspace| -> (usize, String, u64) {
        let [output] = shown(ws).try_into().expect("one output");
        let (page, run) = output.page.expect("a page");
        (output.after, page, run)
    };

    // Kept: the page is linked under the output in the note, and is to be
    // shown under its link, as a run of this window made it.
    let text = run(&mut ws, "<Space>rr");
    let link = text.lines().position(|line| line.starts_with("[output]("));
    let (after, page, first) = page_of(&mut ws);
    assert_eq!(Some(after), link, "{text}");
    assert!(
        page.starts_with("assets/run-") && first > 0,
        "{page} {first}"
    );
    assert!(dir.path().join(&page).is_file());
    // Run again, it is the same page, since it shows the same: and one
    // made again, to be shown afresh.
    assert_eq!(run(&mut ws, "<Space>rr"), text);
    let (_, again, second) = page_of(&mut ws);
    assert_eq!(again, page);
    assert!(second > first, "{second} after {first}");

    // Only shown: its page is under the block, out of the way of the
    // notes, and nothing is said in words of a page that is there to see.
    ws.feed("<Space>rk");
    run(&mut ws, "<Space>rr");
    let outputs = shown(&mut ws);
    assert_eq!(outputs[0].text, "");
    let (after, page, third) = page_of(&mut ws);
    assert_eq!(after, 3, "under the block");
    assert!(
        page.starts_with(".folio/run/run-") && third > second,
        "{page}"
    );
    // And the keys can be given to it.
    ws.feed("<Space>ri");
    assert_eq!(ws.in_output(), Some(page.as_str()));
    ws.shutdown().unwrap();
}
