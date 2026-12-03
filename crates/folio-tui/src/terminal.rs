//! Takes over the terminal, restores its first state, and queries its
//! capabilities. [`Answers`] holds the replies to [`QUESTIONS`].

#[cfg(not(windows))]
use std::io::Read;
#[cfg(not(windows))]
use std::sync::{Arc, mpsc};
use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crossterm::{
    cursor::{Hide, Show},
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};

use crate::{keys::Keyboard, pictures::Graphics};

/// True while the terminal is taken, and flags for kitty modes that the release
/// switches off.
static TAKEN: AtomicBool = AtomicBool::new(false);
static KITTY_KEYS: AtomicBool = AtomicBool::new(false);
static KITTY_PICTURES: AtomicBool = AtomicBool::new(false);

/// Terminal replies to [`QUESTIONS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Answers {
    /// True if the terminal supports the kitty keyboard protocol.
    pub kitty_keys: bool,
    /// True if the terminal supports the kitty graphics protocol.
    pub kitty_pictures: bool,
    /// True if the terminal draws sixels.
    pub sixel: bool,
    /// Cell size in pixels, across and down.
    pub cell: Option<(usize, usize)>,
    /// Text area size in pixels, across and down, from which the cell size
    /// follows.
    pub area: Option<(usize, usize)>,
    /// True if the terminal gave any reply.
    pub answered: bool,
}

impl Answers {
    /// Returns the best picture method: kitty, else sixel, else half blocks.
    pub fn graphics(&self) -> Graphics {
        match (self.kitty_pictures, self.sixel) {
            (true, _) => Graphics::Kitty,
            (false, true) => Graphics::Sixel,
            (false, false) => Graphics::Blocks,
        }
    }

    /// Returns the cell size in pixels for a terminal of `cols` by `rows`
    /// cells, from the reply or the text area.
    pub fn cell_px(&self, cols: usize, rows: usize) -> Option<(usize, usize)> {
        let worked_out = self
            .area
            .map(|(wide, tall)| (wide / cols.max(1), tall / rows.max(1)));
        self.cell
            .or(worked_out)
            .filter(|(wide, tall)| *wide >= 2 && *tall >= 4)
    }
}

/// Default cell size in pixels, for a terminal that does not report it.
pub const USUAL_CELL: (usize, usize) = (10, 20);

/// Terminal queries, sent together: kitty keyboard, kitty graphics, cell size,
/// text area size and device attributes. Every terminal answers the device
/// attributes query, so its reply marks the end of the replies.
pub const QUESTIONS: &str =
    "\x1b[?u\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[14t\x1b[c";

/// Returns true if the device attributes reply, `ESC [ ? ... c`, is present.
fn answered(bytes: &[u8]) -> bool {
    let Some(from) = bytes.windows(3).rposition(|three| three == b"\x1b[?") else {
        return false;
    };
    let rest = &bytes[from + 3..];
    let end = rest
        .iter()
        .position(|byte| !matches!(byte, b'0'..=b'9' | b';'));
    end.is_some_and(|end| rest[end] == b'c')
}

/// Parses the terminal replies to [`QUESTIONS`].
pub fn read_answers(bytes: &[u8]) -> Answers {
    let text = String::from_utf8_lossy(bytes);
    let mut answers = Answers::default();
    // Each reply starts with an escape.
    for answer in text.split('\x1b').filter(|answer| !answer.is_empty()) {
        let numbers = |body: &str| -> Vec<usize> {
            let parts = body.split(';').map(|part| part.parse::<usize>());
            parts.map(|part| part.unwrap_or(0)).collect()
        };
        if let Some(body) = answer.strip_prefix("[?") {
            // A `?` reply gives the keyboard flags or the device attributes.
            if body.ends_with('u') {
                answers.kitty_keys = true;
            } else if let Some(attributes) = body.strip_suffix('c') {
                answers.answered = true;
                // Device attribute 4 means sixel support.
                answers.sixel = numbers(attributes).contains(&4);
            }
        } else if let Some(body) = answer
            .strip_prefix('[')
            .and_then(|body| body.strip_suffix('t'))
        {
            match numbers(body)[..] {
                [6, tall, wide] => answers.cell = Some((wide, tall)),
                [4, tall, wide] => answers.area = Some((wide, tall)),
                _ => {}
            }
        } else if let Some(body) = answer.strip_prefix("_G") {
            answers.kitty_pictures = body.starts_with("i=31;OK");
        }
    }
    answers
}

/// Returns `/dev/tty` as the reply reader, else standard input: byte reads from
/// the tty lose no typed input.
#[cfg(unix)]
fn answers_from() -> Box<dyn Read + Send> {
    match std::fs::File::open("/dev/tty") {
        Ok(terminal) => Box::new(terminal),
        Err(_) => Box::new(io::stdin()),
    }
}

#[cfg(not(any(unix, windows)))]
fn answers_from() -> Box<dyn Read + Send> {
    Box::new(io::stdin())
}

/// Sends [`QUESTIONS`] and returns the replies that arrive within `wait`.
/// Requires [`take`] first, so replies are not echoed and arrive without Enter.
pub fn ask(wait: Duration) -> Answers {
    let mut out = io::stdout();
    if out.write_all(QUESTIONS.as_bytes()).is_err() || out.flush().is_err() {
        return Answers::default();
    }
    read_answers(&heard(wait))
}

/// Extra wait on Windows for replies that arrive after the device attributes
/// reply.
#[cfg(windows)]
const LINGER: Duration = Duration::from_millis(150);

/// Returns the terminal replies, which the Windows console delivers as key
/// events, one character per key. The console answers the last query at once,
/// so the read continues for [`LINGER`] after it.
#[cfg(windows)]
fn heard(wait: Duration) -> Vec<u8> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, poll, read};

    let until = Instant::now() + wait;
    let mut text = String::new();
    let mut last: Option<Instant> = None;
    loop {
        let left = match last {
            Some(last) => LINGER.saturating_sub(last.elapsed()),
            None => until.saturating_duration_since(Instant::now()),
        };
        if !matches!(poll(left), Ok(true)) {
            break;
        }
        let Ok(Event::Key(key)) = read() else {
            continue;
        };
        match (key.kind, key.code) {
            (KeyEventKind::Release, _) => {}
            (_, KeyCode::Char(c)) => text.push(c),
            (_, KeyCode::Esc) => text.push('\x1b'),
            _ => {}
        }
        if last.is_none() && answered(&escaped(&text)) {
            last = Some(Instant::now());
        }
    }
    escaped(&text)
}

/// Restores the escape before each `[` of a reply. The Windows console delivers
/// every reply character except the escape.
#[cfg(any(windows, test))]
fn escaped(text: &str) -> Vec<u8> {
    let mut whole = Vec::with_capacity(text.len() + 8);
    let mut before = '\0';
    for c in text.chars() {
        if c == '[' && before != '\x1b' {
            whole.push(0x1b);
        }
        let mut piece = [0u8; 4];
        whole.extend(c.encode_utf8(&mut piece).as_bytes());
        before = c;
    }
    whole
}

/// Returns the terminal replies as bytes.
#[cfg(not(windows))]
fn heard(wait: Duration) -> Vec<u8> {
    // The read blocks, so a separate thread reads until the last reply, or a
    // stop request and one more byte.
    let (send, receive) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let told = stop.clone();
    std::thread::spawn(move || {
        let mut from = answers_from();
        let mut read = Vec::new();
        let mut byte = [0u8; 1];
        while !told.load(Ordering::Relaxed) && matches!(from.read(&mut byte), Ok(1)) {
            read.push(byte[0]);
            let done = answered(&read);
            if send.send(byte[0]).is_err() || done {
                break;
            }
        }
    });
    let until = Instant::now() + wait;
    let mut bytes = Vec::new();
    while !answered(&bytes) {
        let left = until.saturating_duration_since(Instant::now());
        match receive.recv_timeout(left) {
            Ok(byte) => bytes.push(byte),
            Err(_) => break,
        }
    }
    stop.store(true, Ordering::Relaxed);
    bytes
}

/// Takes over the terminal: raw mode, the alternate screen, mouse capture,
/// bracketed paste and focus events.
pub fn take() -> io::Result<()> {
    enable_raw_mode()?;
    TAKEN.store(true, Ordering::SeqCst);
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, Hide)?;
    // Ignore failures: not every terminal supports each of these.
    let _ = execute!(out, EnableMouseCapture);
    let _ = execute!(out, EnableBracketedPaste);
    let _ = execute!(out, EnableFocusChange);
    Ok(())
}

/// Requests full key reports with the kitty keyboard protocol where supported,
/// and returns the key encoding in use.
pub fn keyboard(answers: &Answers) -> Keyboard {
    // The Windows console reports keys with their modifiers, so the terminal
    // gets no request.
    if cfg!(windows) || !answers.kitty_keys {
        return Keyboard::usual();
    }
    let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
    match execute!(io::stdout(), PushKeyboardEnhancementFlags(flags)) {
        Ok(()) => {
            KITTY_KEYS.store(true, Ordering::SeqCst);
            Keyboard::Kitty
        }
        Err(_) => Keyboard::usual(),
    }
}

/// Records that the terminal stores pictures, so [`give_back`] deletes them.
pub fn keeps_pictures() {
    KITTY_PICTURES.store(true, Ordering::SeqCst);
}

/// Returns the output that restores the terminal besides `crossterm` output: it
/// deletes stored pictures and resets cursor shape and colours.
fn farewell(pictures: bool) -> String {
    let mut said = String::new();
    if pictures {
        said.push_str("\x1b_Ga=d,q=2,d=A\x1b\\");
    }
    said.push_str("\x1b[0 q\x1b[0m");
    said
}

/// Restores the terminal to its first state. Every exit path calls it, panics
/// included, and only the first call has an effect.
pub fn give_back() {
    if !TAKEN.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    if KITTY_KEYS.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableFocusChange);
    let _ = execute!(out, DisableBracketedPaste);
    let _ = execute!(out, DisableMouseCapture);
    let pictures = KITTY_PICTURES.swap(false, Ordering::SeqCst);
    let _ = out.write_all(farewell(pictures).as_bytes());
    let _ = execute!(out, Show, LeaveAlternateScreen);
    let _ = out.flush();
    let _ = disable_raw_mode();
}

/// Calls `tell` when the terminal closes, the system shuts down or a stop
/// signal arrives. Each such stop takes the normal exit path, which restores
/// the terminal.
pub fn when_told_to_end(runtime: &tokio::runtime::Runtime, tell: impl Fn() + Send + 'static) {
    #[cfg(unix)]
    runtime.spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let kinds = [
            SignalKind::terminate(),
            SignalKind::hangup(),
            SignalKind::interrupt(),
            SignalKind::quit(),
        ];
        // Act on the first signal that arrives.
        let (told, mut any) = tokio::sync::mpsc::channel::<()>(1);
        for kind in kinds {
            let (Ok(mut said), told) = (signal(kind), told.clone()) else {
                continue;
            };
            tokio::spawn(async move {
                said.recv().await;
                let _ = told.send(()).await;
            });
        }
        drop(told);
        if any.recv().await.is_some() {
            tell();
        }
    });
    #[cfg(windows)]
    runtime.spawn(async move {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};
        let (Ok(mut broken), Ok(mut closed), Ok(mut logged_off), Ok(mut shut_down)) =
            (ctrl_break(), ctrl_close(), ctrl_logoff(), ctrl_shutdown())
        else {
            return;
        };
        tokio::select! {
            _ = broken.recv() => {}
            _ = closed.recv() => {}
            _ = logged_off.recv() => {}
            _ = shut_down.recv() => {}
        }
        tell();
    });
    #[cfg(not(any(unix, windows)))]
    runtime.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            tell();
        }
    });
}

/// Installs a panic hook that restores the terminal before the panic message on
/// the main thread. A panic on another thread is logged, and the screen stays
/// as it is.
pub fn mind_panics() {
    let usual = std::panic::take_hook();
    let main = std::thread::current().id();
    std::panic::set_hook(Box::new(move |panic| {
        if std::thread::current().id() == main {
            give_back();
            usual(panic);
        } else {
            tracing::error!("{panic}");
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_answers_says_what_it_can_do() {
        // Kitty replies: keyboard protocol, graphics and cell size.
        let kitty = b"\x1b[?0u\x1b_Gi=31;OK\x1b\\\x1b[6;34;17t\x1b[4;1020;1360t\x1b[?62;c";
        assert!(answered(kitty));
        let answers = read_answers(kitty);
        assert!(answers.kitty_keys && answers.kitty_pictures && !answers.sixel);
        assert_eq!(answers.cell, Some((17, 34)));
        assert_eq!(answers.graphics(), Graphics::Kitty);
        assert_eq!(answers.cell_px(80, 30), Some((17, 34)));

        // Sixel terminal reply, with the text area size only.
        let sixel = b"\x1b[4;600;800t\x1b[?62;4;22c";
        let answers = read_answers(sixel);
        assert!(answers.sixel && !answers.kitty_keys && !answers.kitty_pictures);
        assert_eq!(answers.graphics(), Graphics::Sixel);
        assert_eq!(answers.cell_px(80, 30), Some((10, 20)));

        // A terminal without either reports only device attributes.
        let plain = b"\x1b[?1;2c";
        let answers = read_answers(plain);
        assert!(answers.answered && answers.graphics() == Graphics::Blocks);
        assert_eq!(answers.cell_px(80, 24), None);
        let refuses = b"\x1b_Gi=31;ENOTSUPPORTED:nope\x1b\\\x1b[?6c";
        assert!(!read_answers(refuses).kitty_pictures);

        assert!(!answered(b"\x1b[?0u\x1b[6;34;17t"));
        assert!(!answered(b"\x1b[?62;4"));
        assert!(!answered(b""));
        assert!(!read_answers(b"").answered);
        let odd = read_answers(b"\x1b[6;0;0t\x1b[?1c");
        assert_eq!(odd.cell_px(80, 24), None);

        // The Windows console drops the escape at the start of each reply.
        let handed = escaped("[?61;4;6c[6;18;9t");
        assert_eq!(handed, b"\x1b[?61;4;6c\x1b[6;18;9t");
        assert!(answered(&escaped("[?61;4;6c")) && !answered(&escaped("[?61;4")));
        let answers = read_answers(&handed);
        assert!(answers.sixel && answers.cell == Some((9, 18)));
        assert_eq!(escaped("\x1b[?1c"), b"\x1b[?1c");
    }

    #[test]
    fn the_terminal_is_given_back_its_cursor_and_its_colours() {
        assert_eq!(farewell(false), "\x1b[0 q\x1b[0m");
        assert!(farewell(true).starts_with("\x1b_Ga=d,q=2,d=A\x1b\\"));
        give_back();
        assert!(!TAKEN.load(Ordering::SeqCst));
    }
}
