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
    Quit,
    Save,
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
    ("clo", "close", Command::Close),
    ("bd", "bdelete", Command::Close),
    ("tabc", "tabclose", Command::Close),
    ("wq", "wq", Command::Close),
    ("x", "xit", Command::Close),
    ("exi", "exit", Command::Close),
    ("qa", "qall", Command::Quit),
    ("quita", "quitall", Command::Quit),
    ("wqa", "wqall", Command::Quit),
    ("xa", "xall", Command::Quit),
    ("w", "write", Command::Save),
    ("wa", "wall", Command::Save),
    ("up", "update", Command::Save),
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
        let backward = prompt.kind == '?';
        // After the pattern and the delimiter that ends it may come an
        // offset: `/word/e`, `?word?-1`.
        let (pattern, after) = split_search(&text, prompt.kind);
        let offset = after.map(Offset::parse);
        if !pattern.is_empty() {
            remember(&mut self.search_history, &text);
            let mut search = Search::new(&pattern, backward);
            search.offset = offset.unwrap_or_default();
            self.search = Some(search);
        } else if let Some(search) = self.search.as_mut() {
            // An empty search repeats the last one, in this direction: with
            // its offset, or with the one given after a delimiter (`//e`),
            // which may be none (`//`).
            search.backward = backward;
            if let Some(offset) = offset {
                search.offset = offset;
            }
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
            Command::Close => Some(Request::Close),
            Command::Quit => Some(Request::Quit),
            Command::Save => Some(Request::Save),
            Command::Edit => match argument.trim() {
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
                self.substitute(range, argument);
                None
            }
            Command::Delete | Command::Yank => {
                let (first, last) = range.unwrap_or((self.line(), self.line()));
                if command == Command::Delete {
                    // The cursor goes to the lines first, which is where
                    // undoing the delete brings it back to.
                    let column = self.line_col().1;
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
        let with = Replacement::parse(parts.get(1).map_or("", String::as_str));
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
        // `n` only counts, whatever else is asked for. Asking about each
        // match in turn is not something this prompt can do, and replacing
        // them all unasked would be worse than replacing none.
        let count_only = flags.contains('n');
        if flags.contains('c') && !count_only {
            self.message = Some("Confirming each substitution is not supported yet".into());
            return;
        }
        if flags.contains('i') {
            pattern.push_str("\\c");
        } else if flags.contains('I') {
            pattern.push_str("\\C");
        }
        let everywhere = flags.contains('g');
        let search = Search::new(&pattern, false);

        let (first, last) = range.unwrap_or((self.line(), self.line()));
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
                self.cursor = first_non_blank(&self.rope, line);
                self.want_col = None;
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
            None if flags.contains('e') => {}
            None => self.message = Some(format!("E486: Pattern not found: {pattern}")),
        }
        self.search = Some(search);
        self.highlight = true;
    }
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
