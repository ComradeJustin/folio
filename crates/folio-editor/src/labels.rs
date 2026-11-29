//! Labels on the note being edited, and other edits a host makes on the
//! user's behalf rather than key by key.

use folio_core::structure::{front_matter_labels_in_text, labels_in_text, set_front_matter_labels};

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
