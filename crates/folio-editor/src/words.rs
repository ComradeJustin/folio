//! `iw` and `aw`: a word, or the blanks between two; with a count, the words
//! and blanks after it as well, on this line and the lines below.
//!
//! Vim works these out by walking a cursor over the text one character at a
//! time, onto the end of each line and over it. Where the walk stops depends
//! on small things: whether a line is empty, whether a word ends its line,
//! whether the count runs out on a word or on blanks. So this is the same
//! walk, step for step, and comes out where Vim's does.

use ropey::Rope;

use crate::text::{Class, class, line_end, line_of, line_start};

/// What a step of the walk did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moved {
    /// Onto a character of the same line.
    Along,
    /// Past the last character of the line, onto its end.
    ToLineEnd,
    /// Onto another line.
    OverBreak,
    /// Not at all: the text ends here.
    Nowhere,
}

impl Moved {
    /// True if the step left the characters of the line it started on.
    fn off_the_line(self) -> bool {
        matches!(self, Moved::ToLineEnd | Moved::OverBreak)
    }
}

/// A cursor that can stand on a character or on the end of a line (which is
/// all there is of an empty line to stand on), as Vim's can.
struct Walk<'a> {
    rope: &'a Rope,
    /// The last line there is to walk onto.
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

    /// The class of what the cursor is on. The end of a line is a blank.
    fn class(&self) -> Class {
        if self.at_line_end() {
            Class::Space
        } else {
            class(self.rope.char(self.pos), self.big)
        }
    }

    /// One place on: the next character, the end of the line after its
    /// last character, or from there the start of the next line.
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

    /// One place back: the character before, or from the start of a line
    /// the end of the line above.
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

    /// Forward, and on again from the end of a line that has characters:
    /// from character to character, stopping at a line's end only where the
    /// line is empty.
    fn forward_to_character(&mut self) -> Moved {
        let moved = self.forward();
        if moved.off_the_line() && self.column() > 0 {
            return self.forward();
        }
        moved
    }

    /// The same going back.
    fn back_to_character(&mut self) -> Moved {
        let moved = self.back();
        if moved == Moved::OverBreak && self.column() > 0 {
            return self.back();
        }
        moved
    }

    /// One character left, if there is one on the line.
    fn left(&mut self) -> bool {
        let on_line = self.column() > 0;
        if on_line {
            self.pos -= 1;
        }
        on_line
    }

    /// Over a run of one class, forward or back. True if the edge of the
    /// text stopped it.
    fn skip(&mut self, class: Class, forward: bool) -> bool {
        while self.class() == class {
            let moved = if forward { self.forward() } else { self.back() };
            if moved == Moved::Nowhere {
                return true;
            }
        }
        false
    }

    /// Back to the start of the word the cursor is in, or of the blanks,
    /// without leaving the line.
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

    /// To the start of the next word, but no further than the end of the
    /// line: from the last word of a line, or the blanks after it, that is
    /// as far as it goes. From the end of a line it goes to the start of
    /// the next. False if there is nowhere to go.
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

    /// Forward over a run of one class. True if the end of the line stopped
    /// it.
    fn skip_on_line(&mut self, class: Class) -> bool {
        while self.class() == class {
            if self.forward() != Moved::Along {
                return true;
            }
        }
        false
    }

    /// To the end of the word the cursor is in; from blanks, to the end of
    /// the next word, or to an empty line if one comes first. From the end
    /// of a word it stays. False if the text ends first.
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
        // One too far.
        self.back();
        true
    }

    /// To the start of the word the cursor is in; from blanks, or from the
    /// start of a word, to the start of the word before, or to an empty
    /// line if one comes first. False at the start of the text.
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
        // One too far.
        self.forward();
        true
    }

    /// Back to the end of the word before, but no further than the end of
    /// the line above. False at the start of the text.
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

/// What `iw` or `aw` came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Words {
    /// Where it starts; for a selection being added to, its other end.
    pub start: usize,
    /// Where the walk ended: on the last character of it, or on the end of
    /// a line.
    pub end: usize,
    /// False if the character at `end` is not part of it.
    pub inclusive: bool,
    /// False if the text ran out before the count did. The cursor is then
    /// left where the walk stopped, as Vim leaves it, and nothing is done.
    pub found: bool,
}

/// `count` word objects from the cursor: with `around` each is a word and
/// the blanks after it (or blanks and the word after them), without it a
/// word or blanks alone. With something selected, `anchor` is the end of the
/// selection that is not the cursor, and the objects are added to the
/// selection at the cursor's end, back or forward.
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
    // Where the first object started, if blanks before it may yet be taken.
    let mut blanks_before = None;

    // Nothing selected, or one character: the object under the cursor.
    if anchor.is_none_or(|anchor| anchor == cursor) {
        walk.start_on_line();
        let first = walk.pos;
        if (walk.class() == Class::Space) == around {
            // Blanks and the word after them; or a word alone.
            if !walk.word_end() {
                return failed(&walk, start);
            }
        } else {
            // A word and the blanks after it; or blanks alone.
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

    // And as many more as the count says.
    while count > 0 {
        inclusive = true;
        if anchor.is_some() && walk.pos < start {
            // The cursor is the start of the selection: add in front.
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
                // At the start of a line there is no character before to
                // end on: the object ends short of where the walk is.
                if !walk.left() {
                    inclusive = false;
                }
            } else if !walk.word_end() {
                return failed(&walk, start);
            }
        }
        count -= 1;
    }

    // A word with no blanks after it takes the blanks before it instead,
    // but not a line's indentation.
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
