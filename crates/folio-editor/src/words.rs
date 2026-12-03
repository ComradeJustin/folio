//! Computes the `iw` and `aw` text objects, with a count across lines. `Walk`
//! moves a cursor one character at a time, as Vim does, so the result matches
//! Vim exactly. `Words` holds the result.

use ropey::Rope;

use crate::text::{Class, class, line_end, line_of, line_start};

/// The result of one walk step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// Onto a character of the same line.
    Along,
    /// Past the last character of the line, onto its end.
    ToLineEnd,
    /// Onto another line.
    OverBreak,
    /// No move: the text ends here.
    Nowhere,
}

impl Moved {
    /// Returns true if the step left the characters of its start line.
    fn off_the_line(self) -> bool {
        matches!(self, Moved::ToLineEnd | Moved::OverBreak)
    }
}

/// A cursor on a character or on a line end, as in Vim. An empty line has only
/// its end.
struct Walk<'a> {
    rope: &'a Rope,
    /// The last line for the walk.
    last_line: usize,
    big: bool,
    pos: usize,
}

impl Walk<'_> {
    fn line(&self) -> usize {
        line_of(self.rope, self.pos)
    }

    fn column(&self) -> usize {
        self.pos - line_start(self.rope, self.line())
    }

    fn at_line_end(&self) -> bool {
        self.pos >= line_end(self.rope, self.line())
    }

    fn on_empty_line(&self) -> bool {
        self.column() == 0 && self.at_line_end()
    }

    /// Returns the class under the cursor. A line end is a blank.
    fn class(&self) -> Class {
        if self.at_line_end() {
            Class::Space
        } else {
            class(self.rope.char(self.pos), self.big)
        }
    }

    /// Moves one place forward: the next character, the line end after the last
    /// character, or the next line start.
    fn forward(&mut self) -> Moved {
        let line = self.line();
        let end = line_end(self.rope, line);
        if self.pos < end {
            self.pos += 1;
            if self.pos < end {
                Moved::Along
            } else {
                Moved::ToLineEnd
            }
        } else if line < self.last_line {
            self.pos = line_start(self.rope, line + 1);
            Moved::OverBreak
        } else {
            Moved::Nowhere
        }
    }

    /// Moves one place back: the previous character, or the end of the line
    /// above from a line start.
    fn back(&mut self) -> Moved {
        let line = self.line();
        if self.pos > line_start(self.rope, line) {
            self.pos -= 1;
            Moved::Along
        } else if line > 0 {
            self.pos = line_end(self.rope, line - 1);
            Moved::OverBreak
        } else {
            Moved::Nowhere
        }
    }

    /// Moves forward to the next character, and stops at a line end only on an
    /// empty line.
    fn forward_to_character(&mut self) -> Moved {
        let moved = self.forward();
        if moved.off_the_line() && self.column() > 0 {
            return self.forward();
        }
        moved
    }

    /// Moves back to the previous character, and stops at a line end only on an
    /// empty line.
    fn back_to_character(&mut self) -> Moved {
        let moved = self.back();
        if moved == Moved::OverBreak && self.column() > 0 {
            return self.back();
        }
        moved
    }

    /// Moves one character left on the line. Returns false at the line start.
    fn left(&mut self) -> bool {
        let on_line = self.column() > 0;
        if on_line {
            self.pos -= 1;
        }
        on_line
    }

    /// Moves over a run of `class`, forward or back. Returns true if the text
    /// edge stops it.
    fn skip(&mut self, class: Class, forward: bool) -> bool {
        while self.class() == class {
            let moved = if forward { self.forward() } else { self.back() };
            if moved == Moved::Nowhere {
                return true;
            }
        }
        false
    }

    /// Moves back to the start of the current word or blank run, within the
    /// line.
    fn start_on_line(&mut self) {
        let class = self.class();
        while self.column() > 0 {
            self.back();
            if self.class() != class {
                self.forward();
                break;
            }
        }
    }

    /// Moves to the start of the next word, at most to the line end. Returns
    /// false if there is no move.
    fn next_word(&mut self) -> bool {
        let class = self.class();
        let on_last_line = self.line() == self.last_line;
        let moved = self.forward();
        if moved == Moved::Nowhere || (moved.off_the_line() && on_last_line) {
            return false;
        }
        if moved.off_the_line() {
            return true;
        }
        if class != Class::Space && self.skip_on_line(class) {
            return true;
        }
        self.skip_on_line(Class::Space);
        true
    }

    /// Moves forward over a run of `class`. Returns true if the line end stops
    /// it.
    fn skip_on_line(&mut self, class: Class) -> bool {
        while self.class() == class {
            if self.forward() != Moved::Along {
                return true;
            }
        }
        false
    }

    /// Moves to the end of the current word, or from blanks to the next word
    /// end or empty line. Returns false if the text ends first.
    fn word_end(&mut self) -> bool {
        let class = self.class();
        if self.forward() == Moved::Nowhere {
            return false;
        }
        if self.class() == class && class != Class::Space {
            if self.skip(class, true) {
                return false;
            }
        } else if class == Class::Space {
            while self.class() == Class::Space {
                if self.on_empty_line() {
                    return true;
                }
                if self.forward() == Moved::Nowhere {
                    return false;
                }
            }
            if self.skip(self.class(), true) {
                return false;
            }
        }
        // The loop overshoots by one place.
        self.back();
        true
    }

    /// Moves to the current word start, or from blanks or a word start to the
    /// previous word start or empty line. Returns false at the text start.
    fn word_start(&mut self) -> bool {
        let class = self.class();
        if self.back() == Moved::Nowhere {
            return false;
        }
        if class == self.class() || class == Class::Space {
            while self.class() == Class::Space {
                if self.on_empty_line() || self.back() == Moved::Nowhere {
                    return true;
                }
            }
            if self.skip(self.class(), false) {
                return true;
            }
        }
        // The loop overshoots by one place.
        self.forward();
        true
    }

    /// Moves back to the end of the previous word, at most to the end of the
    /// line above. Returns false at the text start.
    fn previous_word_end(&mut self) -> bool {
        let class = self.class();
        match self.back() {
            Moved::Nowhere => return false,
            Moved::OverBreak => return true,
            _ => {}
        }
        if class != Class::Space {
            while self.class() == class {
                if matches!(self.back(), Moved::Nowhere | Moved::OverBreak) {
                    return true;
                }
            }
        }
        while self.class() == Class::Space {
            if self.on_empty_line() {
                break;
            }
            if matches!(self.back(), Moved::Nowhere | Moved::OverBreak) {
                return true;
            }
        }
        true
    }
}

/// The result of `iw` or `aw`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Words {
    /// Object start, or the other end of an extended selection.
    pub start: usize,
    /// End of the walk: the last character of the object, or a line end.
    pub end: usize,
    /// False if the character at `end` is not part of the object.
    pub inclusive: bool,
    /// False if the text ends before the count. In that case the cursor stays
    /// at the walk end and nothing changes, as in Vim.
    pub found: bool,
}

/// Returns `count` word objects from the cursor: with `around`, a word and its
/// adjacent blanks, else a word or blanks alone. With `anchor`, extends the
/// selection at the cursor end.
pub(crate) fn word_objects(
    rope: &Rope,
    last_line: usize,
    cursor: usize,
    anchor: Option<usize>,
    mut count: usize,
    around: bool,
    big: bool,
) -> Words {
    let mut walk = Walk {
        rope,
        last_line,
        big,
        pos: cursor,
    };
    let mut start = anchor.unwrap_or(cursor);
    let mut inclusive = true;
    let failed = |walk: &Walk, start: usize| Words {
        start,
        end: walk.pos,
        inclusive: true,
        found: false,
    };
    // Track the first object start, for blanks before it.
    let mut blanks_before = None;

    // With no selection or one character, take the object under the cursor.
    if anchor.is_none_or(|anchor| anchor == cursor) {
        walk.start_on_line();
        let first = walk.pos;
        if (walk.class() == Class::Space) == around {
            // Take blanks and the word after them, or a word alone.
            if !walk.word_end() {
                return failed(&walk, start);
            }
        } else {
            // Take a word and the blanks after it, or blanks alone.
            walk.next_word();
            if walk.column() == 0 {
                walk.back_to_character();
            } else {
                walk.left();
            }
            if around {
                blanks_before = Some(first);
            }
        }
        start = first;
        count -= 1;
    }

    // Add more objects up to the count.
    while count > 0 {
        inclusive = true;
        if anchor.is_some() && walk.pos < start {
            // The cursor is the selection start: add the object in front.
            if walk.back_to_character() == Moved::Nowhere {
                return failed(&walk, start);
            }
            if around != (walk.class() != Class::Space) {
                if !walk.word_start() {
                    return failed(&walk, start);
                }
            } else {
                if !walk.previous_word_end() {
                    return failed(&walk, start);
                }
                walk.forward_to_character();
            }
        } else {
            if walk.forward_to_character() == Moved::Nowhere {
                return failed(&walk, start);
            }
            if around != (walk.class() == Class::Space) {
                if !walk.next_word() && count > 1 {
                    return failed(&walk, start);
                }
                // At a line start no character precedes, so the object excludes
                // the walk position.
                if !walk.left() {
                    inclusive = false;
                }
            } else if !walk.word_end() {
                return failed(&walk, start);
            }
        }
        count -= 1;
    }

    // A word without trailing blanks takes the blanks before it, except
    // indentation.
    if let Some(first) = blanks_before
        && (walk.class() != Class::Space || (walk.column() == 0 && !inclusive))
    {
        let mut before = Walk { pos: first, ..walk };
        if before.left() {
            before.start_on_line();
            if before.class() == Class::Space && before.column() > 0 {
                start = before.pos;
            }
        }
    }
    Words {
        start,
        end: walk.pos,
        inclusive,
        found: true,
    }
}
