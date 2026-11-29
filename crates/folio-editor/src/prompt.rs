//! The line at the bottom: `:` commands and `/` `?` searches.

use crate::{
    editor::{Editor, Op, Pending, Prompt, Request},
    key::{Key, KeyPress},
    normal::Motion,
    search::{Search, replacement},
    text::{first_non_blank, line_end, line_of, line_start, line_string},
};

impl Editor {
    pub(crate) fn open_prompt(&mut self, kind: char) {
        self.prompt = Some(Prompt {
            kind,
            text: String::new(),
            origin: self.cursor,
            preview: None,
            recalled: None,
        });
    }

    pub(crate) fn prompt_key(&mut self, press: KeyPress) -> Option<Request> {
        match (press.key, press.ctrl) {
            (Key::Esc, _) => self.cancel_prompt(),
            (Key::Enter, _) | (Key::Char('j' | 'm'), true) => return self.accept_prompt(),
            (Key::Backspace, _) | (Key::Char('h'), true) => {
                if self.prompt.as_mut()?.text.pop().is_none() {
                    self.cancel_prompt();
                } else {
                    self.prompt_changed();
                }
            }
            (Key::Char('u'), true) => {
                self.prompt.as_mut()?.text.clear();
                self.prompt_changed();
            }
            (Key::Char('w'), true) => {
                let text = &mut self.prompt.as_mut()?.text;
                let kept = text
                    .trim_end()
                    .rfind(char::is_whitespace)
                    .map_or(0, |space| space + 1);
                text.truncate(kept);
                self.prompt_changed();
            }
            (Key::Char('v'), true) => {
                if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get()) {
                    let first_line: String = text.lines().next().unwrap_or_default().to_owned();
                    self.prompt_insert(&first_line);
                }
            }
            (Key::Up, _) => self.recall(1),
            (Key::Down, _) => self.recall(-1),
            (Key::Char(c), false) if !press.alt => self.prompt_insert(c.encode_utf8(&mut [0; 4])),
            _ => {}
        }
        None
    }

    pub(crate) fn prompt_insert(&mut self, text: &str) {
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.text.push_str(text);
            prompt.recalled = None;
            self.prompt_changed();
        }
    }

    /// While a search is being typed, show where it would land.
    fn prompt_changed(&mut self) {
        let Some(prompt) = self.prompt.as_mut() else {
            return;
        };
        if prompt.kind == ':' {
            return;
        }
        let backward = prompt.kind == '?';
        if prompt.text.is_empty() {
            prompt.preview = None;
            self.cursor = prompt.origin;
        } else {
            let search = Search::new(&prompt.text, backward);
            self.cursor = search
                .find(&self.rope, prompt.origin, !backward)
                .map_or(prompt.origin, |(pos, _)| pos);
            prompt.preview = Some(search);
        }
    }

    fn cancel_prompt(&mut self) {
        if let Some(prompt) = self.prompt.take()
            && prompt.kind != ':'
        {
            self.cursor = prompt.origin;
        }
        self.pending = Pending::default();
    }

    /// Up and Down walk through what was typed at this kind of prompt before.
    fn recall(&mut self, step: isize) {
        let Some(prompt) = self.prompt.as_mut() else {
            return;
        };
        let history = if prompt.kind == ':' {
            &self.command_history
        } else {
            &self.search_history
        };
        let next = match (prompt.recalled, step > 0) {
            (None, true) if !history.is_empty() => Some(history.len() - 1),
            (Some(index), true) => Some(index.saturating_sub(1)),
            (Some(index), false) if index + 1 < history.len() => Some(index + 1),
            (Some(_), false) => None,
            (None, _) => return,
        };
        prompt.recalled = next;
        prompt.text = next.map_or_else(String::new, |index| history[index].clone());
        self.prompt_changed();
    }

    fn accept_prompt(&mut self) -> Option<Request> {
        let prompt = self.prompt.take()?;
        let text = prompt.text.trim_end_matches(['\r', '\n']).to_owned();
        if prompt.kind == ':' {
            remember(&mut self.command_history, &text);
            return self.run_command(&text);
        }
        // The search runs as a motion from where it was started, so that an
        // operator typed before it (`d/word`) covers the right text.
        self.cursor = prompt.origin;
        if !text.is_empty() {
            remember(&mut self.search_history, &text);
            self.search = Some(Search::new(&text, prompt.kind == '?'));
        } else if let Some(search) = self.search.as_mut() {
            // An empty search repeats the last one, in this direction.
            search.backward = prompt.kind == '?';
        }
        self.run_motion(Motion::Search { reverse: false });
        None
    }

    fn run_command(&mut self, line: &str) -> Option<Request> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        let (range, rest) = match self.parse_range(line) {
            Ok(parsed) => parsed,
            Err(message) => {
                self.message = Some(message);
                return None;
            }
        };
        let rest = rest.trim_start();
        let name_len = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let (name, argument) = rest.split_at(name_len);
        let argument = argument.strip_prefix('!').unwrap_or(argument);

        match name {
            // A range on its own goes to its last line.
            "" if argument.is_empty() => {
                if let Some((_, last)) = range {
                    let from = self.cursor;
                    self.cursor = first_non_blank(&self.rope, last);
                    self.want_col = None;
                    self.note_jump(from);
                }
                None
            }
            "q" | "quit" | "clo" | "close" | "bd" | "bdelete" | "tabc" | "tabclose" | "wq"
            | "x" | "xit" | "exit" => Some(Request::Close),
            "qa" | "qall" | "quita" | "quitall" | "wqa" | "wqall" | "xa" | "xall" => {
                Some(Request::Quit)
            }
            "w" | "write" | "wa" | "wall" | "up" | "update" => Some(Request::Save),
            "e" | "edit" | "tabnew" | "tabe" | "tabedit" => match argument.trim() {
                "" => Some(Request::FindNote),
                path => Some(Request::Open(path.to_owned())),
            },
            "tabn" | "tabnext" | "bn" | "bnext" => Some(Request::NextTab),
            "tabp" | "tabprevious" | "tabN" | "tabNext" | "bp" | "bprevious" => {
                Some(Request::PrevTab)
            }
            "noh" | "nohlsearch" => {
                self.highlight = false;
                None
            }
            "s" | "substitute" => {
                self.substitute(range, argument);
                None
            }
            "d" | "delete" | "y" | "yank" => {
                let (first, last) = range.unwrap_or((self.line(), self.line()));
                let op = if name.starts_with('d') {
                    Op::Delete
                } else {
                    Op::Yank
                };
                self.operate_lines(op, first, last);
                None
            }
            "h" | "help" => {
                self.message = Some("Press Space for the list of commands".into());
                None
            }
            _ => {
                self.message = Some(format!("E492: Not an editor command: {line}"));
                None
            }
        }
    }

    /// The line range a command starts with, as zero-based first and last
    /// lines, and the rest of the command.
    fn parse_range<'a>(&self, line: &'a str) -> Result<(Option<LineRange>, &'a str), String> {
        if let Some(rest) = line.strip_prefix('%') {
            return Ok((Some((0, self.last_line())), rest));
        }
        let Some((first, rest)) = self.parse_address(line)? else {
            return Ok((None, line));
        };
        match rest.strip_prefix(',') {
            Some(after_comma) => match self.parse_address(after_comma)? {
                Some((last, rest)) => Ok((Some((first.min(last), first.max(last))), rest)),
                None => Ok((Some((first, first)), after_comma)),
            },
            None => Ok((Some((first, first)), rest)),
        }
    }

    /// One line address: a number, `.`, `$` or a mark, with an optional
    /// `+n` or `-n` after it.
    fn parse_address<'a>(&self, text: &'a str) -> Result<Option<(usize, &'a str)>, String> {
        let last = self.last_line();
        let digits = |text: &str| {
            text.find(|c: char| !c.is_ascii_digit())
                .unwrap_or(text.len())
        };
        let mut chars = text.chars();
        let (base, mut rest) = match chars.next() {
            Some('.') => (self.line(), &text[1..]),
            Some('$') => (last, &text[1..]),
            Some('\'') => {
                let name = chars.next().ok_or("E20: Mark not set")?;
                let pos = self.mark_position(name).ok_or("E20: Mark not set")?;
                (line_of(&self.rope, pos), &text[1 + name.len_utf8()..])
            }
            Some(c) if c.is_ascii_digit() => {
                let end = digits(text);
                let number: usize = text[..end].parse().map_err(|_| "E16: Invalid range")?;
                (number.saturating_sub(1), &text[end..])
            }
            Some('+' | '-') => (self.line(), text),
            _ => return Ok(None),
        };
        let mut line = base as isize;
        while let Some(sign @ ('+' | '-')) = rest.chars().next() {
            let end = 1 + digits(&rest[1..]);
            let amount: isize = if end == 1 {
                1
            } else {
                rest[1..end].parse().map_err(|_| "E16: Invalid range")?
            };
            line += if sign == '+' { amount } else { -amount };
            rest = &rest[end..];
        }
        Ok(Some((line.clamp(0, last as isize) as usize, rest)))
    }

    /// `:s/pattern/replacement/flags` over a range of lines.
    fn substitute(&mut self, range: Option<(usize, usize)>, argument: &str) {
        let mut chars = argument.chars();
        let Some(delimiter) = chars
            .next()
            .filter(|c| !c.is_alphanumeric() && !"\\\"| ".contains(*c))
        else {
            self.message = Some("Usage: :s/pattern/replacement/[g]".into());
            return;
        };
        // Split on the delimiter, except where it is escaped.
        let mut parts = vec![String::new()];
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.clone().next() == Some(delimiter) => {
                    chars.next();
                    parts.last_mut().unwrap().push(delimiter);
                }
                '\\' => {
                    parts.last_mut().unwrap().push('\\');
                    parts.last_mut().unwrap().extend(chars.next());
                }
                c if c == delimiter && parts.len() < 3 => parts.push(String::new()),
                c => parts.last_mut().unwrap().push(c),
            }
        }
        let mut pattern = parts[0].clone();
        let with = replacement(parts.get(1).map_or("", String::as_str));
        let flags = parts.get(2).map_or("", String::as_str);
        if pattern.is_empty() {
            // An empty pattern means the last search.
            match &self.search {
                Some(search) => pattern = search.pattern.clone(),
                None => {
                    self.message = Some("E35: No previous regular expression".into());
                    return;
                }
            }
        }
        if flags.contains('i') {
            pattern.push_str("\\c");
        } else if flags.contains('I') {
            pattern.push_str("\\C");
        }
        let everywhere = flags.contains('g');
        let search = Search::new(&pattern, false);

        let (first, last) = range.unwrap_or((self.line(), self.line()));
        let (mut substitutions, mut lines, mut last_changed) = (0, 0, None);
        // Bottom to top, so a replacement that adds lines does not shift the
        // lines still to be done.
        for line in (first..=last).rev() {
            let text = line_string(&self.rope, line);
            let (changed, count) = search.substitute(&text, &with, everywhere);
            if count > 0 && changed != text {
                self.replace(
                    line_start(&self.rope, line),
                    line_end(&self.rope, line),
                    &changed,
                );
                substitutions += count;
                lines += 1;
                last_changed.get_or_insert(line);
            }
        }
        match last_changed {
            Some(line) => {
                self.cursor = first_non_blank(&self.rope, line.min(self.last_line()));
                self.want_col = None;
                if lines > 1 {
                    self.message = Some(format!("{substitutions} substitutions on {lines} lines"));
                }
            }
            None => self.message = Some(format!("E486: Pattern not found: {pattern}")),
        }
        self.search = Some(search);
        self.highlight = true;
    }
}

/// First and last line of a range, zero-based.
type LineRange = (usize, usize);

/// Add to a history, moving a repeated entry to the end.
fn remember(history: &mut Vec<String>, entry: &str) {
    if entry.is_empty() {
        return;
    }
    history.retain(|old| old != entry);
    history.push(entry.to_owned());
    if history.len() > 100 {
        history.remove(0);
    }
}
