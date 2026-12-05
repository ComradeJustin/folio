//! Normal mode and Visual mode: counts, operators, motions, text objects and
//! single-key commands. `Motion` names a cursor motion, and `Kind` gives the
//! range that an operator covers on it.

use ropey::Rope;

use crate::{
    editor::{
        Editor, Find, Focus, INDENT, LastVisual, Mode, Op, Pending, Register, Request, Scroll, Wait,
    },
    key::{Key, KeyPress},
    prompt::remember,
    search::{Offset, Search, literal, whole_word},
    text::{
        Case, Class, change_case, class, first_non_blank, is_blank_line, is_empty_line,
        last_char_start, last_non_blank, line_end, line_end_with_break, line_of, line_start,
        matching_bracket, next_grapheme, prev_grapheme, word_around, word_backward, word_end,
        word_end_backward, word_forward,
    },
    words::word_objects,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Motion {
    Left,
    Right,
    /// Backspace: left, onto the end of the previous line at a line start.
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
    /// `_`: the first non-blank of this line, or with a count, of the line
    /// `count - 1` lines below.
    Underscore,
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
    /// `%` with a count: the line at that percentage of the note.
    Percent,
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
    /// Last search of a chain such as `/a/;/b`, which starts where the previous
    /// search ends. Includes the target character if any search in the chain
    /// ends at its match end.
    SearchAfter {
        reverse: bool,
        from: usize,
        to_end: bool,
    },
    MatchingBracket,
    Mark {
        name: char,
        exact: bool,
    },
}

impl Motion {
    /// Returns true if the motion is a jump, which records a way back.
    fn is_jump(self) -> bool {
        matches!(
            self,
            Motion::FirstLine
                | Motion::LastLine
                | Motion::Percent
                | Motion::ScreenTop
                | Motion::ScreenMiddle
                | Motion::ScreenBottom
                | Motion::ParagraphForward
                | Motion::ParagraphBackward
                | Motion::Search { .. }
                | Motion::SearchAfter { .. }
                | Motion::MatchingBracket
                | Motion::Mark { .. }
        )
    }

    /// Returns true if the motion keeps the cursor column, as Neovim
    /// 'nostartofline' does.
    fn keeps_column(self) -> bool {
        matches!(
            self,
            Motion::Up
                | Motion::Down
                | Motion::Lines(_)
                | Motion::FirstLine
                | Motion::LastLine
                | Motion::Percent
                | Motion::ScreenTop
                | Motion::ScreenMiddle
                | Motion::ScreenBottom
        )
    }
}

/// The range that a motion covers for an operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Range up to the target character, without that character.
    Exclusive,
    /// Range that includes the target character.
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
        // Commands reset `pending` before they act, so take the register out of
        // it now.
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
                // After Visual mode ends, the kept column is the column of the
                // cursor.
                if self.is_visual() {
                    self.want_col = None;
                }
                self.leave_visual();
            }
            Key::Char(c @ '1'..='9') => self.push_count(c),
            Key::Char('0') if self.pending.count.is_some() => self.push_count('0'),
            Key::Char(c) => return self.normal_char(c),
            // In Visual mode, the delete keys delete the selection.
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
            // Tab equals Ctrl-I and requests a forward move after a back move.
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
            (Wait::Replace, Key::Enter) => self.replace_with_break(),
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
            (Wait::CapitalZ, Key::Char(key @ ('Z' | 'Q'))) => {
                self.pending = Pending::default();
                return Some(match key {
                    'Z' => Request::UpdateClose,
                    _ => Request::CloseAnyway,
                });
            }
            (Wait::Window, key) => return self.window_command(key),
            _ => self.pending = Pending::default(),
        }
        None
    }

    /// Converts the key after Ctrl-W into a pane request to the host. Ctrl can
    /// stay down for the second key, as in Vim: Ctrl-W Ctrl-W equals Ctrl-W w.
    fn window_command(&mut self, key: Key) -> Option<Request> {
        let (count, counted) = self.take_count();
        self.pending = Pending::default();
        // A count names a pane from the left, and there are at most two panes.
        let numbered = match count {
            1 => Focus::Left,
            _ => Focus::Right,
        };
        match key {
            Key::Char('v' | 's') => Some(Request::Split(None)),
            Key::Char('w' | 'W') if counted => Some(Request::Pane(numbered)),
            Key::Char('w' | 'W' | 'p') => Some(Request::Pane(Focus::Other)),
            Key::Char('h' | 't') | Key::Left | Key::Backspace => Some(Request::Pane(Focus::Left)),
            Key::Char('l' | 'b') | Key::Right => Some(Request::Pane(Focus::Right)),
            Key::Char('c') => Some(Request::ClosePane),
            Key::Char('q') => Some(Request::Close),
            Key::Char('o') => Some(Request::OnlyPane),
            _ => None,
        }
    }

    fn g_command(&mut self, c: char) -> Option<Request> {
        match c {
            'g' => self.run_motion(Motion::FirstLine),
            'e' => self.run_motion(Motion::WordEndBackward { big: false }),
            'E' => self.run_motion(Motion::WordEndBackward { big: true }),
            '_' => self.run_motion(Motion::LastNonBlank),
            // `gj` and `gk` move by text lines, because the editor does not
            // track display lines.
            'j' => self.run_motion(Motion::Down),
            'k' => self.run_motion(Motion::Up),
            'u' => self.operator(Op::Lower),
            'U' => self.operator(Op::Upper),
            '~' => self.operator(Op::ToggleCase),
            'v' => {
                self.pending = Pending::default();
                if let Some(last) = self.last_visual.clone() {
                    // In Visual mode, the current selection becomes the one
                    // that `gv` restores next.
                    let current = self.is_visual().then(|| LastVisual {
                        start: self.place(self.visual_start),
                        cursor: self.place(self.cursor),
                        mode: self.mode,
                    });
                    self.visual_start = self.locate(&last.start);
                    self.cursor = self.locate(&last.cursor);
                    self.mode = last.mode;
                    if current.is_some() {
                        self.last_visual = current;
                    }
                }
            }
            'J' if self.is_visual() => {
                self.pending = Pending::default();
                self.join_selection(false);
            }
            'J' => {
                let (count, _) = self.take_count();
                self.pending = Pending::default();
                self.join_lines(count, false);
            }
            // `g&` runs `:%s//~/&`, which repeats the last substitute on all
            // lines with its flags.
            '&' => {
                self.pending = Pending::default();
                self.leave_visual();
                let every_line = (0, self.last_line());
                self.substitute('s', Some(every_line), "//~/&");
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
                self.message = Some("folio does not support block selection yet".into());
                None
            }
            // Ctrl-W waits for a window key, keeps the count, and drops a
            // pending operator, as in Vim.
            Key::Char('w') if self.pending.op.is_none() => {
                self.pending.wait = Some(Wait::Window);
                self.pending.keys.push_str("^W");
                return None;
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

    /// Returns the count for the command, and true if the user typed one. A
    /// count before the operator and a count before the motion multiply.
    fn take_count(&mut self) -> (usize, bool) {
        let typed = self.pending.count.is_some() || self.pending.op_count.is_some();
        let count =
            self.pending.count.take().unwrap_or(1) * self.pending.op_count.take().unwrap_or(1);
        (count.max(1), typed)
    }

    fn column(&self) -> usize {
        self.line_col().1
    }

    /// Applies an operator key to the selection, or to lines if doubled, or
    /// waits for a motion.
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

    /// Applies `op` to `count` whole lines, for `dd`, `yy`, `>>` and `guu`.
    fn operate_on_current_lines(&mut self, op: Op) {
        let (count, _) = self.take_count();
        self.pending = Pending::default();
        self.operate_on_lines_here(op, count);
    }

    /// Applies `op` to `count` whole lines from the cursor line, or to all
    /// lines that remain. On the last line, a count above one fails, as a move
    /// down does.
    fn operate_on_lines_here(&mut self, op: Op, count: usize) {
        let (first, last) = (self.line(), self.last_line());
        if count > 1 && first >= last {
            return;
        }
        let column = self.want_col.take().unwrap_or(self.column());
        let top = match op {
            Op::Delete | Op::Yank | Op::Indent | Op::Dedent => self.cursor,
            // With a count of one, these operators move the cursor back to the
            // first non-blank, as in Vim.
            Op::Change | Op::Lower | Op::Upper | Op::ToggleCase if count == 1 => {
                self.cursor.min(first_non_blank(&self.rope, first))
            }
            Op::Change | Op::Lower | Op::Upper | Op::ToggleCase => self.cursor,
        };
        self.operate_lines_from(op, first, (first + count - 1).min(last), top, Some(column));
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
            // In Visual mode, the capital letters act on whole lines of the
            // selection.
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
            // Space is the leader key, but after an operator it is the Vim
            // motion to the right.
            ' ' if self.pending.op.is_some() => Some(Motion::Right),
            'j' => Some(Motion::Down),
            'k' => Some(Motion::Up),
            '0' => Some(Motion::LineStart),
            '^' => Some(Motion::FirstNonBlank),
            '_' => Some(Motion::Underscore),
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
            // With a count, `%` goes to a percentage of the note.
            '%' if self.pending.count.is_some() => Some(Motion::Percent),
            '%' => Some(Motion::MatchingBracket),
            _ => None,
        };
        if let Some(motion) = motion {
            self.run_motion(motion);
            return None;
        }
        if c == '*' || c == '#' {
            if visual {
                self.search_selection(c == '#');
            } else {
                self.search_word_under_cursor(c == '#');
            }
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

        // A search is also a motion, and the user types it on the prompt line.
        if c == '/' || c == '?' {
            self.open_prompt(c);
            return None;
        }

        // Each command below is complete, so a pending operator that waits for
        // a motion is dropped.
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
                'J' => self.join_selection(true),
                'p' | 'P' => self.paste(false, count),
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

        // A count on an insert command gives the number of copies of the typed
        // text: `3ix` gives `xxx`.
        if matches!(c, 'i' | 'a' | 'I' | 'A' | 'o' | 'O' | 'R') {
            self.insert_count = count;
            self.insert_opens = matches!(c, 'o' | 'O');
        }
        match c {
            ' ' => return Some(Request::Leader),
            'i' => self.mode = Mode::Insert,
            'R' => {
                self.mode = Mode::Insert;
                self.replacing = true;
            }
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
                let indent = self.indent_of(line);
                let opening = format!("{}{indent}", self.eol);
                self.mode = Mode::Insert;
                self.replace(at, at, &opening);
                self.cursor = at + opening.chars().count();
                self.auto_indent = !indent.is_empty();
            }
            'O' => {
                let line = self.line();
                let at = line_start(&self.rope, line);
                let indent = self.indent_of(line);
                self.mode = Mode::Insert;
                self.replace(at, at, &format!("{indent}{}", self.eol));
                self.cursor = at + indent.chars().count();
                self.auto_indent = !indent.is_empty();
            }
            'x' => self.delete_chars(true, count),
            'X' => self.delete_chars(false, count),
            'D' => self.operate_to_line_end(Op::Delete, count),
            'C' => self.operate_to_line_end(Op::Change, count),
            // As in Neovim, `Y` yanks to the end of the line.
            'Y' => self.operate_to_line_end(Op::Yank, count),
            's' => {
                let end = (0..count).fold(self.cursor, |pos, _| next_grapheme(&self.rope, pos));
                self.operate_chars(Op::Change, self.cursor, end);
            }
            'S' => self.operate_on_lines_here(Op::Change, count),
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
            ':' => {
                self.open_prompt(':');
                // A count gives a range of that many lines from this line.
                match count {
                    _ if !typed => {}
                    1 => self.prompt_insert("."),
                    count => self.prompt_insert(&format!(".,.+{}", count - 1)),
                }
            }
            '&' => self.substitute_again(typed.then_some(count)),
            'q' | '@' => self.message = Some("folio does not support macros yet".into()),
            _ => {}
        }
        // `v`, `V`, `:` and `&` keep the stored column: a substitution sets the
        // column itself.
        if !matches!(c, 'v' | 'V' | ':' | '&') {
            self.want_col = None;
        }
        None
    }

    /// Repeats the last substitution for `&` without its flags on this line, or
    /// on `lines` lines. Equals `:s` with no arguments.
    fn substitute_again(&mut self, lines: Option<usize>) {
        let line = self.line();
        let range = match lines {
            Some(lines) if line + lines - 1 > self.last_line() => {
                self.message = Some("E16: Invalid range".into());
                return;
            }
            Some(lines) => Some((line, line + lines - 1)),
            None => None,
        };
        self.substitute('s', range, "");
    }

    // ---- motions ---------------------------------------------------------

    pub(crate) fn run_motion(&mut self, motion: Motion) {
        let (count, typed) = self.take_count();
        let op = self.pending.op.take();
        self.pending = Pending::default();
        let from = self.cursor;

        // `cw` on a word stops at the end of that word, also on its last
        // letter.
        if let (Some(Op::Change), Motion::WordForward { big }) = (op, motion)
            && from < self.rope.len_chars()
            && class(self.rope.char(from), big) != Class::Space
        {
            let (_, word_end_at) = word_around(&self.rope, from, big);
            let to = (1..count).fold(word_end_at - 1, |pos, _| word_end(&self.rope, pos, big));
            self.want_col = None;
            let end = next_grapheme(&self.rope, to);
            return self.operate_chars(Op::Change, from, end);
        }
        // With an operator, `w` stops at the end of the line of its last word,
        // except from an empty line.
        if let (Some(op), Motion::WordForward { big }) = (op, motion) {
            let before_last = (1..count).fold(from, |pos, _| word_forward(&self.rope, pos, big));
            let line = line_of(&self.rope, before_last);
            let end_of_line = line_end(&self.rope, line);
            let column = from - line_start(&self.rope, line_of(&self.rope, from));
            let column = self.want_col.take().unwrap_or(column);
            if before_last < end_of_line {
                let to = word_forward(&self.rope, before_last, big).min(end_of_line);
                self.operate_span(op, from, to, column);
            } else if line < self.last_line() {
                let to = line_start(&self.rope, line + 1);
                self.operate_range(op, from, to, column);
            } else if before_last > from {
                // The count exceeds the number of words.
                self.operate_span(op, from, before_last, column);
            }
            return;
        }

        let Some((to, kind)) = self.target(motion, count, typed, op) else {
            return;
        };
        let Some(op) = op else {
            self.cursor = to;
            match motion {
                // After `$`, a move up or down stays at line ends.
                Motion::LineEnd => self.want_col = Some(usize::MAX),
                // Keep the requested column, also on a line too short for it.
                Motion::Column => self.want_col = Some(count - 1),
                // A blocked move keeps the stored column, and outside Visual
                // mode the last character is the right limit.
                Motion::Left if to == from => {}
                Motion::Right
                    if to == from
                        || (!self.is_visual()
                            && from >= last_char_start(&self.rope, line_of(&self.rope, from))) => {}
                motion if motion.keeps_column() => {}
                _ => self.want_col = None,
            }
            // A selection ends on a line break only after `$`, `l` or a move to
            // a shorter line.
            let onto_break = motion.keeps_column()
                || matches!(motion, Motion::Right | Motion::LineEnd | Motion::Column);
            if self.is_visual() && !onto_break {
                let line = line_of(&self.rope, self.cursor);
                self.cursor = self.cursor.min(last_char_start(&self.rope, line));
            }
            if motion.is_jump() {
                self.clamp_cursor();
                self.note_jump(from);
            }
            return;
        };

        let column = self
            .want_col
            .take()
            .unwrap_or(from - line_start(&self.rope, line_of(&self.rope, from)));
        let (lo, hi) = (from.min(to), from.max(to));
        match (kind, motion) {
            (Kind::Linewise, _) => {
                let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
                // Start on a character, as in Normal mode: an upward move to a
                // shorter line aims past its end.
                let top = lo.min(last_char_start(&self.rope, first));
                self.operate_lines_from(op, first, last, top, Some(column));
            }
            (Kind::Inclusive, _) => {
                let end = next_grapheme(&self.rope, hi);
                self.operate_span(op, lo, end, column);
            }
            // These motions end at their target, also at the start of a line.
            (Kind::Exclusive, Motion::LineEnd) => self.operate_span(op, lo, hi, column),
            (Kind::Exclusive, Motion::WrapLeft) if matches!(op, Op::Delete | Op::Change) => {
                self.operate_span(op, lo, hi, column)
            }
            (Kind::Exclusive, _) => self.operate_range(op, lo, hi, column),
        }
    }

    fn target(
        &mut self,
        motion: Motion,
        count: usize,
        typed: bool,
        op: Option<Op>,
    ) -> Option<(usize, Kind)> {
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
                // A delete back over a line break deletes the break.
                let joins = matches!(op, Some(Op::Delete | Op::Change));
                let step = |pos: usize| {
                    let line = line_of(rope, pos);
                    if pos > line_start(rope, line) {
                        prev_grapheme(rope, pos)
                    } else if line == 0 {
                        pos
                    } else if joins {
                        line_end(rope, line - 1)
                    } else {
                        last_char_start(rope, line - 1)
                    }
                };
                (repeat(&step), Kind::Exclusive)
            }
            Motion::Up
            | Motion::Down
            | Motion::Lines(_)
            | Motion::FirstLine
            | Motion::LastLine
            | Motion::Percent
            | Motion::ScreenTop
            | Motion::ScreenMiddle
            | Motion::ScreenBottom => {
                // The visible lines of the note, which can be fewer than the
                // window rows.
                let top = self.view_top.min(last);
                let bottom = (self.view_top + self.view_rows - 1).min(last).max(top);
                let target = match motion {
                    Motion::Up | Motion::Down | Motion::Lines(_) => {
                        let delta = match motion {
                            Motion::Up => -(count as isize),
                            Motion::Down => count as isize,
                            Motion::Lines(lines) => lines.saturating_mul(count as isize),
                            _ => 0,
                        };
                        // No line to move to from the first or last line, so an
                        // operator gets no target.
                        if (delta > 0 && line >= last) || (delta < 0 && line == 0) {
                            return None;
                        }
                        line.saturating_add_signed(delta).min(last)
                    }
                    Motion::FirstLine if typed => (count - 1).min(last),
                    Motion::FirstLine => 0,
                    Motion::LastLine if typed => (count - 1).min(last),
                    Motion::LastLine => last,
                    Motion::Percent if count > 100 => return None,
                    Motion::Percent => ((count * (last + 1)).div_ceil(100)).saturating_sub(1),
                    Motion::ScreenTop => (top + count - 1).min(bottom),
                    // The middle visible line, the upper one for an even count.
                    Motion::ScreenMiddle => top + (bottom - top) / 2,
                    _ => bottom.saturating_sub(count - 1).max(top),
                };
                let col = *self.want_col.get_or_insert(cursor - line_start(rope, line));
                let pos = line_start(rope, target)
                    .saturating_add(col)
                    .min(line_end(rope, target));
                (pos, Kind::Linewise)
            }
            Motion::LineStart => (line_start(rope, line), Kind::Exclusive),
            Motion::FirstNonBlank => (first_non_blank(rope, line), Kind::Exclusive),
            Motion::LineEnd | Motion::LastNonBlank | Motion::Underscore
                if count > 1 && line >= last =>
            {
                return None;
            }
            Motion::LineEnd => (
                line_end(rope, (line + count - 1).min(last)),
                Kind::Exclusive,
            ),
            Motion::LastNonBlank => (
                last_non_blank(rope, (line + count - 1).min(last)),
                Kind::Inclusive,
            ),
            Motion::Underscore => line_target(line + count - 1),
            Motion::Column => (
                (line_start(rope, line) + count - 1).min(line_end(rope, line)),
                Kind::Exclusive,
            ),
            Motion::NextLine if line >= last => return None,
            Motion::NextLine => line_target(line + count),
            Motion::PrevLine if line == 0 => return None,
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
            Motion::ParagraphForward | Motion::ParagraphBackward => {
                let forward = matches!(motion, Motion::ParagraphForward);
                let mut at = line;
                for left in (0..count).rev() {
                    let (next, at_edge) = paragraph_step(rope, at, last, forward);
                    // The count exceeds the number of paragraphs.
                    if at_edge && left > 0 {
                        return None;
                    }
                    at = next;
                }
                // `}` on the last paragraph moves an operator to the end of the
                // last line.
                if forward && at == last {
                    (line_end(rope, at), Kind::Exclusive)
                } else {
                    (line_start(rope, at), Kind::Exclusive)
                }
            }
            Motion::Find(find) => return find_in_line(rope, cursor, find, count, false),
            Motion::RepeatFind { reverse } => {
                let find = self.last_find?;
                let find = Find {
                    forward: find.forward != reverse,
                    ..find
                };
                // A repeated `t` must skip the adjacent match.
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
            Motion::Search { .. } | Motion::SearchAfter { .. } => {
                let (reverse, from, to_end) = match motion {
                    Motion::SearchAfter {
                        reverse,
                        from,
                        to_end,
                    } => (reverse, from, to_end),
                    Motion::Search { reverse } => (reverse, cursor, false),
                    _ => return None,
                };
                let (pos, wrapped) = self.search_onward(from, reverse, count)?;
                let search = self.search.as_ref()?;
                // The search offset sets the operator kind.
                let kind = match search.offset {
                    Offset::Lines(_) => Kind::Linewise,
                    Offset::End(_) => Kind::Inclusive,
                    Offset::None | Offset::Start(_) if to_end => Kind::Inclusive,
                    Offset::None | Offset::Start(_) => Kind::Exclusive,
                };
                if wrapped {
                    let (hit, onward) = if search.backward == reverse {
                        ("BOTTOM", "TOP")
                    } else {
                        ("TOP", "BOTTOM")
                    };
                    self.message = Some(format!("search hit {hit}, continuing at {onward}"));
                }
                self.highlight = true;
                (pos, kind)
            }
        })
    }

    /// Returns the position of the `count`th match of the last search from
    /// `pos`, and true if the search wrapped. Shows an error if there is no
    /// search.
    fn search_onward(&mut self, pos: usize, reverse: bool, count: usize) -> Option<(usize, bool)> {
        let last = self.last_line();
        let Some(search) = self.search.as_ref() else {
            self.message = Some("E35: No previous regular expression".into());
            return None;
        };
        let forward = search.backward == reverse;
        let (mut pos, mut wrapped) = (pos, false);
        for _ in 0..count {
            let Some((found, around)) = search.land(&self.rope, pos, forward, last) else {
                self.message = Some(format!("E486: Pattern not found: {}", search.pattern));
                return None;
            };
            pos = found;
            wrapped |= around;
        }
        Some((pos, wrapped))
    }

    /// Returns the landing position of the last search from `pos`, for a
    /// chained search such as `/a/;/b`. A typed count applies to each part.
    pub(crate) fn search_landing(&mut self, pos: usize, reverse: bool) -> Option<usize> {
        let count = self.pending.count.unwrap_or(1) * self.pending.op_count.unwrap_or(1);
        let (pos, _) = self.search_onward(pos, reverse, count.max(1))?;
        Some(pos)
    }

    /// Searches for the word under the cursor for `*` and `#`, or else the next
    /// word on the line.
    fn search_word_under_cursor(&mut self, backward: bool) {
        let Some((start, end)) = self.word_to_search() else {
            self.pending = Pending::default();
            self.message = Some("E348: No string under cursor".into());
            return;
        };
        let word = self.rope.slice(start..end).to_string();
        let pattern = whole_word(&word);
        remember(&mut self.search_history, &pattern);
        self.search = Some(Search::new(&pattern, backward));
        // Start at the word start, so the next match is another word.
        let from = self.cursor;
        self.cursor = start;
        self.run_motion(Motion::Search { reverse: false });
        if self.cursor == start && self.search_failed() {
            self.cursor = from;
        }
    }

    fn search_failed(&self) -> bool {
        self.message
            .as_deref()
            .is_some_and(|message| message.starts_with("E486"))
    }

    /// Returns the range that `*` searches for: the word under or after the
    /// cursor on its line, else punctuation.
    fn word_to_search(&self) -> Option<(usize, usize)> {
        let rope = &self.rope;
        let line = self.line();
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        let wordy = |i: usize| class(rope.char(i), false) == Class::Word;
        let punctuation = |i: usize| class(rope.char(i), false) == Class::Punct;
        let (at, inside): (usize, &dyn Fn(usize) -> bool) =
            match (self.cursor..end).find(|&i| wordy(i)) {
                Some(at) => (at, &wordy),
                None => ((self.cursor..end).find(|&i| punctuation(i))?, &punctuation),
            };
        let mut from = at;
        while from > start && inside(from - 1) {
            from -= 1;
        }
        let mut to = at + 1;
        while to < end && inside(to) {
            to += 1;
        }
        Some((from, to))
    }

    /// Searches for the selected text for `*` and `#` in Visual mode.
    fn search_selection(&mut self, backward: bool) {
        let (count, _) = self.take_count();
        self.pending = Pending::default();
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        let (start, end) = match self.mode {
            Mode::VisualLine => (
                line_start(&self.rope, line_of(&self.rope, lo)),
                line_end(&self.rope, line_of(&self.rope, hi)),
            ),
            _ => (lo, self.after_selected(hi)),
        };
        let text = self.rope.slice(start..end).to_string();
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            self.message = Some("E348: No string under cursor".into());
            return;
        }
        let pattern = literal(text);
        remember(&mut self.search_history, &pattern);
        self.search = Some(Search::new(&pattern, backward));
        self.leave_visual();
        self.clamp_cursor();
        // Search back from the selection start, because the first match before
        // the cursor is the selection itself.
        let from = self.cursor;
        if backward {
            self.cursor = lo;
        }
        self.pending.count = Some(count);
        self.run_motion(Motion::Search { reverse: false });
        if self.search_failed() {
            self.cursor = from;
        }
    }

    /// Returns the current position of mark `name`, which includes `'`, `<` and
    /// `>`.
    pub(crate) fn mark_position(&self, name: char) -> Option<usize> {
        let len = self.rope.len_chars();
        match name {
            '<' | '>' => {
                let last = self.last_visual.as_ref()?;
                let (start, cursor) = (self.locate(&last.start), self.locate(&last.cursor));
                let (lo, hi) = (start.min(cursor), start.max(cursor));
                Some(match (name, last.mode) {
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

    /// Applies `op` from `start` to `end` for an exclusive motion or a text
    /// object. An end at a later line start stops one line earlier, and whole
    /// lines apply from the indentation.
    fn operate_range(&mut self, op: Op, start: usize, mut end: usize, column: usize) {
        let (first, last) = (line_of(&self.rope, start), line_of(&self.rope, end));
        if last > first && end == line_start(&self.rope, last) {
            if start <= first_non_blank(&self.rope, first) {
                return self.operate_lines_from(op, first, last - 1, start, None);
            }
            end = line_end(&self.rope, last - 1);
        }
        self.operate_span(op, start, end, column);
    }

    /// Applies `op` from `start` to `end`. A multiline delete that leaves only
    /// blanks deletes whole lines, as in Vim.
    fn operate_span(&mut self, op: Op, start: usize, end: usize, column: usize) {
        let (first, last) = (line_of(&self.rope, start), line_of(&self.rope, end));
        if op == Op::Delete
            && last > first
            && start <= first_non_blank(&self.rope, first)
            && (end..line_end(&self.rope, last)).all(|i| self.rope.char(i).is_whitespace())
        {
            return self.operate_lines_from(op, first, last, start, Some(column));
        }
        // Put the cursor at the text start, the position that undo restores.
        self.cursor = start;
        self.operate_chars(op, start, end);
    }

    /// Applies `op` to lines `first` to `last` from Normal or Visual mode, with
    /// the cursor at `top` first. A delete or shift leaves the cursor in
    /// `column` or on the first non-blank.
    fn operate_lines_from(
        &mut self,
        op: Op,
        first: usize,
        last: usize,
        top: usize,
        column: Option<usize>,
    ) {
        let top_column = top - line_start(&self.rope, line_of(&self.rope, top));
        self.cursor = top;
        self.operate_lines(op, first, last);
        match (op, column) {
            (Op::Delete, Some(column)) => self.go_to_column(first, column),
            (Op::Delete, None) | (Op::Change, _) => {}
            (Op::Indent | Op::Dedent, column) => {
                self.go_to_column(first, column.unwrap_or(top_column))
            }
            (Op::Yank | Op::Lower | Op::Upper | Op::ToggleCase, _) => {
                self.cursor = top;
                self.want_col = None;
            }
        }
    }

    /// Returns the first and last line of the selection.
    fn selected_lines(&self) -> (usize, usize) {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        (line_of(&self.rope, lo), line_of(&self.rope, hi))
    }

    pub(crate) fn operate_on_selection(&mut self, op: Op, whole_lines: bool) {
        let (anchor, cursor) = (self.visual_start, self.cursor);
        let (lo, hi) = (cursor.min(anchor), cursor.max(anchor));
        let linewise = whole_lines || self.mode == Mode::VisualLine;
        let column = self.want_col.take().unwrap_or(self.column());
        let end = self.after_selected(hi);
        self.leave_visual();
        self.pending = Pending::default();
        let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
        if linewise {
            // Put the cursor at the start of the first line, unless the cursor
            // is the top end of the selection.
            let top = if cursor < anchor && first < last {
                cursor
            } else {
                line_start(&self.rope, first)
            };
            self.operate_lines_from(op, first, last, top, Some(column));
        } else if matches!(op, Op::Indent | Op::Dedent) {
            self.operate_lines_from(op, first, last, lo, Some(column));
        } else {
            self.cursor = lo;
            self.operate_chars(op, lo, end);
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

    /// Applies `op` to whole lines as a `:` command does. The cursor goes to
    /// the first non-blank of the first remaining line, except after a yank.
    pub(crate) fn operate_lines(&mut self, op: Op, first: usize, last: usize) {
        let content_start = line_start(&self.rope, first);
        let content_end = line_end(&self.rope, last);
        let yanked = || format!("{}\n", self.rope.slice(content_start..content_end));
        match op {
            Op::Yank => {
                let text = yanked();
                self.yank(text, true, true);
            }
            Op::Delete => {
                let text = yanked();
                self.yank(text, true, false);
                let mut start = content_start;
                let end = line_end_with_break(&self.rope, last);
                if end == content_end && first > 0 {
                    // The last line has no break, so remove the break before
                    // the first line.
                    start = line_end(&self.rope, first - 1);
                }
                self.replace(start, end, "");
                let line = first.min(self.last_line());
                self.cursor = first_non_blank(&self.rope, line);
            }
            Op::Change => {
                let text = yanked();
                self.yank(text, true, false);
                // Keep the indentation of the first line.
                let from = first_non_blank(&self.rope, first).min(content_end);
                // Undo returns the cursor to the second line in its old column,
                // as in Vim.
                if last > first {
                    self.undo_from(first + 1, self.line_col().1);
                }
                self.mode = Mode::Insert;
                self.replace(from, content_end, "");
                self.cursor = from;
                // The indentation also goes if the user types nothing after it.
                self.auto_indent = from > content_start;
            }
            Op::Indent => {
                for line in (first..=last).rev() {
                    if !is_blank_line(&self.rope, line) {
                        let at = line_start(&self.rope, line);
                        self.replace(at, at, INDENT);
                    }
                }
                self.changed_lines(first, last);
                self.cursor = first_non_blank(&self.rope, first);
            }
            Op::Dedent => {
                for line in (first..=last).rev() {
                    let at = line_start(&self.rope, line);
                    let width = self.dedent_width(line);
                    self.replace(at, at + width, "");
                }
                self.changed_lines(first, last);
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

    /// Returns the number of leading characters that one dedent level removes:
    /// a tab, or up to one indent of spaces.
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

    /// Applies `op` from the cursor to the end of line `count`, counted from
    /// this line, for `D`, `C` and `Y`.
    fn operate_to_line_end(&mut self, op: Op, count: usize) {
        let (line, last) = (self.line(), self.last_line());
        if count > 1 && line >= last {
            return;
        }
        let end = line_end(&self.rope, (line + count - 1).min(last));
        let column = self.want_col.take().unwrap_or(self.column());
        self.operate_span(op, self.cursor, end, column);
    }

    // ---- text objects ----------------------------------------------------

    fn run_object(&mut self, around: bool, c: char) {
        let (count, _) = self.take_count();
        let Some(op) = self.pending.op.take() else {
            self.pending = Pending::default();
            return self.select_object(around, c, count);
        };
        self.pending = Pending::default();
        if matches!(c, 'w' | 'W') {
            return self.operate_on_words(op, around, c == 'W', count);
        }
        let Some((start, end, linewise)) = self.object(self.cursor, around, c, count) else {
            return;
        };
        let column = self.column();
        // Linewise ranges keep the stored column of the cursor.
        let kept = self.want_col.take().unwrap_or(column);
        if linewise {
            let last = line_of(&self.rope, end.max(start + 1) - 1);
            self.operate_lines_from(op, line_of(&self.rope, start), last, start, Some(kept));
        } else {
            self.operate_range(op, start, end, column);
        }
    }

    /// Applies `op` to `count` `iw` or `aw` objects, across line ends. If the
    /// text ends before the count, nothing changes.
    fn operate_on_words(&mut self, op: Op, around: bool, big: bool, count: usize) {
        let rope = &self.rope;
        let words = word_objects(
            rope,
            self.last_line(),
            self.cursor,
            None,
            count,
            around,
            big,
        );
        let column = self.want_col.take().unwrap_or(self.column());
        if !words.found {
            self.cursor = words.end;
        } else if !words.inclusive {
            self.operate_range(op, words.start, words.end, column);
        } else {
            // Include the end character, except at a line end, which has none.
            let on_character = words.end < line_end(rope, line_of(rope, words.end));
            let end = words.end + usize::from(on_character);
            self.operate_span(op, words.start, end, column);
        }
    }

    /// Applies a text object in Visual mode. It replaces a one-character
    /// selection, and extends a longer one at the cursor end.
    fn select_object(&mut self, around: bool, c: char, count: usize) {
        let (anchor, cursor) = (self.visual_start, self.cursor);
        let (lo, hi) = (cursor.min(anchor), cursor.max(anchor));
        let fresh = anchor == cursor;
        let last_line = self.last_line();
        match c {
            'w' | 'W' => {
                let words = word_objects(
                    &self.rope,
                    last_line,
                    cursor,
                    Some(anchor),
                    count,
                    around,
                    c == 'W',
                );
                // If the text ends first, the selection stops there, as in Vim.
                (self.visual_start, self.cursor) = (words.start, words.end);
                if words.found {
                    self.mode = Mode::Visual;
                }
            }
            // A multiline or linewise selection extends by the next paragraphs,
            // or the previous ones.
            'p' if !fresh
                && (line_of(&self.rope, lo) != line_of(&self.rope, hi)
                    || self.mode == Mode::VisualLine) =>
            {
                let forward = cursor >= anchor;
                let mut line = line_of(&self.rope, cursor);
                for _ in 0..count {
                    let edge = if forward { last_line } else { 0 };
                    if line == edge {
                        return;
                    }
                    line = self.next_paragraph_end(line, around, forward);
                }
                self.cursor = line_start(&self.rope, line);
            }
            _ => {
                let selected = (lo, self.after_selected(hi));
                let mut object = self.object(lo, around, c, count);
                // A selected bracket pair extends to the enclosing pair.
                if !fresh
                    && let Some((start, end, _)) = object
                    && start >= selected.0
                    && end <= selected.1
                    && let Some((open, close)) = bracket_of(c)
                    && let Some((at, _)) = self.bracket_pair(lo, open, close)
                    && at > 0
                {
                    object = self
                        .bracket_pair(at - 1, open, close)
                        .map(|pair| self.bracket_range(pair, around));
                }
                let Some((start, end, linewise)) = object else {
                    return;
                };
                if end > start {
                    self.mode = if linewise {
                        Mode::VisualLine
                    } else {
                        Mode::Visual
                    };
                    self.visual_start = start;
                    self.cursor = end - 1;
                }
            }
        }
    }

    /// Returns the half-open range of a text object at `pos`, and true if it is
    /// linewise.
    fn object(
        &self,
        pos: usize,
        around: bool,
        c: char,
        count: usize,
    ) -> Option<(usize, usize, bool)> {
        let rope = &self.rope;
        let line = line_of(rope, pos);
        match c {
            'p' => {
                let (first, last) = self.paragraph_object(line, around, count)?;
                Some((
                    line_start(rope, first),
                    line_end_with_break(rope, last),
                    true,
                ))
            }
            '"' | '\'' | '`' => {
                // Quotes pair along the line: use the pair around the cursor or
                // the next pair.
                let (start, end) = (line_start(rope, line), line_end(rope, line));
                let quotes: Vec<usize> = (start..end).filter(|&i| rope.char(i) == c).collect();
                let pair = quotes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .find(|pair| pair[1] >= pos)?;
                if !around {
                    return Some((pair[0] + 1, pair[1], false));
                }
                // Include the trailing white space, or else the leading white
                // space.
                let blank = |i: usize| rope.char(i).is_whitespace();
                let (mut from, mut to) = (pair[0], pair[1] + 1);
                if to < end && blank(to) {
                    while to < end && blank(to) {
                        to += 1;
                    }
                } else {
                    while from > start && blank(from - 1) {
                        from -= 1;
                    }
                }
                Some((from, to, false))
            }
            _ => {
                let (open, close) = bracket_of(c)?;
                // Outside a pair, use the next pair that opens on this line.
                let pair = self.bracket_pair(pos, open, close).or_else(|| {
                    let at = (pos..line_end(rope, line)).find(|&i| rope.char(i) == open)?;
                    self.bracket_pair(at, open, close)
                })?;
                Some(self.bracket_range(pair, around))
            }
        }
    }

    /// Returns the first and last line of the paragraph or blank block at
    /// `line`, for `ip` and `ap`. `ap` adds the following blank lines, or else
    /// the previous ones.
    fn paragraph_object(&self, line: usize, around: bool, count: usize) -> Option<(usize, usize)> {
        let rope = &self.rope;
        let last = self.last_line();
        let blank = |line: usize| is_blank_line(rope, line);
        let blank_in_front = blank(line);
        let mut start = line;
        while start > 0 && blank(start - 1) == blank_in_front {
            start -= 1;
        }
        // Find the first non-blank line from `start`.
        let mut next = start;
        while next <= last && blank(next) {
            next += 1;
        }
        let mut taken = count - usize::from(!around && blank_in_front);
        while taken > 0 {
            taken -= 1;
            if next > last {
                return None;
            }
            let then_blank = blank(next);
            if around || !then_blank {
                while next <= last && !blank(next) {
                    next += 1;
                }
            }
            if taken == 0 && blank_in_front && around {
                break;
            }
            if around || then_blank {
                while next <= last && blank(next) {
                    next += 1;
                }
            }
        }
        let end = next.checked_sub(1)?.max(start);
        if around && !blank_in_front && !blank(end) {
            while start > 0 && blank(start - 1) {
                start -= 1;
            }
        }
        Some((start, end))
    }

    /// Returns the end line of a selection at `line` after it extends by one
    /// paragraph in the given direction. `around` adds the blank lines too.
    fn next_paragraph_end(&self, mut line: usize, around: bool, forward: bool) -> usize {
        let rope = &self.rope;
        let edge = if forward { self.last_line() } else { 0 };
        let step = |line: usize| if forward { line + 1 } else { line - 1 };
        let mut before = None;
        for _ in 0..2 {
            let blank = is_blank_line(rope, step(line));
            if before == Some(blank) {
                break;
            }
            line = step(line);
            while line != edge && is_blank_line(rope, step(line)) == blank {
                line = step(line);
            }
            if !around || line == edge {
                break;
            }
            before = Some(blank);
        }
        line
    }

    /// Returns the positions of the bracket pair that encloses `pos`.
    fn bracket_pair(&self, pos: usize, open: char, close: char) -> Option<(usize, usize)> {
        let rope = &self.rope;
        let len = rope.len_chars();
        if len == 0 {
            return None;
        }
        // Find the enclosing open bracket to the left.
        let from = pos.min(len - 1);
        let mut depth = 0usize;
        let mut i = from;
        let start = loop {
            let c = rope.char(i);
            if c == open {
                if depth == 0 {
                    break i;
                }
                depth -= 1;
            } else if c == close && i != from {
                depth += 1;
            }
            i = i.checked_sub(1)?;
        };
        // Find its close bracket to the right.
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
        Some((start, end))
    }

    /// Returns the range of a bracket object, with or without the brackets. The
    /// inner range excludes a break after the open bracket and a close bracket
    /// line with no text before it.
    fn bracket_range(&self, pair: (usize, usize), around: bool) -> (usize, usize, bool) {
        let rope = &self.rope;
        let (open_at, close_at) = pair;
        if around {
            return (open_at, close_at + 1, false);
        }
        let (open_line, close_line) = (line_of(rope, open_at), line_of(rope, close_at));
        let mut start = open_at + 1;
        let mut end = close_at;
        if close_line > open_line {
            if start == line_end(rope, open_line) {
                start = line_start(rope, open_line + 1);
            }
            let close_line_start = line_start(rope, close_line);
            if (close_line_start..close_at).all(|i| rope.char(i).is_whitespace()) {
                end = close_line_start;
            }
        }
        (start, end.max(start), false)
    }

    // ---- single commands -------------------------------------------------

    /// Deletes characters under or before the cursor, for `x` and `X`.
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
        let (start, end) = (self.cursor.min(other), self.cursor.max(other));
        // Put the cursor at the start of the deleted text, the position that
        // undo restores.
        self.cursor = start;
        self.operate_chars(Op::Delete, start, end);
    }

    /// Overwrites characters under the cursor, or the whole selection, for `r`.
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
            self.cursor = start;
            self.want_col = None;
            self.replace(start, end, &replaced);
            return;
        }
        let Some(end) = self.chars_ahead(count) else {
            return;
        };
        let start = self.cursor;
        self.replace(start, end, &c.to_string().repeat(count));
        self.cursor = start + count - 1;
        self.want_col = None;
    }

    /// Returns the position after `count` characters from the cursor, if the
    /// line has that many.
    fn chars_ahead(&self, count: usize) -> Option<usize> {
        let line_end = line_end(&self.rope, self.line());
        let mut end = self.cursor;
        for _ in 0..count {
            if end >= line_end {
                return None;
            }
            end = next_grapheme(&self.rope, end);
        }
        Some(end)
    }

    /// Replaces `count` characters with one line break for `r` Enter. The new
    /// line keeps the current indentation, without the old leading blanks.
    fn replace_with_break(&mut self) {
        let (count, _) = self.take_count();
        self.pending = Pending::default();
        if self.is_visual() {
            return;
        }
        let Some(mut end) = self.chars_ahead(count) else {
            return;
        };
        let line = self.line();
        let line_end = line_end(&self.rope, line);
        while end < line_end && matches!(self.rope.char(end), ' ' | '\t') {
            end += 1;
        }
        // Copy the indentation before the cursor, unless no text follows.
        let start = self.cursor;
        let indent = if end < line_end {
            let from = line_start(&self.rope, line);
            let to = first_non_blank(&self.rope, line).min(start);
            self.rope.slice(from..to).to_string()
        } else {
            String::new()
        };
        self.replace(start, end, &format!("{}{indent}", self.eol));
        // Put the cursor where Escape leaves it after the break.
        let text_start = start + self.eol.len() + indent.chars().count();
        self.cursor = text_start;
        self.keep_last_line();
        self.cursor = text_start - usize::from(!indent.is_empty());
    }

    /// Joins `count` lines from the cursor line, for `J` and `gJ`. `J` replaces
    /// the indentation with one space, unless the text ends in a space or the
    /// next starts with `)`.
    fn join_lines(&mut self, count: usize, with_space: bool) {
        let first = self.line();
        let last_line = self.last_line();
        // The last line has nothing to join, and a count joins the available
        // lines.
        if first >= last_line {
            // With a count above two, Vim moves the cursor to the line start
            // and does not fail.
            if count > 2 {
                self.cursor = line_start(&self.rope, first);
                self.want_col = None;
            }
            return;
        }
        let last = (first + count.max(2) - 1).min(last_line);
        let rope = &self.rope;
        // Compute the joins on the current text, and apply them from the last,
        // to keep earlier positions valid.
        let mut joins = Vec::new();
        let mut length = line_end(rope, first) - line_start(rope, first);
        let mut tail = (length > 0).then(|| rope.char(line_end(rope, first) - 1));
        let mut column = 0;
        for line in first + 1..=last {
            let end = line_end(rope, line);
            let kept = if with_space {
                first_non_blank(rope, line)
            } else {
                line_start(rope, line)
            };
            let size = end - kept;
            let space = with_space
                && size > 0
                && rope.char(kept) != ')'
                && length > 0
                && !matches!(tail, Some(' ' | '\t'));
            joins.push((line_end(rope, line - 1), kept, space));
            // The cursor goes to the last join position.
            column = length;
            length += size + usize::from(space);
            tail = (size > 0).then(|| rope.char(end - 1));
        }
        let start = line_start(rope, first);
        for (at, kept, space) in joins.into_iter().rev() {
            self.replace(at, kept, if space { " " } else { "" });
        }
        self.cursor = start + column;
        self.want_col = None;
    }

    /// Joins the selected lines for `J` and `gJ` in Visual mode.
    fn join_selection(&mut self, with_space: bool) {
        let (first, last) = self.selected_lines();
        let (anchor, cursor) = (self.visual_start, self.cursor);
        // Put the cursor at the selection start, the position that undo
        // restores.
        let top = if self.mode == Mode::VisualLine && !(cursor < anchor && first < last) {
            line_start(&self.rope, first)
        } else {
            anchor.min(cursor)
        };
        self.leave_visual();
        // Keep the start column, also past the line end: the joined line is
        // longer.
        self.undo_from(first, top - line_start(&self.rope, first));
        self.cursor = top.min(last_char_start(&self.rope, first));
        self.join_lines(last - first + 1, with_space);
    }

    /// Stores text in the named register, or in the default registers.
    fn yank(&mut self, text: String, linewise: bool, is_yank: bool) {
        let mut register = Register { text, linewise };
        match self.register_name {
            // The black hole register discards the text.
            Some('_') => return,
            Some(name @ 'a'..='z') => {
                self.registers.insert(name, register.clone());
            }
            Some(name @ 'A'..='Z') => {
                let existing = self.registers.entry(name.to_ascii_lowercase()).or_default();
                // A mix of lines and characters makes a linewise register, with
                // each part on its own lines.
                let lines = existing.linewise || linewise;
                if lines && !existing.text.is_empty() && !existing.text.ends_with('\n') {
                    existing.text.push('\n');
                }
                existing.text.push_str(&register.text);
                if lines && !existing.text.ends_with('\n') {
                    existing.text.push('\n');
                }
                existing.linewise = lines;
                // The unnamed register receives the whole appended text.
                register = existing.clone();
            }
            _ => {}
        }
        // An unnamed yank or delete, or one into `+`, goes to the clipboard.
        if matches!(self.register_name, None | Some('+' | '*' | '"'))
            && let Some(clipboard) = self.clipboard.as_mut()
        {
            clipboard.set(&register.text);
        }
        // `"0` holds the last yank without a register name.
        if is_yank && matches!(self.register_name, None | Some('"')) {
            self.registers.insert('0', register.clone());
        }
        self.registers.insert('"', register);
    }

    /// Returns the text for `p`: the named register, the clipboard after an
    /// outside change, else the unnamed register. The flag is true for linewise
    /// text.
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
                .and_then(|c| c.get_for_note())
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
            _ => match self.clipboard.as_mut().and_then(|c| c.get_for_note()) {
                Some(text) if text != unnamed.text && !text.is_empty() => from_clipboard(text),
                _ => (unnamed.text, unnamed.linewise),
            },
        }
    }

    fn paste(&mut self, before: bool, count: usize) {
        let (text, linewise) = self.paste_source();
        self.paste_contents(text, linewise, before, count);
    }

    fn paste_contents(&mut self, text: String, linewise: bool, before: bool, count: usize) {
        if self.is_visual() {
            return self.paste_over_selection(text, linewise, count);
        }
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
                    // The last line has no break, so add one in front.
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
            // Put the cursor on the last pasted character, or at the start of a
            // multiline paste.
            self.cursor = if body.contains('\n') {
                at
            } else {
                at + body.chars().count() - 1
            };
        }
        self.want_col = None;
    }

    /// Replaces the selection with the register for `p` in Visual mode, and
    /// keeps the register, as Neovim `P` does. Characters over whole lines
    /// become a line, and lines over part of a line split it.
    fn paste_over_selection(&mut self, mut text: String, linewise: bool, count: usize) {
        let (lo, hi) = (
            self.cursor.min(self.visual_start),
            self.cursor.max(self.visual_start),
        );
        let lines = self.mode == Mode::VisualLine;
        let end = self.after_selected(hi);
        self.leave_visual();
        self.want_col = None;
        self.cursor = lo;
        if text.is_empty() {
            // With empty text, delete the selection only.
            let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
            self.register_name = Some('_');
            if lines {
                self.operate_lines(Op::Delete, first, last);
            } else {
                self.operate_chars(Op::Delete, lo, end);
            }
            self.register_name = None;
            return;
        }
        if (lines || linewise) && !text.ends_with('\n') {
            text.push('\n');
        }
        let body = text.repeat(count);
        if lines {
            let (first, last) = (line_of(&self.rope, lo), line_of(&self.rope, hi));
            let start = line_start(&self.rope, first);
            self.cursor = start;
            let body = body.strip_suffix('\n').unwrap_or(&body);
            self.replace(start, line_end(&self.rope, last), body);
            self.cursor = first_non_blank(&self.rope, first);
        } else if linewise {
            self.replace(lo, end, &format!("\n{body}"));
            self.cursor = first_non_blank(&self.rope, line_of(&self.rope, lo) + 1);
        } else {
            self.replace(lo, end, &body);
            // Put the cursor on the last pasted character, or at the start of a
            // multiline paste.
            self.cursor = if body.contains('\n') {
                lo
            } else {
                lo + body.chars().count() - 1
            };
        }
    }
}

/// Returns the bracket pair for a text object letter.
fn bracket_of(c: char) -> Option<(char, char)> {
    match c {
        '(' | ')' | 'b' => Some(('(', ')')),
        '[' | ']' => Some(('[', ']')),
        '{' | '}' | 'B' => Some(('{', '}')),
        '<' | '>' => Some(('<', '>')),
        _ => None,
    }
}

/// Returns the line one paragraph forward for `}`, or back for `{`, and true if
/// the text edge stopped it. Only an empty line ends a paragraph, not a line of
/// spaces.
fn paragraph_step(rope: &Rope, mut line: usize, last: usize, forward: bool) -> (usize, bool) {
    let mut seen_text = false;
    let mut first = true;
    loop {
        let empty = is_empty_line(rope, line);
        seen_text |= !empty;
        if !first && seen_text && empty {
            return (line, false);
        }
        first = false;
        let edge = if forward { last } else { 0 };
        if line == edge {
            return (line, true);
        }
        line = if forward { line + 1 } else { line - 1 };
    }
}

/// Returns the `count`th occurrence of a character on the line, for `f`, `F`,
/// `t` and `T`. `skip_adjacent` skips the adjacent match for a repeated `t` or
/// `T`.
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
