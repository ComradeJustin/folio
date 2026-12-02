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

/// What Tab inserts and what `>>` shifts by.
pub(crate) const INDENT: &str = "    ";

/// How many undo steps the cursor is remembered for.
const STEPS_KEPT: usize = 1000;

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
    /// `:qa!`: close the whole window even if edits could not be saved.
    QuitAnyway,
    /// Close this note's tab.
    Close,
    /// `:q!`, `ZQ`: close it even if edits could not be saved.
    CloseAnyway,
    /// Write pending changes to disk now.
    Save,
    SaveAll,
    Update,
    WriteClose,
    UpdateClose,
    WriteQuit,
    Revert,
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
    /// `Ctrl-W v`, `:vsplit`: show two notes side by side. With a path, the
    /// note there is the one shown beside this one; with none, this note is
    /// shown twice.
    Split(Option<String>),
    /// `Ctrl-W w` and the like: give the keys to another pane.
    Pane(Focus),
    /// `Ctrl-W c`, `:close`: close the pane that has the keys, if it is not
    /// the only one.
    ClosePane,
    /// `Ctrl-W o`, `:only`: close every pane but the one that has the keys.
    OnlyPane,
    /// `:bdelete`: close the note's tab, and with it any pane showing it.
    CloseTab,
    /// `:bdelete!`: the same, even if edits could not be saved.
    CloseTabAnyway,
}

/// Which pane the keys are to go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The one that has not got them.
    Other,
    Left,
    Right,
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
    /// Ctrl-W: something to do with the panes of the window.
    Window,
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

/// A place in the text that stays with the text as it changes: a marker
/// where one can be had, and the offset to fall back on where it cannot (an
/// empty note has nothing to mark).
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

/// What `u` has to know of an undo step to leave the cursor where Vim would:
/// where the cursor was when the step's first change was made, and where
/// the earliest of its changes starts.
#[derive(Debug, Clone)]
struct Step {
    /// Line and column of the cursor before the first change.
    cursor: (usize, usize),
    /// Where the earliest change starts.
    top: usize,
    /// Whether that change starts with a line break, which leaves the line
    /// it starts on as it was: the first line changed is the one below.
    at_break: bool,
    /// Just past the last of the changes, in the text as it is now. From
    /// `top` to here is all that the step has touched.
    bottom: usize,
    /// How long that stretch was before the step touched it.
    was: usize,
}

impl Step {
    /// Take the stretch from `start` to `end` into what the step has
    /// touched; it comes to be `now` long.
    fn take_in(&mut self, start: usize, end: usize, now: usize) {
        let (top, bottom) = (self.top.min(start), self.bottom.max(end));
        // What is taken in beside what was there already was as it is.
        self.was += (self.top - top) + (bottom - self.bottom);
        self.top = top;
        self.bottom = bottom - (end - start) + now;
    }
}

/// A finished [`Step`], kept in a form that other writers' edits do not put
/// out: the character before the earliest change is marked, and lines are
/// counted from it.
#[derive(Debug, Clone)]
struct StepPlace {
    cursor: (usize, usize),
    /// Where the earliest change starts, which is where it still starts
    /// when the step comes to be undone unless another writer has changed
    /// the text since: `others` is how many times one had when the step was
    /// made.
    top: usize,
    others: u64,
    /// For then: the character just before the earliest change; none at
    /// the very start of the text. (It is no use otherwise: a character
    /// that a later step took out and undoing put back is a new one.)
    before_top: Option<Place>,
    /// The line the earliest change started on when the step was made.
    top_line: usize,
    at_break: bool,
    /// How long the stretch the step touched is with the step undone, and
    /// with it done.
    undone: usize,
    done: usize,
}

/// Where a second view of the note is: the cursor of another pane that
/// shows it, and what that pane has in view. The text is the one note's,
/// with its history, marks, registers and searches, as a buffer's is in Vim
/// however many windows show it; a view has only its own place in it, which
/// stays on the text it was on as the text changes.
pub struct Aside {
    cursor: Place,
    /// The text that the positions here were last right for as they stand.
    revision: u64,
    want_col: Option<usize>,
    view_top: usize,
    view_rows: usize,
    page_lines: usize,
    /// What the view is in the middle of. A view that has not the keys is
    /// in the middle of nothing; but the editor's own view is kept here
    /// while it looks from the other, with a selection or a search half
    /// made.
    mode: Mode,
    visual_start: usize,
    prompt: Option<Prompt>,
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
    pub(crate) last_visual: Option<LastVisual>,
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
    /// The last `:s`, for `&`, `g&` and a `:s` that does not say what.
    pub(crate) last_substitute: Option<Substitution>,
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
    /// True while a key is being acted on: what changes then is changed by
    /// a command of the user's, not by the host on their behalf.
    by_key: bool,
    pub(crate) page_lines: usize,
    pub(crate) view_top: usize,
    /// How many lines the view shows, for `H`, `M` and `L`.
    pub(crate) view_rows: usize,
    pub(crate) last_typed: Option<Instant>,
    /// Waiting for the register name after Ctrl-R in Insert mode.
    pub(crate) insert_register: bool,
    /// Where the text being typed in Insert mode starts: Ctrl-W and Ctrl-U
    /// stop there once before going on into what was there before.
    pub(crate) insert_start: Option<usize>,
    /// True while the line being typed has nothing on it but indentation
    /// the editor put there. Leaving the line like that takes it back.
    pub(crate) auto_indent: bool,
    /// How many times what is typed in this insert is typed in all: the
    /// count given to the command that started it (`3ix` is `xxx`).
    pub(crate) insert_count: usize,
    /// True if each of those times starts a line of its own, as after `o`
    /// and `O`.
    pub(crate) insert_opens: bool,
    /// The keys typed in this insert so far, to be typed again for a count.
    pub(crate) typed_in_insert: Vec<KeyPress>,
    /// Replace mode: Insert mode in which what is typed goes over what is
    /// there.
    pub(crate) replacing: bool,
    /// What has been typed over, for Backspace to put back: for each thing
    /// typed, how many characters it came to and the text it took the
    /// place of (nothing, at the end of a line).
    pub(crate) overtyped: Vec<(usize, String)>,
    pub(crate) command_history: Vec<String>,
    pub(crate) search_history: Vec<String>,

    // Repeating the last change with `.`: the keys of the command being
    // typed, and the keys of the last command that changed the text.
    recording: Vec<KeyPress>,
    edits_at_command_start: u64,
    repeatable: bool,
    pub(crate) last_change: Vec<KeyPress>,
    pub(crate) replaying: bool,
    /// For a command typed in Visual mode: where in the recording it starts,
    /// and keys that select as much text again from wherever the cursor is.
    /// `.` repeats the command on that, as Vim does, not on whatever the
    /// keys that made the selection would select the next time.
    visual_command: Option<(usize, Vec<KeyPress>)>,

    // Where `u` and Ctrl-R leave the cursor: the undo step being made, and
    // those made and undone, in step with the replica's own two stacks.
    step: Option<Step>,
    /// Where the next change is to be taken as made from, if not from where
    /// the cursor is.
    step_from: Option<(usize, usize)>,
    /// How many times edits made elsewhere have been merged in.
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

    /// The selected range in Visual mode, as a half-open character range. It
    /// takes in a line break when the selection's end is on one.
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

    /// Just past the last character of a selection whose later end is at
    /// `hi`. An end on a line break (after `$`, or on an empty line) takes
    /// the break in; the last line has none to give.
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

    pub fn is_modified(&self) -> bool {
        self.step.is_some() || self.written_at != Some(self.undo_steps.len())
    }

    pub fn mark_written(&mut self) {
        self.undo_checkpoint();
        self.written_at = Some(self.undo_steps.len());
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

    /// Which lines are on screen: the first one, and how many of the note's
    /// lines are in view. Sizes the paging commands and places `H`, `M` and
    /// `L`.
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

    /// Put the cursor somewhere directly, as a mouse click does.
    pub fn set_cursor(&mut self, pos: usize) {
        self.pending = Pending::default();
        if self.is_visual() {
            self.leave_visual();
        }
        // In Insert mode, what is typed next is typed here, and nothing of
        // the place the cursor has left bears on it: what was typed there
        // is an insert that is over, as it is when a key moves the cursor.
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

    /// True while keys typed go into the note as an insert that Escape will
    /// end: Insert mode of the modal keymap, and not a change being typed
    /// again by `.` or for a count.
    fn typing_an_insert(&self) -> bool {
        self.keymap == Keymap::Modal && self.mode == Mode::Insert && !self.replaying
    }

    /// The cursor is about to be taken from where text is being typed to
    /// `pos`. The place is left as Escape would leave it: a last line that
    /// was emptied is a line still, and indentation that nothing was typed
    /// after is taken back if the cursor is leaving its line. Gives `pos` as
    /// it is once that is done.
    fn leave_typing_place(&mut self, pos: usize) -> usize {
        self.keep_last_line();
        let (at, length) = (self.cursor, self.rope.len_chars());
        if line_of(&self.rope, pos) != self.line() {
            self.take_back_indent();
        }
        let taken = length - self.rope.len_chars();
        if pos >= at { pos - taken } else { pos }
    }

    /// The cursor has been moved while text was being typed, by a key that
    /// moves it or by the host (a click, say). As in Vim, what was typed
    /// before is an insert that ended there, as if with Escape: an undo
    /// step of its own, and what `.` repeats until something else is
    /// typed. What is typed next is a new insert, as if after `i`, and a
    /// count the first had is not its count. `by_key` says that the key
    /// that moved the cursor is the last one recorded.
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
            // (Text being typed is left as a click elsewhere leaves it.)
            if self.typing_an_insert() {
                self.leave_typing_place(line_start(&self.rope, target));
            }
            let start = line_start(&self.rope, target);
            self.cursor = start.saturating_add(col).min(line_end(&self.rope, target));
            self.clamp_cursor();
            self.break_insert(false);
        }
    }

    /// The mode in which nothing is half done: Normal mode, or in the plain
    /// keymap the only one there is.
    fn resting_mode(&self) -> Mode {
        match self.keymap {
            Keymap::Modal => Mode::Normal,
            Keymap::Plain => Mode::Insert,
        }
    }

    /// Leave whatever is half done, as Escape does: a command or search
    /// being typed, text being typed, a selection. The host asks for this
    /// before the keys go to another pane, which is left as a window is
    /// left in Vim: in Normal mode.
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

    /// A second view of the note, which starts where this one is.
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

    /// Look at the note from another view of it: the cursor goes to where
    /// that view has it, and `aside` keeps where this one was, to change
    /// back by. A host does this to give the keys to the other of two
    /// panes that show the note, and a frontend to draw the pane that has
    /// not got them, changing back when it has.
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
        // Where the text has not changed since, the cursor is exactly where
        // it was: a marker is only as good as the character it is on, and
        // there may have been none (past the end of a line, while typing).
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

    /// True in Replace mode, which [`Editor::mode`] reports as Insert mode:
    /// what is typed goes over what is there instead of in front of it.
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
            // A command typed on a selection starts here, whatever keys (or
            // drag of the mouse) made the selection.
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

        // A finished command that changed the text is what `.` repeats.
        if recorded
            && self.at_command_boundary()
            && self.repeatable
            && self.local_edits != self.edits_at_command_start
        {
            self.last_change = std::mem::take(&mut self.recording);
        }
        request
    }

    /// Keys that select, from the cursor, as much text as is selected now:
    /// as many lines, and as many characters on the last of them.
    fn selection_keys(&self) -> Vec<KeyPress> {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
        // How many times `l` has to be pressed to get from one to the other.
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

    /// One key, in whatever mode the editor is in.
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
            // (Kept in case the insert has a count, to be typed again.)
            if press.key != Key::Esc {
                self.typed_in_insert.push(press);
            }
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

    /// `.`: type the last change again. A count takes the place of the one
    /// it had, and is the one it has from then on.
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

    /// The host has put the editor in Insert mode without a key being
    /// pressed. `.` must see what is typed next as an insert, so the command
    /// is recorded as starting with the keys that would have done the same.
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

    /// Add to the command being recorded the keys that would have done what
    /// the host has just done in Insert mode on the user's behalf.
    pub(crate) fn record_keys(&mut self, keys: impl IntoIterator<Item = KeyPress>) {
        if self.keymap == Keymap::Modal && !self.replaying {
            let keys: Vec<KeyPress> = keys.into_iter().collect();
            // (They are part of what a count types again, too.)
            if self.mode == Mode::Insert {
                self.typed_in_insert.extend(&keys);
            }
            self.recording.extend(keys);
        }
    }

    /// Start a new undo step, unless a repeated change is being replayed (it
    /// is one step as a whole).
    pub(crate) fn undo_checkpoint(&mut self) {
        // (Said of a change that was not made after all.)
        self.step_from = None;
        if !self.replaying {
            self.close_step();
            self.doc.undo_checkpoint();
        }
    }

    /// The host has changed the text on its own account (a box ticked, a
    /// label set) since there were `before` edits. If a command is being
    /// typed meanwhile, that is no part of it: the command is a change for
    /// `.` to repeat only if it changes something itself.
    pub(crate) fn not_the_command(&mut self, before: u64) {
        self.edits_at_command_start += self.local_edits - before;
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
            // So that `.` repeats it along with what was typed.
            self.record_keys(typed(text));
            self.type_in(text);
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
        let cursor = self.place(self.cursor);
        let visual_start = self.place(self.visual_start);
        let insert_start = self.insert_start.map(|pos| self.place(pos));
        let origin = self.prompt.as_ref().map(|prompt| self.place(prompt.origin));
        // (The change being made is still one undo step; where it starts
        // moves with the text.)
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
                // (What it has touched goes along with where it starts.)
                step.bottom = (step.bottom + top).saturating_sub(step.top).max(top);
                step.top = top;
            }
        }
        self.revision += 1;
        self.clamp_cursor();
    }

    /// Mark a position so that it can be found again after the text has
    /// changed around it.
    pub(crate) fn place(&self, pos: usize) -> Place {
        Place {
            anchor: self.doc.anchor(pos),
            pos,
        }
    }

    /// Where a marked position is now.
    pub(crate) fn locate(&self, place: &Place) -> usize {
        place
            .anchor
            .as_ref()
            .and_then(|anchor| self.doc.resolve(anchor))
            .unwrap_or(place.pos)
            .min(self.rope.len_chars())
    }

    // ---- the one place text changes --------------------------------------

    pub(crate) fn replace(&mut self, start: usize, end: usize, text: &str) {
        if start == end && text.is_empty() {
            return;
        }
        let open_ended = !self.ends_with_break();
        if !self.splice(start, end, text) {
            return;
        }
        // A command has emptied the last line of a note that does not end
        // with a line break, or has put a break at its very end. The line
        // after that break is a line of the note, as it is in Vim, and here
        // a line break ends the last line rather than starting another: so
        // the empty line is given a break of its own, to be the line the
        // cursor is on. (While typing, the cursor may be past the last
        // break anyway, and what is typed there is the line.)
        let by_command = self.by_key && self.keymap == Keymap::Modal && self.mode != Mode::Insert;
        if by_command && open_ended && self.ends_with_break() {
            let len = self.rope.len_chars();
            self.splice(len, len, self.eol);
        }
    }

    /// Change the replica and the mirror of its text. False if the replica
    /// would not have it.
    fn splice(&mut self, start: usize, end: usize, text: &str) -> bool {
        match self.doc.splice(&self.actor, start, end - start, text) {
            Ok(update) => {
                if !update.is_empty() {
                    self.outbox.push(update);
                }
            }
            Err(e) => {
                self.message = Some(format!("Edit failed: {e}"));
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

    /// True if the text ends with a line break.
    pub(crate) fn ends_with_break(&self) -> bool {
        let len = self.rope.len_chars();
        len > 0 && self.rope.char(len - 1) == '\n'
    }

    /// Note, for the undo step being made, a change about to be applied.
    fn note_change(&mut self, start: usize, end: usize, text: &str) {
        let is_break = |c: char| c == '\n' || c == '\r';
        let at_break = if end > start {
            is_break(self.rope.char(start))
        } else {
            // (Lines put in at the start of a line start on that line.)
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

    /// The change about to be made is to be undone to this line and column
    /// rather than to where the cursor is: a column the line may not have
    /// now, but may have when the change is done again.
    pub(crate) fn undo_from(&mut self, line: usize, column: usize) {
        self.step_from = Some((line, column));
    }

    /// A command that works on whole lines has changed what it had to of
    /// them. To undo, all of them are its: the cursor comes back to where it
    /// was among them, though the first of them was left as it was.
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

    /// True if anything has been changed since the last undo step ended.
    pub(crate) fn has_changed(&self) -> bool {
        self.step.is_some()
    }

    /// The undo step being made is complete: keep what `u` will need of it.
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
        // A new change is the end of what could be redone.
        self.redo_steps.clear();
        if self.undo_steps.len() > STEPS_KEPT {
            self.undo_steps.remove(0);
            self.written_at = self.written_at.and_then(|at| at.checked_sub(1));
        }
    }

    /// Undo or redo this many steps, and put the cursor where the last of
    /// them was made.
    pub(crate) fn undo(&mut self, redo: bool, count: usize) {
        // `.` repeats changes, not the undoing of them.
        self.not_repeatable();
        self.close_step();
        for _ in 0..count {
            // The column the cursor keeps to, while it is in the text it
            // was put in.
            let column = self.want_col.unwrap_or(self.line_col().1);
            let step = if redo {
                self.doc.redo()
            } else {
                self.doc.undo()
            };
            // The replica has taken a step off one of its stacks and put it
            // on the other, whatever came of it; so the same is done here.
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
                    self.message = Some(format!("Undo failed: {e}"));
                    break;
                }
            }
        }
    }

    /// Put the cursor where Vim leaves it after undoing or redoing a step:
    /// where it was before the change, if that is among the lines the change
    /// touched, or the line above them (as it is after `o`) or below them;
    /// otherwise on the first of those lines, in `column`, which is the one
    /// the cursor was keeping to.
    fn go_to_step(&mut self, step: &StepPlace, redo: bool, column: usize) {
        let top = match &step.before_top {
            _ if step.others == self.remote_changes => step.top.min(self.rope.len_chars()),
            Some(place) => self.locate(place) + 1,
            None => 0,
        };
        let top_line = line_of(&self.rope, top);
        let last = self.last_line();
        let first = top_line + usize::from(step.at_break);
        // How much of the text as it is now is the step's, and so how many
        // lines after the first.
        let length = if redo { step.done } else { step.undone };
        let end = (top + length).min(self.rope.len_chars());
        let after = match length {
            0 => first,
            _ => (line_of(&self.rope, end - 1) + 1).max(first),
        };
        // Lines other writers have added or removed above it since.
        let was_on = (step.cursor.0 + top_line).saturating_sub(step.top_line);
        if was_on + 1 < first || was_on > after {
            self.go_to_column(first, column);
        } else if was_on > last {
            // (Its line is gone, with the lines after it.)
            self.go_to_column(last, column);
        } else {
            self.go_to_column(was_on, step.cursor.1);
        }
    }

    /// Put the cursor on a line, in a column or as near it as the line goes.
    pub(crate) fn go_to_column(&mut self, line: usize, column: usize) {
        let line = line.min(self.last_line());
        self.cursor = line_start(&self.rope, line)
            .saturating_add(column)
            .min(line_end(&self.rope, line));
        self.want_col = None;
        self.clamp_cursor();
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
        // In Normal mode the cursor sits on a character, not after one. (A
        // selection may end after the last one, on the line break, which is
        // how it takes the break in. While a search is being typed it
        // previews a match, which is on a character anyway.)
        if self.mode == Mode::Normal {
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

/// The keys that type a piece of text in Insert mode.
pub(crate) fn typed(text: &str) -> impl Iterator<Item = KeyPress> + '_ {
    text.chars().map(|c| match c {
        '\n' => KeyPress::plain(Key::Enter),
        c => KeyPress::plain(Key::Char(c)),
    })
}

/// The keys of a change with its count replaced by another. The count may
/// have been typed before the operator, before its motion, or both; like
/// Vim, the repeat has the one count, in front.
fn with_count(keys: &[KeyPress], count: usize) -> Vec<KeyPress> {
    let char_at = |i: usize| match keys.get(i) {
        Some(press) if !press.ctrl && !press.alt => match press.key {
            Key::Char(c) => Some(c),
            _ => None,
        },
        _ => None,
    };
    // A count cannot start with a zero: that is the motion.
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
    // A register and a count, in either order.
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
    // An operator, and the count its motion had.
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
