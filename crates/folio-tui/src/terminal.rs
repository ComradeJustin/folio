//! The terminal itself: taking it over and giving it back as it was, and
//! asking it what it can do.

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

/// Whether the terminal has been taken over and not yet given back; and
/// what was switched on in it that has to be switched off again.
static TAKEN: AtomicBool = AtomicBool::new(false);
static KITTY_KEYS: AtomicBool = AtomicBool::new(false);
static KITTY_PICTURES: AtomicBool = AtomicBool::new(false);

/// What a terminal said of itself when it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Answers {
    /// It has the kitty keyboard protocol.
    pub kitty_keys: bool,
    /// It has the kitty graphics protocol.
    pub kitty_pictures: bool,
    /// It draws sixels.
    pub sixel: bool,
    /// How many pixels a cell is, across and down.
    pub cell: Option<(usize, usize)>,
    /// How many pixels the whole of its text is, across and down: what a
    /// cell is can be worked out from that.
    pub area: Option<(usize, usize)>,
    /// It answered at all.
    pub answered: bool,
}

impl Answers {
    /// The best way it has of showing pictures.
    pub fn graphics(&self) -> Graphics {
        match (self.kitty_pictures, self.sixel) {
            (true, _) => Graphics::Kitty,
            (false, true) => Graphics::Sixel,
            (false, false) => Graphics::Blocks,
        }
    }

    /// How many pixels a cell is, for a terminal of so many cells: what it
    /// said, or what follows from the size of its text.
    pub fn cell_px(&self, cols: usize, rows: usize) -> Option<(usize, usize)> {
        let worked_out = self
            .area
            .map(|(wide, tall)| (wide / cols.max(1), tall / rows.max(1)));
        self.cell
            .or(worked_out)
            .filter(|(wide, tall)| *wide >= 2 && *tall >= 4)
    }
}

/// The size a cell is taken to be where the terminal will not say: what is
/// usual for text of an ordinary size.
pub const USUAL_CELL: (usize, usize) = (10, 20);

/// What is asked of a terminal, all at once: whether it has the kitty
/// keyboard protocol; whether it takes a picture by the kitty graphics
/// protocol (one pixel, to be looked at and not shown); how many pixels a
/// cell is, and its whole text; and last what kind of terminal it is,
/// which every terminal answers, so that the answer to it says that there
/// are no more answers to come.
pub const QUESTIONS: &str =
    "\x1b[?u\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[14t\x1b[c";

/// Whether the last of the answers has come: the one that says what kind
/// of terminal it is, `ESC [ ? ... c`.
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

/// Read what a terminal answered to [`QUESTIONS`].
pub fn read_answers(bytes: &[u8]) -> Answers {
    let text = String::from_utf8_lossy(bytes);
    let mut answers = Answers::default();
    // Each answer starts with an escape; what is between two is one answer.
    for answer in text.split('\x1b').filter(|answer| !answer.is_empty()) {
        let numbers = |body: &str| -> Vec<usize> {
            let parts = body.split(';').map(|part| part.parse::<usize>());
            parts.map(|part| part.unwrap_or(0)).collect()
        };
        if let Some(body) = answer.strip_prefix("[?") {
            // Which keys it tells apart, or what it is.
            if body.ends_with('u') {
                answers.kitty_keys = true;
            } else if let Some(attributes) = body.strip_suffix('c') {
                answers.answered = true;
                // (Among what it can do, the fourth is drawing sixels.)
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

/// What answers are read from: the terminal itself where it can be opened
/// by name, since it is read a byte at a time and nothing typed meanwhile
/// is to be read ahead and lost; and otherwise the standard input.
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

/// Ask the terminal what it can do, and wait a little for what it says.
/// The terminal has to have been taken over ([`take`]) first, so that what
/// it answers is not shown, and is here to be read without Enter.
pub fn ask(wait: Duration) -> Answers {
    let mut out = io::stdout();
    if out.write_all(QUESTIONS.as_bytes()).is_err() || out.flush().is_err() {
        return Answers::default();
    }
    read_answers(&heard(wait))
}

/// How long is waited, on Windows, for the answers that come after the
/// last one.
#[cfg(windows)]
const LINGER: Duration = Duration::from_millis(150);

/// What the terminal answers, as the console of Windows hands it over: as
/// keys typed, a character to a key, which are taken as keys are and put
/// together again. The console answers the last question itself, at once,
/// while what it passed on to the terminal is still on its way back: so a
/// little longer is waited after it, or those answers would be typed into
/// the note.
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

/// Answers as they were sent, from answers that may have lost the escape
/// each starts with: the console of Windows hands over a key for every
/// character of an answer but that one.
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

/// What the terminal answers, read from it as bytes.
#[cfg(not(windows))]
fn heard(wait: Duration) -> Vec<u8> {
    // Reading waits for as long as there is nothing to read, so it is done
    // on a thread of its own, which stops at the last answer. If that
    // never comes it is told to stop, and does at the next byte it reads.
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

/// Take the terminal over: keys as they are pressed and not a line at a
/// time, a screen of its own that leaves what was on the terminal as it
/// was, the mouse, what is pasted told apart from what is typed, and word
/// of when the terminal is turned to and away from.
pub fn take() -> io::Result<()> {
    enable_raw_mode()?;
    TAKEN.store(true, Ordering::SeqCst);
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, Hide)?;
    // (Not every terminal has each of these, and none is done without.)
    let _ = execute!(out, EnableMouseCapture);
    let _ = execute!(out, EnableBracketedPaste);
    let _ = execute!(out, EnableFocusChange);
    Ok(())
}

/// Ask for keys to be said in full, by the kitty keyboard protocol, where
/// the terminal has it; and say how keys will arrive.
pub fn keyboard(answers: &Answers) -> Keyboard {
    // (The console of Windows hands keys over itself, each with what is
    // held down: nothing is asked of the terminal for that.)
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

/// Say that pictures are being given to the terminal to keep, so that it
/// is told to let go of them when it is given back.
pub fn keeps_pictures() {
    KITTY_PICTURES.store(true, Ordering::SeqCst);
}

/// What is written to give the terminal back, apart from what `crossterm`
/// writes for itself: the pictures it was given are let go, the cursor has
/// its own shape again, and text its own colours.
fn farewell(pictures: bool) -> String {
    let mut said = String::new();
    if pictures {
        said.push_str("\x1b_Ga=d,q=2,d=A\x1b\\");
    }
    said.push_str("\x1b[0 q\x1b[0m");
    said
}

/// Give the terminal back as it was found. Whatever way the program ends
/// it comes through here, a panic included, and only the first time does
/// anything.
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

/// Have the system's ways of ending a program end this one by its own
/// way out, so that the terminal is given back first: a terminal that is
/// closed, a system that is shutting down, a signal to end. `tell` is
/// called when one of them comes.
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
        // Whichever of them comes first.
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

/// Have a panic give the terminal back before it says what went wrong, so
/// that what it says can be read, and the terminal used afterwards. A
/// panic on another thread than this one is not the end of the program:
/// it is written down, and the screen left alone.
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
        // kitty: the keyboard protocol, pictures, the size of a cell.
        let kitty = b"\x1b[?0u\x1b_Gi=31;OK\x1b\\\x1b[6;34;17t\x1b[4;1020;1360t\x1b[?62;c";
        assert!(answered(kitty));
        let answers = read_answers(kitty);
        assert!(answers.kitty_keys && answers.kitty_pictures && !answers.sixel);
        assert_eq!(answers.cell, Some((17, 34)));
        assert_eq!(answers.graphics(), Graphics::Kitty);
        assert_eq!(answers.cell_px(80, 30), Some((17, 34)));

        // One that draws sixels, and says only how large its text is.
        let sixel = b"\x1b[4;600;800t\x1b[?62;4;22c";
        let answers = read_answers(sixel);
        assert!(answers.sixel && !answers.kitty_keys && !answers.kitty_pictures);
        assert_eq!(answers.graphics(), Graphics::Sixel);
        assert_eq!(answers.cell_px(80, 30), Some((10, 20)));

        // One that has neither says only what it is.
        let plain = b"\x1b[?1;2c";
        let answers = read_answers(plain);
        assert!(answers.answered && answers.graphics() == Graphics::Blocks);
        assert_eq!(answers.cell_px(80, 24), None);
        // (That it refuses a picture is an answer too, and not a yes.)
        let refuses = b"\x1b_Gi=31;ENOTSUPPORTED:nope\x1b\\\x1b[?6c";
        assert!(!read_answers(refuses).kitty_pictures);

        // Until the last answer has come there may be more.
        assert!(!answered(b"\x1b[?0u\x1b[6;34;17t"));
        assert!(!answered(b"\x1b[?62;4"));
        assert!(!answered(b""));
        assert!(!read_answers(b"").answered);
        // A size that makes no sense is not believed.
        let odd = read_answers(b"\x1b[6;0;0t\x1b[?1c");
        assert_eq!(odd.cell_px(80, 24), None);

        // The console of Windows hands answers over without the escape
        // each starts with: they are the same answers.
        let handed = escaped("[?61;4;6c[6;18;9t");
        assert_eq!(handed, b"\x1b[?61;4;6c\x1b[6;18;9t");
        assert!(answered(&escaped("[?61;4;6c")) && !answered(&escaped("[?61;4")));
        let answers = read_answers(&handed);
        assert!(answers.sixel && answers.cell == Some((9, 18)));
        // (One that did come with its escape has not got two.)
        assert_eq!(escaped("\x1b[?1c"), b"\x1b[?1c");
    }

    #[test]
    fn the_terminal_is_given_back_its_cursor_and_its_colours() {
        assert_eq!(farewell(false), "\x1b[0 q\x1b[0m");
        assert!(farewell(true).starts_with("\x1b_Ga=d,q=2,d=A\x1b\\"));
        // What was never taken is not given back.
        give_back();
        assert!(!TAKEN.load(Ordering::SeqCst));
    }
}
