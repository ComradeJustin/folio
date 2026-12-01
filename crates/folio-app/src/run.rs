//! Running the code in a note.
//!
//! A fenced code block whose language has something to run it can be run
//! where it stands. What it prints is written into the note, in a block
//! marked `output` right under the code, and any pictures it makes are saved
//! in the vault and linked under that:
//!
//! ````markdown
//! ```python
//! print(6 * 7)
//! ```
//! ```output
//! 42
//! ```
//! ````
//!
//! The output is ordinary text in the note. It is there the next time the
//! note is opened, other tools and other writers see it, and running the
//! block again replaces it.
//!
//! That is the usual way, and it can be turned off: for every block, in the
//! settings, or for one, by a word after its language. A block opened with
//! "```python nosave" has what it prints shown under it and not written
//! down, so that the note holds only what was typed into it; "```python
//! save" has it written down whatever the settings say.
//!
//! Python is run in a session that lasts as long as the note is open, so one
//! block can use what an earlier one defined, and figures drawn with
//! matplotlib are picked up without being saved by hand. Other languages run
//! a block at a time, each on its own.
//!
//! Where the machine has a Jupyter kernel for a block's language, the block
//! is run in that instead (see [`crate::kernel`]): every such language then
//! keeps what its blocks define, and can show pictures.

use std::{
    collections::{BTreeMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::kernel;

/// What a block's output is marked with: the language of its code block, and
/// the alternative text of its pictures.
pub const OUTPUT: &str = "output";

/// Most lines of output kept. A block that prints more keeps its first and
/// last lines.
const MOST_LINES: usize = 200;

/// What a run calls the page it leaves, in the folder it leaves pictures
/// in, of what it showed that can only be shown as HTML.
pub(crate) const PAGE: &str = "page.html";

/// A code block in a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub language: String,
    pub code: String,
    /// The lines of its opening and closing fences.
    pub open: usize,
    pub close: usize,
    /// The first and last lines of what it printed the last time it ran, if
    /// that is still under it.
    pub output: Option<(usize, usize)>,
    /// Whether the block says for itself that what it prints is kept in the
    /// note (`save`) or only shown (`nosave`).
    pub keep: Option<bool>,
}

/// The folder of a vault where pictures go that code made and that are only
/// shown, not kept: out of the way of the notes, and emptied when the vault
/// is next opened.
pub fn shown_folder() -> String {
    format!("{}/run", folio_core::SIDECAR_DIR)
}

/// Whether a language is Python by one of its names.
pub fn is_python(language: &str) -> bool {
    matches!(language, "python" | "py" | "python3")
}

/// What a word after a block's language says about keeping its output.
fn keep_word(word: &str) -> Option<bool> {
    match word.trim_matches(['{', '}']).to_lowercase().as_str() {
        "save" | "save=true" | "save=yes" | "save=on" => Some(true),
        "nosave" | "save=false" | "save=no" | "save=off" => Some(false),
        _ => None,
    }
}

/// Whether the line that opens a block says what to do with its output.
pub fn keeps(fence: &str) -> Option<bool> {
    let info = fence.trim_start().trim_start_matches(['`', '~']);
    info.split(|c: char| c.is_whitespace() || c == ',')
        .skip(1)
        .filter_map(keep_word)
        .last()
}

/// The line that opens a block, saying as well whether its output is kept.
pub fn fence_with(fence: &str, keep: bool) -> String {
    let indent = fence.len() - fence.trim_start().len();
    let marks = fence[indent..]
        .chars()
        .take_while(|c| matches!(c, '`' | '~'))
        .count();
    let (head, info) = fence.split_at(indent + marks);
    let mut words: Vec<&str> = info
        .split_whitespace()
        .filter(|word| keep_word(word).is_none())
        .collect();
    words.push(if keep { "save" } else { "nosave" });
    format!("{head}{}", words.join(" "))
}

/// What a block's output in the note says: the text that was printed, and
/// the pictures linked under it, as their paths are written there.
pub fn written_output(lines: &[&str], block: &Block) -> (String, Vec<String>) {
    let Some((first, last)) = block.output else {
        return (String::new(), Vec::new());
    };
    let (mut text, mut pictures) = (Vec::new(), Vec::new());
    let mut at = first;
    while at <= last && at < lines.len() {
        let line = lines[at];
        if fence(line).is_some()
            && let Some(end) = closing(lines, at)
        {
            text.extend(lines[at + 1..end].iter().copied());
            at = end + 1;
            continue;
        }
        if is_output_picture(line)
            && let Some(path) = linked(line)
        {
            pictures.push(path.to_owned());
        }
        at += 1;
    }
    (text.join("\n"), pictures)
}

/// What a code block is said to hold: `python` for "```python", for
/// "``` {python}" and for "```python title=x".
fn language_of(fence: &str) -> String {
    let info = fence.trim_start().trim_start_matches(['`', '~']).trim();
    let word = info
        .split(|c: char| c.is_whitespace() || c == ',')
        .next()
        .unwrap_or("");
    word.trim_matches(['{', '}', '.']).to_lowercase()
}

/// The character a line fences a code block with, and how many of them, if
/// it is such a line.
fn fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let mark = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = trimmed.chars().take_while(|&c| c == mark).count();
    (length >= 3).then_some((mark, length))
}

/// The line that closes the block opened on `open`: the next fence of the
/// same kind that is at least as long and has nothing after it.
fn closing(lines: &[&str], open: usize) -> Option<usize> {
    let (mark, length) = fence(lines[open])?;
    (open + 1..lines.len()).find(|&line| {
        let trimmed = lines[line].trim();
        trimmed.chars().all(|c| c == mark) && trimmed.chars().count() >= length
    })
}

/// Whether a line is a picture that a run put there.
fn is_output_picture(line: &str) -> bool {
    line.trim_start().starts_with(&format!("![{OUTPUT}]("))
}

/// Whether a line is the link to a page that a run put there: what the
/// block showed that can only be shown as HTML.
fn is_output_page(line: &str) -> bool {
    let line = line.trim();
    line.starts_with(&format!("[{OUTPUT}](")) && line.ends_with(')')
}

/// What a link that a run wrote leads to, as it is written.
fn linked(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once("](")?;
    let path = rest.trim_end().trim_end_matches(')');
    Some(path.trim_matches(['<', '>']))
}

/// The page linked under a block, as its path is written there: what the
/// block showed, the last time it ran, that can only be shown as HTML.
/// Nothing, if what is linked there is not a page: a note may have come
/// from someone else, and what such a link leads to is opened.
pub fn written_page(lines: &[&str], block: &Block) -> Option<String> {
    let (first, last) = block.output?;
    let mut lines = lines.iter().take(last + 1).skip(first);
    let page = lines.find(|line| is_output_page(line))?;
    linked(page).filter(|path| is_page(path)).map(str::to_owned)
}

/// Whether a path is that of a page of HTML, which is all that a run leaves
/// as one. A page is handed to the system to be shown, and the system does
/// with a file what is done with files of its kind: handed a program, it
/// would run it.
pub fn is_page(path: &str) -> bool {
    let kind = Path::new(path).extension().and_then(|kind| kind.to_str());
    kind.is_some_and(|kind| kind.eq_ignore_ascii_case("html") || kind.eq_ignore_ascii_case("htm"))
}

/// The first line of a note that is past its front matter, which is not
/// Markdown.
fn past_front(lines: &[&str]) -> usize {
    match lines.first() {
        Some(first) if first.trim_end() == "---" => {
            let closing = lines
                .iter()
                .skip(1)
                .position(|line| matches!(line.trim_end(), "---" | "..."));
            closing.map_or(0, |closing| closing + 2)
        }
        _ => 0,
    }
}

/// What the code block that a line is inside holds, whether or not the
/// block has been closed yet: for helping with a line as it is typed.
pub fn language_at(lines: &[&str], line: usize) -> Option<String> {
    let mut open: Option<(char, usize, String)> = None;
    for text in lines.iter().take(line).skip(past_front(lines)) {
        let Some((mark, length)) = fence(text) else {
            continue;
        };
        match &open {
            Some((opened, least, _)) => {
                let closes =
                    mark == *opened && length >= *least && text.trim().chars().all(|c| c == mark);
                if closes {
                    open = None;
                }
            }
            None => open = Some((mark, length, language_of(text))),
        }
    }
    open.map(|(_, _, language)| language)
}

/// Every code block of a note, in order. Blocks that hold output are part of
/// the block they are the output of, not blocks of their own.
pub fn blocks(lines: &[&str]) -> Vec<Block> {
    let mut found: Vec<Block> = Vec::new();
    let mut at = past_front(lines);
    while at < lines.len() {
        if fence(lines[at]).is_none() {
            at += 1;
            continue;
        }
        let open = at;
        let Some(close) = closing(lines, open) else {
            break;
        };
        at = close + 1;
        let language = language_of(lines[open]);
        if language == OUTPUT {
            continue;
        }

        // What follows, as far as it is output: at most one empty line, then
        // any run of output blocks and output pictures.
        let mut next = close + 1;
        if lines.get(next).is_some_and(|line| line.trim().is_empty()) {
            next += 1;
        }
        let first = next;
        let mut last = None;
        while let Some(line) = lines.get(next) {
            if fence(line).is_some() && language_of(line) == OUTPUT {
                let Some(end) = closing(lines, next) else {
                    break;
                };
                last = Some(end);
                next = end + 1;
            } else if is_output_picture(line) || is_output_page(line) {
                last = Some(next);
                next += 1;
            } else {
                break;
            }
        }
        if let Some(last) = last {
            at = last + 1;
        }
        found.push(Block {
            language,
            code: lines[open + 1..close].join("\n"),
            open,
            close,
            output: last.map(|last| (first, last)),
            keep: keeps(lines[open]),
        });
    }
    found
}

/// The code block that a line is in, or in the output of.
pub fn block_at(lines: &[&str], line: usize) -> Option<Block> {
    blocks(lines).into_iter().find(|block| {
        let end = block.output.map_or(block.close, |(_, last)| last);
        (block.open..=end).contains(&line)
    })
}

/// What to write under a block for what it printed and the pictures it made
/// (given as what to link to, from the note). Empty if there is nothing.
pub fn output_text(text: &str, pictures: &[String]) -> String {
    let mut lines = Vec::new();
    if !text.is_empty() {
        // Fenced with more backticks than anything in the output has.
        let longest = text
            .lines()
            .map(|line| line.trim_start().chars().take_while(|&c| c == '`').count())
            .max();
        let fence = "`".repeat(longest.unwrap_or(0).max(2) + 1);
        lines.push(format!("{fence}{OUTPUT}"));
        lines.extend(text.lines().map(str::to_owned));
        lines.push(fence);
    }
    lines.extend(pictures.iter().map(|path| {
        if path.contains(' ') {
            format!("![{OUTPUT}](<{path}>)")
        } else {
            format!("![{OUTPUT}]({path})")
        }
    }));
    lines.join("\n")
}

/// What to write under a block that showed, besides, what can only be
/// shown as HTML: its output as [`output_text`] has it, and under that a
/// link to the page that was saved of it (given as what to link to, from
/// the note).
pub fn output_with_page(text: &str, pictures: &[String], page: Option<&str>) -> String {
    let written = output_text(text, pictures);
    let Some(page) = page else {
        return written;
    };
    let link = match page.contains(' ') {
        true => format!("[{OUTPUT}](<{page}>)"),
        false => format!("[{OUTPUT}]({page})"),
    };
    match written.is_empty() {
        true => link,
        false => format!("{written}\n{link}"),
    }
}

/// Show a page in the system's browser.
pub fn open_page(file: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let mut open = {
        use std::os::windows::process::CommandExt;
        // `start` takes the first thing in quotation marks for a title.
        // And the page is named in quotation marks whatever its name is,
        // and not only where there is a space in it: a `&` in the name of
        // a folder would otherwise be the end of this command, and the
        // start of another.
        let mut open = quiet("cmd");
        open.raw_arg(format!("/C start \"\" \"{}\"", file.display()));
        open
    };
    #[cfg(not(windows))]
    let mut open = {
        let mut open = quiet(match cfg!(target_os = "macos") {
            true => "open",
            false => "xdg-open",
        });
        open.arg(file);
        open
    };
    open.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // (It is not waited for here: it is, or it starts, the browser.)
    let mut opening = open.spawn()?;
    std::thread::spawn(move || {
        let _ = opening.wait();
    });
    Ok(())
}

/// Text without the escape sequences a terminal would have acted on:
/// colours, cursor movement, window titles.
fn without_escapes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    plain
}

/// A line as it would have looked on a terminal. A carriage return goes
/// back to the start of the line: what was there is written over, as a
/// progress bar does.
fn as_seen(line: &str) -> &str {
    let line = line.strip_suffix('\r').unwrap_or(line);
    line.rsplit('\r').next().unwrap_or(line).trim_end()
}

/// Make what a program printed fit for a note: no colour codes, lines as
/// they would have looked on a terminal, and not too many of them.
pub fn tidy(raw: &[u8]) -> String {
    let plain = without_escapes(&String::from_utf8_lossy(raw));
    let mut lines: Vec<&str> = plain.split('\n').map(as_seen).collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    if lines.len() > MOST_LINES {
        let cut = lines.len() - MOST_LINES;
        let note = format!("... {cut} more lines ...");
        let tail = lines.split_off(lines.len() - MOST_LINES / 2);
        lines.truncate(MOST_LINES / 2);
        let mut kept: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        kept.push(note);
        kept.extend(tail.iter().map(|line| (*line).to_owned()));
        return kept.join("\n");
    }
    lines.join("\n")
}

/// How often, at most, the window is woken for what a run has printed: a
/// program that prints a great deal is shown now and then, not at every
/// line of it.
const WAKE_EVERY: Duration = Duration::from_millis(50);

/// What a run has printed so far, to show while it is still going. The
/// thread that reads what the program prints puts it in, and the window
/// reads it.
///
/// All of it is kept as it came, to be tidied as a whole when the run is
/// over. Meanwhile it is tidied a line at a time, as the lines are
/// finished, and no more of them are kept than a finished run keeps: showing
/// what there is so far costs the same however much has been printed.
#[derive(Clone)]
pub struct Printed(Arc<Printing>);

struct Printing {
    so_far: Mutex<SoFar>,
    /// A number that changes whenever more is printed.
    version: AtomicU64,
    /// Called when there is more to show, but not too often.
    waker: Arc<dyn Fn() + Send + Sync>,
    woken: Mutex<Woken>,
}

#[derive(Default)]
struct SoFar {
    /// Everything, as it came.
    raw: Vec<u8>,
    /// Where in that the line that is not finished yet starts.
    line: usize,
    /// The lines that are finished, tidied: the first of them, the last of
    /// them, and how many between the two were let go.
    first: Vec<String>,
    last: VecDeque<String>,
    cut: usize,
    /// Empty lines that nothing has come after yet. They are kept once
    /// something does: empty lines at the end of everything are not.
    blank: usize,
}

/// When the window was last woken for what a run printed, and whether it is
/// about to be.
#[derive(Default)]
struct Woken {
    last: Option<Instant>,
    pending: bool,
}

/// Keep a line among the first and last of them, as [`tidy`] would.
fn keep_line<Line>(line: Line, first: &mut Vec<Line>, last: &mut VecDeque<Line>, cut: &mut usize) {
    if first.len() < MOST_LINES / 2 {
        first.push(line);
        return;
    }
    last.push_back(line);
    if last.len() > MOST_LINES / 2 {
        last.pop_front();
        *cut += 1;
    }
}

impl SoFar {
    fn take(&mut self, bytes: &[u8]) {
        // (Only what is new is looked through for the ends of lines: a
        // program that prints a long line a character at a time does not
        // have the whole of it read again for each.)
        let mut from = self.raw.len();
        self.raw.extend_from_slice(bytes);
        while let Some(end) = self.raw[from..].iter().position(|&byte| byte == b'\n') {
            let end = from + end;
            let text = String::from_utf8_lossy(&self.raw[self.line..end]);
            let line = as_seen(&without_escapes(&text)).to_owned();
            (self.line, from) = (end + 1, end + 1);
            if line.is_empty() {
                self.blank += 1;
                continue;
            }
            let blank = std::iter::repeat_n(String::new(), std::mem::take(&mut self.blank));
            for line in blank.chain([line]) {
                keep_line(line, &mut self.first, &mut self.last, &mut self.cut);
            }
        }
        // What a carriage return will have written over is not part of the
        // line any more: a progress bar that never ends its line does not
        // grow the line it is on.
        let from = from.saturating_sub(1).max(self.line);
        let before_last = self.raw.len().saturating_sub(1).max(from);
        let back = self.raw[from..before_last]
            .iter()
            .rposition(|&byte| byte == b'\r');
        if let Some(back) = back {
            self.line = from + back + 1;
        }
    }
}

impl Default for Printed {
    fn default() -> Self {
        Printed::new(Arc::new(|| {}))
    }
}

impl Printed {
    /// Somewhere to put what a run prints. `waker` is called, from another
    /// thread, when there is more to show.
    pub fn new(waker: Arc<dyn Fn() + Send + Sync>) -> Self {
        Printed(Arc::new(Printing {
            so_far: Mutex::default(),
            version: AtomicU64::new(0),
            waker,
            woken: Mutex::default(),
        }))
    }

    fn so_far(&self) -> std::sync::MutexGuard<'_, SoFar> {
        let so_far = self.0.so_far.lock();
        so_far.unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// More has been printed.
    pub fn push(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.so_far().take(bytes);
        self.changed();
    }

    /// What was printed is to be forgotten: the program has said to clear
    /// its output, to print something in its place.
    pub fn clear(&self) {
        *self.so_far() = SoFar::default();
        self.changed();
    }

    /// A number that is another whenever what has been printed is.
    pub fn version(&self) -> u64 {
        self.0.version.load(Ordering::Acquire)
    }

    /// Everything printed so far, as it came.
    pub fn raw(&self) -> Vec<u8> {
        self.so_far().raw.clone()
    }

    /// What has been printed so far, tidied as [`tidy`] would tidy it.
    pub fn text(&self) -> String {
        let so_far = self.so_far();
        // The line that is being printed is shown as far as it has got; but
        // not half a character, where it stops in the middle of one.
        let rest = &so_far.raw[so_far.line..];
        let whole = match std::str::from_utf8(rest) {
            Err(e) if e.error_len().is_none() => &rest[..e.valid_up_to()],
            _ => rest,
        };
        let rest = without_escapes(&String::from_utf8_lossy(whole));
        let rest = as_seen(&rest);
        let mut first: Vec<&str> = so_far.first.iter().map(String::as_str).collect();
        let mut last: VecDeque<&str> = so_far.last.iter().map(String::as_str).collect();
        let mut cut = so_far.cut;
        if !rest.is_empty() {
            for line in std::iter::repeat_n("", so_far.blank).chain([rest]) {
                keep_line(line, &mut first, &mut last, &mut cut);
            }
        }
        let note = format!("... {cut} more lines ...");
        if cut > 0 {
            first.push(&note);
        }
        first.extend(last);
        first.join("\n")
    }

    /// Note that what has been printed has changed, and have the window
    /// woken for it: now, if it has not been woken for a while; and
    /// otherwise once, when a while has passed.
    fn changed(&self) {
        self.0.version.fetch_add(1, Ordering::AcqRel);
        let woken = || {
            let woken = self.0.woken.lock();
            woken.unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        let wait = {
            let mut woken = woken();
            if woken.pending {
                return;
            }
            match woken.last.map(|last| last.elapsed()) {
                Some(since) if since < WAKE_EVERY => {
                    woken.pending = true;
                    Some(WAKE_EVERY - since)
                }
                _ => {
                    woken.last = Some(Instant::now());
                    None
                }
            }
        };
        let Some(wait) = wait else {
            return (self.0.waker)();
        };
        let printing = self.0.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            {
                let woken = printing.woken.lock();
                let mut woken = woken.unwrap_or_else(|poisoned| poisoned.into_inner());
                (woken.pending, woken.last) = (false, Some(Instant::now()));
            }
            (printing.waker)();
        });
    }
}

/// How a language is run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runner {
    /// In a Python session; the programs to try, in order.
    Python(Vec<String>),
    /// In a session of Node, which keeps what blocks of JavaScript define.
    Node(Vec<String>),
    /// In a shell that stays running: what one block sets, the next has.
    Shell(Vec<String>),
    /// By a command, given the code in a file with this extension after its
    /// other arguments.
    Command {
        program: String,
        args: Vec<String>,
        extension: String,
    },
    /// In a Jupyter kernel, which keeps what blocks define.
    Kernel(kernel::Spec),
}

/// What runs a language, if anything does: the user's own command for it;
/// or, where kernels are wanted, a Jupyter kernel for it if the machine has
/// one; or what runs it as it comes.
pub fn runner(
    language: &str,
    overrides: &BTreeMap<String, String>,
    kernels: bool,
) -> Option<Runner> {
    if kernels
        && !overrides.contains_key(language)
        && let Some(spec) = kernel::find(language)
    {
        return Some(Runner::Kernel(spec));
    }
    runner_for(language, overrides)
}

/// What runs a language, if anything does. `overrides` are the user's own
/// commands by language, which come first.
pub fn runner_for(language: &str, overrides: &BTreeMap<String, String>) -> Option<Runner> {
    let command = |program: &str, args: &[&str], extension: &str| {
        Some(Runner::Command {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            extension: extension.to_owned(),
        })
    };
    let python = is_python(language);
    if let Some(line) = overrides.get(language) {
        let mut words = line.split_whitespace();
        let program = words.next()?;
        if python {
            return Some(Runner::Python(vec![program.to_owned()]));
        }
        let args: Vec<&str> = words.collect();
        return command(program, &args, language);
    }
    if python {
        let programs: &[&str] = if cfg!(windows) {
            &["python", "py"]
        } else {
            &["python3", "python"]
        };
        return Some(Runner::Python(
            programs
                .iter()
                .map(|program| (*program).to_owned())
                .collect(),
        ));
    }
    match language {
        "javascript" | "js" | "node" => Some(Runner::Node(vec!["node".to_owned()])),
        "typescript" | "ts" => command("deno", &["run"], "ts"),
        "bash" | "sh" | "shell" => Some(Runner::Shell(vec!["bash".to_owned()])),
        "zsh" => command("zsh", &[], "sh"),
        "fish" => command("fish", &[], "fish"),
        "powershell" | "ps1" | "pwsh" => {
            let program = if cfg!(windows) { "powershell" } else { "pwsh" };
            command(
                program,
                &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"],
                "ps1",
            )
        }
        "ruby" | "rb" => command("ruby", &[], "rb"),
        "lua" => command("lua", &[], "lua"),
        "perl" | "pl" => command("perl", &[], "pl"),
        "php" => command("php", &[], "php"),
        "r" => command("Rscript", &[], "R"),
        "julia" | "jl" => command("julia", &[], "jl"),
        "go" => command("go", &["run"], "go"),
        _ => None,
    }
}

/// A way to reach the process that is running, to stop it.
#[derive(Clone, Default)]
pub struct Handle {
    child: Arc<Mutex<Option<Child>>>,
    /// Whether what is running can leave off what it is doing and still be
    /// there, and whether it has been asked to.
    leave_off: Arc<AtomicU8>,
    /// Whether the run has been stopped: it may be, before there is a
    /// process to stop.
    stopped: Arc<AtomicBool>,
}

/// What is running can be told to leave off; and it has been.
const CAN_LEAVE_OFF: u8 = 1;
const ASKED_TO_LEAVE_OFF: u8 = 2;

impl Handle {
    /// A way to reach a process.
    fn holding(child: Child) -> Self {
        Handle {
            child: Arc::new(Mutex::new(Some(child))),
            leave_off: Arc::default(),
            stopped: Arc::default(),
        }
    }

    /// Have this be the way to reach a process that has been started for
    /// the run. A run that was stopped before it had anything to stop is
    /// stopped now: the process is ended as it is taken.
    pub(crate) fn hold(&self, mut child: Child) {
        let mut held = self.lock();
        if self.stopped.load(Ordering::Acquire) {
            let _ = child.kill();
        }
        *held = Some(child);
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Option<Child>> {
        self.child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Stop what is running. Returns whether anything was.
    pub fn stop(&self) -> bool {
        let mut held = self.lock();
        self.stopped.store(true, Ordering::Release);
        match held.as_mut() {
            Some(child) => child.kill().is_ok(),
            None => false,
        }
    }

    /// Have what is running leave off what it is doing. A kernel does, and
    /// is still there afterwards with all it had defined; anything else is
    /// stopped, and so is a kernel that has been asked once already.
    /// Returns whether anything was running.
    pub fn interrupt(&self) -> bool {
        let asked = self.leave_off.compare_exchange(
            CAN_LEAVE_OFF,
            ASKED_TO_LEAVE_OFF,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        asked.is_ok() || self.stop()
    }

    /// What is running can from now on leave off without being stopped.
    pub(crate) fn can_leave_off(&self) {
        self.leave_off.store(CAN_LEAVE_OFF, Ordering::Release);
    }

    /// Whether what is running has been asked to leave off.
    pub(crate) fn asked_to_leave_off(&self) -> bool {
        self.leave_off.load(Ordering::Acquire) == ASKED_TO_LEAVE_OFF
    }

    /// Whether the process that was running has ended, or there is none.
    pub(crate) fn exited(&self) -> bool {
        let ended = |child: &mut Child| !matches!(child.try_wait(), Ok(None));
        self.lock().as_mut().is_none_or(ended)
    }

    /// Whether the run has been stopped.
    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// What stays running between a note's blocks, so that they share what
/// they define: one of each kind of thing that can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kept {
    Python,
    Node,
    Shell,
}

impl Kept {
    fn name(self) -> &'static str {
        match self {
            Kept::Python => "Python",
            Kept::Node => "Node",
            Kept::Shell => "shell",
        }
    }
}

/// A program that stays running between blocks.
pub struct Running {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    child: Handle,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.child.lock().as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// What stays running for one note between its blocks. The sessions, by
/// what they are of: each started by the first block of its kind that is
/// run, and gone once it is stopped or dies. And its Jupyter kernels, the
/// same way. All of it is ended when the last of this is let go of.
#[derive(Clone, Default)]
pub struct Session {
    kept: Arc<Mutex<Sessions>>,
    kernels: kernel::Kernels,
}

type Sessions = std::collections::HashMap<Kept, Running>;

impl Session {
    fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, Sessions>> {
        self.kept.lock()
    }

    /// Whether anything has been started for the note and is still there.
    /// (What is in use just now is.)
    pub fn is_started(&self) -> bool {
        let sessions = self.kept.try_lock().map_or(true, |kept| !kept.is_empty());
        sessions || (self.kernels.try_lock()).map_or(true, |kernels| !kernels.is_empty())
    }
}

/// What a session of Node runs: it reads a block of code a line at a time
/// (as JSON), runs it where the last one ran, and marks the end of what it
/// printed as the Python session does. A name declared at the top of a
/// block can be declared again, so that a block can be run twice.
const NODE_SESSION: &str = r#"
const vm = require('vm'), util = require('util'), readline = require('readline');
const out = process.stdout;
globalThis.console = new console.Console(out, out);
Object.assign(globalThis, { require, module, exports, __dirname: process.cwd(), __filename: 'block' });
const again = (code) => code
  .replace(/^(const|let)\s/gm, 'var ')
  .replace(/^class\s+([A-Za-z_$][\w$]*)/gm, 'var $1 = class $1');
async function run(job) {
  let ok = true;
  process.env.FOLIO_OUT = job.out;
  try {
    let value = vm.runInThisContext(again(job.code), { filename: 'block' });
    if (value && typeof value.then === 'function') value = await value;
    if (value !== undefined) console.log(util.inspect(value));
  } catch (error) {
    ok = false;
    const said = String((error && error.stack) || error).split('\n');
    console.log(said.filter((line) => !/^\s+at /.test(line) || line.includes('block:')).join('\n'));
  }
  await new Promise((done) => setImmediate(done));
  out.write('\x1e' + JSON.stringify({ ok }) + '\n');
}
let last = Promise.resolve();
const lines = readline.createInterface({ input: process.stdin, terminal: false });
lines.on('line', (line) => { last = last.then(() => run(JSON.parse(line))); });
lines.on('close', () => last.then(() => process.exit(0)));
"#;

/// What the session runs: it reads a block of code a line at a time (as
/// JSON), runs it in one namespace, and marks the end of what the block
/// printed with a record separator and whether it worked.
const PYTHON_SESSION: &str = r#"
import sys, os, json, ast, traceback, warnings
os.dup2(1, 2)
sys.stderr = sys.stdout
os.environ.setdefault("MPLBACKEND", "Agg")
warnings.filterwarnings("ignore", message=".*non-interactive.*")
scope = {"__name__": "__main__"}

def figures(out):
    plt = sys.modules.get("matplotlib.pyplot")
    if plt is None:
        return
    for count, number in enumerate(plt.get_fignums()):
        name = os.path.join(out, "figure-%03d.png" % count)
        plt.figure(number).savefig(name, dpi=200, bbox_inches="tight")
    plt.close("all")

for line in sys.stdin:
    job = json.loads(line)
    ok = True
    try:
        tree = ast.parse(job["code"], "<block>")
        last = None
        if tree.body and isinstance(tree.body[-1], ast.Expr):
            last = tree.body.pop()
        exec(compile(tree, "<block>", "exec"), scope)
        if last is not None:
            value = eval(compile(ast.Expression(last.value), "<block>", "eval"), scope)
            if value is not None:
                print(repr(value))
    except BaseException:
        ok = False
        kind, error, trace = sys.exc_info()
        traceback.print_exception(kind, error, trace.tb_next if trace else None)
    try:
        figures(job["out"])
    except Exception:
        traceback.print_exc()
    sys.stdout.write("\x1e" + json.dumps({"ok": ok}) + "\n")
    sys.stdout.flush()
"#;

/// Something to run.
#[derive(Debug, Clone)]
pub struct Job {
    pub language: String,
    pub code: String,
    pub runner: Runner,
    /// The folder to run in: the note's.
    pub folder: PathBuf,
}

/// How a run came out.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// What was printed, tidied.
    pub text: String,
    /// The pictures made, as the bytes of their files, with what kind of
    /// file each is.
    pub pictures: Vec<(String, Vec<u8>)>,
    /// A page of what was shown that can only be shown as HTML, if any was.
    pub page: Option<String>,
    pub ok: bool,
    pub took: Duration,
}

impl Outcome {
    fn failed(why: String, took: Duration) -> Self {
        Outcome {
            text: why,
            pictures: Vec::new(),
            page: None,
            ok: false,
            took,
        }
    }
}

/// A command that will not open a console window of its own.
pub(crate) fn quiet(program: &str) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

/// A fresh folder for a run to leave pictures in.
pub(crate) fn scratch() -> std::io::Result<PathBuf> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        "folio-run-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// The pictures a run left in its folder, in name order.
fn pictures_in(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    files.retain(|file| crate::attach::is_image(file));
    files.sort();
    let read = |file: &PathBuf| {
        let extension = file.extension()?.to_str()?.to_lowercase();
        Some((extension, std::fs::read(file).ok()?))
    };
    files.iter().filter_map(read).collect()
}

/// Run a job to its end. This waits; it is for a thread of its own.
///
/// `session` is the note's Python, used and kept if the job is Python.
/// `handle` is given the process while it runs, so that it can be stopped.
/// `printed` is given what it prints as it prints it, to be shown meanwhile.
pub fn execute(job: &Job, session: &Session, handle: &Handle, printed: &Printed) -> Outcome {
    let started = Instant::now();
    let out = match scratch() {
        Ok(out) => out,
        Err(e) => {
            return Outcome::failed(
                format!("could not make a folder to run in: {e}"),
                started.elapsed(),
            );
        }
    };
    let result = match &job.runner {
        Runner::Python(programs) => {
            kept(job, Kept::Python, programs, session, handle, &out, printed)
        }
        Runner::Node(programs) => kept(job, Kept::Node, programs, session, handle, &out, printed),
        Runner::Shell(programs) => kept(job, Kept::Shell, programs, session, handle, &out, printed),
        Runner::Command {
            program,
            args,
            extension,
        } => command(job, program, args, extension, handle, &out, printed),
        Runner::Kernel(spec) => kernel::execute(job, spec, &session.kernels, handle, printed, &out),
    };
    let pictures = pictures_in(&out);
    let page = std::fs::read_to_string(out.join(PAGE)).ok();
    let _ = std::fs::remove_dir_all(&out);
    *handle.lock() = None;
    match result {
        Ok(ok) => Outcome {
            text: tidy(&printed.raw()),
            pictures,
            page,
            ok,
            took: started.elapsed(),
        },
        Err(why) => Outcome::failed(why, started.elapsed()),
    }
}

pub(crate) fn not_found(program: &str, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => {
            format!("{program} was not found: is it installed, and on the PATH?")
        }
        _ => format!("could not start {program}: {error}"),
    }
}

/// Run a block by a command: the code in a file, the command given the file.
fn command(
    job: &Job,
    program: &str,
    args: &[String],
    extension: &str,
    handle: &Handle,
    out: &Path,
    printed: &Printed,
) -> Result<bool, String> {
    let file = out.join(format!("block.{extension}"));
    std::fs::write(&file, &job.code)
        .map_err(|e| format!("could not write the code to a file: {e}"))?;
    let mut child = quiet(program)
        .args(args)
        .arg(&file)
        .current_dir(&job.folder)
        .env("FOLIO_OUT", out)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| not_found(program, &e))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    handle.hold(child);

    // Both streams into one, as they come.
    let collect = |stream: Option<Box<dyn Read + Send>>| {
        let printed = printed.clone();
        std::thread::spawn(move || {
            let Some(mut stream) = stream else { return };
            let mut chunk = [0u8; 4096];
            while let Ok(read @ 1..) = stream.read(&mut chunk) {
                printed.push(&chunk[..read]);
            }
        })
    };
    let readers = [
        collect(stdout.map(|stream| Box::new(stream) as Box<dyn Read + Send>)),
        collect(stderr.map(|stream| Box::new(stream) as Box<dyn Read + Send>)),
    ];
    for reader in readers {
        let _ = reader.join();
    }
    let status = handle.lock().as_mut().and_then(|child| child.wait().ok());
    let _ = std::fs::remove_file(&file);
    Ok(status.is_some_and(|status| status.success()))
}

/// A path as a shell takes it, in single quotes: with the strokes leaning
/// the way a shell reads them on any system.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Run a block in the note's session of its kind, starting one if there is
/// none. What the block defines is there for the next block of the kind.
fn kept(
    job: &Job,
    kind: Kept,
    programs: &[String],
    session: &Session,
    handle: &Handle,
    out: &Path,
    printed: &Printed,
) -> Result<bool, String> {
    let mut sessions = session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !sessions.contains_key(&kind) {
        let mut problem = format!("no {} to run", kind.name());
        for program in programs {
            let mut start = quiet(program);
            match kind {
                Kept::Python => start
                    .args(["-u", "-c", PYTHON_SESSION])
                    .env("PYTHONIOENCODING", "utf-8")
                    .env("PYTHONUTF8", "1"),
                Kept::Node => start.args(["-e", NODE_SESSION]),
                // It reads what to do a line at a time, as it is sent.
                Kept::Shell => start.args(["--noprofile", "--norc", "-s"]),
            };
            let spawned = start
                .current_dir(&job.folder)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            match spawned {
                Ok(mut child) => {
                    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take())
                    else {
                        continue;
                    };
                    let child = Handle::holding(child);
                    sessions.insert(
                        kind,
                        Running {
                            stdin,
                            stdout: BufReader::new(stdout),
                            child,
                        },
                    );
                    break;
                }
                Err(e) => problem = not_found(program, &e),
            }
        }
        if !sessions.contains_key(&kind) {
            return Err(problem);
        }
    }
    let Some(running) = sessions.get_mut(&kind) else {
        return Err(format!("no {} to run", kind.name()));
    };
    // Stopping the run stops the session: it is the same process.
    let child = running.child.lock().take();
    if let Some(child) = child {
        handle.hold(child);
    }
    let give_back = |running: &mut Running| *running.child.lock() = handle.lock().take();

    let request = match kind {
        // The shell is told to read the block from a file, with nothing to
        // read from but that, and then to say how it went.
        Kept::Shell => {
            let file = out.join("block.sh");
            std::fs::write(&file, &job.code)
                .map_err(|e| format!("could not write the code to a file: {e}"))?;
            format!(
                "export FOLIO_OUT={}; . {} < /dev/null 2>&1; \
                 printf '\\036{{\"ok\": %s}}\\n' $([ $? -eq 0 ] && echo true || echo false)",
                quoted(out),
                quoted(&file)
            )
        }
        _ => serde_json::json!({ "code": job.code, "out": out.to_string_lossy() }).to_string(),
    };
    let sent = writeln!(running.stdin, "{request}").and_then(|()| running.stdin.flush());
    let mut verdict = Vec::new();
    let ended = sent.is_ok()
        && until_mark(&mut running.stdout, printed)
        && running.stdout.read_until(b'\n', &mut verdict).is_ok();
    if !ended {
        // It died or was stopped; the next block starts another.
        if let Some(child) = handle.lock().as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        sessions.remove(&kind);
        printed.push(format!("\n(the {} session ended)", kind.name()).as_bytes());
        return Ok(false);
    }
    give_back(running);
    let ok = serde_json::from_slice::<serde_json::Value>(&verdict)
        .ok()
        .and_then(|verdict| verdict["ok"].as_bool())
        .unwrap_or(false);
    Ok(ok)
}

/// Read what a session prints as far as the mark that ends what a block
/// printed, passing it on as it comes. Whether the mark was come to: it is
/// not if the session ends first.
fn until_mark(from: &mut impl BufRead, printed: &Printed) -> bool {
    loop {
        let chunk = match from.fill_buf() {
            Ok(chunk) if !chunk.is_empty() => chunk,
            _ => return false,
        };
        let mark = chunk.iter().position(|&byte| byte == 0x1e);
        let before = mark.unwrap_or(chunk.len());
        printed.push(&chunk[..before]);
        from.consume(before + usize::from(mark.is_some()));
        if mark.is_some() {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<&str> {
        text.lines().collect()
    }

    #[test]
    fn code_blocks_are_found_with_their_output() {
        let note = "---\ntags: [a]\n---\n# Title\n```python\nprint(1)\nx = 2\n```\n```output\n1\n```\n![output](assets/run-1.png)\n\ntext\n\n``` {r}\nplot(1)\n```\n\n````output\n```\n````\nafter\n```js\n1\n```\n";
        let lines = lines(note);
        let found = blocks(&lines);
        let summary: Vec<_> = found
            .iter()
            .map(|b| (b.language.as_str(), b.open, b.close, b.output))
            .collect();
        assert_eq!(
            summary,
            [
                ("python", 4, 7, Some((8, 11))),
                ("r", 15, 17, Some((19, 21))),
                ("js", 23, 25, None)
            ]
        );
        assert_eq!(found[0].code, "print(1)\nx = 2");

        // A line belongs to the block it is in, or in the output of.
        assert_eq!(block_at(&lines, 5).map(|b| b.open), Some(4));
        assert_eq!(block_at(&lines, 11).map(|b| b.open), Some(4));
        assert_eq!(block_at(&lines, 20).map(|b| b.open), Some(15));
        assert_eq!(block_at(&lines, 13), None);
        assert_eq!(block_at(&lines, 3), None);

        // A block left open is not one.
        assert!(blocks(&["```python", "print(1)"]).is_empty());
    }

    #[test]
    fn a_line_knows_what_code_it_is_in() {
        let note = [
            "---",
            "tags: []",
            "---",
            "text",
            "```python",
            "x = 1",
            "",
            "```",
            "after",
            "~~~js",
            "let y",
        ];
        assert_eq!(language_at(&note, 3), None);
        assert_eq!(language_at(&note, 4), None, "the line that opens it");
        assert_eq!(language_at(&note, 5).as_deref(), Some("python"));
        assert_eq!(language_at(&note, 7).as_deref(), Some("python"));
        assert_eq!(language_at(&note, 8), None);
        // A block that is still being written counts.
        assert_eq!(language_at(&note, 10).as_deref(), Some("js"));
        assert_eq!(language_at(&note, 99).as_deref(), Some("js"));
    }

    #[test]
    fn a_block_can_say_whether_its_output_is_kept() {
        assert_eq!(keeps("```python"), None);
        assert_eq!(keeps("```python nosave"), Some(false));
        assert_eq!(keeps("``` {python save}"), Some(true));
        assert_eq!(keeps("~~~js title=x save=no"), Some(false));
        assert_eq!(keeps("```save"), None, "that is a language, of sorts");
        let note = ["```python nosave", "1", "```", "", "```r", "2", "```"];
        let found = blocks(&note);
        assert_eq!(
            (found[0].language.as_str(), found[0].keep, found[1].keep),
            ("python", Some(false), None)
        );

        // Saying so on the line that opens the block, once.
        assert_eq!(fence_with("```python", false), "```python nosave");
        assert_eq!(fence_with("```python nosave", true), "```python save");
        assert_eq!(
            fence_with("  ````python title=x save=no", false),
            "  ````python title=x nosave"
        );

        // What is written under a block can be read back.
        let note = [
            "```python",
            "plot()",
            "```",
            "````output",
            "a",
            "```",
            "b",
            "````",
            "![output](assets/run-1.png)",
            "![output](<my assets/run 2.png>)",
            "after",
        ];
        let block = &blocks(&note)[0];
        assert_eq!(block.output, Some((3, 9)));
        assert_eq!(
            written_output(&note, block),
            (
                "a\n```\nb".to_owned(),
                vec![
                    "assets/run-1.png".to_owned(),
                    "my assets/run 2.png".to_owned()
                ]
            )
        );
    }

    #[test]
    fn output_is_written_so_that_it_reads_back_as_output() {
        assert_eq!(output_text("", &[]), "");
        assert_eq!(output_text("42", &[]), "```output\n42\n```");
        assert_eq!(
            output_text("a\nb", &["assets/x.png".into(), "my assets/y.png".into()]),
            "```output\na\nb\n```\n![output](assets/x.png)\n![output](<my assets/y.png>)"
        );
        // Output with a fence of its own is fenced with a longer one.
        let fenced = output_text("```\ncode\n```", &[]);
        assert!(
            fenced.starts_with("````output\n") && fenced.ends_with("\n````"),
            "{fenced}"
        );

        // And put under a block, it is found as that block's output.
        let note = format!("```python\nx\n```\n{fenced}\n![output](a.png)\nend");
        let lines = lines(&note);
        assert_eq!(blocks(&lines)[0].output, Some((3, 8)));
    }

    #[test]
    fn a_page_is_linked_under_the_output_and_read_back() {
        // With no page there is nothing more than there was.
        assert_eq!(output_with_page("42", &[], None), output_text("42", &[]));
        assert_eq!(
            output_with_page("a table", &["a/x.png".into()], Some("a/run-1.html")),
            "```output\na table\n```\n![output](a/x.png)\n[output](a/run-1.html)"
        );
        assert_eq!(
            output_with_page("", &[], Some("my assets/p.html")),
            "[output](<my assets/p.html>)"
        );

        // The link is part of the block's output, and says where the page
        // is; a link further down is the note's own.
        let note = [
            "```python",
            "table",
            "```",
            "```output",
            "a table",
            "```",
            "[output](../assets/run-1.html)",
            "",
            "[output](not/this.html)",
        ];
        let block = &blocks(&note)[0];
        assert_eq!(block.output, Some((3, 6)));
        assert_eq!(
            written_page(&note, block).as_deref(),
            Some("../assets/run-1.html")
        );
        assert_eq!(
            written_output(&note, block),
            ("a table".to_owned(), Vec::new())
        );
        let spaced = ["```r", "x", "```", "[output](<my assets/p.html>)"];
        let block = &blocks(&spaced)[0];
        assert_eq!(block.output, Some((3, 3)));
        assert_eq!(
            written_page(&spaced, block).as_deref(),
            Some("my assets/p.html")
        );
        let plain = ["```python", "1", "```", "```output", "1", "```"];
        assert_eq!(written_page(&plain, &blocks(&plain)[0]), None);

        // What is linked there is a page only if it is one: anything else
        // (a program, in a note that came from someone else) is not what a
        // run left, and is not to be handed to the system to open.
        for linked in [
            "tools/setup.bat",
            "a.exe",
            "page.html.lnk",
            "page.html.",
            "page",
        ] {
            let link = format!("[output]({linked})");
            let note = ["```r", "x", "```", link.as_str()];
            assert_eq!(written_page(&note, &blocks(&note)[0]), None, "{linked}");
            assert!(!is_page(linked), "{linked}");
        }
        assert!(is_page("a/run-1.html") && is_page("A/OLD.HTM"));
    }

    #[test]
    fn what_is_running_is_asked_to_leave_off_before_it_is_stopped() {
        // With nothing running there is nothing to ask, and nothing to stop.
        let handle = Handle::default();
        assert!(!handle.interrupt() && !handle.stop());
        assert!(handle.exited() && !handle.asked_to_leave_off());
        // What can leave off is asked to, and is not stopped for it.
        handle.can_leave_off();
        assert!(handle.interrupt());
        assert!(handle.asked_to_leave_off());
        // Asked a second time, it is stopped instead: and here there is
        // nothing to stop.
        assert!(!handle.interrupt());

        // A run that is stopped before its process has been started is
        // stopped when it is: the process is ended as it is taken.
        let (program, args): (&str, &[&str]) = match cfg!(windows) {
            true => ("ping", &["-n", "60", "127.0.0.1"]),
            false => ("sleep", &["60"]),
        };
        let long = || quiet(program).args(args).stdout(Stdio::null()).spawn();
        let Ok(child) = long() else { return };
        let handle = Handle::default();
        handle.hold(child);
        assert!(!handle.exited(), "left to run until it is stopped");
        assert!(handle.stop());
        let ended = |handle: &Handle| {
            let until = Instant::now() + Duration::from_secs(10);
            while !handle.exited() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            handle.exited()
        };
        assert!(ended(&handle));
        let (early, child) = (Handle::default(), long().unwrap());
        assert!(!early.stop(), "there is nothing to stop yet");
        early.hold(child);
        assert!(ended(&early), "it ran on, though the run had been stopped");

        // Kernels are not looked for when they are not wanted, nor for a
        // language the user has named a command for.
        let none = BTreeMap::new();
        assert_eq!(runner("python", &none, false), runner_for("python", &none));
        let own = BTreeMap::from([("python".to_owned(), "python3.12".to_owned())]);
        assert_eq!(
            runner("python", &own, true),
            Some(Runner::Python(vec!["python3.12".into()]))
        );
        assert_eq!(runner("", &none, true), None);
    }

    #[test]
    fn what_was_printed_is_tidied() {
        assert_eq!(tidy(b"plain\r\ntext\n\n\n"), "plain\ntext");
        assert_eq!(
            tidy(b"\x1b[31mred\x1b[0m and \x1b]0;title\x07done"),
            "red and done"
        );
        assert_eq!(tidy(b"10%\r50%\r100%\nfinished  \n"), "100%\nfinished");
        let long: String = (0..500).map(|n| format!("line {n}\n")).collect();
        let kept = tidy(long.as_bytes());
        assert_eq!(kept.lines().count(), MOST_LINES + 1);
        assert!(kept.starts_with("line 0\n") && kept.ends_with("line 499"));
        assert!(kept.contains("... 300 more lines ..."));
    }

    #[test]
    fn what_is_printed_can_be_read_while_more_is_coming() {
        let printed = Printed::default();
        assert_eq!((printed.version(), printed.text()), (0, String::new()));
        // A line is shown as far as it has got.
        printed.push(b"one\ntw");
        assert_eq!(printed.text(), "one\ntw");
        assert_eq!(printed.version(), 1);
        // Empty lines are kept once something comes after them.
        printed.push(b"o\r\n\n\n");
        assert_eq!(printed.text(), "one\ntwo");
        printed.push(b"three");
        assert_eq!(printed.text(), "one\ntwo\n\n\nthree");
        // A progress bar is where it has got to, and colours are left out.
        printed.push(b"\n10%\r50%");
        assert!(printed.text().ends_with("three\n50%"));
        printed.push(b"\r");
        assert!(printed.text().ends_with("three\n50%"));
        printed.push(b"100%\r\n\x1b[31mred");
        assert!(printed.text().ends_with("three\n100%\nred"));
        printed.push(b"\x1b[0m\n");
        assert!(printed.text().ends_with("three\n100%\nred"));
        // Half a character waits for the other half.
        printed.push(b"caf\xc3");
        assert!(printed.text().ends_with("\ncaf"));
        printed.push(b"\xa9");
        assert!(printed.text().ends_with("\ncaf\u{e9}"));
        assert_eq!(printed.text(), tidy(&printed.raw()));

        // In whatever pieces it comes, it is what the whole of it would be
        // tidied to: no more lines are kept than a finished run keeps.
        let lines: String = (0..500).map(|n| format!("line {n}\r\n")).collect();
        let all = format!("{lines}\n\n\x1b[1mthe end\x1b[0m  ");
        for size in [1, 7, 4096] {
            let printed = Printed::default();
            for piece in all.as_bytes().chunks(size) {
                printed.push(piece);
            }
            assert_eq!(printed.text(), tidy(all.as_bytes()));
            assert_eq!(printed.text().lines().count(), MOST_LINES + 1);
            assert_eq!(printed.raw(), all.as_bytes());
        }

        // It can be cleared, to start again.
        printed.clear();
        assert_eq!((printed.text(), printed.raw()), (String::new(), Vec::new()));
        printed.push(b"again");
        assert_eq!(printed.text(), "again");
    }

    #[test]
    fn a_great_deal_printed_wakes_the_window_only_now_and_then() {
        let woken = Arc::new(AtomicU64::new(0));
        let count = woken.clone();
        let printed = Printed::new(Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }));
        let started = Instant::now();
        let mut lines = 0;
        while started.elapsed() < WAKE_EVERY * 4 {
            printed.push(b"a line\n");
            lines += 1;
        }
        let during = woken.load(Ordering::Relaxed);
        // At once for the first of it, and then every so often.
        assert!(lines > 100, "{lines}");
        assert!((2..=6).contains(&during), "woken {during} times");
        // The last of it is woken for too, a little later.
        let (seen, before) = (printed.version(), during);
        std::thread::sleep(WAKE_EVERY * 3);
        let after = woken.load(Ordering::Relaxed);
        assert!(after <= before + 1 && after >= 2, "woken {after} times");
        assert_eq!(printed.version(), seen);
        // After a quiet while, the next line wakes it at once.
        printed.push(b"another\n");
        assert_eq!(woken.load(Ordering::Relaxed), after + 1);
    }

    #[test]
    fn languages_have_runners_and_the_user_can_choose_others() {
        let none = BTreeMap::new();
        assert!(matches!(
            runner_for("python", &none),
            Some(Runner::Python(_))
        ));
        assert_eq!(
            runner_for("js", &none),
            Some(Runner::Node(vec!["node".into()]))
        );
        assert_eq!(
            runner_for("bash", &none),
            Some(Runner::Shell(vec!["bash".into()]))
        );
        assert!(
            matches!(runner_for("ruby", &none), Some(Runner::Command { program, .. }) if program == "ruby")
        );
        assert_eq!(runner_for("output", &none), None);
        assert_eq!(runner_for("typst", &none), None);

        let mut own = BTreeMap::new();
        own.insert("python".to_owned(), "python3.12".to_owned());
        own.insert("cobol".to_owned(), "cobc -x -j".to_owned());
        assert_eq!(
            runner_for("python", &own),
            Some(Runner::Python(vec!["python3.12".into()]))
        );
        assert_eq!(
            runner_for("cobol", &own),
            Some(Runner::Command {
                program: "cobc".into(),
                args: vec!["-x".into(), "-j".into()],
                extension: "cobol".into()
            })
        );
    }
}
