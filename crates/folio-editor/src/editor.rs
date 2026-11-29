use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use folio_core::NoteDoc;
use ropey::Rope;

use crate::{
    key::{Key, KeyPress, parse_keys},
    text::{
        Class, class, first_difference, first_non_blank, is_blank_line, last_char_start,
        line_count, line_end, line_end_with_break, line_of, line_start, next_grapheme,
        prev_grapheme, word_around, word_backward, word_end, word_forward,
    },
};

/// What Tab inserts and what `>>` shifts by.
const INDENT: &str = "    ";

/// In the plain keymap, a pause this long starts a new undo step.
const TYPING_PAUSE: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

/// How keys are interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keymap {
    /// Vim-style: Normal, Insert and Visual modes.
    Modal,
    /// Typing always inserts, as in a conventional editor.
    Plain,
}

/// Something the editor was asked to do that only its host can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Quit,
    /// Write pending changes to disk now.
    Save,
    /// Open another note, by vault-relative path.
    Open(String),
}

/// The system clipboard, as far as the editor is concerned.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Dedent,
}

#[derive(Debug, Clone, Copy)]
struct Find {
    target: char,
    forward: bool,
    /// Stop just short of the character (`t`/`T`) instead of on it.
    till: bool,
}

/// A key that needs one more character before it means anything.
#[derive(Debug, Clone, Copy)]
enum Wait {
    Find { forward: bool, till: bool },
    Replace,
    Object { around: bool },
    G,
}

#[derive(Debug, Default)]
struct Pending {
    count: Option<usize>,
    op: Option<Op>,
    op_count: Option<usize>,
    wait: Option<Wait>,
    /// What has been typed so far, for display.
    keys: String,
}

impl Pending {
    fn is_idle(&self) -> bool {
        self.count.is_none() && self.op.is_none() && self.wait.is_none()
    }
}

#[derive(Debug, Clone, Copy)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    FirstNonBlank,
    LineEnd,
    WordForward { big: bool },
    WordBackward { big: bool },
    WordEnd { big: bool },
    FirstLine,
    LastLine,
    ParagraphForward,
    ParagraphBackward,
    Find(Find),
    Search { reverse: bool },
    Lines(isize),
}

/// What a motion covers when an operator is applied to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Up to but not including the character at the target.
    Exclusive,
    /// Including the character at the target.
    Inclusive,
    /// Whole lines.
    Linewise,
}

#[derive(Debug, Default)]
struct Register {
    text: String,
    linewise: bool,
}

struct Prompt {
    /// `:` for a command, `/` for a search.
    kind: char,
    text: String,
}

/// A modal text editor over one note replica.
pub struct Editor {
    doc: Arc<NoteDoc>,
    actor: String,
    /// Mirror of the replica's text, for fast line and character lookups.
    rope: Rope,
    /// Line break used for new lines; follows the note's existing ones.
    eol: &'static str,
    cursor: usize,
    /// Column that vertical movement tries to return to.
    want_col: Option<usize>,
    mode: Mode,
    keymap: Keymap,
    /// The end of a visual selection that is not the cursor.
    visual_start: usize,
    pending: Pending,
    prompt: Option<Prompt>,
    register: Register,
    clipboard: Option<Box<dyn Clipboard>>,
    last_search: Option<String>,
    message: Option<String>,
    /// Update blobs produced by local edits, waiting to be sent.
    outbox: Vec<Vec<u8>>,
    needs_sync: bool,
    revision: u64,
    page_lines: usize,
    last_typed: Option<Instant>,
}

impl Editor {
    pub fn new(doc: Arc<NoteDoc>, actor: &str, keymap: Keymap) -> Self {
        doc.enable_undo();
        let rope = Rope::from_str(&doc.text());
        let eol = if rope.len_lines() > 1 && line_end_with_break(&rope, 0) - line_end(&rope, 0) == 2
        {
            "\r\n"
        } else {
            "\n"
        };
        Editor {
            doc,
            actor: actor.to_owned(),
            rope,
            eol,
            cursor: 0,
            want_col: None,
            mode: if keymap == Keymap::Plain {
                Mode::Insert
            } else {
                Mode::Normal
            },
            keymap,
            visual_start: 0,
            pending: Pending::default(),
            prompt: None,
            register: Register::default(),
            clipboard: None,
            last_search: None,
            message: None,
            outbox: Vec::new(),
            needs_sync: false,
            revision: 0,
            page_lines: 20,
            last_typed: None,
        }
    }

    // ---- what a frontend reads ------------------------------------------

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Zero-based line and column (in characters) of the cursor.
    pub fn line_col(&self) -> (usize, usize) {
        let line = line_of(&self.rope, self.cursor);
        (line, self.cursor - line_start(&self.rope, line))
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn keymap(&self) -> Keymap {
        self.keymap
    }

    /// The selected range in Visual mode, as a half-open character range.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        match self.mode {
            Mode::Visual => Some((lo, next_grapheme(&self.rope, hi))),
            Mode::VisualLine => {
                let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
                Some((
                    line_start(&self.rope, first),
                    line_end_with_break(&self.rope, last),
                ))
            }
            _ => None,
        }
    }

    /// The command or search line being typed: its prefix and its text.
    pub fn prompt(&self) -> Option<(char, &str)> {
        self.prompt.as_ref().map(|p| (p.kind, p.text.as_str()))
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Keys typed so far of a command that is not complete yet, such as `2d`.
    pub fn pending_keys(&self) -> &str {
        &self.pending.keys
    }

    /// Changes whenever the text does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// True when typed characters become text (rather than commands), which
    /// is when an input method should be active.
    pub fn wants_text(&self) -> bool {
        self.prompt.is_some() || self.mode == Mode::Insert
    }

    // ---- what a frontend tells it ---------------------------------------

    /// How many lines fit on screen; sizes the paging commands.
    pub fn set_page_lines(&mut self, lines: usize) {
        self.page_lines = lines.max(2);
    }

    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.clipboard = Some(clipboard);
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = Some(message.into());
    }

    /// Put the cursor somewhere directly, as a mouse click does.
    pub fn set_cursor(&mut self, pos: usize) {
        self.pending = Pending::default();
        if matches!(self.mode, Mode::Visual | Mode::VisualLine) {
            self.mode = Mode::Normal;
        }
        self.cursor = pos;
        self.want_col = None;
        self.clamp_cursor();
    }

    /// Keep the cursor within the given lines, as scrolling the view does.
    pub fn keep_cursor_in_lines(&mut self, first: usize, last: usize) {
        let line = line_of(&self.rope, self.cursor);
        let target = line.clamp(first, last.max(first)).min(self.last_line());
        if target != line {
            let col = *self
                .want_col
                .get_or_insert(self.cursor - line_start(&self.rope, line));
            let start = line_start(&self.rope, target);
            self.cursor = start.saturating_add(col).min(line_end(&self.rope, target));
            self.clamp_cursor();
        }
    }

    pub fn key(&mut self, press: KeyPress) -> Option<Request> {
        self.message = None;
        let request = if self.prompt.is_some() {
            self.prompt_key(press)
        } else if self.keymap == Keymap::Plain {
            self.plain_key(press)
        } else if self.mode == Mode::Insert {
            self.insert_key(press)
        } else {
            self.normal_key(press)
        };
        self.clamp_cursor();
        request
    }

    /// Type a sequence of keys given in Vim notation (see [`parse_keys`]).
    pub fn feed(&mut self, notation: &str) -> Vec<Request> {
        parse_keys(notation)
            .into_iter()
            .filter_map(|press| self.key(press))
            .collect()
    }

    /// Text that arrives whole rather than key by key: an input method's
    /// committed text, or a paste.
    pub fn insert_text(&mut self, text: &str) {
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.text.extend(text.chars().filter(|c| !c.is_control()));
        } else if self.mode == Mode::Insert {
            self.type_text(text);
        }
    }

    /// Update blobs produced by local edits since the last call. The host
    /// sends these to the daemon.
    pub fn take_updates(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outbox)
    }

    /// True if an applied remote update turned out to depend on something
    /// that has not arrived, so the host should ask for a resync.
    pub fn take_needs_sync(&mut self) -> bool {
        std::mem::take(&mut self.needs_sync)
    }

    /// Merge edits made elsewhere. The cursor stays on the text it was on.
    pub fn apply_remote(&mut self, updates: &[Vec<u8>]) {
        if updates.is_empty() {
            return;
        }
        let cursor = self.doc.anchor(self.cursor);
        let visual_start = self.doc.anchor(self.visual_start);
        for update in updates {
            match self.doc.import(update) {
                Ok(outcome) if !outcome.pending => {}
                _ => self.needs_sync = true,
            }
        }
        self.rope = Rope::from_str(&self.doc.text());
        let len = self.rope.len_chars();
        let resolve = |anchor: Option<folio_core::Anchor>, fallback: usize| {
            anchor
                .and_then(|a| self.doc.resolve(&a))
                .unwrap_or(fallback)
                .min(len)
        };
        self.cursor = resolve(cursor, self.cursor);
        self.visual_start = resolve(visual_start, self.visual_start);
        self.revision += 1;
        self.clamp_cursor();
    }

    // ---- the one place text changes --------------------------------------

    fn replace(&mut self, start: usize, end: usize, text: &str) {
        if start == end && text.is_empty() {
            return;
        }
        match self.doc.splice(&self.actor, start, end - start, text) {
            Ok(update) => {
                if !update.is_empty() {
                    self.outbox.push(update);
                }
            }
            Err(e) => {
                self.message = Some(format!("Edit failed: {e}"));
                return;
            }
        }
        self.rope.remove(start..end);
        self.rope.insert(start, text);
        self.revision += 1;
    }

    fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.rope.len_chars());
        let line = line_of(&self.rope, self.cursor).min(self.last_line());
        self.cursor = self.cursor.min(line_end(&self.rope, line));
        // Outside Insert mode the cursor sits on a character, not after one.
        if self.mode != Mode::Insert {
            self.cursor = self.cursor.min(last_char_start(&self.rope, line));
        }
        self.visual_start = self.visual_start.min(self.rope.len_chars());
    }

    fn line(&self) -> usize {
        line_of(&self.rope, self.cursor)
    }

    /// The last line the cursor can be on. As in Vim, a final line break
    /// ends the last line rather than starting an empty one. The plain keymap
    /// is the exception: there the cursor may sit after it, as in any
    /// conventional editor.
    fn last_line(&self) -> usize {
        let lines = line_count(&self.rope);
        let ends_with_break =
            self.rope.len_chars() > 0 && self.rope.char(self.rope.len_chars() - 1) == '\n';
        if self.keymap == Keymap::Modal && lines > 1 && ends_with_break {
            lines - 2
        } else {
            lines - 1
        }
    }

    fn indent_of(&self, line: usize) -> String {
        let (start, text_start) = (
            line_start(&self.rope, line),
            first_non_blank(&self.rope, line),
        );
        self.rope.slice(start..text_start).to_string()
    }

    // ---- Insert mode -----------------------------------------------------

    fn insert_key(&mut self, press: KeyPress) -> Option<Request> {
        match (press.key, press.ctrl) {
            (Key::Esc, _) => self.leave_insert(),
            (Key::Char('w'), true) => self.delete_word_back(),
            (Key::Char('v'), true) => self.paste_from_clipboard(),
            (Key::Char(c), false) if !press.alt => self.type_text(c.encode_utf8(&mut [0; 4])),
            (Key::Enter, _) => self.newline(),
            (Key::Tab, _) => self.type_text(INDENT),
            (Key::Backspace, _) => self.backspace(),
            (Key::Delete, _) => self.delete_forward(),
            _ => self.navigation_key(press),
        }
        None
    }

    /// Cursor keys, shared by Insert mode and the plain keymap.
    fn navigation_key(&mut self, press: KeyPress) {
        let vertical = matches!(press.key, Key::Up | Key::Down | Key::PageUp | Key::PageDown);
        match press.key {
            Key::Left if press.ctrl => self.cursor = word_backward(&self.rope, self.cursor, false),
            Key::Right if press.ctrl => self.cursor = word_forward(&self.rope, self.cursor, false),
            Key::Left => self.cursor = prev_grapheme(&self.rope, self.cursor),
            Key::Right => self.cursor = next_grapheme(&self.rope, self.cursor),
            Key::Up => self.move_lines(-1),
            Key::Down => self.move_lines(1),
            Key::PageUp => self.move_lines(-(self.page_lines as isize)),
            Key::PageDown => self.move_lines(self.page_lines as isize),
            Key::Home if press.ctrl => self.cursor = 0,
            Key::End if press.ctrl => self.cursor = self.rope.len_chars(),
            Key::Home => self.cursor = line_start(&self.rope, self.line()),
            Key::End => self.cursor = line_end(&self.rope, self.line()),
            _ => return,
        }
        if !vertical {
            self.want_col = None;
        }
    }

    fn move_lines(&mut self, delta: isize) {
        let line = self.line();
        let target = line.saturating_add_signed(delta).min(self.last_line());
        let col = *self
            .want_col
            .get_or_insert(self.cursor - line_start(&self.rope, line));
        let start = line_start(&self.rope, target);
        self.cursor = start.saturating_add(col).min(line_end(&self.rope, target));
    }

    fn leave_insert(&mut self) {
        self.mode = Mode::Normal;
        self.cursor = prev_grapheme(&self.rope, self.cursor);
        self.want_col = None;
        self.doc.undo_checkpoint();
    }

    fn type_text(&mut self, text: &str) {
        let at = self.cursor;
        self.replace(at, at, text);
        self.cursor = at + text.chars().count();
        self.want_col = None;
    }

    fn newline(&mut self) {
        // Carry the current line's indentation, as far as the cursor.
        let line = self.line();
        let indent_end = first_non_blank(&self.rope, line).min(self.cursor);
        let indent = self
            .rope
            .slice(line_start(&self.rope, line)..indent_end)
            .to_string();
        self.type_text(&format!("{}{indent}", self.eol));
    }

    fn backspace(&mut self) {
        let line = self.line();
        if self.cursor > line_start(&self.rope, line) {
            let from = prev_grapheme(&self.rope, self.cursor);
            self.replace(from, self.cursor, "");
            self.cursor = from;
        } else if line > 0 {
            // At the start of a line: join it to the one above.
            let from = line_end(&self.rope, line - 1);
            self.replace(from, self.cursor, "");
            self.cursor = from;
        }
        self.want_col = None;
    }

    fn delete_forward(&mut self) {
        let line = self.line();
        if self.cursor < line_end(&self.rope, line) {
            let to = next_grapheme(&self.rope, self.cursor);
            self.replace(self.cursor, to, "");
        } else if line < self.last_line() {
            let to = line_start(&self.rope, line + 1);
            self.replace(self.cursor, to, "");
        }
    }

    fn delete_word_back(&mut self) {
        let start = line_start(&self.rope, self.line());
        if self.cursor == start {
            return self.backspace();
        }
        let from = word_backward(&self.rope, self.cursor, false).max(start);
        self.replace(from, self.cursor, "");
        self.cursor = from;
        self.want_col = None;
    }

    fn paste_from_clipboard(&mut self) {
        if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get()) {
            self.type_text(&text);
        }
    }

    // ---- the plain keymap ------------------------------------------------

    fn plain_key(&mut self, press: KeyPress) -> Option<Request> {
        if press.ctrl {
            match press.key {
                Key::Char('z') => return self.none(|e| e.undo(false, 1)),
                Key::Char('y') | Key::Char('Z') => return self.none(|e| e.undo(true, 1)),
                Key::Char('s') => return Some(Request::Save),
                Key::Char('q') => return Some(Request::Quit),
                Key::Backspace => {
                    self.start_typing_step();
                    self.delete_word_back();
                    return None;
                }
                _ => {}
            }
        }
        match press.key {
            Key::Esc => {}
            Key::Char(_) | Key::Enter | Key::Tab | Key::Backspace | Key::Delete => {
                self.start_typing_step();
                return self.insert_key(press);
            }
            _ => {
                // Moving the cursor ends the current undo step.
                self.last_typed = None;
                self.navigation_key(press);
            }
        }
        None
    }

    /// Begin a new undo step if the user paused or moved since the last edit.
    fn start_typing_step(&mut self) {
        let now = Instant::now();
        if self
            .last_typed
            .is_none_or(|last| now.duration_since(last) > TYPING_PAUSE)
        {
            self.doc.undo_checkpoint();
        }
        self.last_typed = Some(now);
    }

    fn none(&mut self, f: impl FnOnce(&mut Self)) -> Option<Request> {
        f(self);
        None
    }

    // ---- the command and search line -------------------------------------

    fn prompt_key(&mut self, press: KeyPress) -> Option<Request> {
        let prompt = self.prompt.as_mut()?;
        match press.key {
            Key::Esc => {
                self.prompt = None;
                self.pending = Pending::default();
            }
            Key::Enter => {
                let prompt = self.prompt.take()?;
                return match prompt.kind {
                    ':' => self.run_command(&prompt.text),
                    _ => {
                        if !prompt.text.is_empty() {
                            self.last_search = Some(prompt.text);
                        }
                        // An operator typed before `/` applies to the match.
                        self.run_motion(Motion::Search { reverse: false });
                        None
                    }
                };
            }
            Key::Backspace => {
                if prompt.text.pop().is_none() {
                    self.prompt = None;
                    self.pending = Pending::default();
                }
            }
            Key::Char('v') if press.ctrl => {
                if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get()) {
                    self.insert_text(&text);
                }
            }
            Key::Char(c) if !press.ctrl => prompt.text.push(c),
            _ => {}
        }
        None
    }

    fn run_command(&mut self, line: &str) -> Option<Request> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        if let Ok(number) = line.parse::<usize>() {
            let target = number.saturating_sub(1).min(self.last_line());
            self.cursor = first_non_blank(&self.rope, target);
            self.want_col = None;
            return None;
        }
        let (name, argument) = match line.split_once(char::is_whitespace) {
            Some((name, argument)) => (name, argument.trim()),
            None => (line, ""),
        };
        match name {
            "q" | "q!" | "quit" | "qa" | "wq" | "x" => Some(Request::Quit),
            "w" | "write" => Some(Request::Save),
            "e" | "edit" if !argument.is_empty() => Some(Request::Open(argument.to_owned())),
            "e" | "edit" => {
                self.message = Some("Usage: :e <note path>".into());
                None
            }
            _ => {
                self.message = Some(format!("Not a command: {name}"));
                None
            }
        }
    }

    // ---- Normal and Visual modes -----------------------------------------

    fn normal_key(&mut self, press: KeyPress) -> Option<Request> {
        if self.pending.is_idle() {
            // Each command is its own undo step.
            self.doc.undo_checkpoint();
            self.pending.keys.clear();
        }
        if let Key::Char(c) = press.key
            && !press.ctrl
        {
            self.pending.keys.push(c);
        }

        if let Some(wait) = self.pending.wait.take() {
            match (wait, press.key) {
                (Wait::Find { forward, till }, Key::Char(target)) => {
                    self.run_motion(Motion::Find(Find {
                        target,
                        forward,
                        till,
                    }));
                }
                (Wait::Replace, Key::Char(c)) => self.replace_chars(c),
                (Wait::Object { around }, Key::Char(c)) => self.run_object(around, c),
                (Wait::G, Key::Char('g')) => self.run_motion(Motion::FirstLine),
                _ => self.pending = Pending::default(),
            }
            return None;
        }

        if press.ctrl {
            let half = (self.page_lines / 2).max(1) as isize;
            let full = self.page_lines as isize;
            match press.key {
                Key::Char('r') => {
                    let count = self.take_count().0;
                    self.undo(true, count);
                }
                Key::Char('d') => self.run_motion(Motion::Lines(half)),
                Key::Char('u') => self.run_motion(Motion::Lines(-half)),
                Key::Char('f') => self.run_motion(Motion::Lines(full)),
                Key::Char('b') => self.run_motion(Motion::Lines(-full)),
                _ => self.pending = Pending::default(),
            }
            return None;
        }

        match press.key {
            Key::Esc => {
                self.pending = Pending::default();
                if self.is_visual() {
                    self.mode = Mode::Normal;
                }
            }
            Key::Char(c @ '1'..='9') => self.push_count(c),
            Key::Char('0') if self.pending.count.is_some() => self.push_count('0'),
            Key::Char(c) => return self.normal_char(c),
            Key::Left | Key::Backspace => self.run_motion(Motion::Left),
            Key::Right => self.run_motion(Motion::Right),
            Key::Up => self.run_motion(Motion::Up),
            Key::Down | Key::Enter => self.run_motion(Motion::Down),
            Key::Home => self.run_motion(Motion::LineStart),
            Key::End => self.run_motion(Motion::LineEnd),
            Key::PageUp => self.run_motion(Motion::Lines(-(self.page_lines as isize))),
            Key::PageDown => self.run_motion(Motion::Lines(self.page_lines as isize)),
            Key::Delete => self.delete_chars(true),
            Key::Tab => self.pending = Pending::default(),
        }
        None
    }

    fn is_visual(&self) -> bool {
        matches!(self.mode, Mode::Visual | Mode::VisualLine)
    }

    fn push_count(&mut self, digit: char) {
        let digit = digit.to_digit(10).unwrap_or(0) as usize;
        let count = self
            .pending
            .count
            .unwrap_or(0)
            .saturating_mul(10)
            .saturating_add(digit);
        self.pending.count = Some(count.min(100_000));
    }

    /// The count for the command being run, and whether one was typed. A
    /// count before the operator and one before the motion multiply.
    fn take_count(&mut self) -> (usize, bool) {
        let typed = self.pending.count.is_some() || self.pending.op_count.is_some();
        let count =
            self.pending.count.take().unwrap_or(1) * self.pending.op_count.take().unwrap_or(1);
        (count.max(1), typed)
    }

    fn normal_char(&mut self, c: char) -> Option<Request> {
        let visual = self.is_visual();

        // Operators.
        let operator = match c {
            'd' => Some(Op::Delete),
            'c' => Some(Op::Change),
            'y' => Some(Op::Yank),
            '>' => Some(Op::Indent),
            '<' => Some(Op::Dedent),
            'x' if visual => Some(Op::Delete),
            _ => None,
        };
        if let Some(op) = operator {
            if visual {
                self.operate_on_selection(op);
            } else if self.pending.op == Some(op) {
                // Doubled (`dd`, `yy`, `>>`): this many whole lines.
                let (count, _) = self.take_count();
                let first = self.line();
                let last = (first + count - 1).min(self.last_line());
                self.pending = Pending::default();
                self.operate_lines(op, first, last);
            } else if self.pending.op.is_none() {
                self.pending.op = Some(op);
                self.pending.op_count = self.pending.count.take();
            } else {
                self.pending = Pending::default();
            }
            return None;
        }

        // Text objects follow an operator or extend a selection.
        if (self.pending.op.is_some() || visual) && (c == 'i' || c == 'a') {
            self.pending.wait = Some(Wait::Object { around: c == 'a' });
            return None;
        }

        let motion = match c {
            'h' => Some(Motion::Left),
            'l' | ' ' => Some(Motion::Right),
            'j' => Some(Motion::Down),
            'k' => Some(Motion::Up),
            '0' => Some(Motion::LineStart),
            '^' | '_' => Some(Motion::FirstNonBlank),
            '$' => Some(Motion::LineEnd),
            'w' => Some(Motion::WordForward { big: false }),
            'W' => Some(Motion::WordForward { big: true }),
            'b' => Some(Motion::WordBackward { big: false }),
            'B' => Some(Motion::WordBackward { big: true }),
            'e' => Some(Motion::WordEnd { big: false }),
            'E' => Some(Motion::WordEnd { big: true }),
            'G' => Some(Motion::LastLine),
            '}' => Some(Motion::ParagraphForward),
            '{' => Some(Motion::ParagraphBackward),
            'n' => Some(Motion::Search { reverse: false }),
            'N' => Some(Motion::Search { reverse: true }),
            _ => None,
        };
        if let Some(motion) = motion {
            self.run_motion(motion);
            return None;
        }
        let wait = match c {
            'f' => Some(Wait::Find {
                forward: true,
                till: false,
            }),
            'F' => Some(Wait::Find {
                forward: false,
                till: false,
            }),
            't' => Some(Wait::Find {
                forward: true,
                till: true,
            }),
            'T' => Some(Wait::Find {
                forward: false,
                till: true,
            }),
            'g' => Some(Wait::G),
            'r' if self.pending.op.is_none() => Some(Wait::Replace),
            _ => None,
        };
        if wait.is_some() {
            self.pending.wait = wait;
            return None;
        }

        // A search is a motion too, typed on the prompt line.
        if c == '/' {
            self.prompt = Some(Prompt {
                kind: '/',
                text: String::new(),
            });
            return None;
        }

        // Everything below is a complete command of its own, so an operator
        // that was waiting for a motion is abandoned.
        if self.pending.op.is_some() {
            self.pending = Pending::default();
            return None;
        }
        let (count, _) = self.take_count();
        self.pending = Pending::default();

        if visual {
            match c {
                'v' => {
                    self.mode = if self.mode == Mode::Visual {
                        Mode::Normal
                    } else {
                        Mode::Visual
                    }
                }
                'V' => {
                    self.mode = if self.mode == Mode::VisualLine {
                        Mode::Normal
                    } else {
                        Mode::VisualLine
                    }
                }
                'o' => std::mem::swap(&mut self.cursor, &mut self.visual_start),
                'p' | 'P' => {
                    // Replace the selection with the register, keeping the
                    // register (the usual wish when pasting over something).
                    let (text, linewise) = self.paste_source();
                    self.operate_on_selection(Op::Delete);
                    self.register = Register { text, linewise };
                    self.paste(true, 1);
                }
                ':' => {
                    self.prompt = Some(Prompt {
                        kind: ':',
                        text: String::new(),
                    })
                }
                _ => {}
            }
            return None;
        }

        match c {
            'i' => self.mode = Mode::Insert,
            'a' => {
                self.mode = Mode::Insert;
                self.cursor = next_grapheme(&self.rope, self.cursor);
            }
            'I' => {
                self.mode = Mode::Insert;
                self.cursor = first_non_blank(&self.rope, self.line());
            }
            'A' => {
                self.mode = Mode::Insert;
                self.cursor = line_end(&self.rope, self.line());
            }
            'o' => {
                let line = self.line();
                let at = line_end(&self.rope, line);
                let opening = format!("{}{}", self.eol, self.indent_of(line));
                self.mode = Mode::Insert;
                self.replace(at, at, &opening);
                self.cursor = at + opening.chars().count();
            }
            'O' => {
                let line = self.line();
                let at = line_start(&self.rope, line);
                let indent = self.indent_of(line);
                self.mode = Mode::Insert;
                self.replace(at, at, &format!("{indent}{}", self.eol));
                self.cursor = at + indent.chars().count();
            }
            'x' => {
                self.pending.count = Some(count);
                self.delete_chars(true);
            }
            'X' => {
                self.pending.count = Some(count);
                self.delete_chars(false);
            }
            'D' => self.operate_chars(Op::Delete, self.cursor, line_end(&self.rope, self.line())),
            'C' => self.operate_chars(Op::Change, self.cursor, line_end(&self.rope, self.line())),
            's' => {
                let mut end = self.cursor;
                for _ in 0..count {
                    end = next_grapheme(&self.rope, end);
                }
                self.operate_chars(Op::Change, self.cursor, end);
            }
            'S' => {
                let first = self.line();
                self.operate_lines(Op::Change, first, (first + count - 1).min(self.last_line()));
            }
            'J' => {
                for _ in 0..count.max(2) - 1 {
                    self.join_next_line();
                }
            }
            'p' => self.paste(false, count),
            'P' => self.paste(true, count),
            'u' => self.undo(false, count),
            'v' => {
                self.mode = Mode::Visual;
                self.visual_start = self.cursor;
            }
            'V' => {
                self.mode = Mode::VisualLine;
                self.visual_start = self.cursor;
            }
            ':' => {
                self.prompt = Some(Prompt {
                    kind: ':',
                    text: String::new(),
                })
            }
            _ => {}
        }
        self.want_col = None;
        None
    }

    // ---- motions ---------------------------------------------------------

    fn run_motion(&mut self, motion: Motion) {
        let (count, typed) = self.take_count();
        let op = self.pending.op.take();
        self.pending = Pending::default();
        let from = self.cursor;

        // `cw` on a word changes to the end of the word, not into the
        // following space.
        let motion = match (op, motion) {
            (Some(Op::Change), Motion::WordForward { big })
                if from < self.rope.len_chars()
                    && class(self.rope.char(from), big) != Class::Space =>
            {
                Motion::WordEnd { big }
            }
            _ => motion,
        };

        let Some((mut to, kind)) = self.target(motion, count, typed) else {
            return;
        };
        match op {
            None => {
                self.cursor = to;
                match motion {
                    Motion::Up | Motion::Down | Motion::Lines(_) => {}
                    // After `$`, moving up and down stays at line ends.
                    Motion::LineEnd => self.want_col = Some(usize::MAX),
                    _ => self.want_col = None,
                }
            }
            Some(op) => {
                // `dw` on the last word of a line stops at the end of that
                // line instead of eating the line break.
                if let Motion::WordForward { .. } = motion
                    && line_of(&self.rope, to) > line_of(&self.rope, from)
                    && to <= first_non_blank(&self.rope, line_of(&self.rope, to))
                {
                    to = line_end(&self.rope, line_of(&self.rope, to) - 1).max(from);
                }
                self.want_col = None;
                self.operate(op, from, to, kind);
            }
        }
    }

    fn target(&mut self, motion: Motion, count: usize, typed: bool) -> Option<(usize, Kind)> {
        let last = self.last_line();
        let rope = &self.rope;
        let cursor = self.cursor;
        let line = line_of(rope, cursor);
        let repeat = |step: &dyn Fn(usize) -> usize| (0..count).fold(cursor, |pos, _| step(pos));

        Some(match motion {
            Motion::Left => (repeat(&|p| prev_grapheme(rope, p)), Kind::Exclusive),
            Motion::Right => (repeat(&|p| next_grapheme(rope, p)), Kind::Exclusive),
            Motion::Up | Motion::Down | Motion::Lines(_) => {
                let delta = match motion {
                    Motion::Up => -(count as isize),
                    Motion::Down => count as isize,
                    Motion::Lines(lines) => lines.saturating_mul(count as isize),
                    _ => 0,
                };
                let target = line.saturating_add_signed(delta).min(last);
                let col = *self.want_col.get_or_insert(cursor - line_start(rope, line));
                let pos = line_start(rope, target)
                    .saturating_add(col)
                    .min(line_end(rope, target));
                (pos, Kind::Linewise)
            }
            Motion::LineStart => (line_start(rope, line), Kind::Exclusive),
            Motion::FirstNonBlank => (first_non_blank(rope, line), Kind::Exclusive),
            Motion::LineEnd => (
                line_end(rope, (line + count - 1).min(last)),
                Kind::Exclusive,
            ),
            Motion::WordForward { big } => {
                (repeat(&|p| word_forward(rope, p, big)), Kind::Exclusive)
            }
            Motion::WordBackward { big } => {
                (repeat(&|p| word_backward(rope, p, big)), Kind::Exclusive)
            }
            Motion::WordEnd { big } => (repeat(&|p| word_end(rope, p, big)), Kind::Inclusive),
            Motion::FirstLine | Motion::LastLine => {
                let target = match (typed, motion) {
                    (true, _) => (count - 1).min(last),
                    (false, Motion::FirstLine) => 0,
                    (false, _) => last,
                };
                (first_non_blank(rope, target), Kind::Linewise)
            }
            Motion::ParagraphForward => (
                repeat(&|p| paragraph_forward(rope, p, last)),
                Kind::Exclusive,
            ),
            Motion::ParagraphBackward => {
                (repeat(&|p| paragraph_backward(rope, p)), Kind::Exclusive)
            }
            Motion::Find(find) => return find_in_line(rope, cursor, find, count),
            Motion::Search { reverse } => {
                let pattern = self.last_search.clone()?;
                let mut pos = cursor;
                for _ in 0..count {
                    match search(rope, &pattern, pos, !reverse) {
                        Some(found) => pos = found,
                        None => {
                            self.message = Some(format!("Not found: {pattern}"));
                            return None;
                        }
                    }
                }
                (pos, Kind::Exclusive)
            }
        })
    }

    // ---- operators -------------------------------------------------------

    fn operate(&mut self, op: Op, from: usize, to: usize, kind: Kind) {
        let (lo, hi) = (from.min(to), from.max(to));
        match kind {
            Kind::Linewise => {
                self.operate_lines(op, line_of(&self.rope, lo), line_of(&self.rope, hi))
            }
            Kind::Exclusive => self.operate_chars(op, lo, hi),
            Kind::Inclusive => self.operate_chars(op, lo, next_grapheme(&self.rope, hi)),
        }
    }

    fn operate_on_selection(&mut self, op: Op) {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        let linewise = self.mode == Mode::VisualLine;
        self.mode = Mode::Normal;
        self.pending = Pending::default();
        if linewise {
            self.operate_lines(op, line_of(&self.rope, lo), line_of(&self.rope, hi));
        } else {
            self.operate_chars(op, lo, next_grapheme(&self.rope, hi));
        }
    }

    fn operate_chars(&mut self, op: Op, start: usize, end: usize) {
        if matches!(op, Op::Indent | Op::Dedent) {
            let last = line_of(&self.rope, end.max(start + 1) - 1);
            return self.operate_lines(op, line_of(&self.rope, start), last);
        }
        let text = self.rope.slice(start..end).to_string();
        if !text.is_empty() {
            self.yank(text, false);
        }
        match op {
            Op::Yank => {}
            Op::Delete => self.replace(start, end, ""),
            Op::Change => {
                self.mode = Mode::Insert;
                self.replace(start, end, "");
            }
            Op::Indent | Op::Dedent => unreachable!("handled above"),
        }
        self.cursor = start;
    }

    fn operate_lines(&mut self, op: Op, first: usize, last: usize) {
        let content_start = line_start(&self.rope, first);
        let content_end = line_end(&self.rope, last);
        let yanked = || format!("{}\n", self.rope.slice(content_start..content_end));
        match op {
            Op::Yank => {
                let text = yanked();
                self.yank(text, true);
                // Yanking upwards leaves the cursor on the first line.
                if self.line() > first {
                    self.cursor = first_non_blank(&self.rope, first);
                }
            }
            Op::Delete => {
                let text = yanked();
                self.yank(text, true);
                let mut start = content_start;
                let end = line_end_with_break(&self.rope, last);
                if end == content_end && first > 0 {
                    // The last line has no line break of its own to remove,
                    // so remove the one before the first line instead.
                    start = line_end(&self.rope, first - 1);
                }
                self.replace(start, end, "");
                let line = first.min(self.last_line());
                self.cursor = first_non_blank(&self.rope, line);
            }
            Op::Change => {
                let text = yanked();
                self.yank(text, true);
                // Keep the first line's indentation.
                let from = first_non_blank(&self.rope, first).min(content_end);
                self.mode = Mode::Insert;
                self.replace(from, content_end, "");
                self.cursor = from;
            }
            Op::Indent => {
                for line in (first..=last).rev() {
                    if !is_blank_line(&self.rope, line) {
                        let at = line_start(&self.rope, line);
                        self.replace(at, at, INDENT);
                    }
                }
                self.cursor = first_non_blank(&self.rope, first);
            }
            Op::Dedent => {
                for line in (first..=last).rev() {
                    let at = line_start(&self.rope, line);
                    let text_start = first_non_blank(&self.rope, line);
                    let mut end = at;
                    while end < text_start && end - at < INDENT.len() {
                        let c = self.rope.char(end);
                        end += 1;
                        if c == '\t' {
                            break;
                        }
                    }
                    self.replace(at, end, "");
                }
                self.cursor = first_non_blank(&self.rope, first);
            }
        }
    }

    fn run_object(&mut self, around: bool, c: char) {
        let op = self.pending.op.take();
        self.pending = Pending::default();
        let Some((start, end, linewise)) = self.object(around, c) else {
            return;
        };
        match op {
            Some(op) if linewise => {
                let last = line_of(&self.rope, end.max(start + 1) - 1);
                self.operate_lines(op, line_of(&self.rope, start), last);
            }
            Some(op) => self.operate_chars(op, start, end),
            // In Visual mode a text object becomes the selection.
            None if end > start => {
                self.mode = if linewise {
                    Mode::VisualLine
                } else {
                    Mode::Visual
                };
                self.visual_start = start;
                self.cursor = end - 1;
            }
            None => {}
        }
    }

    /// The range of a text object at the cursor: half-open, plus whether it
    /// is made of whole lines.
    fn object(&self, around: bool, c: char) -> Option<(usize, usize, bool)> {
        let rope = &self.rope;
        let cursor = self.cursor;
        let line = line_of(rope, cursor);
        match c {
            'w' | 'W' => {
                let big = c == 'W';
                let (start, mut end) = word_around(rope, cursor, big);
                let mut start = start;
                if around {
                    // Take the space after the word, or failing that the
                    // space before it.
                    let line_end = line_end(rope, line);
                    let after = end;
                    while end < line_end && rope.char(end).is_whitespace() {
                        end += 1;
                    }
                    if end == after {
                        let line_start = line_start(rope, line);
                        while start > line_start && rope.char(start - 1).is_whitespace() {
                            start -= 1;
                        }
                    }
                }
                Some((start, end, false))
            }
            'p' => {
                let last = self.last_line();
                let blank = is_blank_line(rope, line);
                let (mut first, mut end) = (line, line);
                while first > 0 && is_blank_line(rope, first - 1) == blank {
                    first -= 1;
                }
                while end < last && is_blank_line(rope, end + 1) == blank {
                    end += 1;
                }
                if around {
                    while end < last && is_blank_line(rope, end + 1) != blank {
                        end += 1;
                    }
                }
                Some((
                    line_start(rope, first),
                    line_end_with_break(rope, end),
                    true,
                ))
            }
            '"' | '\'' | '`' => {
                // Quotes pair up along the line; take the pair around the
                // cursor, or the next one after it.
                let (start, end) = (line_start(rope, line), line_end(rope, line));
                let quotes: Vec<usize> = (start..end).filter(|&i| rope.char(i) == c).collect();
                let pair = quotes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .find(|pair| pair[1] >= cursor)?;
                Some(if around {
                    (pair[0], pair[1] + 1, false)
                } else {
                    (pair[0] + 1, pair[1], false)
                })
            }
            '(' | ')' | 'b' => self.bracket_object(around, '(', ')'),
            '[' | ']' => self.bracket_object(around, '[', ']'),
            '{' | '}' | 'B' => self.bracket_object(around, '{', '}'),
            '<' | '>' => self.bracket_object(around, '<', '>'),
            _ => None,
        }
    }

    fn bracket_object(
        &self,
        around: bool,
        open: char,
        close: char,
    ) -> Option<(usize, usize, bool)> {
        let rope = &self.rope;
        let len = rope.len_chars();
        if len == 0 {
            return None;
        }
        // Walk left to the bracket that encloses the cursor...
        let mut depth = 0usize;
        let mut i = self.cursor.min(len - 1);
        let start = loop {
            let c = rope.char(i);
            if c == open {
                if depth == 0 {
                    break i;
                }
                depth -= 1;
            } else if c == close && i != self.cursor {
                depth += 1;
            }
            i = i.checked_sub(1)?;
        };
        // ...then right to the one that closes it.
        let mut depth = 0usize;
        let end = (start + 1..len).find(|&i| {
            let c = rope.char(i);
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })?;
        Some(if around {
            (start, end + 1, false)
        } else {
            (start + 1, end, false)
        })
    }

    // ---- single commands -------------------------------------------------

    /// `x` and `X`: delete characters under or before the cursor.
    fn delete_chars(&mut self, forward: bool) {
        let (count, _) = self.take_count();
        self.pending = Pending::default();
        let mut other = self.cursor;
        for _ in 0..count {
            other = if forward {
                next_grapheme(&self.rope, other)
            } else {
                prev_grapheme(&self.rope, other)
            };
        }
        self.operate_chars(Op::Delete, self.cursor.min(other), self.cursor.max(other));
    }

    /// `r`: overwrite characters under the cursor with `c`.
    fn replace_chars(&mut self, c: char) {
        let (count, _) = self.take_count();
        self.pending = Pending::default();
        let mut end = self.cursor;
        let mut replaced = 0;
        while replaced < count && end < line_end(&self.rope, self.line()) {
            end = next_grapheme(&self.rope, end);
            replaced += 1;
        }
        if replaced < count {
            return;
        }
        let start = self.cursor;
        self.replace(start, end, &c.to_string().repeat(count));
        self.cursor = start + count - 1;
    }

    /// `J`: join the next line onto this one with a single space.
    fn join_next_line(&mut self) {
        let line = self.line();
        if line >= self.last_line() {
            return;
        }
        let at = line_end(&self.rope, line);
        let next_text = first_non_blank(&self.rope, line + 1);
        let glue =
            if next_text == line_end(&self.rope, line + 1) || at == line_start(&self.rope, line) {
                ""
            } else {
                " "
            };
        self.replace(at, next_text, glue);
        self.cursor = at;
    }

    fn yank(&mut self, text: String, linewise: bool) {
        if let Some(clipboard) = self.clipboard.as_mut() {
            clipboard.set(&text);
        }
        self.register = Register { text, linewise };
    }

    /// What `p` should paste: the system clipboard if something else put
    /// text there since our last yank, otherwise our own register.
    fn paste_source(&mut self) -> (String, bool) {
        match self.clipboard.as_mut().and_then(|c| c.get()) {
            Some(text) if text != self.register.text && !text.is_empty() => {
                let linewise = text.ends_with('\n');
                (text.replace("\r\n", "\n"), linewise)
            }
            _ => (self.register.text.clone(), self.register.linewise),
        }
    }

    fn paste(&mut self, before: bool, count: usize) {
        let (text, linewise) = self.paste_source();
        if text.is_empty() {
            return;
        }
        let body = text.repeat(count);
        let line = self.line();
        if linewise {
            if before {
                let at = line_start(&self.rope, line);
                self.replace(at, at, &body);
                self.cursor = first_non_blank(&self.rope, line);
            } else {
                let at = line_end_with_break(&self.rope, line);
                if at == line_end(&self.rope, line) {
                    // The last line has no line break; supply one in front.
                    let body = format!("\n{}", body.strip_suffix('\n').unwrap_or(&body));
                    self.replace(at, at, &body);
                } else {
                    self.replace(at, at, &body);
                }
                self.cursor = first_non_blank(&self.rope, line + 1);
            }
        } else {
            let on_empty_line = line_start(&self.rope, line) == line_end(&self.rope, line);
            let at = if before || on_empty_line {
                self.cursor
            } else {
                next_grapheme(&self.rope, self.cursor)
            };
            self.replace(at, at, &body);
            // Land on the last pasted character, or at the start of a
            // multi-line paste.
            self.cursor = if body.contains('\n') {
                at
            } else {
                at + body.chars().count() - 1
            };
        }
        self.want_col = None;
    }

    fn undo(&mut self, redo: bool, count: usize) {
        let mut changed = false;
        for _ in 0..count {
            let step = if redo {
                self.doc.redo()
            } else {
                self.doc.undo()
            };
            match step {
                Ok(update) if !update.is_empty() => {
                    self.outbox.push(update);
                    changed = true;
                }
                Ok(_) => {
                    let edge = if redo { "newest" } else { "oldest" };
                    self.message = Some(format!("Already at {edge} change"));
                    break;
                }
                Err(e) => {
                    self.message = Some(format!("Undo failed: {e}"));
                    break;
                }
            }
        }
        if changed {
            let before = std::mem::replace(&mut self.rope, Rope::from_str(&self.doc.text()));
            self.cursor = first_difference(&before, &self.rope);
            self.want_col = None;
            self.revision += 1;
        }
    }
}

fn paragraph_forward(rope: &Rope, pos: usize, last: usize) -> usize {
    let mut line = line_of(rope, pos).min(last);
    while line < last && is_blank_line(rope, line) {
        line += 1;
    }
    while line < last && !is_blank_line(rope, line) {
        line += 1;
    }
    if is_blank_line(rope, line) {
        line_start(rope, line)
    } else {
        line_end(rope, line)
    }
}

fn paragraph_backward(rope: &Rope, pos: usize) -> usize {
    let mut line = line_of(rope, pos);
    while line > 0 && is_blank_line(rope, line) {
        line -= 1;
    }
    while line > 0 && !is_blank_line(rope, line) {
        line -= 1;
    }
    line_start(rope, line)
}

/// `f`, `F`, `t`, `T`: the `count`th occurrence of a character on the line.
fn find_in_line(rope: &Rope, cursor: usize, find: Find, count: usize) -> Option<(usize, Kind)> {
    let line = line_of(rope, cursor);
    let (start, end) = (line_start(rope, line), line_end(rope, line));
    if find.forward {
        let hit = (cursor + 1..end)
            .filter(|&i| rope.char(i) == find.target)
            .nth(count - 1)?;
        Some((if find.till { hit - 1 } else { hit }, Kind::Inclusive))
    } else {
        let hit = (start..cursor)
            .rev()
            .filter(|&i| rope.char(i) == find.target)
            .nth(count - 1)?;
        Some((if find.till { hit + 1 } else { hit }, Kind::Exclusive))
    }
}

/// Literal search from `from`, wrapping around. Case is ignored unless the
/// pattern contains an uppercase letter.
fn search(rope: &Rope, pattern: &str, from: usize, forward: bool) -> Option<usize> {
    let needle: Vec<char> = pattern.chars().collect();
    let haystack: Vec<char> = rope.chars().collect();
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let exact = pattern.chars().any(char::is_uppercase);
    let same = |a: char, b: char| a == b || (!exact && a.to_lowercase().eq(b.to_lowercase()));
    let matches_at = |at: usize| {
        needle
            .iter()
            .zip(&haystack[at..])
            .all(|(&n, &h)| same(n, h))
    };

    let starts = haystack.len() - needle.len() + 1;
    let from = from.min(starts - 1);
    (1..=starts)
        .map(|step| {
            if forward {
                (from + step) % starts
            } else {
                (from + starts - step) % starts
            }
        })
        .find(|&at| matches_at(at))
}
