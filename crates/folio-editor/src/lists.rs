//! Lists that look after themselves.
//!
//! Pressing Enter in a list item starts the next one, with the next number or
//! an empty checkbox as the list calls for; Enter on an empty item ends the
//! list. Tab and Shift-Tab move an item in and out. Numbered lists renumber
//! when an item is added. Checkboxes can be ticked without editing them by
//! hand.

use crate::{
    editor::{Editor, INDENT, Mode},
    text::{line_end, line_start, line_string},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    /// `-`, `*` or `+`.
    Bullet(char),
    /// A number and what follows it: `.` or `)`.
    Number(u64, char),
}

/// A line that is a list item, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    /// The leading whitespace.
    indent: String,
    marker: Marker,
    /// `Some(true)` for `[x]`, `Some(false)` for `[ ]`.
    checked: Option<bool>,
    /// Where the checkbox's `[` is, in characters from the start of the line.
    checkbox_at: usize,
    /// Characters before the item's own text: indent, marker, checkbox.
    prefix_chars: usize,
}

impl Item {
    fn parse(line: &str) -> Option<Item> {
        let trimmed = line.trim_start();
        let indent = &line[..line.len() - trimmed.len()];
        let mut chars = trimmed.chars();
        let (marker, marker_len) = match chars.next()? {
            c @ ('-' | '*' | '+') => (Marker::Bullet(c), 1),
            c if c.is_ascii_digit() => {
                let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
                let delimiter = trimmed[digits..]
                    .chars()
                    .next()
                    .filter(|c| matches!(c, '.' | ')'))?;
                (
                    Marker::Number(trimmed[..digits].parse().ok()?, delimiter),
                    digits + 1,
                )
            }
            _ => return None,
        };
        // A marker counts only when a space follows it (or nothing at all, for
        // an item that has just been started).
        let rest = &trimmed[marker_len..];
        let after_space = match rest.strip_prefix(' ') {
            Some(after) => after,
            None if rest.is_empty() => rest,
            None => return None,
        };
        let (checked, box_len) = match after_space.get(..3) {
            Some("[ ]") => (Some(false), 3),
            Some("[x]" | "[X]") => (Some(true), 3),
            _ => (None, 0),
        };
        let after_box = &after_space[box_len..];
        let box_space = usize::from(box_len > 0 && after_box.starts_with(' '));
        let prefix_bytes = line.len() - after_box.len() + box_space;
        Some(Item {
            indent: indent.to_owned(),
            marker,
            checked,
            checkbox_at: line[..line.len() - after_space.len()].chars().count(),
            prefix_chars: line[..prefix_bytes].chars().count(),
        })
    }

    /// The start of the item that follows this one in the list.
    fn next_prefix(&self) -> String {
        let marker = match self.marker {
            Marker::Bullet(c) => c.to_string(),
            Marker::Number(n, delimiter) => format!("{}{delimiter}", n + 1),
        };
        let checkbox = if self.checked.is_some() { "[ ] " } else { "" };
        format!("{}{marker} {checkbox}", self.indent)
    }

    /// The start of an item like this one, for one placed above it.
    fn same_prefix(&self) -> String {
        let marker = match self.marker {
            Marker::Bullet(c) => c.to_string(),
            Marker::Number(n, delimiter) => format!("{n}{delimiter}"),
        };
        let checkbox = if self.checked.is_some() { "[ ] " } else { "" };
        format!("{}{marker} {checkbox}", self.indent)
    }
}

impl Editor {
    fn item_at(&self, line: usize) -> Option<Item> {
        Item::parse(&line_string(&self.rope, line))
    }

    /// Enter in Insert mode, if the cursor is in a list item's text. Returns
    /// false if this is not a list and Enter should do what it usually does.
    pub(crate) fn list_newline(&mut self) -> bool {
        let line = self.line();
        let start = line_start(&self.rope, line);
        let Some(item) = self.item_at(line) else {
            return false;
        };
        if self.cursor - start < item.prefix_chars {
            return false;
        }
        if line_end(&self.rope, line) - start == item.prefix_chars {
            // An empty item: Enter ends the list instead of adding to it.
            self.replace(start, line_end(&self.rope, line), "");
            self.cursor = start;
        } else {
            self.type_text(&format!("{}{}", self.eol, item.next_prefix()));
            self.renumber_after(self.line());
        }
        true
    }

    /// `o` on a list item: a new item below it. Returns false if the line is
    /// not a list item.
    pub(crate) fn list_open_below(&mut self) -> bool {
        let line = self.line();
        let Some(item) = self.item_at(line) else {
            return false;
        };
        let at = line_end(&self.rope, line);
        let opening = format!("{}{}", self.eol, item.next_prefix());
        self.mode = Mode::Insert;
        self.replace(at, at, &opening);
        self.cursor = at + opening.chars().count();
        self.renumber_after(line + 1);
        true
    }

    /// `O` on a list item: a new item above it.
    pub(crate) fn list_open_above(&mut self) -> bool {
        let line = self.line();
        let Some(item) = self.item_at(line) else {
            return false;
        };
        let at = line_start(&self.rope, line);
        let prefix = item.same_prefix();
        self.mode = Mode::Insert;
        self.replace(at, at, &format!("{prefix}{}", self.eol));
        self.cursor = at + prefix.chars().count();
        self.renumber_after(line);
        true
    }

    /// Tab or Shift-Tab in Insert mode on a list item: move the item in or
    /// out a level. Returns false if the line is not a list item.
    pub(crate) fn list_shift(&mut self, inward: bool) -> bool {
        let line = self.line();
        if self.item_at(line).is_none() {
            return false;
        }
        let start = line_start(&self.rope, line);
        if inward {
            self.replace(start, start, INDENT);
            self.cursor += INDENT.len();
        } else {
            let removed = self.dedent_width(line);
            self.replace(start, start + removed, "");
            self.cursor = self.cursor.saturating_sub(removed).max(start);
        }
        true
    }

    /// Make the numbered items that follow `line` in its list count up from
    /// it.
    fn renumber_after(&mut self, line: usize) {
        let Some(first) = self.item_at(line) else {
            return;
        };
        let Marker::Number(mut number, _) = first.marker else {
            return;
        };
        let depth = first.indent.chars().count();
        for following in line + 1..=self.last_line() {
            let text = line_string(&self.rope, following);
            if text.trim().is_empty() {
                break;
            }
            let indent = text.chars().take_while(|c| c.is_whitespace()).count();
            match Item::parse(&text) {
                // Deeper lines belong to an item of this list.
                _ if indent > depth => continue,
                Some(item) if indent == depth => {
                    let Marker::Number(current, _) = item.marker else {
                        break;
                    };
                    number += 1;
                    if current != number {
                        let digits_start = line_start(&self.rope, following) + indent;
                        let digits = current.to_string().len();
                        self.replace(digits_start, digits_start + digits, &number.to_string());
                    }
                }
                _ => break,
            }
        }
    }

    /// Tick or untick the checkbox on the cursor's line. A list item without
    /// a checkbox gets one, and so does a plain line.
    pub fn toggle_checkbox(&mut self) {
        self.undo_checkpoint();
        let edits = self.local_edits;
        let line = self.line();
        let text = line_string(&self.rope, line);
        let start = line_start(&self.rope, line);
        let moved_by = match Item::parse(&text) {
            Some(item) => match item.checked {
                Some(checked) => {
                    // The mark is the character between the brackets.
                    let mark = start + item.checkbox_at + 1;
                    self.replace(mark, mark + 1, if checked { " " } else { "x" });
                    0
                }
                None => {
                    let at = start + item.checkbox_at;
                    self.replace(at, at, "[ ] ");
                    4
                }
            },
            None => {
                let at = start + text.chars().take_while(|c| c.is_whitespace()).count();
                self.replace(at, at, "- [ ] ");
                6
            }
        };
        // Keep the cursor on the text it was on.
        if moved_by > 0 && self.cursor > start {
            self.cursor += moved_by;
        }
        self.clamp_cursor();
        self.undo_checkpoint();
        self.not_the_command(edits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(line: &str) -> Option<(Marker, Option<bool>, usize)> {
        Item::parse(line).map(|item| (item.marker, item.checked, item.prefix_chars))
    }

    #[test]
    fn recognises_list_items() {
        assert_eq!(item("- a"), Some((Marker::Bullet('-'), None, 2)));
        assert_eq!(item("  * a"), Some((Marker::Bullet('*'), None, 4)));
        assert_eq!(item("12. a"), Some((Marker::Number(12, '.'), None, 4)));
        assert_eq!(item("3) a"), Some((Marker::Number(3, ')'), None, 3)));
        assert_eq!(item("- [ ] a"), Some((Marker::Bullet('-'), Some(false), 6)));
        assert_eq!(item("- [x] a"), Some((Marker::Bullet('-'), Some(true), 6)));
        assert_eq!(
            item("1. [X] a"),
            Some((Marker::Number(1, '.'), Some(true), 7))
        );
        assert_eq!(item("- "), Some((Marker::Bullet('-'), None, 2)));
        assert_eq!(item("-"), Some((Marker::Bullet('-'), None, 1)));
        assert_eq!(item("- [ ]"), Some((Marker::Bullet('-'), Some(false), 5)));
    }

    #[test]
    fn leaves_other_lines_alone() {
        for line in [
            "",
            "text",
            "-not a list",
            "--- rule",
            "1.5 is a number",
            "**bold**",
            "2024 was a year",
        ] {
            assert_eq!(item(line), None, "{line:?}");
        }
    }
}
