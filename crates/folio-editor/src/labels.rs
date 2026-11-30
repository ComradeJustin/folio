//! Labels on the note being edited, and other edits a host makes on the
//! user's behalf rather than key by key.

use folio_core::{
    Anchor,
    structure::{front_matter_labels_in_text, labels_in_text, set_front_matter_labels},
};

use crate::{
    editor::{Editor, Keymap, Mode, typed},
    key::{Key, KeyPress},
    text::{line_end, line_of, line_start, prev_grapheme},
};

/// One Backspace back from a position in Insert mode: a character, or from
/// the start of a line the line break before it.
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

/// What toggling a label did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelChange {
    Added,
    Removed,
    /// The label is written in the text as `#label`, not in the front
    /// matter, so there was nothing here to remove.
    WrittenInline,
}

impl Editor {
    /// The note's labels: those in its front matter, then inline `#label`s.
    pub fn labels(&self) -> Vec<String> {
        labels_in_text(&self.text())
    }

    /// Add a label to the note's front matter, or take it off again. One
    /// undo step; the cursor stays on the text it was on.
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

    /// Put the cursor at the very end of the note, ready to type: what a
    /// freshly created note wants.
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
            // What is typed now is an insert of its own, to undo and to
            // repeat: as if `a` had been pressed at the end of the note.
            self.undo_checkpoint();
            self.begin_insert_as("a");
        }
    }

    /// Add a line at the end of the note without moving the cursor, as a
    /// quick capture does. One undo step.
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
    /// Replace a stretch of the note (given in characters) with other text,
    /// as a command that writes into the note does. One undo step; but
    /// while text is being typed in Insert mode it is part of that typing,
    /// which is undone as the one step it was before. The cursor stays on
    /// the text it was on, or goes to the start of the stretch if it was
    /// inside it.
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
        // (Undoing it brings the cursor back to it, not to wherever the
        // cursor happened to be.)
        let cursor = std::mem::replace(&mut self.cursor, start);
        self.replace(start, end, &text);
        if !typing {
            self.undo_checkpoint();
        }
        self.cursor = moved(cursor);
        self.insert_start = self.insert_start.map(moved);
        self.auto_indent = false;
        // (In Replace mode, what was typed over is no longer where
        // Backspace would look for it.)
        self.overtyped.clear();
        self.want_col = None;
        self.clamp_cursor();
    }

    /// A change the host is about to make, while keys are being typed, to
    /// the line they are typed on and behind the cursor: a slip in spelling
    /// put right, say. It is recorded as the keys that would make it (left
    /// to its end, back over it, the new text, and right again), so that
    /// `.` types the line as it came to be. A change anywhere else is the
    /// host's own and is not repeated.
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

    /// The text with the note's own line breaks.
    fn with_line_breaks(&self, text: &str) -> String {
        if self.eol == "\n" {
            text.to_owned()
        } else {
            text.replace('\n', self.eol)
        }
    }

    /// True while keys are being typed into the note in Insert mode, which
    /// Escape will end as one undo step and one change to repeat.
    fn typing_in_insert_mode(&self) -> bool {
        self.keymap == Keymap::Modal && self.mode == Mode::Insert
    }

    /// A marker that stays with the character at a position while the note
    /// changes around it, whoever changes it.
    pub fn anchor(&self, pos: usize) -> Option<Anchor> {
        self.doc.anchor(pos)
    }

    /// Where a marker is now, if what it marked is still there.
    pub fn resolve(&self, anchor: &Anchor) -> Option<usize> {
        self.doc.resolve(anchor)
    }
}

impl Editor {
    /// Put text in place of what is between `start` and the cursor, and
    /// leave the cursor `back` characters before the end of it, in a state
    /// to go on typing: what taking a suggestion, or something from a
    /// reference, does. With `start` at the cursor, nothing is replaced.
    ///
    /// It is typing done for the user: part of the insert it is taken in
    /// (or the start of one, from Normal mode), undone with it and repeated
    /// with it by `.`.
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
        // The keys that would have done the same: back over what is
        // replaced, the text, and left to where the cursor is put.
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
        // Just past what was put in, wherever the mode would have had the
        // cursor stop.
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
    /// Select the text between two positions, as dragging the mouse from the
    /// first to the second does. With the two the same, nothing is selected
    /// and the cursor is put there.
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
        // (Text that was being typed is an insert that ends here.)
        self.break_insert(false);
        // A selection takes in the character under each end; a drag is
        // between characters. So the later end steps back one.
        (self.visual_start, self.cursor) = if head > anchor {
            (anchor, head - 1)
        } else {
            (anchor - 1, head)
        };
        self.mode = Mode::Visual;
    }

    /// Select the word at a position, as a double click on it does.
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

    /// Select the whole line at a position, as a triple click does.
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
