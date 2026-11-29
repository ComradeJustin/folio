//! Labels on the note being edited, and other edits a host makes on the
//! user's behalf rather than key by key.

use folio_core::{
    Anchor,
    structure::{front_matter_labels_in_text, labels_in_text, set_front_matter_labels},
};

use crate::editor::{Editor, Keymap, Mode};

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
        let cursor = self.cursor;
        self.undo_checkpoint();
        self.replace(range.start, range.end, &replacement);
        self.undo_checkpoint();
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
        if self.keymap == Keymap::Modal {
            self.mode = Mode::Insert;
        }
        self.cursor = self.rope.len_chars();
        self.want_col = None;
        self.clamp_cursor();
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
        let cursor = self.cursor;
        self.undo_checkpoint();
        self.replace(len, len, &text);
        self.undo_checkpoint();
        self.cursor = cursor;
        self.clamp_cursor();
    }
}

impl Editor {
    /// Replace a stretch of the note (given in characters) with other text,
    /// as a command that writes into the note does. One undo step. The
    /// cursor stays on the text it was on, or goes to the start of the
    /// stretch if it was inside it.
    pub fn replace_range(&mut self, start: usize, end: usize, text: &str) {
        let len = self.rope.len_chars();
        let (start, end) = (start.min(len), end.clamp(start.min(len), len));
        let text = if self.eol == "\n" {
            text.to_owned()
        } else {
            text.replace('\n', self.eol)
        };
        let added = text.chars().count();
        let cursor = self.cursor;
        self.undo_checkpoint();
        self.replace(start, end, &text);
        self.undo_checkpoint();
        self.cursor = if cursor >= end {
            cursor - (end - start) + added
        } else if cursor > start {
            start
        } else {
            cursor
        };
        self.want_col = None;
        self.clamp_cursor();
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
    pub fn put(&mut self, start: usize, text: &str, back: usize) {
        let cursor = self.cursor.min(self.rope.len_chars());
        let start = start.min(cursor);
        let before = self.rope.len_chars();
        self.replace_range(start, cursor, text);
        // Just past what was put in, wherever the mode would have had the
        // cursor stop.
        let end = start + (self.rope.len_chars() + (cursor - start) - before);
        if self.keymap == Keymap::Modal {
            self.mode = Mode::Insert;
        }
        self.cursor = end.saturating_sub(back).max(start);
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
        self.visual_start = self.cursor;
        self.mode = Mode::VisualLine;
    }
}
