//! A terminal pane: a shell on a pseudo-terminal, and the screen for its
//! output. Separate threads read the output and write the input, so a slow
//! program never blocks the window. `vt100` parses the escape sequences and
//! keeps the screen. This module starts and ends the shell, converts keys to
//! terminal bytes, and returns the screen as styled rows.

use std::{
    io::{Read, Write},
    num::NonZeroU16,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc::{Receiver, Sender, SyncSender, channel, sync_channel},
    },
    time::{Duration, Instant},
};

use folio_editor::{Key, KeyPress};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Number of scrollback rows kept above the screen.
const SCROLLBACK: usize = 3000;

/// Maximum bytes in one read of shell output. A program blocks when `WAITING`
/// pieces wait, so output does not fill memory.
const PIECE: usize = 16 * 1024;
const WAITING: usize = 32;

/// Maximum pieces taken in one pass, so continuous output does not block keys.
const AT_ONCE: usize = 64;

/// Rows and columns of a terminal before the window gives its size.
pub const USUAL_SIZE: (u16, u16) = (24, 80);

/// Time for a shell to exit after a hang-up, for shells that can ignore a
/// hang-up.
const GRACE: Duration = Duration::from_millis(400);

/// Start period in which a failed exit means the shell did not work. A message
/// tells the user, because a closed pane gives no reason.
const AT_ONCE_ENDED: Duration = Duration::from_secs(2);

/// First version number of the next terminal.
static FIRST: AtomicU64 = AtomicU64::new(0);

/// Shell state: alive, or how it ended.
const RUNNING: u8 = 0;
const ENDED: u8 = 1;
const FAILED: u8 = 2;

/// A colour that a program requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Colour {
    /// Default terminal colour, for text or background.
    #[default]
    Usual,
    /// One of the 256 numbered colours: the 16 named colours, a colour cube and
    /// a grey ramp.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Style of a part of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub ink: Colour,
    pub ground: Colour,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    /// True if ink and ground are swapped.
    pub inverse: bool,
}

impl Style {
    /// Returns true if a space in this style draws nothing.
    fn bare(&self) -> bool {
        self.ground == Colour::Usual && !self.inverse && !self.underline
    }
}

/// A part of a row in one style. Each character is one column wide, or the run
/// is one wide or marked character, so character positions are countable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// Start column, and the number of columns covered.
    pub column: u16,
    pub columns: u16,
    pub text: String,
    pub style: Style,
    alone: bool,
}

impl Run {
    /// Returns true if the run is one character that covers all its columns.
    pub fn is_alone(&self) -> bool {
        self.alone
    }
}

/// A terminal key that the editor does not name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Other {
    Insert,
    /// A function key, by its number: F1 is 1.
    Function(u8),
}

/// Answers to the requests of the program to the terminal. The answers go to
/// the program as typed input.
#[derive(Default)]
struct Asked {
    answers: Vec<u8>,
}

impl vt100::Callbacks for Asked {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        mark: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|param| param.first()).copied();
        match (mark, c, first.unwrap_or(0)) {
            // Cursor position report, which the Windows console requests before
            // it starts and waits for.
            (None, 'n', 6) => {
                let (row, column) = screen.cursor_position();
                let _ = write!(self.answers, "\x1b[{};{}R", row + 1, column + 1);
            }
            // Status report: the terminal is OK.
            (None, 'n', 5) => self.answers.extend(b"\x1b[0n"),
            // Device attributes: a VT100-compatible terminal.
            (None, 'c', 0) => self.answers.extend(b"\x1b[?1;2c"),
            (Some(b'>'), 'c', 0) => self.answers.extend(b"\x1b[>0;0;0c"),
            _ => {}
        }
    }
}

/// State that the shell threads and the workspace share.
struct State {
    /// True if the workspace is woken and has not taken the output yet. One
    /// wake covers all output until then.
    woken: AtomicBool,
    ended: AtomicU8,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl State {
    fn wake(&self) {
        if !self.woken.swap(true, Ordering::AcqRel) {
            (self.waker)();
        }
    }

    fn running(&self) -> bool {
        self.ended.load(Ordering::Acquire) == RUNNING
    }
}

/// A started shell and its terminal.
struct Shell {
    master: Box<dyn MasterPty + Send>,
    /// Typed input, on its way to the writer thread.
    typed: Sender<Vec<u8>>,
    /// Printed output, from the reader thread.
    printed: Receiver<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
    state: Arc<State>,
}

impl Shell {
    /// Ends the shell and all programs in its terminal.
    fn end(self) {
        let Shell {
            master,
            typed,
            printed,
            mut killer,
            pid,
            state,
        } = self;
        // Signal the shell only while it runs, because the id of an ended shell
        // can belong to another program.
        if state.running() {
            let _ = killer.kill();
        }
        // No more input, and no more output is needed, but `read` still reads
        // the output to its end.
        drop(typed);
        drop(printed);
        // Close the terminal, which on Windows ends every attached program.
        drop(master);
        // Elsewhere, hang up the whole shell session, and kill a shell that
        // ignores it, with its group.
        if cfg!(unix)
            && let Some(pid) = pid
        {
            let quietly = |program: &str, args: &[&str]| {
                let mut command = crate::run::quiet(program);
                command.args(args).stdin(std::process::Stdio::null());
                command.stdout(std::process::Stdio::null());
                command.stderr(std::process::Stdio::null());
                let _ = command.status();
            };
            quietly("pkill", &["-HUP", "-s", &pid.to_string()]);
            let patience = Instant::now() + GRACE;
            while state.running() && Instant::now() < patience {
                std::thread::sleep(Duration::from_millis(10));
            }
            if state.running() {
                quietly("kill", &["-KILL", "--", &format!("-{pid}")]);
            }
        }
    }
}

/// Reads shell output in pieces until the end of the stream.
fn read(mut from: Box<dyn Read + Send>, printed: &SyncSender<Vec<u8>>, state: &State) {
    let mut piece = vec![0; PIECE];
    let mut wanted = true;
    loop {
        match from.read(&mut piece) {
            Ok(0) => break,
            Ok(count) if wanted => {
                wanted = printed.send(piece[..count].to_vec()).is_ok();
                state.wake();
            }
            // Read unwanted output too, because a console that closes waits
            // until its output is read.
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// Writes typed input as it arrives.
fn write(mut to: Box<dyn Write + Send>, typed: &Receiver<Vec<u8>>) {
    for bytes in typed {
        if to.write_all(&bytes).and_then(|()| to.flush()).is_err() {
            break;
        }
    }
}

/// Waits for the shell to exit, records how it ended and wakes the workspace.
fn wait(mut shell: Box<dyn Child + Send + Sync>, state: &State) {
    let how = match shell.wait() {
        Ok(status) if status.success() => ENDED,
        _ => FAILED,
    };
    state.ended.store(how, Ordering::Release);
    (state.waker)();
}

/// Returns true if a file `program` is in a folder of `PATH`.
fn on_path(program: &str) -> bool {
    let Some(folders) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&folders).any(|folder| folder.join(program).is_file())
}

/// Returns true if `program` exists as a path, or in a folder of `PATH`. On
/// Windows the program extension is optional.
fn there(program: &str, folder: &Path) -> bool {
    let named = Path::new(program);
    if named.components().count() > 1 {
        return folder.join(named).exists();
    }
    let endings: &[&str] = match cfg!(windows) && named.extension().is_none() {
        true => &["", ".exe", ".cmd", ".bat", ".com"],
        false => &[""],
    };
    (endings.iter()).any(|ending| on_path(&format!("{program}{ending}")))
}

/// Returns the default shell command and its arguments, for when the settings
/// give no shell.
fn usual_shell() -> Vec<String> {
    if cfg!(windows) {
        // Use `pwsh.exe` if it is installed, else `powershell.exe`, both
        // without the logo.
        let program = match on_path("pwsh.exe") {
            true => "pwsh.exe",
            false => "powershell.exe",
        };
        vec![program.to_owned(), "-NoLogo".to_owned()]
    } else {
        let named = std::env::var("SHELL").ok();
        let shell = named.filter(|shell| !shell.trim().is_empty());
        vec![shell.unwrap_or_else(|| "/bin/sh".to_owned())]
    }
}

/// A terminal of the application: the shell, its screen, its focus state and
/// its visibility.
pub struct Terminal {
    parser: vt100::Parser<Asked>,
    /// The shell, if any. A screen without a shell is also possible: see
    /// [`Terminal::blank`].
    shell: Option<Shell>,
    /// Name of the shell program, for messages.
    program: String,
    started: Instant,
    /// True if keys go to the shell and not to the note.
    focused: bool,
    /// True if the terminal is hidden. The shell continues to run.
    hidden: bool,
    /// True if the last key was Ctrl-\, which waits for the next key.
    held: bool,
    /// Change counter, increased when there is new output to show.
    version: u64,
}

impl Terminal {
    /// Returns a terminal with no shell and a screen of `rows` by `columns`.
    /// Tests print on it to check the code that draws a terminal.
    pub fn blank(rows: u16, columns: u16) -> Terminal {
        let size = |cells: u16| NonZeroU16::new(cells).unwrap_or(NonZeroU16::MIN);
        Terminal {
            parser: vt100::Parser::new_with_callbacks(
                size(rows),
                size(columns),
                SCROLLBACK,
                Asked::default(),
            ),
            shell: None,
            program: String::new(),
            started: Instant::now(),
            focused: false,
            hidden: false,
            held: false,
            // Each terminal gets a distinct version range, so a layout of a
            // closed terminal does not apply to the next.
            version: FIRST.fetch_add(1 << 32, Ordering::Relaxed),
        }
    }

    /// Starts `shell`, or the default shell if it is empty, in `folder` on a
    /// `rows` by `columns` terminal. Other threads call `waker` one time for
    /// all output until the next [`take`](Self::take).
    pub(crate) fn start(
        shell: &str,
        folder: &Path,
        (rows, columns): (u16, u16),
        waker: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Terminal, String> {
        let mut words = crate::extend::words(shell);
        if words.is_empty() {
            words = usual_shell();
        }
        let program = words.remove(0);
        let failed = |why: anyhow::Error| {
            tracing::warn!("could not start {program}: {why:#}");
            match there(&program, folder) {
                true => format!("folio cannot start {program}"),
                false => format!("folio cannot find {program}. Make sure that it is on the PATH."),
            }
        };
        let mut terminal = Terminal::blank(rows, columns);
        let (rows, columns) = terminal.size();
        let size = PtySize {
            rows,
            cols: columns,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = native_pty_system().openpty(size).map_err(failed)?;
        let reader = pair.master.try_clone_reader().map_err(failed)?;
        let writer = pair.master.take_writer().map_err(failed)?;
        let mut command = CommandBuilder::new(&program);
        command.args(&words);
        command.cwd(folder);
        // Programs read the terminal kind from these variables, but on Windows
        // they query the console.
        if !cfg!(windows) {
            command.env("TERM", "xterm-256color");
        }
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "folio");
        let child = pair.slave.spawn_command(command).map_err(failed)?;
        // Drop the shell's end here, or the reader gets no end-of-file when the
        // shell stops.
        drop(pair.slave);

        let state = Arc::new(State {
            woken: AtomicBool::new(false),
            ended: AtomicU8::new(RUNNING),
            waker,
        });
        let (printed, taken) = sync_channel(WAITING);
        let (typed, written) = channel();
        let (killer, pid) = (child.clone_killer(), child.process_id());
        std::thread::spawn({
            let state = state.clone();
            move || read(reader, &printed, &state)
        });
        std::thread::spawn(move || write(writer, &written));
        std::thread::spawn({
            let state = state.clone();
            move || wait(child, &state)
        });
        terminal.shell = Some(Shell {
            master: pair.master,
            typed,
            printed: taken,
            killer,
            pid,
            state,
        });
        terminal.program = program;
        Ok(terminal)
    }

    /// Returns true if keys go to the shell and not to the note.
    pub fn focused(&self) -> bool {
        self.focused && !self.hidden
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// Returns a counter that increases when there is new output to show.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Returns the screen size as rows and columns.
    pub fn size(&self) -> (u16, u16) {
        let (rows, columns) = self.parser.screen().size();
        (rows.get(), columns.get())
    }

    /// Returns the scrollback offset of the screen from the latest row, in
    /// rows.
    pub fn scrolled_back(&self) -> usize {
        self.parser.screen().scrollback()
    }

    /// Returns the cursor row and column, or `None` if the program hides the
    /// cursor or it is off the screen.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        let screen = self.parser.screen();
        if screen.hide_cursor() {
            return None;
        }
        let (rows, columns) = self.size();
        let (row, column) = screen.cursor_position();
        // Scrollback moves the cursor down by the same number of rows, possibly
        // off the screen.
        let row = usize::from(row) + screen.scrollback();
        (row < usize::from(rows)).then_some((row as u16, column.min(columns - 1)))
    }

    /// Returns one screen row as runs of one style each, without the blank part
    /// at the end of the row.
    pub fn row(&self, row: u16) -> Vec<Run> {
        let screen = self.parser.screen();
        let from = |colour: vt100::Color| match colour {
            vt100::Color::Default => Colour::Usual,
            vt100::Color::Idx(index) => Colour::Indexed(index),
            vt100::Color::Rgb(red, green, blue) => Colour::Rgb(red, green, blue),
        };
        let mut runs: Vec<Run> = Vec::new();
        // `open` is true if the next cell can extend the last run.
        let mut open = false;
        for column in 0..self.size().1 {
            let Some(cell) = screen.cell(row, column) else {
                break;
            };
            // Skip the second half of a two-column character.
            if cell.is_wide_continuation() {
                continue;
            }
            let style = Style {
                ink: from(cell.fgcolor()),
                ground: from(cell.bgcolor()),
                bold: cell.bold(),
                dim: cell.dim(),
                italic: cell.italic(),
                underline: cell.underline(),
                inverse: cell.inverse(),
            };
            let text = match cell.has_contents() {
                true => cell.contents(),
                false => " ",
            };
            let alone = cell.is_wide() || text.chars().count() != 1;
            match runs.last_mut().filter(|last| open && last.style == style) {
                Some(last) if !alone => {
                    last.text.push_str(text);
                    last.columns += 1;
                }
                _ => runs.push(Run {
                    column,
                    columns: 1 + u16::from(cell.is_wide()),
                    text: text.to_owned(),
                    style,
                    alone,
                }),
            }
            open = !alone;
        }
        while let Some(last) = runs.last_mut().filter(|last| last.style.bare()) {
            let kept = last.text.trim_end_matches(' ').len();
            if kept == last.text.len() {
                break;
            }
            last.columns -= (last.text.len() - kept) as u16;
            last.text.truncate(kept);
            if !last.text.is_empty() {
                break;
            }
            runs.pop();
        }
        runs
    }

    /// Returns the screen contents as text, one line per row.
    pub fn text(&self) -> String {
        self.parser.screen().contents()
    }

    /// Prints `bytes` on the screen, as a program in the terminal does.
    pub fn print(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        self.version += 1;
    }

    /// Gives the keys to the shell if `focused` is true, and shows the
    /// terminal. Callers use `Workspace::focus_terminal`, which removes the
    /// keys from all other panes.
    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        self.hidden &= !focused;
        self.held = false;
        self.version += 1;
    }

    /// Hides the terminal. The shell continues to run.
    pub(crate) fn hide(&mut self) {
        (self.hidden, self.focused, self.held) = (true, false, false);
        self.version += 1;
    }

    /// Reads the shell output since the last call and sends the replies to its
    /// terminal queries. Returns true if the shell stopped.
    pub(crate) fn take(&mut self) -> bool {
        let Some(shell) = &self.shell else {
            return false;
        };
        // Reset the flag first, so output from here on wakes the workspace
        // again.
        shell.state.woken.store(false, Ordering::Release);
        let mut pieces = 0;
        while pieces < AT_ONCE
            && let Ok(piece) = shell.printed.try_recv()
        {
            self.parser.process(&piece);
            pieces += 1;
        }
        if pieces > 0 {
            self.version += 1;
        }
        // Output can remain after `AT_ONCE` pieces, so wake again for the next
        // call.
        if pieces == AT_ONCE {
            shell.state.wake();
        }
        let answers = std::mem::take(&mut self.parser.callbacks_mut().answers);
        if !answers.is_empty() {
            let _ = shell.typed.send(answers);
        }
        !shell.state.running()
    }

    /// Returns a message if the shell failed within `AT_ONCE_ENDED` of its
    /// start, else `None`.
    pub(crate) fn parting(&self) -> Option<String> {
        let shell = self.shell.as_ref()?;
        let failed = shell.state.ended.load(Ordering::Acquire) == FAILED;
        (failed && self.started.elapsed() < AT_ONCE_ENDED)
            .then(|| format!("{} stopped immediately after it started", self.program))
    }

    /// Sets the screen to `rows` by `columns` and sends the size to the shell.
    /// Returns true if the size changed.
    pub(crate) fn resize(&mut self, rows: u16, columns: u16) -> bool {
        let (rows, columns) = (rows.max(1), columns.max(1));
        if self.size() == (rows, columns) {
            return false;
        }
        let cells = |cells: u16| NonZeroU16::new(cells).unwrap_or(NonZeroU16::MIN);
        self.parser.set_size(cells(rows), cells(columns));
        if let Some(shell) = &self.shell {
            let _ = shell.master.resize(PtySize {
                rows,
                cols: columns,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
        self.version += 1;
        true
    }

    /// Scrolls the scrollback by `rows`: negative moves up, positive moves down
    /// toward the latest row. On the alternate screen, sends arrow keys to the
    /// program instead.
    pub(crate) fn scroll(&mut self, rows: isize) {
        if rows == 0 {
            return;
        }
        let screen = self.parser.screen_mut();
        if screen.alternate_screen() {
            let arrow = match rows < 0 {
                true => Key::Up,
                false => Key::Down,
            };
            let sent = bytes(KeyPress::plain(arrow), screen.application_cursor());
            return self.send(&sent.repeat(rows.unsigned_abs()));
        }
        let back = screen.scrollback().saturating_add_signed(-rows);
        screen.set_scrollback(back);
        self.version += 1;
    }

    /// Sends a key to the shell, except after Ctrl-\: Ctrl-N returns the keys
    /// to the note, Ctrl-W hides the terminal. Any other key after Ctrl-\ sends
    /// Ctrl-\ first.
    pub(crate) fn key(&mut self, press: KeyPress) {
        let control = |c: char| press.ctrl && !press.alt && press.key == Key::Char(c);
        if std::mem::take(&mut self.held) {
            if control('n') {
                return self.focus(false);
            }
            if control('w') {
                return self.hide();
            }
            self.send(&[0x1c]);
        }
        if control('\\') {
            self.held = true;
            return;
        }
        let application = self.parser.screen().application_cursor();
        self.send(&bytes(press, application));
    }

    /// Sends a key that the editor does not name to the shell.
    pub(crate) fn other_key(&mut self, key: Other, held: (bool, bool, bool)) {
        self.send(&other_bytes(key, held));
    }

    /// Sends text that an input method commits as a whole.
    pub(crate) fn text_input(&mut self, text: &str) {
        self.send(text.as_bytes());
    }

    /// Sends pasted text with each line end as Enter. Marks it as a bracketed
    /// paste if the program requested it.
    pub(crate) fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if !self.parser.screen().bracketed_paste() {
            return self.send(text.as_bytes());
        }
        // Remove Esc, because pasted text must not contain the end marker of
        // the paste.
        let text = text.replace('\x1b', "");
        self.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
    }

    /// Sends `bytes` to the shell and resets the scrollback to the latest row.
    /// A held Ctrl-\ goes first.
    fn send(&mut self, bytes: &[u8]) {
        let waiting: &[u8] = match std::mem::take(&mut self.held) {
            true => &[0x1c],
            false => &[],
        };
        if self.parser.screen().scrollback() > 0 {
            self.parser.screen_mut().set_scrollback(0);
            self.version += 1;
        }
        if let Some(shell) = &self.shell {
            let _ = shell.typed.send([waiting, bytes].concat());
        }
    }

    /// Stops the shell and all processes in it.
    pub(crate) fn end(&mut self) {
        if let Some(shell) = self.shell.take() {
            shell.end();
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.end();
    }
}

/// Returns the xterm modifier parameter: 1, plus 1 for Shift, 2 for Alt and 4
/// for Ctrl.
fn held_with(ctrl: bool, alt: bool, shift: bool) -> u8 {
    1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl)
}

/// Returns the sequence of a key sent as a letter: arrows, Home, End and F1 to
/// F4. `application` is true if the program requested application keys.
fn lettered(letter: char, held: u8, application: bool) -> String {
    match (held, application) {
        (1, true) => format!("\x1bO{letter}"),
        (1, false) => format!("\x1b[{letter}"),
        _ => format!("\x1b[1;{held}{letter}"),
    }
}

/// Returns the sequence of a key sent as a number: Insert, Delete, Page Up,
/// Page Down, and F5 and above.
fn numbered(number: u8, held: u8) -> String {
    match held {
        1 => format!("\x1b[{number}~"),
        _ => format!("\x1b[{number};{held}~"),
    }
}

/// Returns the bytes that a key sends to a terminal program, as xterm sends
/// them. `application` is true if the program requested application arrow keys,
/// as full-screen programs do.
pub fn bytes(press: KeyPress, application: bool) -> Vec<u8> {
    let KeyPress {
        key,
        ctrl,
        alt,
        shift,
    } = press;
    let held = held_with(ctrl, alt, shift);
    // Alt with a character key sends Esc before the character.
    let after_esc = |sent: &[u8]| match alt {
        true => [b"\x1b", sent].concat(),
        false => sent.to_vec(),
    };
    let named = match key {
        Key::Char(c) => {
            let mut utf8 = [0; 4];
            // Ctrl with a letter sends its control character, and a few other
            // keys map to the other control codes.
            let control = match c {
                _ if !ctrl => None,
                'a'..='z' => Some(c as u8 - b'a' + 1),
                'A'..='Z' => Some(c as u8 - b'A' + 1),
                ' ' | '@' | '2' => Some(0),
                '[' | '3' => Some(0x1b),
                '\\' | '4' => Some(0x1c),
                ']' | '5' => Some(0x1d),
                '^' | '6' => Some(0x1e),
                '_' | '-' | '/' | '7' => Some(0x1f),
                '?' | '8' => Some(0x7f),
                _ => None,
            };
            return match control {
                Some(control) => after_esc(&[control]),
                None => after_esc(c.encode_utf8(&mut utf8).as_bytes()),
            };
        }
        Key::Enter => return after_esc(b"\r"),
        Key::Esc => return after_esc(b"\x1b"),
        Key::Backspace if ctrl => return after_esc(b"\x08"),
        Key::Backspace => return after_esc(b"\x7f"),
        Key::Tab if shift => "\x1b[Z".to_owned(),
        Key::Tab => return after_esc(b"\t"),
        Key::Up => lettered('A', held, application),
        Key::Down => lettered('B', held, application),
        Key::Right => lettered('C', held, application),
        Key::Left => lettered('D', held, application),
        Key::Home => lettered('H', held, application),
        Key::End => lettered('F', held, application),
        Key::Delete => numbered(3, held),
        Key::PageUp => numbered(5, held),
        Key::PageDown => numbered(6, held),
    };
    named.into_bytes()
}

/// Returns the bytes of a key that the editor does not name, with the Ctrl, Alt
/// and Shift states.
pub fn other_bytes(key: Other, (ctrl, alt, shift): (bool, bool, bool)) -> Vec<u8> {
    let held = held_with(ctrl, alt, shift);
    let sent = match key {
        Other::Insert => numbered(2, held),
        Other::Function(number @ 1..=4) => {
            let letter = char::from(b'P' + number - 1);
            lettered(letter, held, true)
        }
        // The xterm codes for F5 to F12 have gaps for keys that no longer
        // exist.
        Other::Function(number @ 5..=12) => {
            let codes = [15, 17, 18, 19, 20, 21, 23, 24];
            numbered(codes[usize::from(number) - 5], held)
        }
        Other::Function(_) => String::new(),
    };
    sent.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(notation: &str, application: bool) -> String {
        let presses = folio_editor::parse_keys(notation);
        let all: Vec<u8> = (presses.into_iter())
            .flat_map(|press| bytes(press, application))
            .collect();
        String::from_utf8(all).unwrap()
    }

    #[test]
    fn keys_are_sent_as_a_terminal_sends_them() {
        assert_eq!(sent("ls -la", false), "ls -la");
        assert_eq!(sent("\u{e9}\u{4e2d}", false), "\u{e9}\u{4e2d}");
        assert_eq!(sent("<CR>", false), "\r");
        assert_eq!(sent("<BS>", false), "\x7f");
        assert_eq!(sent("<Tab><S-Tab><Esc>", false), "\t\x1b[Z\x1b");
        assert_eq!(sent("<C-c><C-d><C-w><C-Z>", false), "\x03\x04\x17\x1a");
        assert_eq!(sent("<C-Space><C-[><C-\\><C-]>", false), "\0\x1b\x1c\x1d");
        assert_eq!(sent("<C-_><C-?>", false), "\x1f\x7f");
        assert_eq!(sent("<A-b><A-BS><A-CR>", false), "\x1bb\x1b\x7f\x1b\r");
        assert_eq!(sent("<C-A-x>", false), "\x1b\x18");
    }

    #[test]
    fn arrows_and_their_kind_are_sent_in_the_form_the_program_asked_for() {
        assert_eq!(
            sent("<Up><Down><Right><Left>", false),
            "\x1b[A\x1b[B\x1b[C\x1b[D"
        );
        assert_eq!(sent("<Home><End>", false), "\x1b[H\x1b[F");
        assert_eq!(
            sent("<PageUp><PageDown><Del>", false),
            "\x1b[5~\x1b[6~\x1b[3~"
        );
        assert_eq!(sent("<Up><Left><Home>", true), "\x1bOA\x1bOD\x1bOH");
        assert_eq!(sent("<Del>", true), "\x1b[3~");
        assert_eq!(
            sent("<C-Right><S-Up><A-Left>", false),
            "\x1b[1;5C\x1b[1;2A\x1b[1;3D"
        );
        assert_eq!(sent("<C-Right>", true), "\x1b[1;5C");
        assert_eq!(sent("<C-Del><C-S-PageUp>", false), "\x1b[3;5~\x1b[5;6~");
    }

    #[test]
    fn keys_the_editor_has_no_name_for_are_sent_too() {
        let none = (false, false, false);
        let sent = |key, held| String::from_utf8(other_bytes(key, held)).unwrap();
        assert_eq!(sent(Other::Insert, none), "\x1b[2~");
        assert_eq!(sent(Other::Function(1), none), "\x1bOP");
        assert_eq!(sent(Other::Function(4), none), "\x1bOS");
        assert_eq!(sent(Other::Function(5), none), "\x1b[15~");
        assert_eq!(sent(Other::Function(6), none), "\x1b[17~");
        assert_eq!(sent(Other::Function(10), none), "\x1b[21~");
        assert_eq!(sent(Other::Function(12), none), "\x1b[24~");
        assert_eq!(sent(Other::Function(2), (false, false, true)), "\x1b[1;2Q");
        assert_eq!(sent(Other::Function(5), (true, false, false)), "\x1b[15;5~");
        assert_eq!(sent(Other::Function(40), none), "");
    }

    #[test]
    fn a_row_is_given_as_stretches_each_in_one_style() {
        let mut terminal = Terminal::blank(4, 20);
        terminal.print(b"plain \x1b[1;31mred\x1b[0m \x1b[4;48;5;22mlined\x1b[0m\r\n");
        terminal.print("\u{4e2d}a\x1b[7m \x1b[0m   \r\n".as_bytes());
        terminal.print(b"\x1b[38;2;1;2;3mexact\x1b[0m   ");

        let row = terminal.row(0);
        let texts: Vec<&str> = row.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(texts, ["plain ", "red", " ", "lined"]);
        assert_eq!((row[1].column, row[1].columns), (6, 3));
        assert_eq!(row[1].style.ink, Colour::Indexed(1));
        assert!(row[1].style.bold && !row[0].style.bold);
        assert_eq!(row[3].style.ground, Colour::Indexed(22));
        assert!(row[3].style.underline);

        let row = terminal.row(1);
        let spans: Vec<(&str, u16, u16)> = row
            .iter()
            .map(|run| (run.text.as_str(), run.column, run.columns))
            .collect();
        assert_eq!(spans, [("\u{4e2d}", 0, 2), ("a", 2, 1), (" ", 3, 1)]);
        assert!(row[2].style.inverse);

        let row = terminal.row(2);
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].style.ink, Colour::Rgb(1, 2, 3));
        assert!(terminal.row(3).is_empty());
        assert_eq!(terminal.cursor(), Some((2, 8)));
    }

    #[test]
    fn what_a_program_asks_of_the_terminal_is_answered() {
        let mut terminal = Terminal::blank(4, 20);
        terminal.print(b"ab\r\ncd\x1b[6n\x1b[5n\x1b[c\x1b[>c");
        let answers = std::mem::take(&mut terminal.parser.callbacks_mut().answers);
        assert_eq!(
            String::from_utf8(answers).unwrap(),
            "\x1b[2;3R\x1b[0n\x1b[?1;2c\x1b[>0;0;0c"
        );
    }

    #[test]
    fn what_has_gone_off_the_top_is_scrolled_back_to() {
        let mut terminal = Terminal::blank(3, 10);
        for line in 1..=8 {
            terminal.print(format!("line {line}\r\n").as_bytes());
        }
        assert_eq!(terminal.row(0)[0].text, "line 7");
        terminal.scroll(-2);
        assert_eq!(terminal.scrolled_back(), 2);
        assert_eq!(terminal.row(0)[0].text, "line 5");
        assert_eq!(terminal.cursor(), None);
        terminal.scroll(-100);
        assert_eq!(terminal.row(0)[0].text, "line 1");
        terminal.scroll(100);
        assert_eq!(terminal.scrolled_back(), 0);
        terminal.scroll(-3);
        terminal.key(KeyPress::plain(Key::Char('x')));
        assert_eq!(terminal.scrolled_back(), 0);
        assert_eq!(terminal.cursor(), Some((2, 0)));
    }

    #[test]
    fn the_keys_are_given_back_and_the_pane_put_away_after_ctrl_backslash() {
        let mut terminal = Terminal::blank(3, 10);
        terminal.focus(true);
        terminal.key(KeyPress::ctrl('n'));
        assert!(terminal.focused(), "by itself Ctrl-N is the shell's");
        terminal.key(KeyPress::ctrl('\\'));
        terminal.key(KeyPress::ctrl('n'));
        assert!(!terminal.focused() && !terminal.hidden());
        terminal.focus(true);
        terminal.key(KeyPress::ctrl('\\'));
        terminal.key(KeyPress::plain(Key::Char('n')));
        assert!(terminal.focused(), "anything else is typed");
        terminal.key(KeyPress::ctrl('\\'));
        terminal.key(KeyPress::ctrl('w'));
        assert!(terminal.hidden() && !terminal.focused());
        terminal.focus(true);
        assert!(terminal.focused() && !terminal.hidden());
    }
}
