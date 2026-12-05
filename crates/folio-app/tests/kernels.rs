//! Tests that run the code of a note in a real Jupyter kernel. The tests start
//! the kernel of the device for Python and check the result. A device without
//! such a kernel skips the tests.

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

/// Returns true if a Jupyter kernel for Python exists.
fn python_kernel() -> bool {
    kernel::find("python").is_some()
}

#[test]
fn the_kernel_found_is_the_one_jupyter_would_start() {
    let Some(found) = kernel::find("python") else {
        return;
    };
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

/// Returns a workspace with `note` open and the programs that the vault asks to
/// run allowed.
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

/// Calls `pump` on `ws` until `done` returns true, for 120 seconds at most.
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

/// Feeds `keys`, waits until the code that they start finishes, and returns the
/// note text.
fn run(ws: &mut Workspace, keys: &str) -> String {
    ws.feed(keys);
    wait(ws, "the code finishes", |ws| !ws.is_running());
    ws.tab().editor.text()
}

/// Returns the outputs that the window shows under blocks and the note does not
/// contain.
fn shown(ws: &mut Workspace) -> Vec<Output> {
    ws.view().outputs.to_vec()
}

/// Returns true if the text of any output equals `text`.
fn shows(ws: &mut Workspace, text: &str) -> bool {
    shown(ws).iter().any(|output| output.text == text)
}

fn said(ws: &Workspace) -> String {
    ws.tab().editor.message().unwrap_or_default().to_owned()
}

/// Returns the output text under the block that opens on line `line` of `text`.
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
    assert!(
        said(&ws).starts_with("folio ran python in"),
        "{}",
        said(&ws)
    );
    let text = run(&mut ws, "6G<Space>rr");
    assert_eq!(output_under(&text, 5), "42", "{text}");
    let text = run(&mut ws, "G<Space>rr");
    assert!(text.ends_with("```\n```output\nTrue\n```\n"), "{text}");

    ws.feed("ggjjcctotal = 1<Esc>");
    let text = run(&mut ws, "<Space>ra");
    assert_eq!(output_under(&text, 5), "3", "{text}");
    ws.shutdown().unwrap();
}

/// Python code that prints a line, waits until the file `go` exists beside the
/// note, and prints another line.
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

/// Python code that makes a picture two dots square and shows it through
/// `display`.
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
    assert_eq!(output_under(&text, 0), "before", "{text}");
    let link = text.lines().find(|line| line.starts_with("![output]("));
    let link = link.unwrap_or_else(|| panic!("no picture in:\n{text}"));
    assert!(
        link.starts_with("![output](../assets/run-") && link.ends_with(".png)"),
        "{link}"
    );
    let saved: Vec<PathBuf> = (dir.path().join("assets").read_dir().unwrap())
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    let bytes = fs::read(&saved[0]).unwrap();
    let reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info();
    let reader = reader.expect("what was saved is a PNG");
    assert_eq!((reader.info().width, reader.info().height), (2, 2));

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
    assert!(
        !traceback.contains('\u{1b}') && !traceback.contains("[0m"),
        "{traceback:?}"
    );
    assert!(
        said(&ws).contains("did not finish correctly"),
        "{}",
        said(&ws)
    );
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
    // One minute of short sleeps, not one long sleep: see the next test.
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
        said(&ws).contains("did not finish correctly"),
        "{}",
        said(&ws)
    );
    assert!(
        stopped.elapsed() < Duration::from_secs(4),
        "it was not told to leave off, or did not: {:?}",
        stopped.elapsed()
    );
    let printed = output_under(&text, 4);
    assert!(printed.starts_with("started\n"), "{printed}");
    assert!(printed.contains("KeyboardInterrupt"), "{printed}");
    assert!(!printed.lines().any(|line| line == "never"), "{printed}");
    assert!(!printed.contains("kernel stopped"), "{printed}");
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
    // On Windows, an interrupt does not end a sleep, so the run ends the kernel
    // if it must.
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
        printed.contains("KeyboardInterrupt") || printed.contains("kernel stopped"),
        "{printed}"
    );
    let text = run(&mut ws, "G<Space>rr");
    assert!(text.ends_with("```\n```output\nagain\n```\n"), "{text}");

    ws.feed("gg<Space>rr");
    wait(&mut ws, "the first line is shown", |ws| {
        shows(ws, "started")
    });
    let stopped = Instant::now();
    ws.feed("<Space>rs");
    let text = run(&mut ws, "<Space>rs");
    if output_under(&text, 0).contains("kernel stopped") {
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
    ws.feed("<Space>rt");
    assert_eq!(said(&ws), "There is nothing to restart");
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
    run(&mut ws, "gg<Space>rr");
    let text = run(&mut ws, "G<Space>rr");
    assert_eq!(output_under(&text, 4), "42");

    ws.feed("ggjccimport time; time.sleep(60)<Esc>");
    ws.feed("<Space>rr");
    wait(&mut ws, "the kernel is busy", |ws| ws.is_running());
    std::thread::sleep(Duration::from_millis(500));
    let stopped = Instant::now();
    run(&mut ws, "<Space>rt");
    assert!(stopped.elapsed() < Duration::from_secs(30));
    ws.shutdown().unwrap();
}

/// Returns Python code that starts a daemon thread, which writes a counter to
/// `file` every 0.05 seconds.
fn beating(file: &str) -> String {
    format!(
        "import itertools, threading, time\n\
         def beat():\n    for n in itertools.count():\n        \
         open('{file}', 'w').write(str(n))\n        time.sleep(0.05)\n\
         threading.Thread(target=beat, daemon=True).start()"
    )
}

/// Returns the text of `file`. Retries while the file is empty, because a write
/// empties the file first.
fn read(file: &Path) -> String {
    for _ in 0..50 {
        match fs::read_to_string(file) {
            Ok(text) if !text.is_empty() => return text,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    String::new()
}

/// Returns true if the content of `file` changes within two seconds.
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
    run(&mut ws, "<Space>rr");
    run(&mut ws, ":e lab/other<CR><Space>rr");
    assert_eq!(ws.tabs().len(), 2);
    assert!(beats(&book) && beats(&other), "both kernels are running");

    ws.feed(":q<CR>");
    assert_eq!(ws.tabs().len(), 1);
    assert_eq!(ws.tab().path, "lab/book.md");
    assert!(!beats(&other), "the kernel outlived its note's tab");
    assert!(beats(&book));

    ws.shutdown().unwrap();
    assert!(!beats(&book), "the kernel outlived the window");
}

#[test]
fn a_block_running_in_a_kernel_is_stopped_when_the_window_goes() {
    if !python_kernel() {
        return;
    }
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
    let text = run(&mut ws, "<Space>rr<Space>rs");
    let printed = output_under(&text, 0);
    assert!(
        printed.starts_with("(the ") && printed.ends_with(" kernel was stopped during its start)"),
        "{printed}"
    );
    assert!(!dir.path().join("lab/ran.txt").exists(), "the code ran");
    let text = run(&mut ws, "<Space>rr");
    assert_eq!(output_under(&text, 0), "ran");
    ws.shutdown().unwrap();
}

/// Returns the name of a Python program, if the device has one.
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
    assert_eq!(in_kernel(r#"{"kernels": false}"#), "False");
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
    let opened: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let noted = opened.clone();
    ws.set_opener(Arc::new(move |page: &Path| {
        noted.lock().unwrap().push(page.to_path_buf());
        true
    }));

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

    ws.feed("<Space>ro");
    assert_eq!(said(&ws), "folio opened the page in the browser");
    let same =
        |one: &Path, other: &Path| one.canonicalize().unwrap() == other.canonicalize().unwrap();
    assert!(same(&opened.lock().unwrap()[0], &saved));
    ws.feed("G<Space>ro");
    assert_eq!(said(&ws), "This block has no page to open");
    ws.feed("gg<Space>ro");
    assert_eq!(said(&ws), "There is no code block here");
    assert_eq!(opened.lock().unwrap().len(), 1);

    let again = run(&mut ws, "4G<Space>rr");
    assert_eq!(again, text);
    ws.feed("<Space>rc");
    assert_eq!(ws.tab().editor.text(), note);

    ws.feed("3G<Space>rk");
    let text = run(&mut ws, "<Space>rr");
    assert!(!text.contains("[output]("), "{text}");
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
    ws.set_embedding(true);
    let page_of = |ws: &mut Workspace| -> (usize, String, u64) {
        let [output] = shown(ws).try_into().expect("one output");
        let (page, run) = output.page.expect("a page");
        (output.after, page, run)
    };

    let text = run(&mut ws, "<Space>rr");
    let link = text.lines().position(|line| line.starts_with("[output]("));
    let (after, page, first) = page_of(&mut ws);
    assert_eq!(Some(after), link, "{text}");
    assert!(
        page.starts_with("assets/run-") && first > 0,
        "{page} {first}"
    );
    assert!(dir.path().join(&page).is_file());
    assert_eq!(run(&mut ws, "<Space>rr"), text);
    let (_, again, second) = page_of(&mut ws);
    assert_eq!(again, page);
    assert!(second > first, "{second} after {first}");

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
    ws.feed("<Space>ri");
    assert_eq!(ws.in_output(), Some(page.as_str()));
    ws.shutdown().unwrap();
}
