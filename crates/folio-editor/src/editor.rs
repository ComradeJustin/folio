use std::{collections::HashMap, sync::Arc, time::Instant};

use folio_core::{
    Anchor, NoteDoc,
    links::{Link, link_at},
};
use ropey::Rope;

use crate::{
    key::{Key, KeyPress, parse_keys},
    prompt::Substitution,
    search::Search,
    text::{
        first_difference, first_non_blank, last_char_start, line_count, line_end,
        line_end_with_break, line_of, line_start, line_string, next_grapheme,
    },
};

/// Indent text for Tab, and the shift unit of `>>`.
pub(crate) const INDENT: &str = "    ";

/// Number of undo steps with a stored cursor position.
const STEPS_KEPT: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

/// The set of key bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keymap {
    /// Vim-style: Normal, Insert and Visual modes.
    Modal,
    /// Keys that always insert text, as in a conventional editor.
    Plain,
}

/// A request that only the host of the editor can carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Request to close the whole window.
    Quit,
    QuitAnyway,
    /// Request to close the tab of the note.
    Close,
    CloseAnyway,
    /// Request to write pending changes to disk now.
    Save,
    SaveAll,
    Update,
    WriteClose,
    UpdateClose,
    WriteQuit,
    Revert,
    /// Request to open another note, by vault-relative path.
    Open(String),
    NextTab,
    PrevTab,
    /// Tab number, one-based.
    GotoTab(usize),
    /// Request to open the target note of the link under the cursor.
    FollowLink,
    /// Request to return to the cursor position before the last jump, in any
    /// note.
    Back,
    Forward,
    /// Request to show the menu of quick actions.
    Leader,
    FindNote,
    SearchNotes,
    Backlinks,
    Commands,
    Scroll(Scroll),
    /// `z=`: request for other spellings of the word under the cursor.
    Spelling,
    /// `zg`: request to accept the word under the cursor as correct from now
    /// on.
    GoodWord,
    /// `]s` and `[s`: request to go to the next or previous misspelled word.
    Misspelling {
        forward: bool,
    },
    /// `]d` and `[d`: request to go to the next or previous problem in the
    /// note, such as a code error.
    Problem {
        forward: bool,
    },
    /// `Ctrl-W v`, `:vsplit`: request for a side-by-side split. The new pane
    /// shows the note at the path, or this note if there is no path.
    Split(Option<String>),
    /// `Ctrl-W w` and related keys: request to move the focus to another pane.
    Pane(Focus),
    /// `Ctrl-W c`, `:close`: request to close the focused pane, if it is not
    /// the only pane.
    ClosePane,
    /// `Ctrl-W o`, `:only`: request to close every pane except the focused
    /// pane.
    OnlyPane,
    /// `:bdelete`: request to close the tab of the note and each pane that
    /// shows it.
    CloseTab,
    CloseTabAnyway,
}

/// The target pane for the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The pane that does not have the focus.
    Other,
    Left,
    Right,
}

/// A move of the view without a move of the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    /// Placement of the cursor line at the middle, the top or the bottom of the
    /// view.
    Center,
    Top,
    Bottom,
    Lines(isize),
}

/// The system clipboard interface of the editor.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn get_for_note(&mut self) -> Option<String> {
        self.get()
    }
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
    /// True if the motion stops one character before the target, as `t` and `T`
    /// do.
    pub till: bool,
}

/// A key prefix that requires one more character.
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
    /// `[` or `]`: a motion target that the next key names.
    Bracket {
        forward: bool,
    },
    /// `"`: the register for the next command.
    Register,
    /// `m`: the name of the mark to set.
    SetMark,
    /// `'` or `` ` ``: a jump to the line of a mark, or to its exact position.
    Mark {
        exact: bool,
    },
    /// `Z`: `ZZ` or `ZQ`.
    CapitalZ,
    /// Ctrl-W: a command for the panes of the window.
    Window,
}

#[derive(Debug, Default)]
pub(crate) struct Pending {
    pub count: Option<usize>,
    pub op: Option<Op>,
    pub op_count: Option<usize>,
    pub wait: Option<Wait>,
    /// Register that `"x` names, for the next command.
    pub register: Option<char>,
    /// Keys typed so far, for display.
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

/// A text position that moves with the text: an anchor where possible, else an
/// offset. An empty note has no character for an anchor.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    anchor: Option<Anchor>,
    pos: usize,
}

/// The last visual selection, for `gv` and the `'<,'>` range.
#[derive(Debug, Clone)]
pub(crate) struct LastVisual {
    pub start: Place,
    pub cursor: Place,
    pub mode: Mode,
}

/// Undo step data for the cursor placement of `u`, as in Vim.
#[derive(Debug, Clone)]
struct Step {
    /// Line and column of the cursor before the first change.
    cursor: (usize, usize),
    /// Start position of the earliest change.
    top: usize,
    /// True if that change starts with a line break, so the first changed line
    /// is the line below.
    at_break: bool,
    /// End of the last change in the current text. The step changed only the
    /// range from `top` to here.
    bottom: usize,
    /// Length of that range before the step.
    was: usize,
}

impl Step {
    /// Adds the range from `start` to `end`, now `now` characters long, to the
    /// changed range.
    fn take_in(&mut self, start: usize, end: usize, now: usize) {
        let (top, bottom) = (self.top.min(start), self.bottom.max(end));
        // Text beside the earlier range is not changed, so its old length
        // equals its current length.
        self.was += (self.top - top) + (bottom - self.bottom);
        self.top = top;
        self.bottom = bottom - (end - start) + now;
    }
}

/// A finished [`Step`], anchored at the character before the earliest change,
/// valid after edits by other writers.
#[derive(Debug, Clone)]
struct StepPlace {
    cursor: (usize, usize),
    /// Start position of the earliest change. It is valid at undo time only if
    /// `others` still matches the remote change count.
    top: usize,
    others: u64,
    /// Anchor at the character before the earliest change, for a stale `top`.
    /// `None` at the start of the text.
    before_top: Option<Place>,
    /// Line of the earliest change when the step occurred.
    top_line: usize,
    at_break: bool,
    /// Length of the changed range with the step undone, and with the step
    /// done.
    undone: usize,
    done: usize,
}

/// The state of a second view of the note: the cursor and the visible area of
/// another pane. The note owns the text, history, marks, registers and
/// searches, as a Vim buffer does.
pub struct Aside {
    cursor: Place,
    /// Text revision at which the positions here were last valid.
    revision: u64,
    want_col: Option<usize>,
    view_top: usize,
    view_rows: usize,
    page_lines: usize,
    /// Unfinished operation of the view. Only a stored focused view has one,
    /// such as a partial selection or search.
    mode: Mode,
    visual_start: usize,
    prompt: Option<Prompt>,
}

pub(crate) struct Prompt {
    /// `:` for a command, `/` or `?` for a search.
    pub kind: char,
    pub text: String,
    /// Cursor position when the prompt opened. An abandoned search returns the
    /// cursor here.
    pub origin: usize,
    /// The search as typed so far, for highlights during input.
    pub preview: Option<Search>,
    /// Index in the prompt history for Up and Down.
    pub recalled: Option<usize>,
}

/// A modal text editor over one note replica.
pub struct Editor {
    pub(crate) doc: Arc<NoteDoc>,
    pub(crate) actor: String,
    /// Mirror of the replica's text, for fast line and character lookups.
    pub(crate) rope: Rope,
    /// Line break for new lines, the same as the existing line breaks of the
    /// note.
    pub(crate) eol: &'static str,
    pub(crate) cursor: usize,
    /// Column that vertical movement tries to return to.
    pub(crate) want_col: Option<usize>,
    pub(crate) mode: Mode,
    pub(crate) keymap: Keymap,
    /// The end of a visual selection that is not the cursor.
    pub(crate) visual_start: usize,
    /// The last visual selection, for `gv` and the `'<,'>` range.
    pub(crate) last_visual: Option<LastVisual>,
    pub(crate) pending: Pending,
    pub(crate) prompt: Option<Prompt>,
    /// Registers: `"` unnamed, `0` the last yank, `a`-`z` named.
    pub(crate) registers: HashMap<char, Register>,
    /// Register that `"x` names for the command in progress.
    pub(crate) register_name: Option<char>,
    pub(crate) clipboard: Option<Box<dyn Clipboard>>,
    pub(crate) search: Option<Search>,
    /// True if the matches of the last search are highlighted, until `:noh`.
    pub(crate) highlight: bool,
    /// The last `:s`, for `&`, `g&` and a `:s` without a substitution.
    pub(crate) last_substitute: Option<Substitution>,
    pub(crate) last_find: Option<Find>,
    /// Marks, anchored to their text through edits by any writer.
    pub(crate) marks: HashMap<char, Anchor>,
    /// Cursor position before the last jump, until the host collects it.
    pub(crate) jump_origin: Option<usize>,
    pub(crate) message: Option<String>,
    /// Update blobs from local edits, not yet sent.
    pub(crate) outbox: Vec<Vec<u8>>,
    pub(crate) needs_sync: bool,
    pub(crate) revision: u64,
    /// Number of local edits, without merged remote edits.
    pub(crate) local_edits: u64,
    /// True while the editor handles a key, so changes come from a user
    /// command, not from the host.
    by_key: bool,
    pub(crate) page_lines: usize,
    pub(crate) view_top: usize,
    /// Number of lines in view, for `H`, `M` and `L`.
    pub(crate) view_rows: usize,
    pub(crate) last_typed: Option<Instant>,
    /// True if the editor waits for a register name after Ctrl-R in Insert
    /// mode.
    pub(crate) insert_register: bool,
    /// Start of the text typed in this insert. Ctrl-W and Ctrl-U stop here once
    /// before they continue into older text.
    pub(crate) insert_start: Option<usize>,
    /// True if the current line holds only automatic indentation. The editor
    /// removes it when the cursor leaves the line.
    pub(crate) auto_indent: bool,
    /// Total repeat count of the typed text in this insert, from the count of
    /// the insert command. `3ix` gives `xxx`.
    pub(crate) insert_count: usize,
    /// True if each repeat starts a new line, as after `o` and `O`.
    pub(crate) insert_opens: bool,
    /// Keys typed in this insert, for replay with a count.
    pub(crate) typed_in_insert: Vec<KeyPress>,
    /// True in Replace mode: Insert mode in which typed text overwrites the
    /// existing text.
    pub(crate) replacing: bool,
    /// Overwritten text for Backspace to restore: for each typed item, its
    /// character count and the replaced text. The replaced text is empty at the
    /// end of a line.
    pub(crate) overtyped: Vec<(usize, String)>,
    pub(crate) command_history: Vec<String>,
    pub(crate) search_history: Vec<String>,

    // State for the `.` repeat: the keys of the current command and of the last
    // text change.
    recording: Vec<KeyPress>,
    edits_at_command_start: u64,
    repeatable: bool,
    pub(crate) last_change: Vec<KeyPress>,
    pub(crate) replaying: bool,
    /// Start of a Visual mode command in the recording, and keys that reselect
    /// the same amount of text from the cursor. `.` repeats the command on that
    /// text, as in Vim.
    visual_command: Option<(usize, Vec<KeyPress>)>,

    // Undo state for the cursor of `u` and Ctrl-R, in sync with the two stacks
    // of the replica.
    step: Option<Step>,
    /// Position of the next change for undo, if it differs from the cursor.
    step_from: Option<(usize, usize)>,
    /// Number of merges of edits from elsewhere.
    remote_changes: u64,
    undo_steps: Vec<StepPlace>,
    redo_steps: Vec<StepPlace>,
    written_at: Option<usize>,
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
            last_substitute: None,
            last_find: None,
            marks: HashMap::new(),
            jump_origin: None,
            message: None,
            outbox: Vec::new(),
            needs_sync: false,
            revision: 0,
            local_edits: 0,
            by_key: false,
            page_lines: 20,
            view_top: 0,
            view_rows: 20,
            last_typed: None,
            insert_register: false,
            insert_start: None,
            auto_indent: false,
            insert_count: 1,
            insert_opens: false,
            typed_in_insert: Vec::new(),
            replacing: false,
            overtyped: Vec::new(),
            command_history: Vec::new(),
            search_history: Vec::new(),
            recording: Vec::new(),
            edits_at_command_start: 0,
            repeatable: true,
            last_change: Vec::new(),
            replaying: false,
            visual_command: None,
            step: None,
            step_from: None,
            remote_changes: 0,
            undo_steps: Vec::new(),
            redo_steps: Vec::new(),
            written_at: Some(0),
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

    /// Returns the zero-based line and column of the cursor, in characters.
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

    /// Returns the Visual mode selection as a half-open character range. The
    /// range includes a line break under the end of the selection.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        match self.mode {
            Mode::Visual => Some((lo, self.after_selected(hi))),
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

    /// Returns the position after the last selected character for a selection
    /// that ends at `hi`. An end on a line break includes the break, except on
    /// the last line.
    pub(crate) fn after_selected(&self, hi: usize) -> usize {
        let line = line_of(&self.rope, hi);
        if hi < line_end(&self.rope, line) {
            next_grapheme(&self.rope, hi)
        } else if line < self.last_line() {
            line_end_with_break(&self.rope, line)
        } else {
            line_end(&self.rope, line)
        }
    }

    /// Returns the prefix and the text of the command or search line in
    /// progress.
    pub fn prompt(&self) -> Option<(char, &str)> {
        self.prompt.as_ref().map(|p| (p.kind, p.text.as_str()))
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Returns the typed keys of an incomplete command, such as `2d`.
    pub fn pending_keys(&self) -> &str {
        &self.pending.keys
    }

    /// Returns a number that changes with each change of the text.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_modified(&self) -> bool {
        self.step.is_some() || self.written_at != Some(self.undo_steps.len())
    }

    pub fn mark_written(&mut self) {
        self.undo_checkpoint();
        self.written_at = Some(self.undo_steps.len());
    }

    /// Returns true if typed characters become text instead of commands, which
    /// is when an input method applies.
    pub fn wants_text(&self) -> bool {
        self.prompt.is_some() || self.mode == Mode::Insert
    }

    /// Returns the link under the cursor, if any.
    pub fn link_under_cursor(&self) -> Option<Link> {
        let (line, column) = self.line_col();
        link_at(&line_string(&self.rope, line), column)
    }

    /// Returns the search matches to highlight on the given lines, as half-open
    /// ranges. The matches are of the search in progress, or of the last search
    /// until `:noh`.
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

    /// Sets the first visible line and the number of visible lines. Paging
    /// commands and `H`, `M` and `L` use these values.
    pub fn set_view(&mut self, top_line: usize, lines: usize) {
        self.view_top = top_line;
        self.view_rows = lines.max(1);
        self.page_lines = lines.max(2);
    }

    pub fn set_page_lines(&mut self, lines: usize) {
        self.view_rows = lines.max(1);
        self.page_lines = lines.max(2);
    }

    pub fn set_clipboard(&mut self, clipboard: Box<dyn Clipboard>) {
        self.clipboard = Some(clipboard);
    }

    pub fn set_message(&mut self, message: impl Into<String>) {
        self.message = Some(message.into());
    }

    /// Moves the cursor to `pos` directly, as a mouse click does.
    pub fn set_cursor(&mut self, pos: usize) {
        self.pending = Pending::default();
        if self.is_visual() {
            self.leave_visual();
        }
        // In Insert mode, a cursor move ends the current insert, as a motion
        // key does.
        let moved = pos != self.cursor;
        let pos = match moved && self.typing_an_insert() {
            true => self.leave_typing_place(pos),
            false => pos,
        };
        self.cursor = pos;
        self.want_col = None;
        self.insert_start = None;
        self.auto_indent = false;
        self.clamp_cursor();
        if moved {
            self.break_insert(false);
        }
    }

    /// Returns true if typed keys form an insert that Escape ends, which
    /// excludes a replay by `.` or a count.
    fn typing_an_insert(&self) -> bool {
        self.keymap == Keymap::Modal && self.mode == Mode::Insert && !self.replaying
    }

    /// Cleans up the insert position before a cursor move to `pos`, as Escape
    /// does. Returns `pos` adjusted for removed text.
    fn leave_typing_place(&mut self, pos: usize) -> usize {
        self.keep_last_line();
        let (at, length) = (self.cursor, self.rope.len_chars());
        if line_of(&self.rope, pos) != self.line() {
            self.take_back_indent();
        }
        let taken = length - self.rope.len_chars();
        if pos >= at { pos - taken } else { pos }
    }

    /// Ends the current insert after a cursor move, as Escape does in Vim.
    /// `by_key` is true if the last recorded key moved the cursor.
    pub(crate) fn break_insert(&mut self, by_key: bool) {
        if !self.typing_an_insert() {
            return;
        }
        if self.repeatable && self.local_edits != self.edits_at_command_start {
            let mut keys = self.recording.clone();
            if by_key {
                keys.pop();
            }
            keys.push(KeyPress::plain(Key::Esc));
            self.last_change = keys;
        }
        self.undo_checkpoint();
        self.recording = parse_keys("i");
        self.edits_at_command_start = self.local_edits;
        self.repeatable = true;
        self.insert_start = Some(self.cursor);
        self.insert_count = 1;
        self.typed_in_insert.clear();
        self.overtyped.clear();
    }

    /// Moves the cursor to a zero-based line and column, and stores the origin
    /// for a jump back.
    pub fn jump_to(&mut self, line: usize, column: usize) {
        let from = self.cursor;
        let line = line.min(self.last_line());
        self.set_cursor(line_start(&self.rope, line) + column);
        self.note_jump(from);
    }

    /// Returns and clears the cursor position before the last jump, such as a
    /// search, `G` or a mark.
    pub fn take_jump(&mut self) -> Option<usize> {
        self.jump_origin.take()
    }

    /// Sets `text` as the current literal search, with match highlight, as `/`
    /// does.
    pub fn set_search_text(&mut self, text: &str) {
        self.search = Some(Search::new(&crate::search::literal(text), false));
        self.highlight = true;
    }

    /// Removes the highlight of search matches, as `:noh` does.
    pub fn clear_highlight(&mut self) {
        self.highlight = false;
    }

    /// Moves the cursor into the given lines, as a scroll of the view does.
    pub fn keep_cursor_in_lines(&mut self, first: usize, last: usize) {
        let line = line_of(&self.rope, self.cursor);
        let target = line.clamp(first, last.max(first)).min(self.last_line());
        if target != line {
            let col = *self
                .want_col
                .get_or_insert(self.cursor - line_start(&self.rope, line));
            // End the insert as a click elsewhere does.
            if self.typing_an_insert() {
                self.leave_typing_place(line_start(&self.rope, target));
            }
            let start = line_start(&self.rope, target);
            self.cursor = start.saturating_add(col).min(line_end(&self.rope, target));
            self.clamp_cursor();
            self.break_insert(false);
        }
    }

    /// Returns the idle mode: Normal mode, or Insert mode in the plain keymap.
    fn resting_mode(&self) -> Mode {
        match self.keymap {
            Keymap::Modal => Mode::Normal,
            Keymap::Plain => Mode::Insert,
        }
    }

    /// Cancels each unfinished operation, as Escape does, and returns to Normal
    /// mode. The host calls it before it moves the focus to another pane.
    pub fn settle(&mut self) {
        for _ in 0..3 {
            let resting =
                self.prompt.is_none() && self.mode == self.resting_mode() && self.pending.is_idle();
            if resting {
                break;
            }
            self.key(KeyPress::plain(Key::Esc));
        }
    }

    /// Returns a second view of the note at the current position.
    pub fn aside(&self) -> Aside {
        Aside {
            cursor: self.place(self.cursor),
            revision: self.revision,
            want_col: None,
            view_top: self.view_top,
            view_rows: self.view_rows,
            page_lines: self.page_lines,
            mode: self.resting_mode(),
            visual_start: self.cursor,
            prompt: None,
        }
    }

    /// Swaps the current view with `aside`: the cursor moves to the position of
    /// `aside`, and `aside` stores the old view. Hosts use it to change the
    /// focused pane or to draw the unfocused pane.
    pub fn swap_view(&mut self, aside: &mut Aside) {
        let here = Aside {
            cursor: self.place(self.cursor),
            revision: self.revision,
            want_col: self.want_col,
            view_top: self.view_top,
            view_rows: self.view_rows,
            page_lines: self.page_lines,
            mode: self.mode,
            visual_start: self.visual_start,
            prompt: self.prompt.take(),
        };
        let there = std::mem::replace(aside, here);
        // Use the exact offset for unchanged text: an anchor needs a character,
        // and a line end has none.
        let unchanged = there.revision == self.revision;
        self.cursor = match unchanged {
            true => there.cursor.pos,
            false => self.locate(&there.cursor),
        };
        self.visual_start = match unchanged {
            true => there.visual_start,
            false => self.cursor,
        };
        self.want_col = there.want_col;
        self.view_top = there.view_top;
        self.view_rows = there.view_rows;
        self.page_lines = there.page_lines;
        self.mode = there.mode;
        self.prompt = there.prompt;
        self.clamp_cursor();
    }

    /// Returns true in Replace mode, which [`Editor::mode`] reports as Insert
    /// mode.
    pub fn replacing(&self) -> bool {
        self.mode == Mode::Insert && self.replacing
    }

    pub fn key(&mut self, press: KeyPress) -> Option<Request> {
        self.message = None;
        let press = self.normalized(press);

        let recorded = !self.replaying && self.keymap == Keymap::Modal;
        if !self.replaying {
            if self.at_command_boundary() {
                self.recording.clear();
                self.edits_at_command_start = self.local_edits;
                self.repeatable = true;
            }
            // A selection command starts here, whatever keys or mouse drag made
            // the selection.
            if recorded && self.is_visual() && self.prompt.is_none() && self.pending.is_idle() {
                self.visual_command = Some((self.recording.len(), self.selection_keys()));
            }
            self.recording.push(press);
        }

        let edits = self.local_edits;
        self.by_key = true;
        let request = self.dispatch(press);
        self.by_key = false;
        self.clamp_cursor();

        if recorded
            && self.local_edits != edits
            && let Some((start, mut keys)) = self.visual_command.take()
        {
            let command = self.recording.split_off(start.min(self.recording.len()));
            keys.extend(command);
            self.recording = keys;
            self.repeatable = true;
        }
        if !self.is_visual() {
            self.visual_command = None;
        }

        // Store a finished command that changed the text for `.`.
        if recorded
            && self.at_command_boundary()
            && self.repeatable
            && self.local_edits != self.edits_at_command_start
        {
            self.last_change = std::mem::take(&mut self.recording);
        }
        request
    }

    /// Returns keys that select the same amount of text from the cursor: the
    /// same line count and characters on the last line.
    fn selection_keys(&self) -> Vec<KeyPress> {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
        // Count the `l` presses from one end to the other.
        let steps = |from: usize| {
            let mut pos = from;
            let mut count = 0;
            while pos < hi {
                let next = next_grapheme(&self.rope, pos);
                if next == pos {
                    break;
                }
                pos = next;
                count += 1;
            }
            count
        };
        let times = |count: usize, key: char| match count {
            0 => String::new(),
            count => format!("{count}{key}"),
        };
        let keys = if self.mode == Mode::VisualLine {
            format!("V{}", times(last - first, 'j'))
        } else if first == last {
            format!("v{}", times(steps(lo), 'l'))
        } else {
            let along = steps(line_start(&self.rope, last));
            format!("v{}0{}", times(last - first, 'j'), times(along, 'l'))
        };
        parse_keys(&keys)
    }

    /// Handles one key in the current mode.
    fn dispatch(&mut self, press: KeyPress) -> Option<Request> {
        let typing = self.mode == Mode::Insert;
        let request = self.dispatch_key(press);
        if self.mode != Mode::Insert {
            self.insert_start = None;
            self.auto_indent = false;
            self.insert_count = 1;
            self.replacing = false;
            self.typed_in_insert.clear();
            self.overtyped.clear();
        } else if !typing && self.keymap == Keymap::Modal {
            // Insert mode starts here.
            self.insert_start = Some(self.cursor);
            self.typed_in_insert.clear();
            self.overtyped.clear();
        }
        request
    }

    fn dispatch_key(&mut self, press: KeyPress) -> Option<Request> {
        // Ctrl-Tab switches tabs in every mode and state.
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
            // Store the key for replay if the insert has a count.
            if press.key != Key::Esc {
                self.typed_in_insert.push(press);
            }
            self.insert_key(press)
        } else {
            self.normal_key(press)
        }
    }

    /// Maps Ctrl-[ and Ctrl-C to Escape, as Vim does.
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

    /// Repeats the last change for `.`. A count replaces the old count and
    /// stays for later repeats.
    pub(crate) fn repeat_last_change(&mut self, count: Option<usize>) {
        self.repeatable = false;
        if self.last_change.is_empty() {
            return;
        }
        if let Some(count) = count {
            self.last_change = with_count(&self.last_change, count);
        }
        self.replaying = true;
        for press in self.last_change.clone() {
            self.dispatch(press);
            self.clamp_cursor();
        }
        self.replaying = false;
    }

    /// Records `keys` as the start of an Insert mode that the host enters
    /// without a key, for `.`.
    pub(crate) fn begin_insert_as(&mut self, keys: &str) {
        if self.keymap == Keymap::Modal && !self.replaying {
            self.recording = parse_keys(keys);
            self.edits_at_command_start = self.local_edits;
            self.repeatable = true;
        }
        self.insert_start = Some(self.cursor);
        self.auto_indent = false;
        self.insert_count = 1;
        self.replacing = false;
        self.typed_in_insert.clear();
        self.overtyped.clear();
    }

    /// Appends to the recorded command the keys equivalent to a host action in
    /// Insert mode.
    pub(crate) fn record_keys(&mut self, keys: impl IntoIterator<Item = KeyPress>) {
        if self.keymap == Keymap::Modal && !self.replaying {
            let keys: Vec<KeyPress> = keys.into_iter().collect();
            // A count also replays these keys.
            if self.mode == Mode::Insert {
                self.typed_in_insert.extend(&keys);
            }
            self.recording.extend(keys);
        }
    }

    /// Starts a new undo step, unless a repeated change replays as one step.
    pub(crate) fn undo_checkpoint(&mut self) {
        // Clear the start position of a change that did not occur.
        self.step_from = None;
        if !self.replaying {
            self.close_step();
            self.doc.undo_checkpoint();
        }
    }

    /// Excludes host edits after `before` edits from the command in progress.
    /// The command is a `.` change only if it changes text itself.
    pub(crate) fn not_the_command(&mut self, before: u64) {
        self.edits_at_command_start += self.local_edits - before;
    }

    /// Marks the command in progress as not repeatable by `.`.
    pub(crate) fn not_repeatable(&mut self) {
        self.repeatable = false;
    }

    /// Types keys in the Vim notation of [`parse_keys`] and returns the
    /// requests.
    pub fn feed(&mut self, notation: &str) -> Vec<Request> {
        parse_keys(notation)
            .into_iter()
            .filter_map(|press| self.key(press))
            .collect()
    }

    /// Inserts text that arrives whole: committed input method text, or a
    /// paste.
    pub fn insert_text(&mut self, text: &str) {
        if self.prompt.is_some() {
            let clean: String = text.chars().filter(|c| !c.is_control()).collect();
            self.prompt_insert(&clean);
        } else if self.mode == Mode::Insert {
            // Record the text for `.` with the typed keys.
            self.record_keys(typed(text));
            self.type_in(text);
        }
    }

    /// Returns the update blobs from local edits since the last call. The host
    /// sends them to the daemon.
    pub fn take_updates(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outbox)
    }

    /// Returns true if an applied remote update depends on a missing update. A
    /// true result requires a resync request from the host.
    pub fn take_needs_sync(&mut self) -> bool {
        std::mem::take(&mut self.needs_sync)
    }

    /// Merges edits from elsewhere. The cursor stays on the same text.
    pub fn apply_remote(&mut self, updates: &[Vec<u8>]) {
        if updates.is_empty() {
            return;
        }
        let cursor = self.place(self.cursor);
        let visual_start = self.place(self.visual_start);
        let insert_start = self.insert_start.map(|pos| self.place(pos));
        let origin = self.prompt.as_ref().map(|prompt| self.place(prompt.origin));
        // The open change stays one undo step, and its start moves with the
        // text.
        let step_top = self.step.as_ref().map(|step| self.place(step.top));
        for update in updates {
            match self.doc.import(update) {
                Ok(outcome) if !outcome.pending => {}
                _ => self.needs_sync = true,
            }
        }
        self.rope = Rope::from_str(&self.doc.text());
        self.remote_changes += 1;
        self.cursor = self.locate(&cursor);
        self.visual_start = self.locate(&visual_start);
        self.insert_start = insert_start.map(|place| self.locate(&place));
        if let Some(origin) = origin {
            let origin = self.locate(&origin);
            if let Some(prompt) = self.prompt.as_mut() {
                prompt.origin = origin;
            }
        }
        if let Some(top) = step_top {
            let top = self.locate(&top);
            if let Some(step) = self.step.as_mut() {
                // The end of the changed range moves with its start.
                step.bottom = (step.bottom + top).saturating_sub(step.top).max(top);
                step.top = top;
            }
        }
        self.revision += 1;
        self.clamp_cursor();
    }

    /// Returns an anchored position that stays valid after changes around it.
    pub(crate) fn place(&self, pos: usize) -> Place {
        Place {
            anchor: self.doc.anchor(pos),
            pos,
        }
    }

    /// Returns the current offset of a marked position.
    pub(crate) fn locate(&self, place: &Place) -> usize {
        place
            .anchor
            .as_ref()
            .and_then(|anchor| self.doc.resolve(anchor))
            .unwrap_or(place.pos)
            .min(self.rope.len_chars())
    }

    // ---- the one place where text changes --------------------------------

    pub(crate) fn replace(&mut self, start: usize, end: usize, text: &str) {
        if start == end && text.is_empty() {
            return;
        }
        let open_ended = !self.ends_with_break();
        if !self.splice(start, end, text) {
            return;
        }
        // Give an empty last line its own break: here a break ends a line, not
        // starts one.
        let by_command = self.by_key && self.keymap == Keymap::Modal && self.mode != Mode::Insert;
        if by_command && open_ended && self.ends_with_break() {
            let len = self.rope.len_chars();
            self.splice(len, len, self.eol);
        }
    }

    /// Changes the replica and its text mirror. Returns false if the replica
    /// rejects the change.
    fn splice(&mut self, start: usize, end: usize, text: &str) -> bool {
        match self.doc.splice(&self.actor, start, end - start, text) {
            Ok(update) => {
                if !update.is_empty() {
                    self.outbox.push(update);
                }
            }
            Err(e) => {
                self.message = Some(format!("folio cannot apply the edit: {e}"));
                return false;
            }
        }
        self.note_change(start, end, text);
        self.rope.remove(start..end);
        self.rope.insert(start, text);
        self.revision += 1;
        self.local_edits += 1;
        true
    }

    /// Returns true if the text ends with a line break.
    pub(crate) fn ends_with_break(&self) -> bool {
        let len = self.rope.len_chars();
        len > 0 && self.rope.char(len - 1) == '\n'
    }

    /// Records a pending change for the open undo step.
    fn note_change(&mut self, start: usize, end: usize, text: &str) {
        let is_break = |c: char| c == '\n' || c == '\r';
        let at_break = if end > start {
            is_break(self.rope.char(start))
        } else {
            // A break at the start of a line does not shift the first changed
            // line.
            text.starts_with(is_break) && start > line_start(&self.rope, line_of(&self.rope, start))
        };
        let now = text.chars().count();
        match self.step.as_mut() {
            Some(step) => {
                if start < step.top {
                    step.at_break = at_break;
                }
                step.take_in(start, end, now);
            }
            None => {
                self.step = Some(Step {
                    cursor: self.step_from.unwrap_or(self.line_col()),
                    top: start,
                    at_break,
                    bottom: start + now,
                    was: end - start,
                })
            }
        }
        self.step_from = None;
    }

    /// Sets the undo position of the next change to this line and column, not
    /// the cursor. The column can be absent now and present at redo.
    pub(crate) fn undo_from(&mut self, line: usize, column: usize) {
        self.step_from = Some((line, column));
    }

    /// Marks lines `first` to `last` as changed by a linewise command. Undo
    /// returns the cursor to its position in them.
    pub(crate) fn changed_lines(&mut self, first: usize, last: usize) {
        let (start, end) = (
            line_start(&self.rope, first),
            line_end(&self.rope, last.max(first)),
        );
        if let Some(step) = self.step.as_mut() {
            if start < step.top {
                step.at_break = false;
            }
            step.take_in(start, end, end - start);
        }
    }

    /// Returns true if an edit exists after the end of the last undo step.
    pub(crate) fn has_changed(&self) -> bool {
        self.step.is_some()
    }

    /// Closes the current undo step and stores the data that `u` needs.
    fn close_step(&mut self) {
        let Some(step) = self.step.take() else {
            return;
        };
        let top = step.top.min(self.rope.len_chars());
        if self.written_at.is_some_and(|at| at > self.undo_steps.len()) {
            self.written_at = None;
        }
        self.undo_steps.push(StepPlace {
            cursor: step.cursor,
            top,
            others: self.remote_changes,
            before_top: (top > 0).then(|| self.place(top - 1)),
            top_line: line_of(&self.rope, top),
            at_break: step.at_break,
            undone: step.was,
            done: step.bottom.saturating_sub(step.top),
        });
        // A new change clears the redo history.
        self.redo_steps.clear();
        if self.undo_steps.len() > STEPS_KEPT {
            self.undo_steps.remove(0);
            self.written_at = self.written_at.and_then(|at| at.checked_sub(1));
        }
    }

    /// Undoes or redoes `count` steps, and moves the cursor to the place of the
    /// last step.
    pub(crate) fn undo(&mut self, redo: bool, count: usize) {
        // `.` repeats changes, not the undo of changes.
        self.not_repeatable();
        self.close_step();
        for _ in 0..count {
            // The cursor keeps this column while it stays in the restored text.
            let column = self.want_col.unwrap_or(self.line_col().1);
            let step = if redo {
                self.doc.redo()
            } else {
                self.doc.undo()
            };
            // The replica moves a step from one stack to the other in all
            // cases, so the editor does the same.
            let place = if redo {
                self.redo_steps.pop()
            } else {
                self.undo_steps.pop()
            };
            if let Some(place) = place.clone() {
                if redo {
                    self.undo_steps.push(place);
                } else {
                    self.redo_steps.push(place);
                }
            }
            match step {
                Ok(update) if !update.is_empty() => {
                    self.outbox.push(update);
                    let before = self.reload();
                    match place {
                        Some(place) => self.go_to_step(&place, redo, column),
                        None => {
                            self.cursor = first_difference(&before, &self.rope);
                            self.want_col = None;
                        }
                    }
                }
                Ok(_) => {
                    let edge = if redo { "newest" } else { "oldest" };
                    self.message = Some(format!("Already at {edge} change"));
                    break;
                }
                Err(e) => {
                    self.message = Some(format!("folio cannot undo: {e}"));
                    break;
                }
            }
        }
    }

    /// Moves the cursor where Vim puts it after an undo or redo of `step`. Uses
    /// the old cursor line if it is in or next to the changed lines, else
    /// `column` on the first changed line.
    fn go_to_step(&mut self, step: &StepPlace, redo: bool, column: usize) {
        let top = match &step.before_top {
            _ if step.others == self.remote_changes => step.top.min(self.rope.len_chars()),
            Some(place) => self.locate(place) + 1,
            None => 0,
        };
        let top_line = line_of(&self.rope, top);
        let last = self.last_line();
        let first = top_line + usize::from(step.at_break);
        // The step's length in the current text gives the number of lines after
        // the first.
        let length = if redo { step.done } else { step.undone };
        let end = (top + length).min(self.rope.len_chars());
        let after = match length {
            0 => first,
            _ => (line_of(&self.rope, end - 1) + 1).max(first),
        };
        // Adjust for lines that other writers added or removed above the step.
        let was_on = (step.cursor.0 + top_line).saturating_sub(step.top_line);
        if was_on + 1 < first || was_on > after {
            self.go_to_column(first, column);
        } else if was_on > last {
            // The old cursor line and all lines after it no longer exist.
            self.go_to_column(last, column);
        } else {
            self.go_to_column(was_on, step.cursor.1);
        }
    }

    /// Moves the cursor to `column` on `line`, or to the line end if the line
    /// is shorter.
    pub(crate) fn go_to_column(&mut self, line: usize, column: usize) {
        let line = line.min(self.last_line());
        self.cursor = line_start(&self.rope, line)
            .saturating_add(column)
            .min(line_end(&self.rope, line));
        self.want_col = None;
        self.clamp_cursor();
    }

    /// Replaces the text with the replica text after an undo or redo, and
    /// returns the old text.
    pub(crate) fn reload(&mut self) -> Rope {
        self.revision += 1;
        std::mem::replace(&mut self.rope, Rope::from_str(&self.doc.text()))
    }

    pub(crate) fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.rope.len_chars());
        // In Insert mode only, the cursor can be on the empty line after a
        // final line break.
        let last = if self.mode == Mode::Insert {
            line_count(&self.rope) - 1
        } else {
            self.last_line()
        };
        let line = line_of(&self.rope, self.cursor).min(last);
        self.cursor = self.cursor.min(line_end(&self.rope, line));
        // In Normal mode the cursor is on a character, not after a character.
        if self.mode == Mode::Normal {
            self.cursor = self.cursor.min(last_char_start(&self.rope, line));
        }
        self.visual_start = self.visual_start.min(self.rope.len_chars());
    }

    pub(crate) fn line(&self) -> usize {
        line_of(&self.rope, self.cursor)
    }

    /// Returns the last line that the cursor can be on. In the modal keymap, a
    /// final line break ends the last line, as in Vim.
    pub(crate) fn last_line(&self) -> usize {
        let lines = line_count(&self.rope);
        if self.keymap == Keymap::Modal && lines > 1 && self.ends_with_break() {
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
            self.last_visual = Some(LastVisual {
                start: self.place(self.visual_start),
                cursor: self.place(self.cursor),
                mode: self.mode,
            });
            self.mode = Mode::Normal;
        }
    }

    /// Records a jump from `from` for `''` and for back navigation in the host.
    /// Does nothing if `from` is the cursor position.
    pub(crate) fn note_jump(&mut self, from: usize) {
        if from != self.cursor {
            self.jump_origin = Some(from);
            if let Some(anchor) = self.doc.anchor(from) {
                self.marks.insert('\'', anchor);
            }
        }
    }
}

/// Returns the keys that type `text` in Insert mode.
pub(crate) fn typed(text: &str) -> impl Iterator<Item = KeyPress> + '_ {
    text.chars().map(|c| match c {
        '\n' => KeyPress::plain(Key::Enter),
        c => KeyPress::plain(Key::Char(c)),
    })
}

/// Returns the keys of a change with its count replaced by `count`. Puts the
/// one count in front, as Vim does for a repeat.
fn with_count(keys: &[KeyPress], count: usize) -> Vec<KeyPress> {
    let char_at = |i: usize| match keys.get(i) {
        Some(press) if !press.ctrl && !press.alt => match press.key {
            Key::Char(c) => Some(c),
            _ => None,
        },
        _ => None,
    };
    // A count cannot start with zero, because `0` is a motion.
    let after_count = |mut i: usize| {
        if matches!(char_at(i), Some('1'..='9')) {
            while matches!(char_at(i), Some('0'..='9')) {
                i += 1;
            }
        }
        i
    };
    let mut out = Vec::new();
    let mut i = 0;
    // A register and a count can come in either order.
    loop {
        if char_at(i) == Some('"') && i + 1 < keys.len() {
            out.extend_from_slice(&keys[i..i + 2]);
            i += 2;
        } else if after_count(i) > i {
            i = after_count(i);
        } else {
            break;
        }
    }
    out.extend(typed(&count.to_string()));
    // Copy the operator and drop the count before its motion.
    let operator = match (char_at(i), char_at(i + 1)) {
        (Some('d' | 'c' | 'y' | '<' | '>'), _) => 1,
        (Some('g'), Some('u' | 'U' | '~')) => 2,
        _ => 0,
    };
    out.extend_from_slice(&keys[i..i + operator]);
    i = after_count(i + operator);
    out.extend_from_slice(&keys[i..]);
    out
}
