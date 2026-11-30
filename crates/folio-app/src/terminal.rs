//! A terminal in a pane of the window: a shell on a pseudo-terminal, and the
//! screen that what it prints is drawn on.
//!
//! The shell is a program of its own, started in the vault's folder. What it
//! prints is read on a thread of its own and handed over when the workspace
//! is next pumped; what is typed is written by another, so that a program
//! that is slow to read never holds the window up. What the escape sequences
//! mean is `vt100`'s to know: it keeps the screen. This module starts and
//! ends the shell, turns keys into the bytes a terminal sends for them, and
//! gives the screen out as rows of styled text for a frontend to draw.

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

/// How many rows that have gone off the top of the screen are kept, to be
/// scrolled back through.
const SCROLLBACK: usize = 3000;

/// The most that is read of what the shell prints at once, and how many
/// such pieces may wait to be taken in. A program that prints faster than
/// the window takes it in waits, as it would on any terminal, rather than
/// filling memory with what nobody has yet seen.
const PIECE: usize = 16 * 1024;
const WAITING: usize = 32;

/// The most pieces taken in at one go: a program that never stops printing
/// does not keep the window from its keys.
const AT_ONCE: usize = 64;

/// The rows and columns of a terminal before a window has said what there
/// is room for.
pub const USUAL_SIZE: (u16, u16) = (24, 80);

/// How long a shell that has been hung up on is given to go by itself,
/// where hanging up is a thing that can be ignored.
const GRACE: Duration = Duration::from_millis(400);

/// A shell that ends this soon after it started, and badly, never worked:
/// that is said, since the pane closing by itself says nothing.
const AT_ONCE_ENDED: Duration = Duration::from_secs(2);

/// Where the next terminal's versions start.
static FIRST: AtomicU64 = AtomicU64::new(0);

/// How a shell is: running, or how it ended.
const RUNNING: u8 = 0;
const ENDED: u8 = 1;
const FAILED: u8 = 2;

/// A colour a program asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Colour {
    /// The terminal's own: its text, or its ground.
    #[default]
    Usual,
    /// One of the 256 that are known by number: the sixteen that have
    /// names, a cube of colours, and a run of greys.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// How a stretch of a row is to be drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub ink: Colour,
    pub ground: Colour,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    /// Ink and ground the other way round.
    pub inverse: bool,
}

impl Style {
    /// Whether a space in this style is nothing to draw.
    fn bare(&self) -> bool {
        self.ground == Colour::Usual && !self.inverse && !self.underline
    }
}

/// A stretch of a row that is all in one style.
///
/// Either every character of it is one column wide, or it is a single
/// character by itself: one that is two columns wide, or one with marks on
/// it. So where each character goes can be counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// The column it starts at, and how many columns it covers.
    pub column: u16,
    pub columns: u16,
    pub text: String,
    pub style: Style,
    alone: bool,
}

impl Run {
    /// Whether it is a single character by itself, with all of the
    /// stretch's columns to itself, rather than characters of a column
    /// each.
    pub fn is_alone(&self) -> bool {
        self.alone
    }
}

/// A key that a terminal has and the editor has no name for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Other {
    Insert,
    /// A function key, by its number: F1 is 1.
    Function(u8),
}

/// What the program in a terminal asked of the terminal itself, answered:
/// the answers are sent to it as if they had been typed.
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
            // Where the cursor is. (The console of Windows asks before it
            // starts anything, and waits to be told.)
            (None, 'n', 6) => {
                let (row, column) = screen.cursor_position();
                let _ = write!(self.answers, "\x1b[{};{}R", row + 1, column + 1);
            }
            // Whether the terminal is well: it is.
            (None, 'n', 5) => self.answers.extend(b"\x1b[0n"),
            // What kind of terminal it is: one that does what a VT100 does.
            (None, 'c', 0) => self.answers.extend(b"\x1b[?1;2c"),
            (Some(b'>'), 'c', 0) => self.answers.extend(b"\x1b[>0;0;0c"),
            _ => {}
        }
    }
}

/// What the threads of a shell and the workspace have between them.
struct State {
    /// Whether the workspace has been woken and has yet to take in what
    /// there is: it is woken once for however much is printed meanwhile.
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

/// A shell that has been started, and the terminal it is in.
struct Shell {
    master: Box<dyn MasterPty + Send>,
    /// What is typed, on its way to the thread that writes it.
    typed: Sender<Vec<u8>>,
    /// What was printed, from the thread that reads it.
    printed: Receiver<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
    state: Arc<State>,
}

impl Shell {
    /// End the shell, and whatever is running in the terminal with it.
    fn end(self) {
        let Shell {
            master,
            typed,
            printed,
            mut killer,
            pid,
            state,
        } = self;
        // The shell is told to go: hung up on, which a shell passes on to
        // what it started; on Windows, where there is no such thing, ended.
        // (One that has gone already has a number that may be another
        // program's by now.)
        if state.running() {
            let _ = killer.kill();
        }
        // Nothing more is typed, and what is printed is no longer wanted.
        // (It is still read, to its end: see `read`.)
        drop(typed);
        drop(printed);
        // The terminal is closed. On Windows that ends every program that
        // was attached to it.
        drop(master);
        // Elsewhere, what the shell had running is in a session that the
        // shell was the first of, and known by its number: all of it is
        // hung up on, whether the shell is still there to pass that on or
        // went before what it had started. And a shell that takes no
        // notice of being hung up on is ended all the same, with what is
        // in its group.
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

/// Read what the shell prints, a piece at a time, until there is no more.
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
            // Nobody wants it any more, and it is read all the same: a
            // console that is being closed waits for what it has written
            // to be read before it goes.
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// Write what is typed, as it comes.
fn write(mut to: Box<dyn Write + Send>, typed: &Receiver<Vec<u8>>) {
    for bytes in typed {
        if to.write_all(&bytes).and_then(|()| to.flush()).is_err() {
            break;
        }
    }
}

/// Wait for the shell to end, and say that it has.
fn wait(mut shell: Box<dyn Child + Send + Sync>, state: &State) {
    let how = match shell.wait() {
        Ok(status) if status.success() => ENDED,
        _ => FAILED,
    };
    state.ended.store(how, Ordering::Release);
    (state.waker)();
}

/// Whether a file by this name is in one of the folders that programs are
/// looked for in.
fn on_path(program: &str) -> bool {
    let Some(folders) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&folders).any(|folder| folder.join(program).is_file())
}

/// Whether there is a program by this name to start: where it says, or in
/// one of the folders programs are looked for in (on Windows, with or
/// without the ending that programs have there).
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

/// The shell to start where the settings name none, and what it is given.
fn usual_shell() -> Vec<String> {
    if cfg!(windows) {
        // The PowerShell of now if it is installed, and otherwise the one
        // that comes with Windows; either without its greeting.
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

/// A terminal as the application holds it: the shell, the screen that what
/// it prints is drawn on, whether it has the keys, and whether it is in
/// sight.
pub struct Terminal {
    parser: vt100::Parser<Asked>,
    /// The shell, where there is one. (A screen can be printed on by hand,
    /// with no shell: see [`Terminal::blank`].)
    shell: Option<Shell>,
    /// The program that the shell is, for when something is said of it.
    program: String,
    started: Instant,
    /// Whether the keys go to the shell, rather than to the note.
    focused: bool,
    /// Put out of sight for now; the shell goes on running.
    hidden: bool,
    /// Whether Ctrl-\ was the last key: the next one says what was meant.
    held: bool,
    /// Goes up whenever there is something new to show.
    version: u64,
}

impl Terminal {
    /// A terminal with no shell in it: a screen of so many rows and columns
    /// to be printed on by hand, for what draws one to be checked with.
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
            // (One terminal's is never another's: what was laid out for
            // one that has closed is not taken for the next one's.)
            version: FIRST.fetch_add(1 << 32, Ordering::Relaxed),
        }
    }

    /// Start a shell in `folder`, on a terminal of so many rows and
    /// columns. `shell` is the command for it, or nothing for the usual
    /// one. `waker` is called, from other threads, when there is something
    /// to [`take`](Self::take); however much is printed, once until it is
    /// taken. A shell that cannot be started gives what to say of it.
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
                true => format!("Could not start {program}"),
                false => format!("{program} was not found: is it on the PATH?"),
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
        // What runs in it is told what kind of terminal it is in. (On
        // Windows the console stands between, and is what programs ask.)
        if !cfg!(windows) {
            command.env("TERM", "xterm-256color");
        }
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "folio");
        let child = pair.slave.spawn_command(command).map_err(failed)?;
        // The shell has its end of the terminal, and that end is not kept
        // here: while it was, the shell's going would not be the end of
        // what there is to read, nor would closing this end close it.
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

    /// Whether the keys go to the shell, rather than to the note.
    pub fn focused(&self) -> bool {
        self.focused && !self.hidden
    }

    /// Whether it is out of sight.
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// Goes up whenever there is something new to show.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// How many rows and columns the screen has.
    pub fn size(&self) -> (u16, u16) {
        let (rows, columns) = self.parser.screen().size();
        (rows.get(), columns.get())
    }

    /// How many rows back from the latest the screen is showing.
    pub fn scrolled_back(&self) -> usize {
        self.parser.screen().scrollback()
    }

    /// Where the cursor is, if the program is showing one and it is in
    /// sight: its row and its column.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        let screen = self.parser.screen();
        if screen.hide_cursor() {
            return None;
        }
        let (rows, columns) = self.size();
        let (row, column) = screen.cursor_position();
        // Scrolled back, it is that many rows further down, or gone.
        let row = usize::from(row) + screen.scrollback();
        (row < usize::from(rows)).then_some((row as u16, column.min(columns - 1)))
    }

    /// A row of the screen, as stretches that are each in one style. What
    /// is blank to the end of the row is left off.
    pub fn row(&self, row: u16) -> Vec<Run> {
        let screen = self.parser.screen();
        let from = |colour: vt100::Color| match colour {
            vt100::Color::Default => Colour::Usual,
            vt100::Color::Idx(index) => Colour::Indexed(index),
            vt100::Color::Rgb(red, green, blue) => Colour::Rgb(red, green, blue),
        };
        let mut runs: Vec<Run> = Vec::new();
        // Whether the last stretch is one that more can be added to.
        let mut open = false;
        for column in 0..self.size().1 {
            let Some(cell) = screen.cell(row, column) else {
                break;
            };
            // (The second half of a character that is two columns wide.)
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

    /// What the screen holds, as text: a line to a row.
    pub fn text(&self) -> String {
        self.parser.screen().contents()
    }

    /// Print on the screen, as a program in the terminal would.
    pub fn print(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        self.version += 1;
    }

    /// Have the keys go to the shell, or not. One that is given the keys is
    /// in sight. (A window asks the workspace, which sees to it that nothing
    /// else has them: see `Workspace::focus_terminal`.)
    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        self.hidden &= !focused;
        self.held = false;
        self.version += 1;
    }

    /// Put it out of sight. The shell goes on running.
    pub(crate) fn hide(&mut self) {
        (self.hidden, self.focused, self.held) = (true, false, false);
        self.version += 1;
    }

    /// Take in what the shell has printed since the last call, and answer
    /// what it asked of the terminal. Returns whether the shell has ended.
    pub(crate) fn take(&mut self) -> bool {
        let Some(shell) = &self.shell else {
            return false;
        };
        // (Woken again for whatever is printed from here on.)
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
        // There may be more: it is taken the next time round.
        if pieces == AT_ONCE {
            shell.state.wake();
        }
        let answers = std::mem::take(&mut self.parser.callbacks_mut().answers);
        if !answers.is_empty() {
            let _ = shell.typed.send(answers);
        }
        !shell.state.running()
    }

    /// What there is to say of a shell that has ended: nothing, unless it
    /// ended badly as soon as it started, which is a shell that never
    /// worked rather than one that was left.
    pub(crate) fn parting(&self) -> Option<String> {
        let shell = self.shell.as_ref()?;
        let failed = shell.state.ended.load(Ordering::Acquire) == FAILED;
        (failed && self.started.elapsed() < AT_ONCE_ENDED)
            .then(|| format!("{} ended as soon as it started", self.program))
    }

    /// Have the screen be so many rows and columns, and tell the shell.
    /// Returns whether that is a change.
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

    /// Go back through what has gone off the top of the screen, by so many
    /// rows: up it for a number below nothing, and down again to the
    /// latest. A program that has the whole screen has nothing above it,
    /// and is sent the arrow keys instead, as other terminals send them.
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

    /// A key, while the terminal has the keys. Every key is the shell's,
    /// but that Ctrl-\ waits for the next: then Ctrl-N gives the keys back
    /// to the note, as it leaves terminal mode in Neovim, and Ctrl-W puts
    /// the terminal out of sight, as it does an agent's panel. Before
    /// anything else, Ctrl-\ is the shell's after all.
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

    /// A key that the editor has no name for.
    pub(crate) fn other_key(&mut self, key: Other, held: (bool, bool, bool)) {
        self.send(&other_bytes(key, held));
    }

    /// Text that arrives whole, as an input method commits it.
    pub(crate) fn text_input(&mut self, text: &str) {
        self.send(text.as_bytes());
    }

    /// What has been copied, put in as if typed: its lines ended as Enter
    /// ends them, and marked as pasted for a program that asked to be told
    /// (so that it is not taken for commands, line by line).
    pub(crate) fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if !self.parser.screen().bracketed_paste() {
            return self.send(text.as_bytes());
        }
        // (Nothing pasted can say where the paste ends.)
        let text = text.replace('\x1b', "");
        self.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
    }

    /// Send the shell bytes, as typing does. Typing goes back to the
    /// latest of what is on the screen; and a Ctrl-\ that was waiting to
    /// see what came next goes first.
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

    /// End the shell, and whatever is running in it.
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

/// What goes after a key's own code when Shift, Alt or Ctrl is held with
/// it, as xterm counts them: one, and one, two and four more.
fn held_with(ctrl: bool, alt: bool, shift: bool) -> u8 {
    1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl)
}

/// A key that is sent as a letter: the arrows, Home and End, and the first
/// four function keys. `application` is whether the program asked for the
/// form that application keys have.
fn lettered(letter: char, held: u8, application: bool) -> String {
    match (held, application) {
        (1, true) => format!("\x1bO{letter}"),
        (1, false) => format!("\x1b[{letter}"),
        _ => format!("\x1b[1;{held}{letter}"),
    }
}

/// A key that is sent as a number: Insert, Delete, a page up or down, and
/// the function keys from the fifth.
fn numbered(number: u8, held: u8) -> String {
    match held {
        1 => format!("\x1b[{number}~"),
        _ => format!("\x1b[{number};{held}~"),
    }
}

/// What a key sends to the program in a terminal, as xterm sends it.
/// `application` is whether the program asked for the arrow keys in the
/// form that application keys have (a full-screen program does).
pub fn bytes(press: KeyPress, application: bool) -> Vec<u8> {
    let KeyPress {
        key,
        ctrl,
        alt,
        shift,
    } = press;
    let held = held_with(ctrl, alt, shift);
    // Alt with a key that is a character of its own is Esc and then it.
    let after_esc = |sent: &[u8]| match alt {
        true => [b"\x1b", sent].concat(),
        false => sent.to_vec(),
    };
    let named = match key {
        Key::Char(c) => {
            let mut utf8 = [0; 4];
            // Ctrl with a letter is the control character of that letter;
            // with a few others, the ones there are no letters for.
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

/// What a key that the editor has no name for sends, with Ctrl, Alt and
/// Shift held or not.
pub fn other_bytes(key: Other, (ctrl, alt, shift): (bool, bool, bool)) -> Vec<u8> {
    let held = held_with(ctrl, alt, shift);
    let sent = match key {
        Other::Insert => numbered(2, held),
        Other::Function(number @ 1..=4) => {
            let letter = char::from(b'P' + number - 1);
            lettered(letter, held, true)
        }
        // (The numbers have gaps in them, where keys once were.)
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
        // What is typed is itself, in as many bytes as it takes.
        assert_eq!(sent("ls -la", false), "ls -la");
        assert_eq!(sent("\u{e9}\u{4e2d}", false), "\u{e9}\u{4e2d}");
        // Enter is a carriage return, and Backspace is a delete.
        assert_eq!(sent("<CR>", false), "\r");
        assert_eq!(sent("<BS>", false), "\x7f");
        assert_eq!(sent("<Tab><S-Tab><Esc>", false), "\t\x1b[Z\x1b");
        // Ctrl with a letter is the control character, whichever case the
        // letter is in; and there are a few that have no letter.
        assert_eq!(sent("<C-c><C-d><C-w><C-Z>", false), "\x03\x04\x17\x1a");
        assert_eq!(sent("<C-Space><C-[><C-\\><C-]>", false), "\0\x1b\x1c\x1d");
        assert_eq!(sent("<C-_><C-?>", false), "\x1f\x7f");
        // Alt is Esc first.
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
        // A program that has the whole screen asks for another form.
        assert_eq!(sent("<Up><Left><Home>", true), "\x1bOA\x1bOD\x1bOH");
        assert_eq!(sent("<Del>", true), "\x1b[3~");
        // With Shift, Alt or Ctrl, a number says which; in either form.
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

        // A character two columns wide is a stretch of its own; and a
        // blank that is not on the terminal's own ground is kept, where
        // those after it, which are, are left off.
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
        // The cursor is where it was on the screen, two rows further down:
        // out of sight.
        assert_eq!(terminal.cursor(), None);
        // No further back than there is to go, nor further on than now.
        terminal.scroll(-100);
        assert_eq!(terminal.row(0)[0].text, "line 1");
        terminal.scroll(100);
        assert_eq!(terminal.scrolled_back(), 0);
        // Typing is at the latest.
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
        // Given the keys, it is in sight again.
        terminal.focus(true);
        assert!(terminal.focused() && !terminal.hidden());
    }
}
