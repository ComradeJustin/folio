//! What is around the note: the row of tabs, the status line, the side
//! panel, and the panel of the conversation with an agent.

use folio_app::{
    Command, Panel, folders,
    markdown::{self, Block, LineKind, label_color},
    talk::{Entry, Status, Talk},
};
use folio_core::structure::Heading;
use folio_editor::{Editor, Keymap, Mode};

use super::{
    Cursor, Rect, Screen, Shape, Target, cut, cut_start, pane::set_out, wide, written_lines,
};
use crate::{
    colour::Rgb,
    grid::{Grid, Style, columns},
    palette::Theme,
};

/// Text with how each character of it is drawn.
pub(super) type Run = Vec<(char, Style)>;

/// A stretch of text all drawn one way.
pub(super) fn run(text: &str, style: Style) -> Run {
    text.chars().map(|c| (c, style)).collect()
}

/// Write a run along a row from `x`, no further than `limit`. Returns the
/// cell after what was written.
pub(super) fn draw(
    grid: &mut Grid,
    x: usize,
    y: usize,
    text: &[(char, Style)],
    limit: usize,
) -> usize {
    let mut at = x;
    let mut piece = [0u8; 4];
    for (c, style) in text {
        at = grid.put(at, y, c.encode_utf8(&mut piece), *style, limit);
    }
    at
}

/// A run broken into rows of no more than `width` cells, as the lines of a
/// note are.
fn flow(text: &Run, width: usize) -> Vec<Run> {
    let plain: String = text.iter().map(|(c, _)| *c).collect();
    let (_, rows) = set_out(&plain, width.max(1), true);
    let row = |row: &super::pane::RowBox| text[row.chars.clone()].to_vec();
    rows.iter().map(row).collect()
}

/// A row of the side panel.
enum SideRow {
    /// The name of a section, and how many things are in it.
    Header(&'static str, usize),
    Item {
        text: String,
        color: Rgb,
        target: Option<Target>,
        /// The one that is where the reader is now: the note being shown,
        /// the heading the cursor is under.
        current: bool,
        /// A colour to back the text with, as a label has.
        chip: Option<Rgb>,
    },
    Gap,
}

/// What is drawn behind a row of a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    /// A line of a block of code.
    Code,
    /// A rule across.
    Rule,
}

/// The rows of the side panel for what is in a folder: the folders in it,
/// each followed by what is in it unless it is closed up, and then its
/// notes.
fn folder_rows(
    panel: &Panel,
    folder: &str,
    depth: usize,
    showing: &str,
    theme: &Theme,
    rows: &mut Vec<SideRow>,
) {
    let indent = "  ".repeat(depth);
    for inner in folders::children(&panel.folders, folder) {
        let closed = panel.folded.iter().any(|folded| folded == inner);
        // An arrow that points along at a folder that is closed up, with
        // how much is in it, and down at one that is open.
        let text = if closed {
            let notes = panel.notes.iter();
            let count = notes.filter(|note| note.path.is_at_or_under(inner)).count();
            format!("{indent}\u{25b8} {}  {count}", folders::name(inner))
        } else {
            format!("{indent}\u{25be} {}", folders::name(inner))
        };
        rows.push(SideRow::Item {
            text,
            color: theme.status_text,
            target: Some(Target::Folder(inner.to_owned())),
            current: false,
            chip: None,
        });
        if !closed {
            folder_rows(panel, inner, depth + 1, showing, theme, rows);
        }
    }
    for note in panel
        .notes
        .iter()
        .filter(|note| note.path.parent() == folder)
    {
        rows.push(SideRow::Item {
            text: format!("{indent}{}", note.path.stem()),
            color: theme.text,
            target: Some(Target::Note(note.path.to_string())),
            current: note.path.as_str() == showing,
            chip: None,
        });
    }
}

impl Screen {
    /// The row of tabs. The tab that the pane with the keys shows is
    /// marked, and more faintly the one the other pane shows, where there
    /// are two panes.
    pub(super) fn layout_tabs(
        &mut self,
        tabs: &[String],
        (active, beside): (usize, Option<usize>),
    ) {
        if self.tab_rows == 0 {
            return;
        }
        let theme = self.theme.clone();
        let bar = Style::new(theme.dim, theme.status_background);
        self.grid.fill((0, 0), (self.cols, 1), bar);
        // All tabs are one strip of text; each tab is a stretch of it.
        let mut strip: Run = Vec::new();
        let mut stretches = Vec::with_capacity(tabs.len());
        let mut cells = 0;
        for (index, name) in tabs.iter().enumerate() {
            let style = match (index == active, beside == Some(index)) {
                (true, _) => Style::new(theme.text, theme.background).bold(),
                // The other pane's: cut out of the bar too, without saying
                // that the keys are there.
                (false, true) => Style::new(theme.dim, theme.background),
                (false, false) => bar,
            };
            let label = format!("  {name}  ");
            stretches.push(cells..cells + wide(&label));
            cells += wide(&label);
            strip.extend(run(&label, style));
        }
        // Where there are more than fit, they move along until the one
        // shown is in view.
        let end = stretches.get(active).map_or(0, |stretch| stretch.end);
        let along = (end + 2).saturating_sub(self.cols);
        let mut at = 0;
        for (c, style) in strip {
            let cells = columns(c);
            if at >= along {
                self.grid.set(1 + at - along, 0, c, style);
            }
            at += cells;
        }
        for (index, stretch) in stretches.into_iter().enumerate() {
            let left = (1 + stretch.start).saturating_sub(along);
            let right = (1 + stretch.end).saturating_sub(along).min(self.cols);
            if right > left {
                let rect = Rect::new(left, 0, right, 1);
                self.targets.push((rect, Target::Tab(index)));
            }
        }
    }

    /// The side panel: buttons for what is done most, then the note's
    /// outline and labels, what links to it, and the vault's notes, each
    /// under a heading of its own. Everything in it can be clicked.
    pub(super) fn layout_side(
        &mut self,
        panel: Option<&Panel>,
        outline: &[Heading],
        labels: &[String],
        path: &str,
        cursor_line: usize,
    ) {
        let Some(panel) = panel.filter(|_| self.side_width > 0) else {
            return;
        };
        let theme = self.theme.clone();
        let (top, foot) = (self.body_top, self.body_top + self.body_rows);
        // (Its last cell across is its edge.)
        let width = self.side_width - 1;
        let ground = Style::new(theme.text, theme.status_background);
        self.grid.fill((0, top), (self.side_width, foot), ground);
        let edge = Style::new(theme.panel_border, theme.status_background);
        for y in top..foot {
            self.grid.set(width, y, '\u{2502}', edge);
        }

        // Along the top, what is done most: one click each. What does not
        // fit is left out rather than run over.
        let tools = [
            ("+ New", Command::NewNote),
            ("Notes", Command::ManageNotes),
            ("Settings", Command::Settings),
        ];
        let mut across = 1;
        for (name, command) in tools {
            let label = format!(" {name} ");
            if across + wide(&label) > width {
                break;
            }
            let button = Style::new(theme.text, theme.panel);
            let end = self.grid.put(across, top, &label, button, width);
            let rect = Rect::new(across, top, end, top + 1);
            self.targets.push((rect, Target::Command(command)));
            across = end + 1;
        }

        // The rows under them, a section at a time.
        let mut rows: Vec<SideRow> = Vec::new();
        let item = |text: String, color: Rgb, target: Option<Target>| SideRow::Item {
            text,
            color,
            target,
            current: false,
            chip: None,
        };
        let current = outline
            .iter()
            .rposition(|heading| heading.line <= cursor_line);
        rows.push(SideRow::Header("IN THIS NOTE", outline.len()));
        if outline.is_empty() {
            rows.push(item("no headings".to_owned(), theme.dim, None));
        }
        for (index, heading) in outline.iter().enumerate() {
            let indent = "  ".repeat((heading.level as usize).saturating_sub(1));
            rows.push(SideRow::Item {
                text: format!("{indent}{}", heading.text),
                color: theme.text,
                target: Some(Target::Heading(heading.line)),
                current: Some(index) == current,
                chip: None,
            });
        }
        if !labels.is_empty() {
            rows.push(SideRow::Gap);
            rows.push(SideRow::Header("LABELS", labels.len()));
            for label in labels {
                let (ink, back) = theme.label(label_color(label));
                rows.push(SideRow::Item {
                    text: format!(" {label} "),
                    color: ink,
                    target: Some(Target::Label(label.clone())),
                    current: false,
                    chip: Some(back),
                });
            }
        }
        // One row per note that links here, however many links it has.
        let mut linking: Vec<&folio_core::NotePath> = Vec::new();
        for link in &panel.backlinks {
            if !linking.contains(&&link.path) {
                linking.push(&link.path);
            }
        }
        rows.push(SideRow::Gap);
        rows.push(SideRow::Header("LINKED FROM", linking.len()));
        for from in linking {
            let text = format!("\u{2190} {}", from.stem());
            rows.push(item(text, theme.text, Some(Target::Note(from.to_string()))));
        }
        rows.push(SideRow::Gap);
        rows.push(SideRow::Header("ALL NOTES", panel.notes.len()));
        folder_rows(panel, "", 0, path, &theme, &mut rows);

        // One column of rows that scrolls under the buttons.
        let list_top = (top + 2).min(foot);
        let visible = foot - list_top;
        self.side_scroll = self.side_scroll.min(rows.len().saturating_sub(visible));
        let seen = rows.iter().enumerate().skip(self.side_scroll).take(visible);
        for (index, side_row) in seen {
            let y = list_top + index - self.side_scroll;
            match side_row {
                SideRow::Gap => {}
                SideRow::Header(title, count) => {
                    // A band across the panel, with how many are under it.
                    let band = Style::new(theme.status_text, theme.panel);
                    self.grid.fill((0, y), (width, y + 1), band);
                    let end = self.grid.put(1, y, title, band.bold(), width);
                    if *count > 0 {
                        let counted = format!("  {count}");
                        self.grid.put(end, y, &counted, band.ink(theme.dim), width);
                    }
                }
                SideRow::Item {
                    text,
                    color,
                    target,
                    current,
                    chip,
                } => {
                    let back = match current {
                        true => theme.panel_selected,
                        false => theme.status_background,
                    };
                    if *current {
                        self.grid
                            .fill((0, y), (width, y + 1), Style::new(theme.text, back));
                        let bar = Style::new(theme.accent, back);
                        self.grid.set(0, y, '\u{258e}', bar);
                    }
                    let ink = match current {
                        true => theme.accent,
                        false => *color,
                    };
                    let style = Style::new(ink, chip.unwrap_or(back));
                    let shown = cut(text, width.saturating_sub(2));
                    self.grid.put(2, y, &shown, style, width);
                    if let Some(target) = target {
                        let rect = Rect::new(0, y, width, y + 1);
                        self.targets.push((rect, target.clone()));
                    }
                }
            }
        }
    }

    /// How many words the note has.
    fn word_count(&mut self, editor: &Editor, path: &str) -> usize {
        let revision = editor.revision();
        if let Some((counted, at, words)) = &self.counted
            && counted == path
            && *at == revision
        {
            return *words;
        }
        let (mut words, mut inside) = (0, false);
        for c in editor.rope().chars() {
            let part = !c.is_whitespace();
            words += usize::from(part && !inside);
            inside = part;
        }
        self.counted = Some((path.to_owned(), revision, words));
        words
    }

    /// The status line: the mode and where the note is, or what there is
    /// to be told, or the command being typed; and at its other end the
    /// keys typed so far, how long the note is, and where the cursor is.
    pub(super) fn layout_status(
        &mut self,
        editor: &Editor,
        path: &str,
        problem: Option<&str>,
        (connected, talking): (bool, bool),
    ) {
        let words = self.word_count(editor, path);
        let lines = written_lines(editor.rope());
        let running = self.running.clone();
        // A Typst package that is on its way, for whatever wanted it.
        let fetched = self.renderer.fetching();
        let theme = self.theme.clone();
        let y = self.rows - 1;
        let bar = Style::new(theme.status_text, theme.status_background);
        self.grid.fill((0, y), (self.cols, y + 1), bar);

        // Right: keys typed so far, cursor position, connection; and how
        // long the note is, where there is room to say so.
        let (line, col) = editor.line_col();
        let count = |number: usize, one: &str| {
            format!("{number} {one}{}", if number == 1 { "" } else { "s" })
        };
        // At the far end, the way into everything for a pointer.
        let menu = "   \u{2261} Menu";
        let right_side = |counted: bool, button: bool| {
            let mut right: Run = Vec::new();
            if !editor.pending_keys().is_empty() && editor.prompt().is_none() {
                let keys = format!("{}   ", editor.pending_keys());
                right.extend(run(&keys, bar.ink(theme.accent)));
            }
            if let Some(language) = &running {
                let said = format!("running {language}\u{2026}   ");
                right.extend(run(&said, bar.ink(theme.accent)));
            }
            if let Some(package) = &fetched {
                let said = format!("fetching {package}\u{2026}   ");
                right.extend(run(&said, bar.ink(theme.accent)));
            }
            if !connected {
                right.extend(run("offline   ", bar.ink(theme.warning)));
            }
            if counted {
                let length = format!("{}  {}   ", count(words, "word"), count(lines, "line"));
                right.extend(run(&length, bar.ink(theme.dim)));
            }
            right.extend(run(&format!("{}:{}", line + 1, col + 1), bar));
            if button {
                right.extend(run(menu, bar));
            }
            right
        };

        // Left: the prompt being typed, or a message, or mode and path.
        let (label, label_color) = match (talking, editor.keymap(), editor.mode()) {
            // The keys are an agent's: the note is not what is typed in.
            (true, ..) => (" AGENT ", theme.accent),
            (_, Keymap::Plain, _) => ("", theme.mode_insert),
            (_, _, Mode::Normal) => (" NORMAL ", theme.mode_normal),
            // (Typing over what is there is typing: the editor calls it
            // Insert mode, and says by itself that it is this kind.)
            (_, _, Mode::Insert) if editor.replacing() => (" REPLACE ", theme.mode_insert),
            (_, _, Mode::Insert) => (" INSERT ", theme.mode_insert),
            (_, _, Mode::Visual) => (" VISUAL ", theme.mode_visual),
            (_, _, Mode::VisualLine) => (" V-LINE ", theme.mode_visual),
        };
        let prompt = editor.prompt().map(|(kind, text)| format!("{kind}{text}"));
        // What is said after the mode: something to be told, or where the
        // note is.
        let (said, said_ink, is_path) = match (editor.message(), problem) {
            (Some(message), _) => (message.to_owned(), theme.warning, false),
            // What is wrong where the cursor is.
            (None, Some(problem)) => (problem.to_owned(), theme.warning, false),
            (None, None) => (path.to_owned(), theme.status_text, true),
        };
        let lead = match label.is_empty() {
            true => 0,
            false => wide(label) + 2,
        };
        let wanted = match &prompt {
            Some(prompt) => wide(prompt) + 1,
            None => lead + wide(&said),
        };
        // The right-hand side gives way to it: how long the note is can be
        // done without while something is being said, and on a narrow
        // screen so can the button.
        let mut right = Vec::new();
        let mut room = 0;
        for (counted, button) in [(true, true), (false, true), (false, false)] {
            right = right_side(counted, button);
            room = self.cols.saturating_sub(right.len() + 3);
            if wanted <= room {
                break;
            }
        }
        // (And where there is not room even for the mode beside it, the
        // mode is what is said.)
        if lead > room {
            right.clear();
        }
        if !right.is_empty() && right.len() + 2 <= self.cols {
            let from = self.cols - 1 - right.len();
            draw(&mut self.grid, from, y, &right, self.cols);
            if right.ends_with(&run(menu, bar)) {
                let button =
                    Rect::new(self.cols - 1 - wide(menu.trim_start()), y, self.cols, y + 1);
                self.targets.push((button, Target::Menu));
            }
        } else {
            room = self.cols.saturating_sub(2);
        }

        if let Some(prompt) = prompt {
            // A line being typed that is longer than there is room for
            // goes out at its start, so that its end, where the typing is,
            // is seen.
            let over = (wide(&prompt) + 1).saturating_sub(room);
            let shown: String = prompt.chars().skip(over).collect();
            let end = self.grid.put(1, y, &shown, bar.ink(theme.text), 1 + room);
            self.cursor = Some(Cursor {
                x: end.min(self.cols - 1),
                y,
                shape: Shape::Bar,
            });
            return;
        }
        // And what still does not fit is cut to the room there is, with a
        // mark that it was: a message at its end, and where the note is at
        // its start, since it is the note's own name that tells it apart.
        let fit = room.saturating_sub(lead);
        let said = match is_path {
            true => cut_start(&said, fit),
            false => cut(&said, fit),
        };
        let mut at = 1;
        if !label.is_empty() && lead <= room {
            // The mode sits on a block of its colour.
            let badge = Style::new(theme.status_background, label_color).bold();
            at = self.grid.put(at, y, label, badge, self.cols) + 2;
        }
        self.grid.put(at, y, &said, bar.ink(said_ink), 1 + room);
    }

    /// The conversation with an agent, in a panel down the right-hand
    /// side: what it is and whether it is busy, what it means to do, what
    /// was said and done, what it is asking leave for, and what is being
    /// typed to it.
    pub(super) fn layout_agent(&mut self, talk: Option<&Talk>) {
        let Some(talk) = talk.filter(|_| self.agent_width > 0) else {
            return;
        };
        let theme = self.theme.clone();
        let (left, right) = (self.agent_left, self.cols);
        let (top, foot) = (self.body_top, self.body_top + self.body_rows);
        let ground = Style::new(theme.text, theme.status_background);
        self.grid.fill((left, top), (right, foot), ground);
        let edge = Style::new(theme.panel_border, theme.status_background);
        for y in top..foot {
            self.grid.set(left, y, '\u{2502}', edge);
        }
        let whole = Rect::new(left + 1, top, right, foot);
        self.targets.push((whole, Target::Agent));
        // The text of it: a cell in from the edge on either side.
        let (from, to) = (left + 2, right.saturating_sub(1).max(left + 3));
        let width = to - from;
        let (ink, dim, accent, warning) = (theme.text, theme.dim, theme.accent, theme.warning);
        let good = theme.code;

        // Along the top: what it is, and whether it is busy. And at the
        // far end of that line, what puts the panel out of sight and what
        // ends the session: each to be clicked.
        let (state, state_ink) = match talk.status {
            Status::Starting => ("starting\u{2026}", dim),
            Status::Ready => ("ready", dim),
            Status::Working => ("working\u{2026}", accent),
            Status::Stopped => ("not running", warning),
        };
        let buttons = [("Hide", Command::HideAgent), ("End", Command::StopAgent)];
        let mut named_to = to;
        if width >= 30 {
            let mut at = to;
            for (word, command) in buttons.iter().rev() {
                at -= wide(word);
                self.grid.put(at, top, word, ground.ink(dim), to);
                let rect = Rect::new(at.saturating_sub(1), top, at + wide(word) + 1, top + 1);
                self.targets.push((rect, Target::Command(*command)));
                at -= 2;
            }
            named_to = at;
        }
        // (By the name it has in the settings, which is what it is chosen
        // by: two of them may be the same program, calling itself the
        // same.) The name and the model are each a way to choose another.
        let model = talk.setting("model").map_or("", |model| model.value_name());
        let end = self
            .grid
            .put(from, top, &talk.spec, ground.bold(), named_to);
        let rect = Rect::new(from, top, end, top + 1);
        self.targets
            .push((rect, Target::Command(Command::ChooseAgent)));
        let mut at = end;
        if !model.is_empty() {
            at = self.grid.put(at + 2, top, model, ground.ink(dim), named_to);
            let rect = Rect::new((end + 2).min(at), top, at, top + 1);
            self.targets
                .push((rect, Target::Command(Command::ChooseModel)));
        }
        self.grid
            .put(at + 3, top, state, ground.ink(state_ink), named_to);
        let mut above = (top + 2).min(foot);

        // Under that: what it means to do, a step at a time.
        if !talk.plan.is_empty() {
            for (step, status) in talk.plan.iter().take(8) {
                if above >= foot {
                    break;
                }
                let (mark, color) = match status.as_str() {
                    "completed" => ("\u{25a3}", good),
                    "in_progress" => ("\u{25b8}", accent),
                    _ => ("\u{25a1}", dim),
                };
                let end = self.grid.put(from, above, mark, ground.ink(color), to);
                let step = cut(step, to.saturating_sub(end + 1));
                self.grid.put(end + 1, above, &step, ground.ink(dim), to);
                above += 1;
            }
            above = (above + 1).min(foot);
        }

        // Along the bottom: what is being typed to it.
        // (With nothing typed: the one key that matters here.)
        let away = match talk.keys.talk.as_str() {
            "" => "Click to talk".to_owned(),
            keys => format!("{keys} to talk"),
        };
        let (typed, typed_ink) = match (talk.input.is_empty(), talk.focused) {
            (true, true) => ("Enter to send", dim),
            (true, false) => (away.as_str(), dim),
            (false, _) => (talk.input.as_str(), ink),
        };
        let field = match talk.focused {
            true => theme.panel_selected,
            false => theme.panel,
        };
        let line = format!("> {typed}");
        let (places, typed_rows) = set_out(&line, width.max(1), true);
        // (No more of it than leaves room to see what is answered: the end
        // of it, where the typing is.)
        let most = (foot.saturating_sub(above) / 2).clamp(1, 6);
        let hidden = typed_rows.len().saturating_sub(most);
        let mut below = foot.saturating_sub(typed_rows.len() - hidden).max(above);
        let chars: Vec<char> = line.chars().collect();
        for (index, row) in typed_rows.iter().enumerate().skip(hidden) {
            let y = below + index - hidden;
            if y >= foot {
                break;
            }
            self.grid
                .fill((left + 1, y), (right, y + 1), Style::new(ink, field));
            for at in row.chars.clone() {
                let color = if at < 2 { accent } else { typed_ink };
                let x = from + places[at].x;
                if x + places[at].wide <= to {
                    self.grid.set(x, y, chars[at], Style::new(color, field));
                }
            }
        }
        if talk.focused && talk.asking.is_none() {
            // The cursor: where it is in what is typed, or at the start of
            // the hint.
            let before = match talk.input.is_empty() {
                true => 2,
                false => {
                    2 + talk.input[..talk.caret().min(talk.input.len())]
                        .chars()
                        .count()
                }
            };
            let (row, x) = match (places.get(before), places.last()) {
                (Some(place), _) => (place.row, place.x),
                (None, Some(last)) => (last.row, last.x + last.wide),
                (None, None) => (0, 0),
            };
            if row >= hidden {
                self.cursor = Some(Cursor {
                    x: (from + x).min(right - 1),
                    y: (below + row - hidden).min(foot.saturating_sub(1)),
                    shape: Shape::Bar,
                });
            }
        }

        // Above that, when it asks leave for something: what for, and the
        // answers there are, each of which can be clicked.
        if let Some(asking) = &talk.asking {
            let question = cut(&format!("{}?", asking.title), width);
            let mut asked: Vec<(Run, Option<usize>)> = Vec::new();
            let on = Style::new(warning, theme.panel);
            asked.push((run(&question, on.bold()), None));
            for (index, choice) in asking.choices.iter().enumerate() {
                let mut row = run(&format!("  {}  ", index + 1), on.ink(accent));
                row.extend(run(
                    &cut(&choice.name, width.saturating_sub(6)),
                    on.ink(ink),
                ));
                asked.push((row, Some(index)));
            }
            asked.push((run("y allow   n refuse   Esc skip", on.ink(dim)), None));
            let first = below.saturating_sub(asked.len() + 1).max(above);
            for (index, (row, choice)) in asked.iter().enumerate() {
                let y = first + index;
                if y >= below {
                    break;
                }
                self.grid.fill((left + 1, y), (right, y + 1), on);
                draw(&mut self.grid, from, y, row, to);
                if let Some(choice) = choice {
                    let rect = Rect::new(left + 1, y, right, y + 1);
                    self.targets.push((rect, Target::AgentChoice(*choice)));
                }
            }
            below = first;
        }
        below = below.saturating_sub(1).max(above);

        // Between: what was said and done, the latest at the bottom.
        // (Another conversation than the one laid out last is shown from
        // its end, not from as far back as that one was scrolled. Each
        // counts up from a number of its own, far from any other.)
        let which = talk.version >> 32;
        if self
            .agent_shown
            .replace(which)
            .is_some_and(|was| was != which)
        {
            self.agent_scroll = 0;
        }
        let said = Self::said_rows(&theme, talk, width.max(1));
        let room = below - above;
        // Scrolled back by no more than there is to scroll back through.
        self.agent_scroll = self.agent_scroll.min(said.len().saturating_sub(room));
        let last = said.len() - self.agent_scroll;
        let first = last.saturating_sub(room);
        let start = match said.len() <= room {
            true => above,
            false => below - (last - first),
        };
        for (index, (row, mark)) in said[first..last].iter().enumerate() {
            let y = start + index;
            match mark {
                // Behind code, a panel of its own; and a rule where one is
                // drawn.
                Mark::Code => {
                    let code = Style::new(ink, theme.panel);
                    self.grid.fill((from - 1, y), (to + 1, y + 1), code);
                }
                Mark::Rule => {
                    let rule = Style::new(theme.panel_border, theme.status_background);
                    for x in from..to {
                        self.grid.set(x, y, '\u{2500}', rule);
                    }
                }
                Mark::None => {}
            }
            draw(&mut self.grid, from, y, row, to);
        }
    }

    /// The rows of a conversation, each with what is drawn behind it. What
    /// the agent said is Markdown, and is shown as Markdown is in a note:
    /// headings, emphasis, lists, quotations, tables in columns, code in
    /// its colours. What was said to it, and what it thought, are as
    /// written.
    fn said_rows(theme: &Theme, talk: &Talk, width: usize) -> Vec<(Run, Mark)> {
        let ground = theme.status_background;
        let (ink, dim, accent, warning) = (theme.text, theme.dim, theme.accent, theme.warning);
        let (good, bad) = (theme.code, theme.error);
        let mut rows: Vec<(Run, Mark)> = Vec::new();
        let said = talk.entries.len().saturating_sub(200);
        for entry in &talk.entries[said..] {
            if !rows.is_empty() {
                rows.push((Vec::new(), Mark::None));
            }
            let mut plain = |text: &str, color: Rgb, lead: &str| {
                for (index, line) in text.trim_end().split('\n').enumerate() {
                    let lead = if index == 0 { lead } else { "" };
                    let mut whole = run(lead, Style::new(accent, ground));
                    whole.extend(run(line.trim_end_matches('\r'), Style::new(color, ground)));
                    rows.extend(flow(&whole, width).into_iter().map(|row| (row, Mark::None)));
                }
            };
            match entry {
                Entry::You(text) => plain(text, ink, "\u{203a} "),
                Entry::Thought(text) => plain(text, dim, ""),
                Entry::Note(text) => plain(text, warning, ""),
                Entry::Agent(text) => {
                    let source: Vec<&str> = text
                        .trim_end()
                        .split('\n')
                        .map(|line| line.trim_end_matches('\r'))
                        .collect();
                    let rendered = markdown::render(&markdown::Request {
                        line: &|line| source[line].to_owned(),
                        total: source.len(),
                        lines: 0..source.len(),
                        block: Block::default(),
                        rendered: true,
                        // (Nobody is editing it: nothing is shown as
                        // written. And math in it is, a terminal's panel
                        // having no room to set it in.)
                        editing: (usize::MAX, usize::MAX),
                        cursor: (usize::MAX, 0),
                        pictures: &|_| None,
                        columns: Some(width.max(12)),
                    });
                    for shown in rendered.lines {
                        let (mark, back) = match shown.kind {
                            LineKind::Fence | LineKind::Code => (Mark::Code, theme.panel),
                            LineKind::Rule => (Mark::Rule, ground),
                            _ => (Mark::None, ground),
                        };
                        // The lines that open and close a block of code
                        // are its edges, not something to read.
                        if shown.kind == LineKind::Fence || shown.kind == LineKind::Rule {
                            rows.push((Vec::new(), mark));
                            continue;
                        }
                        let heading = matches!(shown.kind, LineKind::Heading(_));
                        let mut styled: Run = Vec::with_capacity(shown.text.len());
                        for (byte, c) in shown.text.char_indices() {
                            let span = shown.spans.iter().find(|span| span.range.contains(&byte));
                            let mut style = Style::new(ink, back);
                            if let Some(span) = span {
                                style.fg = theme.tone(span.style.tone);
                                style.bold = span.style.bold;
                                style.italic = span.style.italic;
                            }
                            style.bold |= heading;
                            style.struck = shown.struck.iter().any(|bytes| bytes.contains(&byte));
                            if let Some((_, color)) =
                                shown.labels.iter().find(|(bytes, _)| bytes.contains(&byte))
                            {
                                style.bg = theme.label(*color).1;
                            }
                            // (The room a task's box has, with the box.)
                            let boxed = shown
                                .checkbox
                                .as_ref()
                                .is_some_and(|bytes| bytes.start == byte);
                            let c = match (boxed, shown.kind) {
                                (true, LineKind::Task { checked: true }) => '\u{25a3}',
                                (true, LineKind::Task { checked: false }) => '\u{25a1}',
                                _ => c,
                            };
                            styled.push((c, style));
                        }
                        // (A row of a table is not broken: what does not
                        // fit of it is not seen.)
                        match shown.kind {
                            LineKind::Table => rows.push((styled, mark)),
                            _ => {
                                rows.extend(flow(&styled, width).into_iter().map(|row| (row, mark)))
                            }
                        }
                    }
                }
                Entry::Tool {
                    title,
                    status,
                    paths,
                    ..
                } => {
                    let (mark, color) = match status.as_str() {
                        "completed" => ("\u{25a3}", good),
                        "failed" => ("\u{25a3}", bad),
                        "in_progress" => ("\u{25b8}", accent),
                        _ => ("\u{25a1}", dim),
                    };
                    let files: Vec<&str> = paths
                        .iter()
                        .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path))
                        .filter(|file| !title.contains(file))
                        .collect();
                    let mut text = format!(" {title}");
                    if !files.is_empty() {
                        text.push_str(&format!("  ({})", files.join(", ")));
                    }
                    if status == "failed" {
                        text.push_str("  failed");
                    }
                    let mut whole = run(mark, Style::new(color, ground));
                    whole.extend(run(&text, Style::new(dim, ground)));
                    rows.extend(flow(&whole, width).into_iter().map(|row| (row, Mark::None)));
                }
            }
        }
        rows
    }
}
