//! Edits that a host makes on the note for the user, not key by key. These
//! include labels in the front matter, appended lines, replaced ranges and
//! selections. `LabelChange` reports the result of a label toggle.

use folio_core::{
    Anchor,
    structure::{front_matter_labels_in_text, labels_in_text, set_front_matter_labels},
};

use crate::{
    editor::{Editor, Keymap, Mode, typed},
    key::{Key, KeyPress},
    text::{line_end, line_of, line_start, prev_grapheme},
};

/// Returns the position one Backspace before `pos` in Insert mode. At a line
/// start, returns the end of the previous line.
fn prev_place_in_text(rope: &ropey::Rope, pos: usize) -> usize {
    let line = line_of(rope, pos);
    if pos > line_start(rope, line) {
        prev_grapheme(rope, pos)
    } else if line > 0 {
        line_end(rope, line - 1)
    } else {
        0
    }
}

/// Result of a label toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelChange {
    Added,
    Removed,
    /// Label found only as an inline `#label`, which the toggle does not
    /// remove.
    WrittenInline,
}

impl Editor {
    /// Returns the labels of the note: front matter labels first, then inline
    /// `#label` labels.
    pub fn labels(&self) -> Vec<String> {
        labels_in_text(&self.text())
    }

    /// Adds a label to the front matter of the note, or removes it. Makes one
    /// undo step and keeps the cursor on its text.
    pub fn toggle_label(&mut self, label: &str) -> LabelChange {
        let text = self.text();
        let same = |other: &String| {
            other.eq_ignore_ascii_case(label) || other.to_lowercase() == label.to_lowercase()
        };
        let mut front = front_matter_labels_in_text(&text);
        let change = match front.iter().position(same) {
            Some(index) => {
                front.remove(index);
                LabelChange::Removed
            }
            None if labels_in_text(&text).iter().any(same) => return LabelChange::WrittenInline,
            None => {
                front.push(label.to_owned());
                LabelChange::Added
            }
        };

        let (range, replacement) = set_front_matter_labels(&text, &front);
        let (removed, added) = (range.end - range.start, replacement.chars().count());
        let (cursor, edits) = (self.cursor, self.local_edits);
        self.undo_checkpoint();
        self.replace(range.start, range.end, &replacement);
        self.undo_checkpoint();
        self.not_the_command(edits);
        self.cursor = if cursor >= range.end {
            cursor + added - removed
        } else if cursor > range.start {
            range.start + added
        } else {
            cursor
        };
        self.clamp_cursor();
        change
    }

    /// Moves the cursor to the end of the note in Insert mode, for a new note.
    pub fn start_typing_at_end(&mut self) {
        let typing = self.mode == Mode::Insert;
        if self.keymap == Keymap::Modal {
            if self.is_visual() {
                self.leave_visual();
            }
            self.mode = Mode::Insert;
        }
        self.cursor = self.rope.len_chars();
        self.want_col = None;
        self.clamp_cursor();
        if !typing {
            // The next text is a separate insert for undo and `.`, as after `a`
            // at the end of the note.
            self.undo_checkpoint();
            self.begin_insert_as("a");
        }
    }

    /// Adds `line` at the end of the note and does not move the cursor. Makes
    /// one undo step.
    pub fn append_line(&mut self, line: &str) {
        let len = self.rope.len_chars();
        let needs_break = len > 0 && self.rope.char(len - 1) != '\n';
        let text = format!(
            "{}{line}{}",
            if needs_break { self.eol } else { "" },
            self.eol
        );
        let (cursor, edits) = (self.cursor, self.local_edits);
        self.undo_checkpoint();
        self.replace(len, len, &text);
        self.undo_checkpoint();
        self.not_the_command(edits);
        self.cursor = cursor;
        self.clamp_cursor();
    }
}

impl Editor {
    /// Replaces characters `start` to `end` with `text`, in one undo step or in
    /// the current insert. The cursor stays on its text, or goes to `start` if
    /// it is inside the range.
    pub fn replace_range(&mut self, start: usize, end: usize, text: &str) {
        let len = self.rope.len_chars();
        let (start, end) = (start.min(len), end.clamp(start.min(len), len));
        let text = self.with_line_breaks(text);
        let added = text.chars().count();
        let moved = |pos: usize| {
            if pos >= end {
                pos - (end - start) + added
            } else if pos > start {
                start
            } else {
                pos
            }
        };
        let typing = self.typing_in_insert_mode();
        if typing {
            self.record_change_behind_cursor(start, end, &text);
        } else {
            self.undo_checkpoint();
        }
        // Undo puts the cursor back at the change, not at the old cursor
        // position.
        let cursor = std::mem::replace(&mut self.cursor, start);
        self.replace(start, end, &text);
        if !typing {
            self.undo_checkpoint();
        }
        self.cursor = moved(cursor);
        self.insert_start = self.insert_start.map(moved);
        self.auto_indent = false;
        // Backspace in Replace mode cannot restore overtyped text after this
        // change.
        self.overtyped.clear();
        self.want_col = None;
        self.clamp_cursor();
    }

    /// Records a host change, such as a spelling fix, behind the cursor as keys
    /// for `.` to repeat. Ignores changes outside the cursor line or with line
    /// breaks.
    fn record_change_behind_cursor(&mut self, start: usize, end: usize, text: &str) {
        let cursor = self.cursor;
        let line = line_of(&self.rope, cursor);
        let on_line = start >= line_start(&self.rope, line) && end <= cursor;
        if !on_line || text.contains(['\n', '\r']) {
            return;
        }
        let characters = |from: usize, to: usize| {
            let mut pos = to;
            let mut count = 0;
            while pos > from {
                pos = prev_grapheme(&self.rope, pos);
                count += 1;
            }
            count
        };
        let key = |key: Key, times: usize| std::iter::repeat_n(KeyPress::plain(key), times);
        let (back, erased) = (characters(end, cursor), characters(start, end));
        let keys: Vec<KeyPress> = key(Key::Left, back)
            .chain(key(Key::Backspace, erased))
            .chain(typed(text))
            .chain(key(Key::Right, back))
            .collect();
        self.record_keys(keys);
    }

    /// Returns `text` with the line breaks of the note.
    fn with_line_breaks(&self, text: &str) -> String {
        if self.eol == "\n" {
            text.to_owned()
        } else {
            text.replace('\n', self.eol)
        }
    }

    /// Returns true if the modal keymap is in Insert mode. Escape ends this as
    /// one undo step and one change for `.`.
    fn typing_in_insert_mode(&self) -> bool {
        self.keymap == Keymap::Modal && self.mode == Mode::Insert
    }

    /// Returns a marker that stays with the character at `pos` while any writer
    /// changes the note.
    pub fn anchor(&self, pos: usize) -> Option<Anchor> {
        self.doc.anchor(pos)
    }

    /// Returns the current position of `anchor`, or `None` if its character no
    /// longer exists.
    pub fn resolve(&self, anchor: &Anchor) -> Option<usize> {
        self.doc.resolve(anchor)
    }
}

impl Editor {
    /// Replaces the text from `start` to the cursor with `text`, and leaves the
    /// cursor `back` characters before its end. The edit is part of the current
    /// insert for undo and `.`, or starts one from Normal mode.
    pub fn put(&mut self, start: usize, text: &str, back: usize) {
        let cursor = self.cursor.min(self.rope.len_chars());
        let start = start.min(cursor);
        let text = self.with_line_breaks(text);
        if self.keymap != Keymap::Modal {
            self.undo_checkpoint();
        } else if self.mode != Mode::Insert {
            if self.is_visual() {
                self.leave_visual();
            }
            self.undo_checkpoint();
            self.mode = Mode::Insert;
            self.cursor = cursor;
            self.begin_insert_as("i");
        }
        // Record equivalent keys: Backspace over the replaced text, the text,
        // and Left to the cursor position.
        let mut erased = 0;
        let mut pos = cursor;
        while pos > start {
            pos = prev_place_in_text(&self.rope, pos);
            erased += 1;
        }
        let erase = std::iter::repeat_n(KeyPress::plain(Key::Backspace), erased);
        let left = std::iter::repeat_n(KeyPress::plain(Key::Left), back);
        let keys: Vec<KeyPress> = erase.chain(typed(&text)).chain(left).collect();
        self.record_keys(keys);

        self.cursor = start;
        self.replace(start, cursor, &text);
        if self.keymap != Keymap::Modal {
            self.undo_checkpoint();
        }
        // The cursor goes just past the put text, clamped for the current mode.
        let end = start + text.chars().count();
        self.cursor = end.saturating_sub(back).max(start);
        self.insert_start = self.insert_start.map(|at| at.min(start));
        self.auto_indent = false;
        self.overtyped.clear();
        self.want_col = None;
        self.clamp_cursor();
    }
}

impl Editor {
    /// Selects the text from `anchor` to `head`, as a mouse drag does. If the
    /// two are equal, moves the cursor there and selects nothing.
    pub fn select(&mut self, anchor: usize, head: usize) {
        if self.prompt.is_some() {
            return;
        }
        let len = self.rope.len_chars();
        let (anchor, head) = (anchor.min(len), head.min(len));
        self.pending = Default::default();
        self.want_col = None;
        if anchor == head {
            return self.set_cursor(head);
        }
        // A selection ends the current insert.
        self.break_insert(false);
        // A drag ends between characters, but a selection includes both end
        // characters, so the later end moves back one.
        (self.visual_start, self.cursor) = if head > anchor {
            (anchor, head - 1)
        } else {
            (anchor - 1, head)
        };
        self.mode = Mode::Visual;
    }

    /// Selects the word at `pos`, as a double click does.
    pub fn select_word(&mut self, pos: usize) {
        let len = self.rope.len_chars();
        let pos = pos.min(len.saturating_sub(1));
        let wordy = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
        if len == 0 || !wordy(self.rope.char(pos)) {
            return self.set_cursor(pos);
        }
        let mut start = pos;
        while start > 0 && wordy(self.rope.char(start - 1)) {
            start -= 1;
        }
        let mut end = pos + 1;
        while end < len && wordy(self.rope.char(end)) {
            end += 1;
        }
        self.select(start, end);
    }

    /// Selects the whole line at `pos`, as a triple click does.
    pub fn select_line(&mut self, pos: usize) {
        if self.prompt.is_some() {
            return;
        }
        self.set_cursor(pos);
        self.break_insert(false);
        self.visual_start = self.cursor;
        self.mode = Mode::VisualLine;
    }
}
