//! The line at the bottom: `:` commands and `/` `?` searches.

use crate::{
    editor::{Editor, Op, Pending, Prompt, Request},
    key::{Key, KeyPress},
    normal::Motion,
    search::{Offset, Replacement, Search},
    text::{first_non_blank, line_end, line_of, line_start, line_string},
};

/// What a `:` command does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Close,
    ClosePane,
    CloseTab,
    OnlyPane,
    Split,
    Quit,
    WriteClose,
    UpdateClose,
    WriteQuit,
    Save,
    SaveAll,
    Update,
    Edit,
    NextTab,
    PrevTab,
    NoHighlight,
    Substitute,
    Delete,
    Yank,
    Help,
}

/// The commands there are: the least of a name that Vim takes for it, and
/// the name in full. Anything from the one to the other names the command
/// (`:noh`, `:nohl`, `:nohls` and so on to `:nohlsearch`).
const COMMANDS: &[(&str, &str, Command)] = &[
    ("q", "quit", Command::Close),
    ("clo", "close", Command::ClosePane),
    ("bd", "bdelete", Command::CloseTab),
    ("tabc", "tabclose", Command::CloseTab),
    ("on", "only", Command::OnlyPane),
    ("vs", "vsplit", Command::Split),
    ("sp", "split", Command::Split),
    ("wq", "wq", Command::WriteClose),
    ("x", "xit", Command::UpdateClose),
    ("exi", "exit", Command::UpdateClose),
    ("qa", "qall", Command::Quit),
    ("quita", "quitall", Command::Quit),
    ("wqa", "wqall", Command::WriteQuit),
    ("xa", "xall", Command::WriteQuit),
    ("w", "write", Command::Save),
    ("wa", "wall", Command::SaveAll),
    ("up", "update", Command::Update),
    ("e", "edit", Command::Edit),
    ("tabnew", "tabnew", Command::Edit),
    ("tabe", "tabedit", Command::Edit),
    ("tabn", "tabnext", Command::NextTab),
    ("bn", "bnext", Command::NextTab),
    ("tabp", "tabprevious", Command::PrevTab),
    ("tabN", "tabNext", Command::PrevTab),
    ("bp", "bprevious", Command::PrevTab),
    ("bN", "bNext", Command::PrevTab),
    ("noh", "nohlsearch", Command::NoHighlight),
    ("s", "substitute", Command::Substitute),
    ("d", "delete", Command::Delete),
    ("y", "yank", Command::Yank),
    ("h", "help", Command::Help),
];

fn command_named(name: &str) -> Option<Command> {
    COMMANDS
        .iter()
        .find(|(least, full, _)| name.len() >= least.len() && full.starts_with(name))
        .map(|(_, _, command)| *command)
}

/// True if a command is `:s` with flags straight after it (`:sg`, `:si`,
/// `:sr` and so on), which does the last substitution again. Vim takes `c`,
/// `g`, `i`, `I` and `r` there, except where they begin the name of another
/// command (`:scriptnames`, `:sign`, `:silent`, `:simalt`, `:srewind`).
fn flags_follow_s(command: &str) -> bool {
    let at = |i: usize| command.as_bytes().get(i).copied().unwrap_or(0);
    at(0) == b's'
        && match at(1) {
            b'c' => {
                at(2) == 0
                    || (at(2) != b's'
                        && at(2) != b'r'
                        && (at(3) == 0 || (at(3) != b'i' && at(4) != b'p')))
            }
            b'g' | b'I' => true,
            b'i' => !matches!(at(2), b'm' | b'l' | b'g'),
            b'r' => at(2) != b'e',
            _ => false,
        }
}

/// What `:s` was last told to do, for `&`, `g&` and a `:s` that does not
/// say what to do it again.
#[derive(Debug, Clone)]
pub(crate) struct Substitution {
    /// The pattern, as typed.
    pattern: String,
    /// What is put in its place, as typed, with any `~` filled in.
    with: String,
    flags: Flags,
}

/// The letters after `:s/pattern/replacement/`.
#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    /// `g`: every match on a line, not only the first.
    all: bool,
    /// `c`: ask about each one.
    confirm: bool,
    /// `n`: count the matches and change nothing.
    count: bool,
    /// `e`: say nothing when there is nothing to replace.
    quiet: bool,
    /// `i` and `I`: ignore case or do not, whatever the pattern has in it.
    ignore_case: Option<bool>,
}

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
                let kept = crate::text::before_last_word(text);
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
        // (Only the pattern: what is typed after it says where the cursor
        // goes from the match, not what matches.)
        let (pattern, _) = split_search(&prompt.text, prompt.kind);
        if pattern.is_empty() {
            prompt.preview = None;
            self.cursor = prompt.origin;
        } else {
            let search = Search::new(&pattern, backward);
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
        remember(&mut self.search_history, &text);
        // `n` goes the way the search was started, whichever way the
        // searches after a `;` in it go.
        let started_backward = prompt.kind == '?';
        let mut backward = started_backward;
        let mut rest = text.as_str();
        // Where the searches so far have got to, and whether any of them
        // lands at the end of its match.
        let mut from = None;
        let mut to_end = false;
        loop {
            // After the pattern and the delimiter that ends it may come an
            // offset: `/word/e`, `?word?-1`.
            let (pattern, after) = split_search(rest, if backward { '?' } else { '/' });
            let (offset, after) = match after.map(Offset::parse) {
                Some((offset, after)) => (Some(offset), after),
                None => (None, ""),
            };
            if !pattern.is_empty() {
                let mut search = Search::new(&pattern, started_backward);
                search.offset = offset.unwrap_or_default();
                self.search = Some(search);
            } else if let Some(search) = self.search.as_mut() {
                // An empty search repeats the last one, in this direction:
                // with its offset, or with the one given after a delimiter
                // (`//e`), which may be none (`//`).
                search.backward = started_backward;
                if let Some(offset) = offset {
                    search.offset = offset;
                }
            }
            let reverse = backward != started_backward;
            // Straight after the offset, `;` and another search: it starts
            // where this one lands.
            let Some(next) = after.strip_prefix(';') else {
                self.run_motion(match from {
                    Some(from) => Motion::SearchAfter {
                        reverse,
                        from,
                        to_end,
                    },
                    None => Motion::Search { reverse },
                });
                return None;
            };
            to_end |= matches!(offset, Some(Offset::End(_)));
            let landed = self.search_landing(from.unwrap_or(self.cursor), reverse);
            backward = match (landed, next.chars().next()) {
                (None, _) => break,
                (Some(pos), Some(kind @ ('/' | '?'))) => {
                    from = Some(pos);
                    kind == '?'
                }
                _ => {
                    self.message = Some("E386: Expected '?' or '/' after ';'".into());
                    break;
                }
            };
            rest = &next[1..];
        }
        // One of the searches failed: nothing moves and nothing is done.
        self.pending = Pending::default();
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
        // The last substitution again: `:&`, `:~` (of what was last searched
        // for), and `:s` with nothing but flags after it.
        if let Some(command @ ('&' | '~')) = rest.chars().next() {
            self.substitute(command, range, &rest[1..]);
            return None;
        }
        if flags_follow_s(rest) {
            self.substitute('s', range, &rest[1..]);
            return None;
        }
        let name_len = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let (name, argument) = rest.split_at(name_len);
        let (forced, argument) = match argument.strip_prefix('!') {
            Some(argument) => (true, argument),
            None => (false, argument),
        };

        // A range on its own goes to its last line, in the column the
        // cursor is keeping to, as `G` does.
        if name.is_empty() && argument.is_empty() {
            if let Some((_, last)) = range {
                let from = self.cursor;
                let column = self.want_col.unwrap_or(self.line_col().1);
                self.go_to_column(last, column);
                self.want_col = Some(column);
                self.note_jump(from);
            }
            return None;
        }
        let Some(command) = command_named(name) else {
            self.message = Some(format!("E492: Not an editor command: {line}"));
            return None;
        };
        match command {
            Command::Close if forced => Some(Request::CloseAnyway),
            Command::Close => Some(Request::Close),
            Command::WriteClose => Some(Request::WriteClose),
            Command::UpdateClose => Some(Request::UpdateClose),
            Command::ClosePane => Some(Request::ClosePane),
            Command::CloseTab if forced => Some(Request::CloseTabAnyway),
            Command::CloseTab => Some(Request::CloseTab),
            Command::OnlyPane => Some(Request::OnlyPane),
            // With a note's name, that note is the one shown beside this.
            Command::Split => Some(Request::Split(match argument.trim() {
                "" => None,
                path => Some(path.to_owned()),
            })),
            Command::Quit if forced => Some(Request::QuitAnyway),
            Command::Quit => Some(Request::Quit),
            Command::WriteQuit => Some(Request::WriteQuit),
            Command::Save => Some(Request::Save),
            Command::SaveAll => Some(Request::SaveAll),
            Command::Update => Some(Request::Update),
            Command::Edit => match argument.trim() {
                "" if forced => Some(Request::Revert),
                "" => Some(Request::FindNote),
                path => Some(Request::Open(path.to_owned())),
            },
            Command::NextTab => Some(Request::NextTab),
            Command::PrevTab => Some(Request::PrevTab),
            Command::NoHighlight => {
                self.highlight = false;
                None
            }
            Command::Substitute => {
                self.substitute('s', range, argument);
                None
            }
            Command::Delete | Command::Yank => {
                let (first, last) = range.unwrap_or((self.line(), self.line()));
                if command == Command::Delete {
                    // The cursor goes to the lines first, in the column it
                    // is keeping to, which is where undoing the delete
                    // brings it back to.
                    let column = self.want_col.unwrap_or(self.line_col().1);
                    self.go_to_column(first, column);
                    self.operate_lines(Op::Delete, first, last);
                } else {
                    self.operate_lines(Op::Yank, first, last);
                }
                None
            }
            Command::Help => {
                self.message = Some("Press Space for the list of commands".into());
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

    /// `:s`, `:&` and `:~` over a range of lines. `:s/pattern/replacement/`
    /// says what to put in place of what; `:s` without that, and the other
    /// two, do the last substitution again. Flags may follow either, and a
    /// count of lines to do it on, starting from the last line of the range.
    pub(crate) fn substitute(&mut self, command: char, range: Option<LineRange>, argument: &str) {
        if let Err(message) = self.try_substitute(command, range, argument) {
            self.message = Some(message);
        }
    }

    fn try_substitute(
        &mut self,
        command: char,
        range: Option<LineRange>,
        argument: &str,
    ) -> Result<(), String> {
        const NO_PATTERN: &str = "E35: No previous regular expression";
        let argument = argument.trim_start();
        // As in Vim, these begin flags, a count or what comes after the
        // command; anything else delimits a pattern.
        let says_what = command == 's'
            && argument
                .chars()
                .next()
                .is_some_and(|c| !"0123456789cegriIp|\"".contains(c));
        let (pattern, with, rest) = if says_what {
            let (pattern, with, rest) = split_substitution(argument)?;
            // A `~` is what was put in the last time.
            let before = self.last_substitute.as_ref();
            let with = with_last(&with, before.map_or("", |last| &last.with));
            // No pattern is the last one used, to search or to substitute.
            (
                Some(pattern).filter(|pattern| !pattern.is_empty()),
                with,
                rest,
            )
        } else {
            let last = self.last_substitute.as_ref().ok_or(NO_PATTERN)?;
            (Some(last.pattern.clone()), last.with.clone(), argument)
        };

        // `&` first keeps the flags of the last time; `g`, `c` and `e` then
        // turn theirs over, as they do in Vim.
        let mut flags = Flags::default();
        let mut letters = rest.chars();
        if rest.starts_with('&') {
            flags = self
                .last_substitute
                .as_ref()
                .map_or(flags, |last| last.flags);
            letters.next();
        }
        // `r` and `:~`: not the pattern last substituted for but the one
        // last used, which a search since may have changed.
        let mut last_used = command == '~';
        loop {
            match letters.clone().next() {
                Some('g') => flags.all = !flags.all,
                Some('c') => flags.confirm = !flags.confirm,
                Some('n') => flags.count = true,
                Some('e') => flags.quiet = !flags.quiet,
                Some('r') => last_used = true,
                Some('i') => flags.ignore_case = Some(true),
                Some('I') => flags.ignore_case = Some(false),
                // (These print the line, which there is nowhere to do.)
                Some('p' | '#' | 'l') => {}
                _ => break,
            }
            letters.next();
        }
        let rest = letters.as_str().trim_start();
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let span = match &rest[..digits] {
            "" => None,
            number => Some(number.parse::<usize>().unwrap_or(usize::MAX)),
        };
        let rest = rest[digits..].trim_start();
        if !rest.is_empty() && !rest.starts_with('"') {
            return Err(format!("E488: Trailing characters: {rest}"));
        }
        if span == Some(0) {
            return match flags.quiet {
                true => Ok(()),
                false => Err("E939: Positive count required".into()),
            };
        }

        let pattern = match pattern {
            Some(pattern) if says_what || !last_used => pattern,
            _ => {
                let search = self.search.as_ref().ok_or(NO_PATTERN)?;
                search.pattern.clone()
            }
        };
        self.last_substitute = Some(Substitution {
            pattern: pattern.clone(),
            with: with.clone(),
            flags,
        });
        // The pattern is the one `n` looks for from now on, the way it was
        // going and landing where it was.
        let mut searched = Search::new(&pattern, false);
        if let Some(search) = &self.search {
            (searched.backward, searched.offset) = (search.backward, search.offset);
        }
        self.search = Some(searched);
        self.highlight = true;
        // `n` only counts, whatever else is asked for. Asking about each
        // match in turn is not something this prompt can do, and replacing
        // them all unasked would be worse than replacing none.
        let count_only = flags.count;
        if flags.confirm && !count_only {
            return Err("Confirming each substitution is not supported yet".into());
        }
        let case = match flags.ignore_case {
            Some(true) => "\\c",
            Some(false) => "\\C",
            None => "",
        };
        let search = Search::new(&format!("{pattern}{case}"), false);
        let with = Replacement::parse(&with);
        let everywhere = flags.all;

        let (mut first, mut last) = range.unwrap_or((self.line(), self.line()));
        if let Some(span) = span {
            first = last;
            last = last.saturating_add(span - 1).min(self.last_line());
        }
        let matching: Vec<(usize, usize)> = (first..=last)
            .map(|line| {
                (
                    line,
                    search.count(&line_string(&self.rope, line), everywhere),
                )
            })
            .filter(|(_, count)| *count > 0)
            .collect();
        let matches: usize = matching.iter().map(|(_, count)| count).sum();
        let plural = |count: usize| if count == 1 { "" } else { "s" };
        // Lines that replacements with line breaks in them have added.
        let mut added = 0;
        if let (Some((top, _)), false) = (matching.first(), count_only) {
            // The cursor starts on the first line there is something to
            // replace on, which is where undoing it all brings it back to.
            self.cursor = line_start(&self.rope, *top);
            // Bottom to top, so a replacement that adds lines does not shift
            // the lines still to be done.
            for (line, _) in matching.iter().rev() {
                let text = line_string(&self.rope, *line);
                let (changed, _) = search.substitute(&text, &with, everywhere);
                added += changed.matches('\n').count();
                self.replace(
                    line_start(&self.rope, *line),
                    line_end(&self.rope, *line),
                    &changed,
                );
            }
        }
        match matching.last() {
            Some(_) if count_only => {
                let lines = matching.len();
                self.message = Some(format!(
                    "{matches} match{} on {lines} line{}",
                    if matches == 1 { "" } else { "es" },
                    plural(lines)
                ));
            }
            Some((line, _)) => {
                // The last line anything was replaced on, where it is now.
                let line = (*line + added).min(self.last_line());
                if !says_what && self.want_col == Some(usize::MAX) {
                    // (One of Vi's ways that Vim keeps: after `$`, doing
                    // the last substitution again leaves the cursor at the
                    // end of the line.)
                    self.cursor = line_end(&self.rope, line);
                } else {
                    self.cursor = first_non_blank(&self.rope, line);
                    self.want_col = None;
                }
                // As Vim does with 'report' as it comes: more than two are
                // worth a mention.
                if matches > 2 {
                    let lines = matching.len();
                    self.message = Some(format!(
                        "{matches} substitution{} on {lines} line{}",
                        plural(matches),
                        plural(lines)
                    ));
                }
            }
            None if flags.quiet => {}
            None => return Err(format!("E486: Pattern not found: {pattern}")),
        }
        Ok(())
    }
}

/// `/pattern/replacement/` taken apart, and what follows it. Whatever comes
/// first is the delimiter; one with a backslash before it is part of the
/// pattern or the replacement it is in.
fn split_substitution(argument: &str) -> Result<(String, String, &str), String> {
    let mut chars = argument.char_indices();
    let delimiter = match chars.next() {
        Some((_, c)) if c.is_alphanumeric() => {
            return Err("E146: Regular expressions can't be delimited by letters".into());
        }
        Some((_, c)) if c != '\\' => c,
        _ => return Err("E10: \\ should be followed by /, ? or &".into()),
    };
    let mut parts = [String::new(), String::new()];
    let mut part = 0;
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some((_, escaped)) if escaped == delimiter => parts[part].push(delimiter),
                Some((_, escaped)) => parts[part].extend(['\\', escaped]),
                None => parts[part].push('\\'),
            },
            c if c == delimiter && part == 1 => {
                let [pattern, with] = parts;
                return Ok((pattern, with, &argument[at + c.len_utf8()..]));
            }
            c if c == delimiter => part = 1,
            c => parts[part].push(c),
        }
    }
    let [pattern, with] = parts;
    Ok((pattern, with, ""))
}

/// A replacement with each `~` in it filled in with the replacement of the
/// last substitution. One with a backslash before it is left to be a tilde.
fn with_last(with: &str, last: &str) -> String {
    let mut out = String::new();
    let mut chars = with.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('\\');
                out.extend(chars.next());
            }
            '~' => out.push_str(last),
            c => out.push(c),
        }
    }
    out
}

/// First and last line of a range, zero-based.
type LineRange = (usize, usize);

/// A search as typed, taken apart: the pattern, and what comes after the
/// delimiter that ends it, if one does. A delimiter with a backslash before
/// it, or inside `[...]`, is part of the pattern.
fn split_search(text: &str, delimiter: char) -> (String, Option<&str>) {
    let mut pattern = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => match chars.next() {
                // Going backward, `\?` is a question mark, not a count.
                Some((_, '?')) if delimiter == '?' => pattern.push('?'),
                Some((_, escaped)) => {
                    pattern.push('\\');
                    pattern.push(escaped);
                }
                None => pattern.push('\\'),
            },
            '[' => {
                // A bracket expression, if it is closed; a `]` that comes
                // first in one is a member of it.
                let inside = &text[at + 1..];
                let members = inside.strip_prefix('^').unwrap_or(inside);
                let skipped = inside.len() - members.len() + usize::from(members.starts_with(']'));
                match inside[skipped..].find(']') {
                    Some(close) => {
                        let whole = &text[at..at + 1 + skipped + close + 1];
                        pattern.push_str(whole);
                        for _ in whole.chars().skip(1) {
                            chars.next();
                        }
                    }
                    None => pattern.push('['),
                }
            }
            c if c == delimiter => return (pattern, Some(&text[at + c.len_utf8()..])),
            c => pattern.push(c),
        }
    }
    (pattern, None)
}

/// Add to a history, moving a repeated entry to the end.
pub(crate) fn remember(history: &mut Vec<String>, entry: &str) {
    if entry.is_empty() {
        return;
    }
    history.retain(|old| old != entry);
    history.push(entry.to_owned());
    if history.len() > 100 {
        history.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_split_at_the_delimiter_that_ends_it() {
        let split = |text, delimiter| split_search(text, delimiter);
        assert_eq!(split("foo", '/'), ("foo".to_owned(), None));
        assert_eq!(split("foo/e+1", '/'), ("foo".to_owned(), Some("e+1")));
        assert_eq!(split("foo/", '/'), ("foo".to_owned(), Some("")));
        assert_eq!(split("/e", '/'), (String::new(), Some("e")));
        assert_eq!(split("a\\/b/e", '/'), ("a\\/b".to_owned(), Some("e")));
        assert_eq!(split("[/]x/-1", '/'), ("[/]x".to_owned(), Some("-1")));
        assert_eq!(split("a[b/c", '/'), ("a[b".to_owned(), Some("c")));
        assert_eq!(split("a/b?e", '?'), ("a/b".to_owned(), Some("e")));
        assert_eq!(split("a\\?b?e", '?'), ("a?b".to_owned(), Some("e")));
    }

    #[test]
    fn commands_go_by_any_name_vim_would_take() {
        assert_eq!(command_named("noh"), Some(Command::NoHighlight));
        assert_eq!(command_named("nohls"), Some(Command::NoHighlight));
        assert_eq!(command_named("no"), None);
        assert_eq!(command_named("q"), Some(Command::Close));
        assert_eq!(command_named("qa"), Some(Command::Quit));
        assert_eq!(command_named("quita"), Some(Command::Quit));
        assert_eq!(command_named("tabn"), Some(Command::NextTab));
        assert_eq!(command_named("tabnew"), Some(Command::Edit));
        assert_eq!(command_named("tabN"), Some(Command::PrevTab));
        assert_eq!(command_named("ta"), None);
        assert_eq!(command_named("sub"), Some(Command::Substitute));
        assert_eq!(command_named("se"), None);
    }
}
