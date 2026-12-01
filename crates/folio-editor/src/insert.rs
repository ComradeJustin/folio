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
                self.type_in(&text);
            }
            return None;
        }
        match (press.key, press.ctrl) {
            (Key::Esc, _) => {
                self.repeat_insert();
                // (A table that was being typed in is left with its
                // columns in line.)
                self.table_tidy();
                self.leave_insert();
            }
            (Key::Char('w'), true) => self.delete_word_back(),
            (Key::Char('u'), true) => self.delete_line_back(),
            (Key::Char('h'), true) => self.backspace(),
            (Key::Char('j' | 'm'), true) => self.enter(),
            (Key::Char('t'), true) => self.shift_current_line(true),
            (Key::Char('d'), true) => self.shift_current_line(false),
            (Key::Char('r'), true) => self.insert_register = true,
            (Key::Char('v'), true) => self.paste_from_clipboard(),
            (Key::Char(c), false) if !press.alt => self.type_in(c.encode_utf8(&mut [0; 4])),
            (Key::Enter, _) => self.enter(),
            // In a table, Tab and Shift-Tab go from cell to cell; in a
            // list, they move the item in and out.
            (Key::Tab, _) => {
                if self.table_tab(!press.shift) || self.list_shift(!press.shift) {
                    // (What was typed over is not where Backspace would
                    // look for it.)
                    self.overtyped.clear();
                } else if self.replacing {
                    self.type_over(INDENT);
                } else {
                    self.type_text(INDENT);
                }
            }
            (Key::Backspace, _) => self.backspace(),
            (Key::Delete, _) => self.delete_forward(),
            _ => self.navigation_key(press),
        }
        None
    }

    /// Escape after an insert that was started with a count: what was typed
    /// is typed that many times in all (`3ix` is `xxx`), each time on a line
    /// of its own after `o` and `O`.
    fn repeat_insert(&mut self) {
        let count = std::mem::replace(&mut self.insert_count, 1);
        let keys = std::mem::take(&mut self.typed_in_insert);
        // (It is all the one insert: one undo step, and for `.` the keys it
        // was typed with.)
        let replaying = std::mem::replace(&mut self.replaying, true);
        for _ in 1..count {
            if self.insert_opens {
                self.insert_key(KeyPress::plain(Key::Enter));
            }
            for key in &keys {
                self.insert_key(*key);
            }
        }
        self.replaying = replaying;
    }

    /// Cursor keys, shared by Insert mode and the plain keymap.
    fn navigation_key(&mut self, press: KeyPress) {
        let vertical = matches!(press.key, Key::Up | Key::Down | Key::PageUp | Key::PageDown);
        let from = self.cursor;
        // (A last line that has been emptied is a line still, when the
        // cursor has left it.)
        self.keep_last_line();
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
            // (The end of the last line, which a final line break ends.)
            Key::End if press.ctrl => self.cursor = line_end(&self.rope, self.last_line()),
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
        // The cursor has been taken somewhere else: what is typed there is
        // another insert. (Home and End say so wherever they leave it, as
        // they do in Vim.)
        if self.cursor != from || matches!(press.key, Key::Home | Key::End) {
            self.break_insert(true);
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
        let on_it = self.cursor == len && self.ends_with_break();
        if on_it && self.keymap == Keymap::Modal && self.has_changed() {
            let eol = self.eol;
            self.replace(len, len, eol);
        }
    }

    /// Indentation the editor gave a new line is for what is typed on it.
    /// If nothing was, and the line is being left, the indentation goes: no
    /// line is left with only blanks on it that nobody typed.
    pub(crate) fn take_back_indent(&mut self) {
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

    // ---- Replace mode ----------------------------------------------------

    /// Text that is typed, or put in as if it were typed (from a register,
    /// the clipboard or an input method). In Replace mode it goes over what
    /// is there, a character for a character.
    pub(crate) fn type_in(&mut self, text: &str) {
        if !self.replacing {
            return self.type_text(text);
        }
        for c in text.chars() {
            match c {
                '\r' => {}
                '\n' => self.break_line_over(),
                c => self.type_over(c.encode_utf8(&mut [0; 4])),
            }
        }
    }

    /// Enter: a line break, in whichever of the two modes.
    fn enter(&mut self) {
        if self.replacing {
            self.break_line_over();
        } else {
            self.newline();
        }
    }

    /// In Replace mode: put `text` in place of the character under the
    /// cursor; at the end of a line there is none, and it is added.
    fn type_over(&mut self, text: &str) {
        let at = self.cursor;
        let to = next_grapheme(&self.rope, at);
        let was = self.rope.slice(at..to).to_string();
        self.replace(at, to, text);
        let typed = text.chars().count();
        self.cursor = at + typed;
        self.overtyped.push((typed, was));
        self.want_col = None;
        self.auto_indent = false;
    }

    /// Enter in Replace mode: a line break goes in and nothing comes out.
    /// Where it is the break and indentation that Enter makes anywhere,
    /// Backspace can take them out again; where it is more (the next item
    /// of a list, say) there is no going back over it.
    fn break_line_over(&mut self) {
        let (at, length) = (self.cursor, self.rope.len_chars());
        let end = line_end(&self.rope, self.line());
        let blank = |c: &char| matches!(c, ' ' | '\t');
        let blanks: String = self.rope.slice(at..end).chars().take_while(blank).collect();
        self.newline();
        let eol = self.eol.chars().count();
        let put = self.cursor.saturating_sub(at);
        let plain = put >= eol
            && self.rope.len_chars() + blanks.chars().count() == length + put
            && self.rope.slice(at..at + eol) == self.eol
            && self
                .rope
                .slice(at + eol..self.cursor)
                .chars()
                .all(|c| blank(&c));
        if plain {
            self.overtyped.push((eol, blanks));
            self.overtyped
                .extend((eol..put).map(|_| (1, String::new())));
        } else {
            self.overtyped.clear();
        }
    }

    /// Backspace in Replace mode: put back what the last thing typed took
    /// the place of. Before where the typing started there is nothing to
    /// put back, and the cursor goes back and that is all.
    fn backspace_over(&mut self) {
        match self.overtyped.pop() {
            Some((typed, was)) => {
                let from = self.cursor.saturating_sub(typed);
                self.replace(from, self.cursor, &was);
                self.deleted_back_to(from);
            }
            None => {
                let line = self.line();
                if self.cursor > line_start(&self.rope, line) {
                    self.cursor = prev_grapheme(&self.rope, self.cursor);
                } else if line > 0 {
                    self.cursor = line_end(&self.rope, line - 1);
                }
                self.want_col = None;
            }
        }
    }

    /// Ctrl-W and Ctrl-U in Replace mode: back to `to`, putting back what
    /// was typed over on the way and, past that, only moving.
    fn back_over_to(&mut self, to: usize) {
        while self.cursor > to && !self.overtyped.is_empty() {
            self.backspace_over();
        }
        if self.cursor > to {
            self.cursor = to;
            self.want_col = None;
        }
    }

    // ---- deleting while typing -------------------------------------------

    fn backspace(&mut self) {
        if self.replacing {
            return self.backspace_over();
        }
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
        if self.replacing {
            return self.back_over_to(from);
        }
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
        if self.replacing {
            return self.back_over_to(from);
        }
        self.replace(from, self.cursor, "");
        self.deleted_back_to(from);
    }

    /// Ctrl-T and Ctrl-D: indent or dedent the line being typed, to the
    /// next whole number of indents rather than by one indent's width.
    fn shift_current_line(&mut self, indent: bool) {
        // (What was typed over is not where Backspace would look for it.)
        self.overtyped.clear();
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
        if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get_for_note()) {
            self.type_in(&text);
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
                let replacement = if pastes {
                    let text = self.clipboard.as_mut()?.get_for_note()?;
                    if text.is_empty() {
                        return None;
                    }
                    Some(text)
                } else {
                    None
                };
                self.undo_checkpoint();
                // What is typed over is not what the next paste should be.
                self.register_name = Some('_');
                self.operate_on_selection(Op::Delete, false);
                self.register_name = None;
                self.mode = Mode::Insert;
                if let Some(text) = replacement {
                    self.type_in(&text);
                    return None;
                }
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
                // (The tab, whatever panes there are: the plain keymap has
                // the menu's commands for those.)
                Key::Char('w') => return Some(Request::CloseTab),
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
