//! Insert mode, and the plain keymap built on it.

use std::time::{Duration, Instant};

use crate::{
    editor::{Editor, INDENT, Keymap, Mode, Op, Request},
    key::{Key, KeyPress},
    normal::Motion,
    text::{
        first_non_blank, is_blank_line, line_end, line_start, next_grapheme, prev_grapheme,
        word_backward, word_forward,
    },
};

/// In the plain keymap, a pause this long starts a new undo step.
const TYPING_PAUSE: Duration = Duration::from_millis(800);

impl Editor {
    pub(crate) fn insert_key(&mut self, press: KeyPress) -> Option<Request> {
        if std::mem::take(&mut self.insert_register) {
            // Ctrl-R, then the name of a register to paste.
            if let Key::Char(name) = press.key {
                self.register_name = Some(name);
                let (text, _) = self.paste_source();
                self.register_name = None;
                self.type_text(&text);
            }
            return None;
        }
        match (press.key, press.ctrl) {
            (Key::Esc, _) => {
                // (A table that was being typed in is left with its
                // columns in line.)
                self.table_tidy();
                self.leave_insert();
            }
            (Key::Char('w'), true) => self.delete_word_back(),
            (Key::Char('u'), true) => self.delete_line_back(),
            (Key::Char('h'), true) => self.backspace(),
            (Key::Char('j' | 'm'), true) => self.newline(),
            (Key::Char('t'), true) => self.shift_current_line(true),
            (Key::Char('d'), true) => self.shift_current_line(false),
            (Key::Char('r'), true) => self.insert_register = true,
            (Key::Char('v'), true) => self.paste_from_clipboard(),
            (Key::Char(c), false) if !press.alt => self.type_text(c.encode_utf8(&mut [0; 4])),
            (Key::Enter, _) => self.newline(),
            // In a table, Tab and Shift-Tab go from cell to cell; in a
            // list, they move the item in and out.
            (Key::Tab, _) => {
                if !self.table_tab(!press.shift) && !self.list_shift(!press.shift) {
                    self.type_text(INDENT);
                }
            }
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
            // (Wherever the cursor is now, the indentation it was put after
            // is no longer for it to take back.)
            self.auto_indent = false;
        }
    }

    fn move_lines(&mut self, delta: isize) {
        // Leaving a line that was only ever indented leaves it empty.
        let column = self.cursor - line_start(&self.rope, self.line());
        self.take_back_indent();
        let line = self.line();
        let target = line.saturating_add_signed(delta).min(self.last_line());
        let col = *self.want_col.get_or_insert(column);
        let start = line_start(&self.rope, target);
        self.cursor = start.saturating_add(col).min(line_end(&self.rope, target));
    }

    fn leave_insert(&mut self) {
        self.take_back_indent();
        self.keep_last_line();
        self.mode = Mode::Normal;
        self.cursor = prev_grapheme(&self.rope, self.cursor);
        self.want_col = None;
        self.undo_checkpoint();
    }

    /// A line opened at the very end of the note and left with nothing on
    /// it is a line all the same. The note's final line break ends its last
    /// line rather than starting another, so the empty line is given a
    /// break of its own: it is there to come back to, and it is what Vim
    /// would write to the file.
    pub(crate) fn keep_last_line(&mut self) {
        let len = self.rope.len_chars();
        let on_it = self.cursor == len && len > 0 && self.rope.char(len - 1) == '\n';
        if on_it && self.keymap == Keymap::Modal && self.has_changed() {
            let eol = self.eol;
            self.replace(len, len, eol);
        }
    }

    /// Indentation the editor gave a new line is for what is typed on it.
    /// If nothing was, and the line is being left, the indentation goes: no
    /// line is left with only blanks on it that nobody typed.
    fn take_back_indent(&mut self) {
        if !std::mem::take(&mut self.auto_indent) {
            return;
        }
        let line = self.line();
        let (start, end) = (line_start(&self.rope, line), line_end(&self.rope, line));
        if self.cursor == end && end > start && is_blank_line(&self.rope, line) {
            self.replace(start, end, "");
            self.deleted_back_to(start);
        }
    }

    pub(crate) fn type_text(&mut self, text: &str) {
        let at = self.cursor;
        self.replace(at, at, text);
        self.cursor = at + text.chars().count();
        self.want_col = None;
        self.auto_indent = false;
    }

    fn newline(&mut self) {
        if self.list_newline() {
            return;
        }
        // Carry the current line's indentation, as far as the cursor.
        let line = self.line();
        let start = line_start(&self.rope, line);
        let indent_end = first_non_blank(&self.rope, line).min(self.cursor);
        let indent = self.rope.slice(start..indent_end).to_string();
        // Indentation that was put there for this line, and that nothing has
        // been typed after, does not stay behind on it.
        if std::mem::take(&mut self.auto_indent) && indent_end == self.cursor {
            self.replace(start, self.cursor, "");
            self.deleted_back_to(start);
        }
        // Blanks after the cursor do not go down with the text: the new
        // line's indentation stands for them. (The plain keymap breaks the
        // line just where it is told to.)
        let at = self.cursor;
        let mut rest = at;
        let end = line_end(&self.rope, line);
        let modal = self.keymap == Keymap::Modal;
        while modal && rest < end && matches!(self.rope.char(rest), ' ' | '\t') {
            rest += 1;
        }
        let text = format!("{}{indent}", self.eol);
        self.replace(at, rest, &text);
        self.cursor = at + text.chars().count();
        self.want_col = None;
        self.auto_indent = !indent.is_empty();
    }

    fn backspace(&mut self) {
        let line = self.line();
        if self.cursor > line_start(&self.rope, line) {
            let from = prev_grapheme(&self.rope, self.cursor);
            self.replace(from, self.cursor, "");
            self.deleted_back_to(from);
        } else if line > 0 {
            // At the start of a line: join it to the one above.
            let from = line_end(&self.rope, line - 1);
            self.replace(from, self.cursor, "");
            self.deleted_back_to(from);
            self.auto_indent = false;
        }
    }

    /// The cursor has deleted its way back to `from`, which what is being
    /// typed now starts no later than.
    fn deleted_back_to(&mut self, from: usize) {
        self.cursor = from;
        self.want_col = None;
        if let Some(start) = self.insert_start.as_mut() {
            *start = (*start).min(from);
        }
    }

    /// Ctrl-W and Ctrl-U delete back to `from`, but stop on the way at the
    /// start of what has been typed in this insert. From there, the next
    /// one goes on into what was there before.
    fn stopping_at_insert_start(&self, from: usize) -> usize {
        match self.insert_start {
            Some(start) if from < start && start < self.cursor => start,
            _ => from,
        }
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
        let word = word_backward(&self.rope, self.cursor, false).max(start);
        let from = self.stopping_at_insert_start(word);
        self.replace(from, self.cursor, "");
        self.deleted_back_to(from);
    }

    /// Ctrl-U: delete what is before the cursor on its line. The line's
    /// indentation stays, unless that is all there is to delete.
    fn delete_line_back(&mut self) {
        let line = self.line();
        let start = line_start(&self.rope, line);
        if self.cursor == start {
            return self.backspace();
        }
        let text_start = first_non_blank(&self.rope, line);
        let kept = if self.cursor > text_start {
            text_start
        } else {
            start
        };
        let from = self.stopping_at_insert_start(kept);
        self.replace(from, self.cursor, "");
        self.deleted_back_to(from);
    }

    /// Ctrl-T and Ctrl-D: indent or dedent the line being typed, to the
    /// next whole number of indents rather than by one indent's width.
    fn shift_current_line(&mut self, indent: bool) {
        let line = self.line();
        let start = line_start(&self.rope, line);
        let width = first_non_blank(&self.rope, line) - start;
        let spaces = (start..start + width).all(|i| self.rope.char(i) == ' ');
        let step = INDENT.len();
        if indent {
            // (Indentation with tabs in it is not measured: it gets one
            // more indent.)
            let added = if spaces { step - width % step } else { step };
            self.replace(start, start, &" ".repeat(added));
            self.cursor += added;
            self.insert_start = self.insert_start.map(|at| at + added);
        } else {
            let removed = if spaces {
                width - width.saturating_sub(1) / step * step
            } else {
                self.dedent_width(line)
            };
            self.replace(start, start + removed, "");
            self.cursor = self.cursor.saturating_sub(removed).max(start);
            self.insert_start = self
                .insert_start
                .map(|at| at.saturating_sub(removed).max(start));
        }
    }

    fn paste_from_clipboard(&mut self) {
        if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get()) {
            self.type_text(&text);
        }
    }

    // ---- the plain keymap ------------------------------------------------

    pub(crate) fn plain_key(&mut self, press: KeyPress) -> Option<Request> {
        // Text selected with the mouse: typing replaces it, the keys that
        // delete remove it, and it can be copied or cut. Anything else lets
        // go of it.
        if self.is_visual() {
            let typed = !press.ctrl
                && !press.alt
                && matches!(press.key, Key::Char(_) | Key::Enter | Key::Tab);
            let removes = matches!(press.key, Key::Backspace | Key::Delete);
            let pastes = press.ctrl && press.key == Key::Char('v');
            if press.ctrl && matches!(press.key, Key::Char('c' | 'x')) {
                self.undo_checkpoint();
                let op = if press.key == Key::Char('x') {
                    Op::Delete
                } else {
                    Op::Yank
                };
                self.operate_on_selection(op, false);
                self.mode = Mode::Insert;
                return None;
            }
            if typed || removes || pastes {
                self.undo_checkpoint();
                // What is typed over is not what the next paste should be.
                self.register_name = Some('_');
                self.operate_on_selection(Op::Delete, false);
                self.register_name = None;
                self.mode = Mode::Insert;
                if removes {
                    return None;
                }
            } else {
                self.leave_visual();
                self.mode = Mode::Insert;
            }
        }
        if press.alt {
            return match press.key {
                Key::Left => Some(Request::Back),
                Key::Right => Some(Request::Forward),
                _ => None,
            };
        }
        if press.ctrl {
            match press.key {
                Key::Char('z') => self.undo(false, 1),
                Key::Char('y' | 'Z') => self.undo(true, 1),
                Key::Char('f') => self.open_prompt('/'),
                Key::Char('g') => self.run_motion(Motion::Search { reverse: false }),
                Key::Char('G') => self.run_motion(Motion::Search { reverse: true }),
                Key::Char('s') => return Some(Request::Save),
                Key::Char('q') => return Some(Request::Quit),
                Key::Char('w') => return Some(Request::Close),
                Key::Char('p') => return Some(Request::FindNote),
                Key::Char('P') => return Some(Request::Commands),
                Key::Char('F') => return Some(Request::SearchNotes),
                Key::Char('b') => return Some(Request::Backlinks),
                Key::Char(' ') => return Some(Request::Leader),
                Key::Enter => return Some(Request::FollowLink),
                Key::Backspace => {
                    self.start_typing_step();
                    self.delete_word_back();
                }
                Key::Char('v') => {
                    self.start_typing_step();
                    self.paste_from_clipboard();
                }
                _ => {
                    self.last_typed = None;
                    self.navigation_key(press);
                }
            }
            return None;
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
            self.undo_checkpoint();
        }
        self.last_typed = Some(now);
    }
}
