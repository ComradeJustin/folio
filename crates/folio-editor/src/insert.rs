//! Key handling for Insert mode, Replace mode and the plain keymap. The plain
//! keymap uses the Insert mode functions on `Editor`.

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

/// Key pause that starts a new undo step in the plain keymap.
const TYPING_PAUSE: Duration = Duration::from_millis(800);

impl Editor {
    pub(crate) fn insert_key(&mut self, press: KeyPress) -> Option<Request> {
        if std::mem::take(&mut self.insert_register) {
            // The key after Ctrl-R names the register to paste.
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
                // Escape aligns the columns of a table that the user edits.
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
            // Tab and Shift-Tab move between table cells, or indent and dedent
            // a list item.
            (Key::Tab, _) => {
                if self.table_tab(!press.shift) || self.list_shift(!press.shift) {
                    // Backspace cannot restore overtyped text after this
                    // change.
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

    /// Repeats the text of a counted insert until it occurs `count` times:
    /// `3ix` gives `xxx`. After `o` and `O`, each copy goes on a new line.
    fn repeat_insert(&mut self) {
        let count = std::mem::replace(&mut self.insert_count, 1);
        let keys = std::mem::take(&mut self.typed_in_insert);
        // The copies are part of one insert: one undo step, and one set of keys
        // for `.`.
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

    /// Moves the cursor for a cursor key, in Insert mode and the plain keymap.
    fn navigation_key(&mut self, press: KeyPress) {
        let vertical = matches!(press.key, Key::Up | Key::Down | Key::PageUp | Key::PageDown);
        let from = self.cursor;
        // A last line that the user emptied stays a line after the cursor
        // leaves it.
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
            // Ctrl-End goes to the end of the last line, before a final line
            // break.
            Key::End if press.ctrl => self.cursor = line_end(&self.rope, self.last_line()),
            Key::Home => self.cursor = line_start(&self.rope, self.line()),
            Key::End => self.cursor = line_end(&self.rope, self.line()),
            _ => return,
        }
        if !vertical {
            self.want_col = None;
            // After the cursor moves, the editor no longer removes the
            // indentation that it added.
            self.auto_indent = false;
        }
        // A cursor move starts a new insert, and Home and End always start one,
        // as in Vim.
        if self.cursor != from || matches!(press.key, Key::Home | Key::End) {
            self.break_insert(true);
        }
    }

    fn move_lines(&mut self, delta: isize) {
        // A line with only automatic indentation becomes empty when the cursor
        // leaves it.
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

    /// Adds a line break at the end of the note if the cursor is on a new empty
    /// last line. The result matches the file that Vim writes.
    pub(crate) fn keep_last_line(&mut self) {
        let len = self.rope.len_chars();
        let on_it = self.cursor == len && self.ends_with_break();
        if on_it && self.keymap == Keymap::Modal && self.has_changed() {
            let eol = self.eol;
            self.replace(len, len, eol);
        }
    }

    /// Removes the indentation that the editor added to the cursor line if
    /// nothing follows it.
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
        // The new line copies the indentation of the current line, up to the
        // cursor.
        let line = self.line();
        let start = line_start(&self.rope, line);
        let indent_end = first_non_blank(&self.rope, line).min(self.cursor);
        let indent = self.rope.slice(start..indent_end).to_string();
        // Automatic indentation with no text after it does not stay on the old
        // line.
        if std::mem::take(&mut self.auto_indent) && indent_end == self.cursor {
            self.replace(start, self.cursor, "");
            self.deleted_back_to(start);
        }
        // In the modal keymap, blanks after the cursor do not move down: the
        // new indentation replaces them.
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

    /// Inserts `text` as typed text from keys, a register, the clipboard or an
    /// input method. In Replace mode, each character replaces one character.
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

    /// Inserts a line break in Insert mode or Replace mode.
    fn enter(&mut self) {
        if self.replacing {
            self.break_line_over();
        } else {
            self.newline();
        }
    }

    /// Replaces the character under the cursor with `text`, in Replace mode. At
    /// the end of a line, adds `text`.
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

    /// Inserts a line break in Replace mode and removes no character. Backspace
    /// can remove a plain break and indentation, but not a larger insert such
    /// as a new list item.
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

    /// Restores the text that the last typed text replaced, in Replace mode.
    /// Before the start of the typed text, moves the cursor back only.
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

    /// Moves the cursor back to `to` for Ctrl-W and Ctrl-U in Replace mode.
    /// Restores overtyped text on the way, and only moves past it.
    fn back_over_to(&mut self, to: usize) {
        while self.cursor > to && !self.overtyped.is_empty() {
            self.backspace_over();
        }
        if self.cursor > to {
            self.cursor = to;
            self.want_col = None;
        }
    }

    // ---- deletion in Insert mode -----------------------------------------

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
            // At the start of a line, Backspace joins the line to the line
            // above.
            let from = line_end(&self.rope, line - 1);
            self.replace(from, self.cursor, "");
            self.deleted_back_to(from);
            self.auto_indent = false;
        }
    }

    /// Moves the cursor to `from` after a delete, and moves the insert start
    /// back to `from` if it is later.
    fn deleted_back_to(&mut self, from: usize) {
        self.cursor = from;
        self.want_col = None;
        if let Some(start) = self.insert_start.as_mut() {
            *start = (*start).min(from);
        }
    }

    /// Returns the insert start if it lies between `from` and the cursor, else
    /// returns `from`. Ctrl-W and Ctrl-U stop at the start of the current
    /// insert.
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

    /// Deletes the text before the cursor on its line, for Ctrl-U. Keeps the
    /// indentation unless only indentation is before the cursor.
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

    /// Indents or dedents the cursor line to the next multiple of the indent
    /// width, for Ctrl-T and Ctrl-D.
    fn shift_current_line(&mut self, indent: bool) {
        // Backspace cannot restore overtyped text after this change.
        self.overtyped.clear();
        let line = self.line();
        let start = line_start(&self.rope, line);
        let width = first_non_blank(&self.rope, line) - start;
        let spaces = (start..start + width).all(|i| self.rope.char(i) == ' ');
        let step = INDENT.len();
        if indent {
            // Indentation that contains tabs gets one more full indent.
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
        // Typed text replaces a selection, delete keys remove it, Ctrl-C and
        // Ctrl-X copy or cut it, and other keys clear it.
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
                // The `_` register keeps overtyped text out of the next paste.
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
                // Ctrl-W closes the tab in all pane layouts, because the plain
                // keymap has menu commands for panes.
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
                // A cursor move ends the current undo step.
                self.last_typed = None;
                self.navigation_key(press);
            }
        }
        None
    }

    /// Starts a new undo step after a pause of `TYPING_PAUSE` or a cursor move
    /// since the last edit.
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
