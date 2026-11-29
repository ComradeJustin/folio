use std::{collections::HashMap, sync::Arc, time::Instant};

use folio_core::{
    Anchor, NoteDoc,
    links::{Link, link_at},
};
use ropey::Rope;

use crate::{
    key::{Key, KeyPress, parse_keys},
    search::Search,
    text::{
        first_non_blank, last_char_start, line_count, line_end, line_end_with_break, line_of,
        line_start, line_string, next_grapheme,
    },
};

/// What Tab inserts and what `>>` shifts by.
pub(crate) const INDENT: &str = "    ";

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
    /// Close the whole window.
    Quit,
    /// Close this note's tab.
    Close,
    /// Write pending changes to disk now.
    Save,
    /// Open another note, by vault-relative path.
    Open(String),
    NextTab,
    PrevTab,
    /// One-based.
    GotoTab(usize),
    /// Open the note the link under the cursor points at.
    FollowLink,
    /// Go back to where the cursor was before the last jump, in any note.
    Back,
    Forward,
    /// Show the menu of quick actions.
    Leader,
    FindNote,
    SearchNotes,
    Backlinks,
    Commands,
    Scroll(Scroll),
    /// `z=`: offer other spellings of the word under the cursor.
    Spelling,
    /// `zg`: take the word under the cursor as spelled correctly from now on.
    GoodWord,
    /// `]s` and `[s`: go to the next misspelled word, or the one before.
    Misspelling {
        forward: bool,
    },
    /// `]d` and `[d`: go to the next thing found wrong with the note (in its
    /// code, say), or the one before.
    Problem {
        forward: bool,
    },
}

/// Moving the view without moving the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    /// Put the cursor's line in the middle, at the top or at the bottom.
    Center,
    Top,
    Bottom,
    Lines(isize),
}

/// The system clipboard, as far as the editor is concerned.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: &str);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Dedent,
    Lower,
    Upper,
    ToggleCase,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Find {
    pub target: char,
    pub forward: bool,
    /// Stop just short of the character (`t`/`T`) instead of on it.
    pub till: bool,
}

/// A key that needs one more character before it means anything.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Wait {
    Find {
        forward: bool,
        till: bool,
    },
    Replace,
    Object {
        around: bool,
    },
    G,
    Z,
    /// `[` or `]`: a place to go to, which the next key names.
    Bracket {
        forward: bool,
    },
    /// `"`: which register the next command uses.
    Register,
    /// `m`: set a mark.
    SetMark,
    /// `'` or `` ` ``: go to a mark's line, or its exact position.
    Mark {
        exact: bool,
    },
    /// `Z`: `ZZ` or `ZQ`.
    CapitalZ,
}

#[derive(Debug, Default)]
pub(crate) struct Pending {
    pub count: Option<usize>,
    pub op: Option<Op>,
    pub op_count: Option<usize>,
    pub wait: Option<Wait>,
    /// The register named with `"x`, for the command that follows.
    pub register: Option<char>,
    /// What has been typed so far, for display.
    pub keys: String,
}

impl Pending {
    pub fn is_idle(&self) -> bool {
        self.count.is_none() && self.op.is_none() && self.wait.is_none() && self.register.is_none()
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Register {
    pub text: String,
    pub linewise: bool,
}

pub(crate) struct Prompt {
    /// `:` for a command, `/` or `?` for a search.
    pub kind: char,
    pub text: String,
    /// Where the cursor was when the prompt opened; a search previews its
    /// first match while being typed and comes back here if abandoned.
    pub origin: usize,
    /// The search as typed so far, for highlighting while typing.
    pub preview: Option<Search>,
    /// Position in the prompt history while browsing it with Up and Down.
    pub recalled: Option<usize>,
}

/// A modal text editor over one note replica.
pub struct Editor {
    pub(crate) doc: Arc<NoteDoc>,
    pub(crate) actor: String,
    /// Mirror of the replica's text, for fast line and character lookups.
    pub(crate) rope: Rope,
    /// Line break used for new lines; follows the note's existing ones.
    pub(crate) eol: &'static str,
    pub(crate) cursor: usize,
    /// Column that vertical movement tries to return to.
    pub(crate) want_col: Option<usize>,
    pub(crate) mode: Mode,
    pub(crate) keymap: Keymap,
    /// The end of a visual selection that is not the cursor.
    pub(crate) visual_start: usize,
    /// The last visual selection, for `gv` and the `'<,'>` range.
    pub(crate) last_visual: Option<(usize, usize, Mode)>,
    pub(crate) pending: Pending,
    pub(crate) prompt: Option<Prompt>,
    /// `"` is the unnamed register, `0` the last yank, `a`-`z` are named.
    pub(crate) registers: HashMap<char, Register>,
    /// The register named with `"x` for the command being typed.
    pub(crate) register_name: Option<char>,
    pub(crate) clipboard: Option<Box<dyn Clipboard>>,
    pub(crate) search: Option<Search>,
    /// Whether matches of the last search are highlighted (until `:noh`).
    pub(crate) highlight: bool,
    pub(crate) last_find: Option<Find>,
    /// Marks stay attached to their text as it is edited, here or elsewhere.
    pub(crate) marks: HashMap<char, Anchor>,
    /// Where the cursor was before the last jump, until the host collects it.
    pub(crate) jump_origin: Option<usize>,
    pub(crate) message: Option<String>,
    /// Update blobs produced by local edits, waiting to be sent.
    pub(crate) outbox: Vec<Vec<u8>>,
    pub(crate) needs_sync: bool,
    pub(crate) revision: u64,
    /// Counts edits made here (not ones merged from elsewhere).
    pub(crate) local_edits: u64,
    pub(crate) page_lines: usize,
    pub(crate) view_top: usize,
    pub(crate) last_typed: Option<Instant>,
    /// Waiting for the register name after Ctrl-R in Insert mode.
    pub(crate) insert_register: bool,
    pub(crate) command_history: Vec<String>,
    pub(crate) search_history: Vec<String>,

    // Repeating the last change with `.`: the keys of the command being
    // typed, and the keys of the last command that changed the text.
    recording: Vec<KeyPress>,
    edits_at_command_start: u64,
    repeatable: bool,
    pub(crate) last_change: Vec<KeyPress>,
    pub(crate) replaying: bool,
}

impl Editor {
    pub fn new(doc: Arc<NoteDoc>, actor: &str, keymap: Keymap) -> Self {
        doc.enable_undo();
        let rope = Rope::from_str(&doc.text());
        let crlf = rope.len_lines() > 1 && line_end_with_break(&rope, 0) - line_end(&rope, 0) == 2;
        Editor {
            doc,
            actor: actor.to_owned(),
            rope,
            eol: if crlf { "\r\n" } else { "\n" },
            cursor: 0,
            want_col: None,
            mode: if keymap == Keymap::Plain {
                Mode::Insert
            } else {
                Mode::Normal
            },
            keymap,
            visual_start: 0,
            last_visual: None,
            pending: Pending::default(),
            prompt: None,
            registers: HashMap::new(),
            register_name: None,
            clipboard: None,
            search: None,
            highlight: false,
            last_find: None,
            marks: HashMap::new(),
            jump_origin: None,
            message: None,
            outbox: Vec::new(),
            needs_sync: false,
            revision: 0,
            local_edits: 0,
            page_lines: 20,
            view_top: 0,
            last_typed: None,
            insert_register: false,
            command_history: Vec::new(),
            search_history: Vec::new(),
            recording: Vec::new(),
            edits_at_command_start: 0,
            repeatable: true,
            last_change: Vec::new(),
            replaying: false,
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

    /// The link the cursor is on, if any.
    pub fn link_under_cursor(&self) -> Option<Link> {
        let (line, column) = self.line_col();
        link_at(&line_string(&self.rope, line), column)
    }

    /// Search matches to highlight on the given lines, as half-open ranges:
    /// those of the search being typed, or of the last search until `:noh`.
    pub fn highlights(&self, first_line: usize, last_line: usize) -> Vec<(usize, usize)> {
        let typing = self
            .prompt
            .as_ref()
            .and_then(|prompt| prompt.preview.as_ref());
        let search = match (typing, self.highlight) {
            (Some(search), _) => Some(search),
            (None, true) => self.search.as_ref(),
            (None, false) => None,
        };
        search.map_or_else(Vec::new, |search| {
            search.highlights(&self.rope, first_line, last_line)
        })
    }

    // ---- what a frontend tells it ---------------------------------------

    /// Which lines are on screen: the first one, and how many fit. Sizes the
    /// paging commands and places `H`, `M` and `L`.
    pub fn set_view(&mut self, top_line: usize, lines: usize) {
        self.view_top = top_line;
        self.page_lines = lines.max(2);
    }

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
        if self.is_visual() {
            self.leave_visual();
        }
        self.cursor = pos;
        self.want_col = None;
        self.clamp_cursor();
    }

    /// Go to a line and column, both zero-based, remembering where the
    /// cursor came from so that the host can offer a way back.
    pub fn jump_to(&mut self, line: usize, column: usize) {
        let from = self.cursor;
        let line = line.min(self.last_line());
        self.set_cursor(line_start(&self.rope, line) + column);
        self.note_jump(from);
    }

    /// Where the cursor was before the last jump (a search, `G`, a mark and
    /// so on), if there has been one since the last call.
    pub fn take_jump(&mut self) -> Option<usize> {
        self.jump_origin.take()
    }

    /// Make this text the current search, as if it had been typed after
    /// `/`: its matches are highlighted and `n` goes to the next one.
    pub fn set_search_text(&mut self, text: &str) {
        self.search = Some(Search::new(&crate::search::literal(text), false));
        self.highlight = true;
    }

    /// Stop highlighting search matches, as `:noh` does.
    pub fn clear_highlight(&mut self) {
        self.highlight = false;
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
        let press = self.normalized(press);

        if !self.replaying {
            if self.at_command_boundary() {
                self.recording.clear();
                self.edits_at_command_start = self.local_edits;
                self.repeatable = true;
            }
            self.recording.push(press);
        }

        let request = self.dispatch(press);
        self.clamp_cursor();

        // A finished command that changed the text is what `.` repeats.
        if !self.replaying
            && self.keymap == Keymap::Modal
            && self.at_command_boundary()
            && self.repeatable
            && self.local_edits != self.edits_at_command_start
        {
            self.last_change = std::mem::take(&mut self.recording);
        }
        request
    }

    fn dispatch(&mut self, press: KeyPress) -> Option<Request> {
        // Ctrl-Tab switches tabs whatever else is going on.
        if press.key == Key::Tab && press.ctrl {
            return Some(if press.shift {
                Request::PrevTab
            } else {
                Request::NextTab
            });
        }
        if self.prompt.is_some() {
            self.prompt_key(press)
        } else if self.keymap == Keymap::Plain {
            self.plain_key(press)
        } else if self.mode == Mode::Insert {
            self.insert_key(press)
        } else {
            self.normal_key(press)
        }
    }

    /// Ctrl-[ and Ctrl-C mean Escape, as they do in Vim.
    fn normalized(&self, press: KeyPress) -> KeyPress {
        match press.key {
            Key::Char('[' | 'c') if press.ctrl && self.keymap == Keymap::Modal => {
                KeyPress::plain(Key::Esc)
            }
            _ => press,
        }
    }

    fn at_command_boundary(&self) -> bool {
        self.mode == Mode::Normal && self.pending.is_idle() && self.prompt.is_none()
    }

    /// `.`: type the last change again. A count replaces the one it had.
    pub(crate) fn repeat_last_change(&mut self, count: Option<usize>) {
        self.repeatable = false;
        let mut keys = self.last_change.clone();
        if keys.is_empty() {
            return;
        }
        if let Some(count) = count {
            let digits = keys
                .iter()
                .take_while(|k| matches!(k.key, Key::Char('0'..='9')) && !k.ctrl)
                .count();
            let typed: Vec<KeyPress> = count
                .to_string()
                .chars()
                .map(|c| KeyPress::plain(Key::Char(c)))
                .collect();
            keys.splice(..digits, typed);
        }
        self.replaying = true;
        for press in keys {
            self.dispatch(press);
            self.clamp_cursor();
        }
        self.replaying = false;
    }

    /// Start a new undo step, unless a repeated change is being replayed (it
    /// is one step as a whole).
    pub(crate) fn undo_checkpoint(&mut self) {
        if !self.replaying {
            self.doc.undo_checkpoint();
        }
    }

    /// Mark the command being typed as one `.` must not repeat.
    pub(crate) fn not_repeatable(&mut self) {
        self.repeatable = false;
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
        if self.prompt.is_some() {
            let clean: String = text.chars().filter(|c| !c.is_control()).collect();
            self.prompt_insert(&clean);
        } else if self.mode == Mode::Insert {
            if !self.replaying {
                // So that `.` repeats it along with what was typed.
                self.recording.extend(text.chars().map(|c| match c {
                    '\n' => KeyPress::plain(Key::Enter),
                    c => KeyPress::plain(Key::Char(c)),
                }));
            }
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
        let origin = self
            .prompt
            .as_ref()
            .and_then(|prompt| self.doc.anchor(prompt.origin));
        for update in updates {
            match self.doc.import(update) {
                Ok(outcome) if !outcome.pending => {}
                _ => self.needs_sync = true,
            }
        }
        self.rope = Rope::from_str(&self.doc.text());
        let len = self.rope.len_chars();
        let resolve = |anchor: Option<Anchor>, fallback: usize| {
            anchor
                .and_then(|a| self.doc.resolve(&a))
                .unwrap_or(fallback)
                .min(len)
        };
        self.cursor = resolve(cursor, self.cursor);
        self.visual_start = resolve(visual_start, self.visual_start);
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.origin = origin
                .and_then(|a| self.doc.resolve(&a))
                .unwrap_or(prompt.origin)
                .min(len);
        }
        self.revision += 1;
        self.clamp_cursor();
    }

    // ---- the one place text changes --------------------------------------

    pub(crate) fn replace(&mut self, start: usize, end: usize, text: &str) {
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
        self.local_edits += 1;
    }

    /// After undo or redo: take the replica's text as it now is.
    pub(crate) fn reload(&mut self) -> Rope {
        self.revision += 1;
        std::mem::replace(&mut self.rope, Rope::from_str(&self.doc.text()))
    }

    pub(crate) fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.rope.len_chars());
        // While typing, the cursor may be on the empty line after a final
        // line break (having just pressed Enter there); otherwise that line
        // does not exist.
        let last = if self.mode == Mode::Insert {
            line_count(&self.rope) - 1
        } else {
            self.last_line()
        };
        let line = line_of(&self.rope, self.cursor).min(last);
        self.cursor = self.cursor.min(line_end(&self.rope, line));
        // Outside Insert mode the cursor sits on a character, not after one.
        // (While a search is being typed it previews a match, which is on a
        // character anyway.)
        if self.mode != Mode::Insert {
            self.cursor = self.cursor.min(last_char_start(&self.rope, line));
        }
        self.visual_start = self.visual_start.min(self.rope.len_chars());
    }

    pub(crate) fn line(&self) -> usize {
        line_of(&self.rope, self.cursor)
    }

    /// The last line the cursor can be on. As in Vim, a final line break
    /// ends the last line rather than starting an empty one. The plain keymap
    /// is the exception: there the cursor may sit after it, as in any
    /// conventional editor.
    pub(crate) fn last_line(&self) -> usize {
        let lines = line_count(&self.rope);
        let len = self.rope.len_chars();
        let ends_with_break = len > 0 && self.rope.char(len - 1) == '\n';
        if self.keymap == Keymap::Modal && lines > 1 && ends_with_break {
            lines - 2
        } else {
            lines - 1
        }
    }

    pub(crate) fn indent_of(&self, line: usize) -> String {
        let (start, text_start) = (
            line_start(&self.rope, line),
            first_non_blank(&self.rope, line),
        );
        self.rope.slice(start..text_start).to_string()
    }

    pub(crate) fn is_visual(&self) -> bool {
        matches!(self.mode, Mode::Visual | Mode::VisualLine)
    }

    pub(crate) fn leave_visual(&mut self) {
        if self.is_visual() {
            self.last_visual = Some((self.visual_start, self.cursor, self.mode));
            self.mode = Mode::Normal;
        }
    }

    /// Record that the cursor is about to make, or has made, a jump from
    /// `from`: for `''`, and for the host's way back.
    pub(crate) fn note_jump(&mut self, from: usize) {
        if from != self.cursor {
            self.jump_origin = Some(from);
            if let Some(anchor) = self.doc.anchor(from) {
                self.marks.insert('\'', anchor);
            }
        }
    }
}
