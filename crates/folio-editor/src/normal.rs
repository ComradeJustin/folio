//! Normal and Visual modes: counts, operators, motions, text objects and the
//! single-key commands.

use ropey::Rope;

use crate::{
    editor::{Editor, Find, INDENT, Mode, Op, Pending, Register, Request, Scroll, Wait},
    key::{Key, KeyPress},
    search::{Search, whole_word},
    text::{
        Case, Class, change_case, class, first_difference, first_non_blank, is_blank_line,
        last_char_start, last_non_blank, line_end, line_end_with_break, line_of, line_start,
        matching_bracket, next_grapheme, prev_grapheme, word_around, word_backward, word_end,
        word_end_backward, word_forward,
    },
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Motion {
    Left,
    Right,
    /// Backspace: left, going on to the end of the previous line.
    WrapLeft,
    Up,
    Down,
    Lines(isize),
    LineStart,
    FirstNonBlank,
    LineEnd,
    LastNonBlank,
    Column,
    /// `+`, `-` and Enter: the first non-blank of a line below or above.
    NextLine,
    PrevLine,
    WordForward {
        big: bool,
    },
    WordBackward {
        big: bool,
    },
    WordEnd {
        big: bool,
    },
    WordEndBackward {
        big: bool,
    },
    FirstLine,
    LastLine,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    ParagraphForward,
    ParagraphBackward,
    Find(Find),
    RepeatFind {
        reverse: bool,
    },
    Search {
        reverse: bool,
    },
    MatchingBracket,
    Mark {
        name: char,
        exact: bool,
    },
}

impl Motion {
    /// Motions that go somewhere far enough to be worth a way back.
    fn is_jump(self) -> bool {
        matches!(
            self,
            Motion::FirstLine
                | Motion::LastLine
                | Motion::ScreenTop
                | Motion::ScreenMiddle
                | Motion::ScreenBottom
                | Motion::ParagraphForward
                | Motion::ParagraphBackward
                | Motion::Search { .. }
                | Motion::MatchingBracket
                | Motion::Mark { .. }
        )
    }
}

/// What a motion covers when an operator is applied to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Up to but not including the character at the target.
    Exclusive,
    /// Including the character at the target.
    Inclusive,
    /// Whole lines.
    Linewise,
}

impl Editor {
    pub(crate) fn normal_key(&mut self, press: KeyPress) -> Option<Request> {
        if self.pending.is_idle() {
            // Each command is its own undo step.
            self.undo_checkpoint();
            self.pending.keys.clear();
            self.register_name = None;
        }
        // Commands reset `pending` before they act, so take the register
        // out of it now.
        if let Some(name) = self.pending.register {
            self.register_name = Some(name);
        }
        if let Key::Char(c) = press.key
            && !press.ctrl
        {
            self.pending.keys.push(c);
        }

        if let Some(wait) = self.pending.wait.take() {
            return self.finish_wait(wait, press);
        }
        if press.ctrl {
            return self.normal_ctrl(press);
        }
        match press.key {
            Key::Esc => {
                self.pending = Pending::default();
                self.leave_visual();
            }
            Key::Char(c @ '1'..='9') => self.push_count(c),
            Key::Char('0') if self.pending.count.is_some() => self.push_count('0'),
            Key::Char(c) => return self.normal_char(c),
            // With something selected, the keys that delete, delete it.
            Key::Backspace | Key::Delete if self.is_visual() => {
                self.operate_on_selection(Op::Delete, false)
            }
            Key::Left => self.run_motion(Motion::Left),
            Key::Backspace => self.run_motion(Motion::WrapLeft),
            Key::Right => self.run_motion(Motion::Right),
            Key::Up => self.run_motion(Motion::Up),
            Key::Down => self.run_motion(Motion::Down),
            Key::Enter => {
                // On a link, Enter follows it.
                if self.pending.op.is_none()
                    && !self.is_visual()
                    && self.link_under_cursor().is_some()
                {
                    self.pending = Pending::default();
                    return Some(Request::FollowLink);
                }
                self.run_motion(Motion::NextLine);
            }
            Key::Home => self.run_motion(Motion::LineStart),
            Key::End => self.run_motion(Motion::LineEnd),
            Key::PageUp => self.run_motion(Motion::Lines(-(self.page_lines as isize))),
            Key::PageDown => self.run_motion(Motion::Lines(self.page_lines as isize)),
            Key::Delete => {
                let (count, _) = self.take_count();
                self.delete_chars(true, count);
            }
            // Tab is Ctrl-I: forward again after going back.
            Key::Tab => {
                self.pending = Pending::default();
                return Some(Request::Forward);
            }
        }
        None
    }

    fn finish_wait(&mut self, wait: Wait, press: KeyPress) -> Option<Request> {
        match (wait, press.key) {
            (Wait::Find { forward, till }, Key::Char(target)) => {
                let find = Find {
                    target,
                    forward,
                    till,
                };
                self.last_find = Some(find);
                self.run_motion(Motion::Find(find));
            }
            (Wait::Replace, Key::Char(c)) => self.replace_chars(c),
            (Wait::Object { around }, Key::Char(c)) => self.run_object(around, c),
            (Wait::G, Key::Char(c)) => return self.g_command(c),
            (Wait::Z, key) => {
                self.pending = Pending::default();
                return match key {
                    Key::Char('z' | '.') => Some(Request::Scroll(Scroll::Center)),
                    Key::Char('t') | Key::Enter => Some(Request::Scroll(Scroll::Top)),
                    Key::Char('b' | '-') => Some(Request::Scroll(Scroll::Bottom)),
                    Key::Char('=') => Some(Request::Spelling),
                    Key::Char('g') => Some(Request::GoodWord),
                    _ => None,
                };
            }
            (Wait::Bracket { forward }, key) => {
                self.pending = Pending::default();
                return match key {
                    Key::Char('s') => Some(Request::Misspelling { forward }),
                    Key::Char('d') => Some(Request::Problem { forward }),
                    _ => None,
                };
            }
            (Wait::Register, Key::Char(name)) => self.pending.register = Some(name),
            (Wait::SetMark, Key::Char(name)) => {
                if let Some(anchor) = self.doc.anchor(self.cursor) {
                    self.marks.insert(name, anchor);
                }
                self.pending = Pending::default();
            }
            (Wait::Mark { exact }, Key::Char(name)) => {
                self.run_motion(Motion::Mark { name, exact })
            }
            (Wait::CapitalZ, Key::Char('Z' | 'Q')) => {
                self.pending = Pending::default();
                return Some(Request::Close);
            }
            _ => self.pending = Pending::default(),
        }
        None
    }

    fn g_command(&mut self, c: char) -> Option<Request> {
        match c {
            'g' => self.run_motion(Motion::FirstLine),
            'e' => self.run_motion(Motion::WordEndBackward { big: false }),
            'E' => self.run_motion(Motion::WordEndBackward { big: true }),
            '_' => self.run_motion(Motion::LastNonBlank),
            // Display-line motions; lines are not tracked separately yet.
            'j' => self.run_motion(Motion::Down),
            'k' => self.run_motion(Motion::Up),
            'u' => self.operator(Op::Lower),
            'U' => self.operator(Op::Upper),
            '~' => self.operator(Op::ToggleCase),
            'v' => {
                self.pending = Pending::default();
                if let Some((start, cursor, mode)) = self.last_visual {
                    self.visual_start = start.min(self.rope.len_chars());
                    self.cursor = cursor;
                    self.mode = mode;
                }
            }
            'J' => {
                let (count, _) = self.take_count();
                self.pending = Pending::default();
                self.join_lines(count, false);
            }
            't' | 'T' | 'd' | 'f' => {
                let (count, typed) = self.take_count();
                self.pending = Pending::default();
                return Some(match (c, typed) {
                    ('t', true) => Request::GotoTab(count),
                    ('t', false) => Request::NextTab,
                    ('T', _) => Request::PrevTab,
                    _ => Request::FollowLink,
                });
            }
            _ => self.pending = Pending::default(),
        }
        None
    }

    fn normal_ctrl(&mut self, press: KeyPress) -> Option<Request> {
        let half = (self.page_lines / 2).max(1) as isize;
        let full = self.page_lines as isize;
        let request = match press.key {
            Key::Char('r') => {
                let (count, _) = self.take_count();
                self.undo(true, count);
                None
            }
            Key::Char('d') => return self.none(|e| e.run_motion(Motion::Lines(half))),
            Key::Char('u') => return self.none(|e| e.run_motion(Motion::Lines(-half))),
            Key::Char('f') => return self.none(|e| e.run_motion(Motion::Lines(full))),
            Key::Char('b') => return self.none(|e| e.run_motion(Motion::Lines(-full))),
            Key::Char('e') => Some(Request::Scroll(Scroll::Lines(1))),
            Key::Char('y') => Some(Request::Scroll(Scroll::Lines(-1))),
            Key::Char('o') => Some(Request::Back),
            Key::Char('i') => Some(Request::Forward),
            Key::Char('p') => Some(Request::FindNote),
            Key::Char('v') => {
                self.message = Some("Block selection is not supported yet".into());
                None
            }
            _ => None,
        };
        self.pending = Pending::default();
        request
    }

    fn none(&mut self, f: impl FnOnce(&mut Self)) -> Option<Request> {
        f(self);
        None
    }

    fn push_count(&mut self, digit: char) {
        let digit = digit.to_digit(10).unwrap_or(0) as usize;
        let count = self
            .pending
            .count
            .unwrap_or(0)
            .saturating_mul(10)
            .saturating_add(digit);
        self.pending.count = Some(count.min(100_000));
    }

    /// The count for the command being run, and whether one was typed. A
    /// count before the operator and one before the motion multiply.
    fn take_count(&mut self) -> (usize, bool) {
        let typed = self.pending.count.is_some() || self.pending.op_count.is_some();
        let count =
            self.pending.count.take().unwrap_or(1) * self.pending.op_count.take().unwrap_or(1);
        (count.max(1), typed)
    }

    /// An operator key: act on the selection, or on lines if doubled, or
    /// wait for the motion that says what to act on.
    fn operator(&mut self, op: Op) {
        if self.is_visual() {
            self.operate_on_selection(op, false);
        } else if self.pending.op == Some(op) {
            self.operate_on_current_lines(op);
        } else if self.pending.op.is_none() {
            self.pending.op = Some(op);
            self.pending.op_count = self.pending.count.take();
        } else {
            self.pending = Pending::default();
        }
    }

    /// `dd`, `yy`, `>>`, `guu`: the operator on this many whole lines.
    fn operate_on_current_lines(&mut self, op: Op) {
        let (count, _) = self.take_count();
        let first = self.line();
        let last = (first + count - 1).min(self.last_line());
        self.pending = Pending::default();
        self.operate_lines(op, first, last);
    }

    fn normal_char(&mut self, c: char) -> Option<Request> {
        let visual = self.is_visual();

        // `guu`, `gUU`, `g~~`: the second key of a doubled case operator.
        if matches!(
            (self.pending.op, c),
            (Some(Op::Lower), 'u') | (Some(Op::Upper), 'U') | (Some(Op::ToggleCase), '~')
        ) {
            let op = self.pending.op?;
            self.operate_on_current_lines(op);
            return None;
        }

        let operator = match c {
            'd' => Some(Op::Delete),
            'c' => Some(Op::Change),
            'y' => Some(Op::Yank),
            '>' => Some(Op::Indent),
            '<' => Some(Op::Dedent),
            'x' if visual => Some(Op::Delete),
            's' if visual => Some(Op::Change),
            'u' if visual => Some(Op::Lower),
            'U' if visual => Some(Op::Upper),
            '~' if visual => Some(Op::ToggleCase),
            _ => None,
        };
        if let Some(op) = operator {
            self.operator(op);
            return None;
        }
        if visual {
            // The capitals act on whole lines of the selection.
            let lines = match c {
                'X' | 'D' => Some(Op::Delete),
                'C' | 'S' | 'R' => Some(Op::Change),
                'Y' => Some(Op::Yank),
                _ => None,
            };
            if let Some(op) = lines {
                self.operate_on_selection(op, true);
                return None;
            }
        }

        // Text objects follow an operator or extend a selection.
        if (self.pending.op.is_some() || visual) && (c == 'i' || c == 'a') {
            self.pending.wait = Some(Wait::Object { around: c == 'a' });
            return None;
        }

        let motion = match c {
            'h' => Some(Motion::Left),
            'l' => Some(Motion::Right),
            // Space is the leader key, but after an operator it is still
            // the motion it is in Vim.
            ' ' if self.pending.op.is_some() => Some(Motion::Right),
            'j' => Some(Motion::Down),
            'k' => Some(Motion::Up),
            '0' => Some(Motion::LineStart),
            '^' | '_' => Some(Motion::FirstNonBlank),
            '$' => Some(Motion::LineEnd),
            '|' => Some(Motion::Column),
            '+' => Some(Motion::NextLine),
            '-' => Some(Motion::PrevLine),
            'w' => Some(Motion::WordForward { big: false }),
            'W' => Some(Motion::WordForward { big: true }),
            'b' => Some(Motion::WordBackward { big: false }),
            'B' => Some(Motion::WordBackward { big: true }),
            'e' => Some(Motion::WordEnd { big: false }),
            'E' => Some(Motion::WordEnd { big: true }),
            'G' => Some(Motion::LastLine),
            'H' => Some(Motion::ScreenTop),
            'M' => Some(Motion::ScreenMiddle),
            'L' => Some(Motion::ScreenBottom),
            '}' => Some(Motion::ParagraphForward),
            '{' => Some(Motion::ParagraphBackward),
            'n' => Some(Motion::Search { reverse: false }),
            'N' => Some(Motion::Search { reverse: true }),
            ';' => Some(Motion::RepeatFind { reverse: false }),
            ',' => Some(Motion::RepeatFind { reverse: true }),
            '%' => Some(Motion::MatchingBracket),
            _ => None,
        };
        if let Some(motion) = motion {
            self.run_motion(motion);
            return None;
        }
        if c == '*' || c == '#' {
            self.search_word_under_cursor(c == '#');
            return None;
        }

        let wait = match c {
            'f' => Some(Wait::Find {
                forward: true,
                till: false,
            }),
            'F' => Some(Wait::Find {
                forward: false,
                till: false,
            }),
            't' => Some(Wait::Find {
                forward: true,
                till: true,
            }),
            'T' => Some(Wait::Find {
                forward: false,
                till: true,
            }),
            'g' => Some(Wait::G),
            '\'' => Some(Wait::Mark { exact: false }),
            '`' => Some(Wait::Mark { exact: true }),
            '"' => Some(Wait::Register),
            'z' if self.pending.op.is_none() => Some(Wait::Z),
            ']' if self.pending.op.is_none() => Some(Wait::Bracket { forward: true }),
            '[' if self.pending.op.is_none() => Some(Wait::Bracket { forward: false }),
            'm' if self.pending.op.is_none() => Some(Wait::SetMark),
            'r' if self.pending.op.is_none() => Some(Wait::Replace),
            'Z' if self.pending.op.is_none() && !visual => Some(Wait::CapitalZ),
            _ => None,
        };
        if wait.is_some() {
            self.pending.wait = wait;
            return None;
        }

        // A search is a motion too, typed on the prompt line.
        if c == '/' || c == '?' {
            self.open_prompt(c);
            return None;
        }

        // Everything below is a complete command of its own, so an operator
        // that was waiting for a motion is abandoned.
        if self.pending.op.is_some() {
            self.pending = Pending::default();
            return None;
        }
        let (count, typed) = self.take_count();
        self.pending = Pending::default();

        if visual {
            match c {
                'v' if self.mode == Mode::Visual => self.leave_visual(),
                'V' if self.mode == Mode::VisualLine => self.leave_visual(),
                'v' => self.mode = Mode::Visual,
                'V' => self.mode = Mode::VisualLine,
                'o' | 'O' => std::mem::swap(&mut self.cursor, &mut self.visual_start),
                'J' => {
                    let (first, last) = self.selected_lines();
                    self.leave_visual();
                    self.cursor = line_start(&self.rope, first);
                    self.join_lines(last - first + 1, true);
                }
                'p' | 'P' => {
                    // Replace the selection with the register, keeping the
                    // register (the usual wish when pasting over something).
                    let (text, linewise) = self.paste_source();
                    self.register_name = Some('_');
                    self.operate_on_selection(Op::Delete, false);
                    self.register_name = None;
                    self.registers.insert('"', Register { text, linewise });
                    self.paste(true, 1);
                }
                ':' => {
                    self.leave_visual();
                    self.open_prompt(':');
                    self.prompt_insert("'<,'>");
                }
                ' ' => return Some(Request::Leader),
                _ => {}
            }
            return None;
        }

        match c {
            ' ' => return Some(Request::Leader),
            'i' => self.mode = Mode::Insert,
            'a' => {
                self.mode = Mode::Insert;
                self.cursor = next_grapheme(&self.rope, self.cursor);
            }
            'I' => {
                self.mode = Mode::Insert;
                self.cursor = first_non_blank(&self.rope, self.line());
            }
            'A' => {
                self.mode = Mode::Insert;
                self.cursor = line_end(&self.rope, self.line());
            }
            'o' if self.list_open_below() => {}
            'O' if self.list_open_above() => {}
            'o' => {
                let line = self.line();
                let at = line_end(&self.rope, line);
                let opening = format!("{}{}", self.eol, self.indent_of(line));
                self.mode = Mode::Insert;
                self.replace(at, at, &opening);
                self.cursor = at + opening.chars().count();
            }
            'O' => {
                let line = self.line();
                let at = line_start(&self.rope, line);
                let indent = self.indent_of(line);
                self.mode = Mode::Insert;
                self.replace(at, at, &format!("{indent}{}", self.eol));
                self.cursor = at + indent.chars().count();
            }
            'x' => self.delete_chars(true, count),
            'X' => self.delete_chars(false, count),
            'D' => self.operate_chars(Op::Delete, self.cursor, line_end(&self.rope, self.line())),
            'C' => self.operate_chars(Op::Change, self.cursor, line_end(&self.rope, self.line())),
            // As in Neovim, `Y` yanks to the end of the line.
            'Y' => self.operate_chars(Op::Yank, self.cursor, line_end(&self.rope, self.line())),
            's' => {
                let end = (0..count).fold(self.cursor, |pos, _| next_grapheme(&self.rope, pos));
                self.operate_chars(Op::Change, self.cursor, end);
            }
            'S' => {
                let first = self.line();
                self.operate_lines(Op::Change, first, (first + count - 1).min(self.last_line()));
            }
            '~' => {
                let end = (0..count).fold(self.cursor, |pos, _| next_grapheme(&self.rope, pos));
                self.operate_chars(Op::ToggleCase, self.cursor, end);
                self.cursor = end;
            }
            'J' => self.join_lines(count, true),
            'p' => self.paste(false, count),
            'P' => self.paste(true, count),
            'u' => self.undo(false, count),
            '.' => self.repeat_last_change(typed.then_some(count)),
            'v' => {
                self.mode = Mode::Visual;
                self.visual_start = self.cursor;
            }
            'V' => {
                self.mode = Mode::VisualLine;
                self.visual_start = self.cursor;
            }
            ':' => self.open_prompt(':'),
            'q' | '@' => self.message = Some("Macros are not supported yet".into()),
            'R' => self.message = Some("Replace mode is not supported yet".into()),
            _ => {}
        }
        self.want_col = None;
        None
    }

    // ---- motions ---------------------------------------------------------

    pub(crate) fn run_motion(&mut self, motion: Motion) {
        let (count, typed) = self.take_count();
        let op = self.pending.op.take();
        self.pending = Pending::default();
        let from = self.cursor;

        // `cw` on a word changes to the end of the word, not into the
        // following space.
        let motion = match (op, motion) {
            (Some(Op::Change), Motion::WordForward { big })
                if from < self.rope.len_chars()
                    && class(self.rope.char(from), big) != Class::Space =>
            {
                Motion::WordEnd { big }
            }
            _ => motion,
        };

        let Some((mut to, kind)) = self.target(motion, count, typed) else {
            return;
        };
        match op {
            None => {
                self.cursor = to;
                match motion {
                    Motion::Up | Motion::Down | Motion::Lines(_) => {}
                    // After `$`, moving up and down stays at line ends.
                    Motion::LineEnd => self.want_col = Some(usize::MAX),
                    _ => self.want_col = None,
                }
                if motion.is_jump() {
                    self.clamp_cursor();
                    self.note_jump(from);
                }
            }
            Some(op) => {
                // `dw` on the last word of a line stops at the end of that
                // line instead of eating the line break.
                if let Motion::WordForward { .. } = motion
                    && line_of(&self.rope, to) > line_of(&self.rope, from)
                    && to <= first_non_blank(&self.rope, line_of(&self.rope, to))
                {
                    to = line_end(&self.rope, line_of(&self.rope, to) - 1).max(from);
                }
                self.want_col = None;
                self.operate(op, from, to, kind);
            }
        }
    }

    fn target(&mut self, motion: Motion, count: usize, typed: bool) -> Option<(usize, Kind)> {
        let last = self.last_line();
        let rope = &self.rope;
        let cursor = self.cursor;
        let line = line_of(rope, cursor);
        let repeat = |step: &dyn Fn(usize) -> usize| (0..count).fold(cursor, |pos, _| step(pos));
        let line_target = |target: usize| (first_non_blank(rope, target.min(last)), Kind::Linewise);

        Some(match motion {
            Motion::Left => (repeat(&|p| prev_grapheme(rope, p)), Kind::Exclusive),
            Motion::Right => (repeat(&|p| next_grapheme(rope, p)), Kind::Exclusive),
            Motion::WrapLeft => {
                let step = |pos: usize| {
                    let line = line_of(rope, pos);
                    if pos > line_start(rope, line) {
                        prev_grapheme(rope, pos)
                    } else if line > 0 {
                        last_char_start(rope, line - 1)
                    } else {
                        pos
                    }
                };
                (repeat(&step), Kind::Exclusive)
            }
            Motion::Up | Motion::Down | Motion::Lines(_) => {
                let delta = match motion {
                    Motion::Up => -(count as isize),
                    Motion::Down => count as isize,
                    Motion::Lines(lines) => lines.saturating_mul(count as isize),
                    _ => 0,
                };
                let target = line.saturating_add_signed(delta).min(last);
                let col = *self.want_col.get_or_insert(cursor - line_start(rope, line));
                let pos = line_start(rope, target)
                    .saturating_add(col)
                    .min(line_end(rope, target));
                (pos, Kind::Linewise)
            }
            Motion::LineStart => (line_start(rope, line), Kind::Exclusive),
            Motion::FirstNonBlank => (first_non_blank(rope, line), Kind::Exclusive),
            Motion::LineEnd => (
                line_end(rope, (line + count - 1).min(last)),
                Kind::Exclusive,
            ),
            Motion::LastNonBlank => (
                last_non_blank(rope, (line + count - 1).min(last)),
                Kind::Inclusive,
            ),
            Motion::Column => (
                (line_start(rope, line) + count - 1).min(line_end(rope, line)),
                Kind::Exclusive,
            ),
            Motion::NextLine => line_target(line + count),
            Motion::PrevLine => line_target(line.saturating_sub(count)),
            Motion::WordForward { big } => {
                (repeat(&|p| word_forward(rope, p, big)), Kind::Exclusive)
            }
            Motion::WordBackward { big } => {
                (repeat(&|p| word_backward(rope, p, big)), Kind::Exclusive)
            }
            Motion::WordEnd { big } => (repeat(&|p| word_end(rope, p, big)), Kind::Inclusive),
            Motion::WordEndBackward { big } => (
                repeat(&|p| word_end_backward(rope, p, big)),
                Kind::Inclusive,
            ),
            Motion::FirstLine => line_target(if typed { count - 1 } else { 0 }),
            Motion::LastLine => line_target(if typed { count - 1 } else { last }),
            Motion::ScreenTop => line_target(self.view_top + count - 1),
            Motion::ScreenMiddle => line_target(self.view_top + self.page_lines / 2),
            Motion::ScreenBottom => {
                line_target((self.view_top + self.page_lines).saturating_sub(count))
            }
            Motion::ParagraphForward => (
                repeat(&|p| paragraph_forward(rope, p, last)),
                Kind::Exclusive,
            ),
            Motion::ParagraphBackward => {
                (repeat(&|p| paragraph_backward(rope, p)), Kind::Exclusive)
            }
            Motion::Find(find) => return find_in_line(rope, cursor, find, count, false),
            Motion::RepeatFind { reverse } => {
                let find = self.last_find?;
                let find = Find {
                    forward: find.forward != reverse,
                    ..find
                };
                // Repeating `t` must not stop at the match it is already
                // sitting next to.
                return find_in_line(rope, cursor, find, count, true);
            }
            Motion::MatchingBracket => (matching_bracket(rope, cursor)?, Kind::Inclusive),
            Motion::Mark { name, exact } => {
                let Some(pos) = self.mark_position(name) else {
                    self.message = Some("E20: Mark not set".into());
                    return None;
                };
                if exact {
                    (pos, Kind::Exclusive)
                } else {
                    line_target(line_of(rope, pos))
                }
            }
            Motion::Search { reverse } => {
                let Some(search) = self.search.as_ref() else {
                    self.message = Some("E35: No previous regular expression".into());
                    return None;
                };
                let forward = search.backward == reverse;
                let mut pos = cursor;
                let mut wrapped = false;
                for _ in 0..count {
                    match search.find(rope, pos, forward) {
                        Some((found, around)) => {
                            pos = found;
                            wrapped |= around;
                        }
                        None => {
                            self.message =
                                Some(format!("E486: Pattern not found: {}", search.pattern));
                            return None;
                        }
                    }
                }
                if wrapped {
                    let (hit, onward) = if forward {
                        ("BOTTOM", "TOP")
                    } else {
                        ("TOP", "BOTTOM")
                    };
                    self.message = Some(format!("search hit {hit}, continuing at {onward}"));
                }
                self.highlight = true;
                (pos, Kind::Exclusive)
            }
        })
    }

    /// `*` and `#`: search for the word under the cursor.
    fn search_word_under_cursor(&mut self, backward: bool) {
        let (start, end) = word_around(&self.rope, self.cursor, false);
        let word = self.rope.slice(start..end).to_string();
        if word.trim().is_empty() {
            self.pending = Pending::default();
            self.message = Some("E348: No string under cursor".into());
            return;
        }
        self.search = Some(Search::new(&whole_word(&word), backward));
        // From the start of the word, so that the next match is another word.
        let from = self.cursor;
        self.cursor = start;
        self.run_motion(Motion::Search { reverse: false });
        if self.cursor == start
            && self
                .message
                .as_deref()
                .is_some_and(|m| m.starts_with("E486"))
        {
            self.cursor = from;
        }
    }

    /// Where a mark is now: a named mark, `'` for the position before the
    /// last jump, or `<` and `>` for the ends of the last selection.
    pub(crate) fn mark_position(&self, name: char) -> Option<usize> {
        let len = self.rope.len_chars();
        match name {
            '<' | '>' => {
                let (start, cursor, mode) = self.last_visual?;
                let (lo, hi) = (start.min(cursor).min(len), start.max(cursor).min(len));
                Some(match (name, mode) {
                    ('<', Mode::VisualLine) => line_start(&self.rope, line_of(&self.rope, lo)),
                    ('<', _) => lo,
                    (_, Mode::VisualLine) => line_end(&self.rope, line_of(&self.rope, hi)),
                    _ => hi,
                })
            }
            '`' => self.mark_position('\''),
            name => self
                .marks
                .get(&name)
                .and_then(|anchor| self.doc.resolve(anchor))
                .map(|pos| pos.min(len)),
        }
    }

    // ---- operators -------------------------------------------------------

    fn operate(&mut self, op: Op, from: usize, to: usize, kind: Kind) {
        let (lo, hi) = (from.min(to), from.max(to));
        match kind {
            Kind::Linewise => {
                self.operate_lines(op, line_of(&self.rope, lo), line_of(&self.rope, hi))
            }
            Kind::Exclusive => self.operate_chars(op, lo, hi),
            Kind::Inclusive => self.operate_chars(op, lo, next_grapheme(&self.rope, hi)),
        }
    }

    /// The first and last line touched by the selection.
    fn selected_lines(&self) -> (usize, usize) {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        (line_of(&self.rope, lo), line_of(&self.rope, hi))
    }

    pub(crate) fn operate_on_selection(&mut self, op: Op, whole_lines: bool) {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        let linewise = whole_lines || self.mode == Mode::VisualLine;
        self.leave_visual();
        self.pending = Pending::default();
        if linewise {
            self.operate_lines(op, line_of(&self.rope, lo), line_of(&self.rope, hi));
        } else {
            self.operate_chars(op, lo, next_grapheme(&self.rope, hi));
        }
    }

    pub(crate) fn operate_chars(&mut self, op: Op, start: usize, end: usize) {
        match op {
            Op::Indent | Op::Dedent => {
                let last = line_of(&self.rope, end.max(start + 1) - 1);
                return self.operate_lines(op, line_of(&self.rope, start), last);
            }
            Op::Lower | Op::Upper | Op::ToggleCase => {
                self.recase(op, start, end);
                self.cursor = start;
                return;
            }
            Op::Delete | Op::Change | Op::Yank => {}
        }
        let text = self.rope.slice(start..end).to_string();
        if !text.is_empty() {
            self.yank(text, false, op == Op::Yank);
        }
        match op {
            Op::Delete => self.replace(start, end, ""),
            Op::Change => {
                self.mode = Mode::Insert;
                self.replace(start, end, "");
            }
            _ => {}
        }
        self.cursor = start;
    }

    pub(crate) fn operate_lines(&mut self, op: Op, first: usize, last: usize) {
        let content_start = line_start(&self.rope, first);
        let content_end = line_end(&self.rope, last);
        let yanked = || format!("{}\n", self.rope.slice(content_start..content_end));
        match op {
            Op::Yank => {
                let text = yanked();
                self.yank(text, true, true);
                // Yanking upwards leaves the cursor on the first line.
                if self.line() > first {
                    self.cursor = first_non_blank(&self.rope, first);
                }
            }
            Op::Delete => {
                let text = yanked();
                self.yank(text, true, false);
                let mut start = content_start;
                let end = line_end_with_break(&self.rope, last);
                if end == content_end && first > 0 {
                    // The last line has no line break of its own to remove,
                    // so remove the one before the first line instead.
                    start = line_end(&self.rope, first - 1);
                }
                self.replace(start, end, "");
                let line = first.min(self.last_line());
                self.cursor = first_non_blank(&self.rope, line);
            }
            Op::Change => {
                let text = yanked();
                self.yank(text, true, false);
                // Keep the first line's indentation.
                let from = first_non_blank(&self.rope, first).min(content_end);
                self.mode = Mode::Insert;
                self.replace(from, content_end, "");
                self.cursor = from;
            }
            Op::Indent => {
                for line in (first..=last).rev() {
                    if !is_blank_line(&self.rope, line) {
                        let at = line_start(&self.rope, line);
                        self.replace(at, at, INDENT);
                    }
                }
                self.cursor = first_non_blank(&self.rope, first);
            }
            Op::Dedent => {
                for line in (first..=last).rev() {
                    let at = line_start(&self.rope, line);
                    let width = self.dedent_width(line);
                    self.replace(at, at + width, "");
                }
                self.cursor = first_non_blank(&self.rope, first);
            }
            Op::Lower | Op::Upper | Op::ToggleCase => {
                self.recase(op, content_start, content_end);
                self.cursor = first_non_blank(&self.rope, first);
            }
        }
    }

    fn recase(&mut self, op: Op, start: usize, end: usize) {
        let case = match op {
            Op::Lower => Case::Lower,
            Op::Upper => Case::Upper,
            _ => Case::Toggle,
        };
        let text = self.rope.slice(start..end).to_string();
        let changed = change_case(&text, case);
        if changed != text {
            self.replace(start, end, &changed);
        }
    }

    /// How many leading characters one level of dedent removes from a line:
    /// a tab, or up to one indent's worth of spaces.
    pub(crate) fn dedent_width(&self, line: usize) -> usize {
        let start = line_start(&self.rope, line);
        let text_start = first_non_blank(&self.rope, line);
        let mut end = start;
        while end < text_start && end - start < INDENT.len() {
            let c = self.rope.char(end);
            end += 1;
            if c == '\t' {
                break;
            }
        }
        end - start
    }

    fn run_object(&mut self, around: bool, c: char) {
        let op = self.pending.op.take();
        self.pending = Pending::default();
        let Some((start, end, linewise)) = self.object(around, c) else {
            return;
        };
        match op {
            Some(op) if linewise => {
                let last = line_of(&self.rope, end.max(start + 1) - 1);
                self.operate_lines(op, line_of(&self.rope, start), last);
            }
            Some(op) => self.operate_chars(op, start, end),
            // In Visual mode a text object becomes the selection.
            None if end > start => {
                self.mode = if linewise {
                    Mode::VisualLine
                } else {
                    Mode::Visual
                };
                self.visual_start = start;
                self.cursor = end - 1;
            }
            None => {}
        }
    }

    /// The range of a text object at the cursor: half-open, plus whether it
    /// is made of whole lines.
    fn object(&self, around: bool, c: char) -> Option<(usize, usize, bool)> {
        let rope = &self.rope;
        let cursor = self.cursor;
        let line = line_of(rope, cursor);
        match c {
            'w' | 'W' => {
                let big = c == 'W';
                let (mut start, mut end) = word_around(rope, cursor, big);
                if around {
                    // Take the space after the word, or failing that the
                    // space before it.
                    let line_end = line_end(rope, line);
                    let after = end;
                    while end < line_end && rope.char(end).is_whitespace() {
                        end += 1;
                    }
                    if end == after {
                        let line_start = line_start(rope, line);
                        while start > line_start && rope.char(start - 1).is_whitespace() {
                            start -= 1;
                        }
                    }
                }
                Some((start, end, false))
            }
            'p' => {
                let last = self.last_line();
                let blank = is_blank_line(rope, line);
                let (mut first, mut end) = (line, line);
                while first > 0 && is_blank_line(rope, first - 1) == blank {
                    first -= 1;
                }
                while end < last && is_blank_line(rope, end + 1) == blank {
                    end += 1;
                }
                if around {
                    while end < last && is_blank_line(rope, end + 1) != blank {
                        end += 1;
                    }
                }
                Some((
                    line_start(rope, first),
                    line_end_with_break(rope, end),
                    true,
                ))
            }
            '"' | '\'' | '`' => {
                // Quotes pair up along the line; take the pair around the
                // cursor, or the next one after it.
                let (start, end) = (line_start(rope, line), line_end(rope, line));
                let quotes: Vec<usize> = (start..end).filter(|&i| rope.char(i) == c).collect();
                let pair = quotes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .find(|pair| pair[1] >= cursor)?;
                Some(if around {
                    (pair[0], pair[1] + 1, false)
                } else {
                    (pair[0] + 1, pair[1], false)
                })
            }
            '(' | ')' | 'b' => self.bracket_object(around, '(', ')'),
            '[' | ']' => self.bracket_object(around, '[', ']'),
            '{' | '}' | 'B' => self.bracket_object(around, '{', '}'),
            '<' | '>' => self.bracket_object(around, '<', '>'),
            _ => None,
        }
    }

    fn bracket_object(
        &self,
        around: bool,
        open: char,
        close: char,
    ) -> Option<(usize, usize, bool)> {
        let rope = &self.rope;
        let len = rope.len_chars();
        if len == 0 {
            return None;
        }
        // Walk left to the bracket that encloses the cursor...
        let mut depth = 0usize;
        let mut i = self.cursor.min(len - 1);
        let start = loop {
            let c = rope.char(i);
            if c == open {
                if depth == 0 {
                    break i;
                }
                depth -= 1;
            } else if c == close && i != self.cursor {
                depth += 1;
            }
            i = i.checked_sub(1)?;
        };
        // ...then right to the one that closes it.
        let mut depth = 0usize;
        let end = (start + 1..len).find(|&i| {
            let c = rope.char(i);
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })?;
        Some(if around {
            (start, end + 1, false)
        } else {
            (start + 1, end, false)
        })
    }

    // ---- single commands -------------------------------------------------

    /// `x` and `X`: delete characters under or before the cursor.
    fn delete_chars(&mut self, forward: bool, count: usize) {
        self.pending = Pending::default();
        let step = |pos| {
            if forward {
                next_grapheme(&self.rope, pos)
            } else {
                prev_grapheme(&self.rope, pos)
            }
        };
        let other = (0..count).fold(self.cursor, |pos, _| step(pos));
        self.operate_chars(Op::Delete, self.cursor.min(other), self.cursor.max(other));
    }

    /// `r`: overwrite characters under the cursor, or the whole selection.
    fn replace_chars(&mut self, c: char) {
        let (count, _) = self.take_count();
        self.pending = Pending::default();
        if self.is_visual() {
            let Some((start, end)) = self.selection() else {
                return;
            };
            let end = end.min(
                line_end(
                    &self.rope,
                    line_of(&self.rope, end.saturating_sub(1).max(start)),
                )
                .max(start),
            );
            let text = self.rope.slice(start..end).to_string();
            let replaced: String = text
                .chars()
                .map(|old| if old == '\n' || old == '\r' { old } else { c })
                .collect();
            self.leave_visual();
            self.replace(start, end, &replaced);
            self.cursor = start;
            return;
        }
        let line_end = line_end(&self.rope, self.line());
        let mut end = self.cursor;
        let mut replaced = 0;
        while replaced < count && end < line_end {
            end = next_grapheme(&self.rope, end);
            replaced += 1;
        }
        if replaced < count {
            return;
        }
        let start = self.cursor;
        self.replace(start, end, &c.to_string().repeat(count));
        self.cursor = start + count - 1;
    }

    /// `J` and `gJ`: join this many lines, starting with the cursor's.
    fn join_lines(&mut self, count: usize, with_space: bool) {
        for _ in 0..count.max(2) - 1 {
            let line = self.line();
            if line >= self.last_line() {
                return;
            }
            let at = line_end(&self.rope, line);
            let next_text = if with_space {
                first_non_blank(&self.rope, line + 1)
            } else {
                line_start(&self.rope, line + 1)
            };
            let next_is_empty = next_text == line_end(&self.rope, line + 1);
            let glue = if !with_space || next_is_empty || at == line_start(&self.rope, line) {
                ""
            } else {
                " "
            };
            self.replace(at, next_text, glue);
            self.cursor = at;
        }
    }

    /// Put text in the register the command named, or the usual ones.
    fn yank(&mut self, text: String, linewise: bool, is_yank: bool) {
        let register = Register { text, linewise };
        match self.register_name {
            // The black hole: the text is simply gone.
            Some('_') => return,
            Some(name @ 'a'..='z') => {
                self.registers.insert(name, register.clone());
            }
            Some(name @ 'A'..='Z') => {
                let existing = self.registers.entry(name.to_ascii_lowercase()).or_default();
                existing.text.push_str(&register.text);
                existing.linewise |= linewise;
            }
            _ => {}
        }
        // An unnamed yank or delete, or one into `+`, reaches the clipboard.
        if matches!(self.register_name, None | Some('+' | '*' | '"'))
            && let Some(clipboard) = self.clipboard.as_mut()
        {
            clipboard.set(&register.text);
        }
        if is_yank {
            self.registers.insert('0', register.clone());
        }
        self.registers.insert('"', register);
    }

    /// What `p` should paste: the named register; or the system clipboard if
    /// something else put text there since our last yank; or the unnamed
    /// register.
    pub(crate) fn paste_source(&mut self) -> (String, bool) {
        let from_clipboard = |text: String| {
            let linewise = text.ends_with('\n');
            (text.replace("\r\n", "\n"), linewise)
        };
        let unnamed = self.registers.get(&'"').cloned().unwrap_or_default();
        match self.register_name {
            Some('+' | '*') => self
                .clipboard
                .as_mut()
                .and_then(|c| c.get())
                .map(from_clipboard)
                .unwrap_or_default(),
            Some(name) if name != '"' => {
                let register = self
                    .registers
                    .get(&name.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_default();
                (register.text, register.linewise)
            }
            _ => match self.clipboard.as_mut().and_then(|c| c.get()) {
                Some(text) if text != unnamed.text && !text.is_empty() => from_clipboard(text),
                _ => (unnamed.text, unnamed.linewise),
            },
        }
    }

    fn paste(&mut self, before: bool, count: usize) {
        let (text, linewise) = self.paste_source();
        if text.is_empty() {
            return;
        }
        let body = text.repeat(count);
        let line = self.line();
        if linewise {
            if before {
                let at = line_start(&self.rope, line);
                self.replace(at, at, &body);
                self.cursor = first_non_blank(&self.rope, line);
            } else {
                let at = line_end_with_break(&self.rope, line);
                if at == line_end(&self.rope, line) {
                    // The last line has no line break; supply one in front.
                    let body = format!("\n{}", body.strip_suffix('\n').unwrap_or(&body));
                    self.replace(at, at, &body);
                } else {
                    self.replace(at, at, &body);
                }
                self.cursor = first_non_blank(&self.rope, line + 1);
            }
        } else {
            let on_empty_line = line_start(&self.rope, line) == line_end(&self.rope, line);
            let at = if before || on_empty_line {
                self.cursor
            } else {
                next_grapheme(&self.rope, self.cursor)
            };
            self.replace(at, at, &body);
            // Land on the last pasted character, or at the start of a
            // multi-line paste.
            self.cursor = if body.contains('\n') {
                at
            } else {
                at + body.chars().count() - 1
            };
        }
        self.want_col = None;
    }

    pub(crate) fn undo(&mut self, redo: bool, count: usize) {
        // `.` repeats changes, not the undoing of them.
        self.not_repeatable();
        let mut changed = false;
        for _ in 0..count {
            let step = if redo {
                self.doc.redo()
            } else {
                self.doc.undo()
            };
            match step {
                Ok(update) if !update.is_empty() => {
                    self.outbox.push(update);
                    changed = true;
                }
                Ok(_) => {
                    let edge = if redo { "newest" } else { "oldest" };
                    self.message = Some(format!("Already at {edge} change"));
                    break;
                }
                Err(e) => {
                    self.message = Some(format!("Undo failed: {e}"));
                    break;
                }
            }
        }
        if changed {
            let before = self.reload();
            self.cursor = first_difference(&before, &self.rope);
            self.want_col = None;
        }
    }
}

fn paragraph_forward(rope: &Rope, pos: usize, last: usize) -> usize {
    let mut line = line_of(rope, pos).min(last);
    while line < last && is_blank_line(rope, line) {
        line += 1;
    }
    while line < last && !is_blank_line(rope, line) {
        line += 1;
    }
    if is_blank_line(rope, line) {
        line_start(rope, line)
    } else {
        line_end(rope, line)
    }
}

fn paragraph_backward(rope: &Rope, pos: usize) -> usize {
    let mut line = line_of(rope, pos);
    while line > 0 && is_blank_line(rope, line) {
        line -= 1;
    }
    while line > 0 && !is_blank_line(rope, line) {
        line -= 1;
    }
    line_start(rope, line)
}

/// `f`, `F`, `t`, `T`: the `count`th occurrence of a character on the line.
/// `skip_adjacent` is for repeating `t` or `T`, which would otherwise find
/// the match the cursor is already next to.
fn find_in_line(
    rope: &Rope,
    cursor: usize,
    find: Find,
    count: usize,
    skip_adjacent: bool,
) -> Option<(usize, Kind)> {
    let line = line_of(rope, cursor);
    let (start, end) = (line_start(rope, line), line_end(rope, line));
    let skip = usize::from(skip_adjacent && find.till);
    if find.forward {
        let hit = (cursor + 1 + skip..end)
            .filter(|&i| rope.char(i) == find.target)
            .nth(count - 1)?;
        Some((if find.till { hit - 1 } else { hit }, Kind::Inclusive))
    } else {
        let hit = (start..cursor.saturating_sub(skip))
            .rev()
            .filter(|&i| rope.char(i) == find.target)
            .nth(count - 1)?;
        Some((if find.till { hit + 1 } else { hit }, Kind::Exclusive))
    }
}
