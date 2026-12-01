//! What goes over the note: the Space menu, lists with a line to type in,
//! a single line to type into, the settings, and what is being suggested
//! under the cursor.

use folio_app::{
    Completion, InputBox, Menu, Picker, PickerKind,
    page::{Control, SettingsPage},
};

use super::{
    Cursor, PICKER_ROWS, Rect, Screen, Shape, Target,
    around::{Run, draw, run},
    cut, cut_start, wide,
};
use crate::grid::{Style, columns};

/// The first row to show of a list: where it was, moved just far enough
/// for the row that is selected to be among the `most` rows shown, and
/// never so far that there is room left empty below the last row.
fn list_first(was: usize, selected: usize, most: usize, rows: usize) -> usize {
    let most = most.max(1);
    let first = was.min(rows.saturating_sub(most));
    first.clamp((selected + 1).saturating_sub(most), selected)
}

/// Where a box put itself, for what goes inside it.
struct BoxFrame {
    /// The cells what is in it may use, across.
    left: usize,
    right: usize,
    /// The row its rows start at, under the line being typed.
    content_top: usize,
}

impl Screen {
    /// The Space menu: a strip above the status line listing each quick
    /// action beside the key that runs it. Each can be clicked too.
    pub(super) fn layout_menu(&mut self, menu: &Menu) {
        let theme = self.theme.clone();
        let count = menu.entries.len();
        // As wide as the longest of what is listed, within reason.
        let longest = menu.entries.iter().map(|entry| wide(&entry.label));
        let across = (longest.max().unwrap_or(0) + 8).clamp(22, 40);
        let columns_fit = (self.cols.saturating_sub(2) / across).clamp(1, 4);
        let rows = count.div_ceil(columns_fit);
        // A group says what it is, over what is in it; the menu itself
        // has no need to.
        let head = usize::from(!menu.title.is_empty());
        // On a screen too short for that many rows there are more columns,
        // each of them narrower: everything on the menu is on it, and none
        // of it above the top of the screen.
        let room = self.rows.saturating_sub(1 + self.tab_rows);
        let most = room.saturating_sub(head).max(1);
        let (in_row, across) = match rows > most {
            true => {
                let columns_needed = count.div_ceil(most).max(1);
                (
                    columns_needed,
                    (self.cols.saturating_sub(2) / columns_needed).max(4),
                )
            }
            false => (columns_fit, across),
        };
        let rows = count.div_ceil(in_row).max(1);
        let tall = (rows + head).min(room.max(1));
        let foot = self.rows - 1;
        let top = foot.saturating_sub(tall);
        let frame = Rect::new(0, top, self.cols, foot);
        self.overlay_frame = Some(frame);
        self.covers.push(frame);
        let ground = Style::new(theme.text, theme.panel);
        self.grid.fill((0, top), (self.cols, foot), ground);
        if head == 1 {
            self.grid
                .put(1, top, &menu.title, ground.ink(theme.dim), self.cols);
        }
        for (index, entry) in menu.entries.iter().enumerate() {
            let (column, row) = (index / rows, index % rows);
            let (x, y) = (1 + column * across, top + head + row);
            if y >= foot || x >= self.cols {
                continue;
            }
            let limit = (x + across - 1).min(self.cols);
            // What switches something has a mark while that thing is on,
            // and nothing while it is off.
            let lead = match entry.on {
                None => format!("{:<5}", entry.key),
                Some(true) => format!("{:<3}\u{2713} ", entry.key),
                Some(false) => format!("{:<5}", entry.key),
            };
            let keyed = wide(&entry.key);
            let mut text: Run = run(&lead, ground.ink(theme.accent));
            for (_, style) in text.iter_mut().skip(keyed) {
                style.fg = match entry.on {
                    Some(_) => theme.accent,
                    None => theme.dim,
                };
            }
            let label = cut(&entry.label, limit.saturating_sub(x + wide(&lead)));
            text.extend(run(&label, ground));
            draw(&mut self.grid, x, y, &text, limit);
            let rect = Rect::new(x.saturating_sub(1), y, limit, y + 1);
            self.overlay_targets.push((rect, Target::MenuEntry(index)));
        }
    }

    /// The frame shared by lists and lines to type into: a box near the
    /// top with what it is on its upper edge, and under that the line
    /// being typed. `also` is said at the other end of the upper edge.
    /// Returns where what goes under the typed line starts.
    fn layout_box(
        &mut self,
        title: &str,
        also: &str,
        typed: Option<(&str, usize)>,
        body_rows: usize,
    ) -> BoxFrame {
        // (A screen with no room for a box has none: nothing is drawn, and
        // what would go in it is put where there is no screen.)
        if self.cols < 10 || self.rows < 4 {
            return BoxFrame {
                left: 1,
                right: 1,
                content_top: self.rows,
            };
        }
        let theme = self.theme.clone();
        let width = 84.min(self.cols.saturating_sub(4)).max(self.cols.min(20));
        let left = (self.cols - width) / 2;
        let top = (self.tab_rows + 1).min(self.rows.saturating_sub(4));
        let head = usize::from(typed.is_some());
        let tall = (2 + head + body_rows).min(self.rows.saturating_sub(top + 1).max(2));
        let (right, foot) = (left + width, top + tall);
        let frame = Rect::new(left, top, right, foot);
        self.overlay_frame = Some(frame);
        self.covers.push(frame);

        // Its edges, with rounded corners, and what it is on the upper one.
        let ground = Style::new(theme.text, theme.panel);
        let edge = ground.ink(theme.panel_border);
        self.grid.fill((left, top), (right, foot), ground);
        for x in left + 1..right.saturating_sub(1) {
            self.grid.set(x, top, '\u{2500}', edge);
            self.grid.set(x, foot - 1, '\u{2500}', edge);
        }
        for y in top + 1..foot.saturating_sub(1) {
            self.grid.set(left, y, '\u{2502}', edge);
            self.grid.set(right - 1, y, '\u{2502}', edge);
        }
        let corners = [
            (left, top, '\u{256d}'),
            (right - 1, top, '\u{256e}'),
            (left, foot - 1, '\u{2570}'),
            (right - 1, foot - 1, '\u{256f}'),
        ];
        for (x, y, corner) in corners {
            self.grid.set(x, y, corner, edge);
        }
        let named = format!(" {} ", cut(title, width.saturating_sub(8)));
        let end = self.grid.put(
            left + 2,
            top,
            &named,
            ground.ink(theme.status_text),
            right - 1,
        );
        let also = format!(" {also} ");
        let from = (right - 2).saturating_sub(wide(&also));
        if also.trim() != "" && from > end + 1 {
            self.grid
                .put(from, top, &also, ground.ink(theme.dim), right - 1);
        }

        let (inner_left, inner_right) = (left + 2, right.saturating_sub(2).max(left + 3));
        let Some((typed, caret)) = typed.filter(|_| tall > 2) else {
            return BoxFrame {
                left: inner_left,
                right: inner_right,
                content_top: top + 1,
            };
        };
        // The line being typed, on a darker field, with the cursor in it.
        let y = top + 1;
        let field = Style::new(theme.text, theme.background);
        self.grid.fill((left + 1, y), (right - 1, y + 1), field);
        self.grid
            .put(inner_left, y, ">", field.ink(theme.accent), inner_right);
        let text_left = inner_left + 2;
        let room = inner_right.saturating_sub(text_left);
        // Where the cursor is: after what is typed, until it is moved back.
        let before = wide(&typed[..caret.min(typed.len())]);
        // More than the box is wide goes out at its start, so that the end
        // of what is typed stays in the box: but never so far that the
        // cursor, and a character or two before it, go out with it.
        let to_end = (wide(typed) + 1).saturating_sub(room);
        let over = to_end.min(before.saturating_sub(2));
        let mut at = 0;
        for c in typed.chars() {
            let cells = columns(c);
            if at >= over && at + cells <= over + room {
                self.grid.set(text_left + at - over, y, c, field);
            }
            at += cells;
        }
        self.cursor = Some(Cursor {
            x: (text_left + before - over).min(inner_right),
            y,
            shape: Shape::Bar,
        });
        BoxFrame {
            left: inner_left,
            right: inner_right,
            content_top: top + 2,
        }
    }

    /// How many rows a box has for what goes under its typed line.
    fn box_room(&self, head: usize) -> usize {
        let top = (self.tab_rows + 1).min(self.rows.saturating_sub(4));
        // (Its two edges, and under it the status line.)
        self.rows.saturating_sub(top + 3 + head)
    }

    /// A picker: a line to type in and the matches under it. A row can be
    /// clicked to choose it; the row that is selected shows what else can
    /// be done with it.
    pub(super) fn layout_picker(&mut self, picker: &Picker) {
        let theme = self.theme.clone();
        // (A question has answers to choose from: nothing is typed to find
        // one.)
        let asked = picker.kind == PickerKind::Confirm;
        // How many things it is a list of: not counting the ways to make
        // another, or to go somewhere else.
        let title = match picker.count() {
            Some(count) if count > 0 => format!("{}  ({count})", picker.heading()),
            _ => picker.heading(),
        };
        let hint = picker.hint();
        let extra = usize::from(!hint.is_empty());
        // As many rows as fit down the screen, and no more than a list
        // shows at once.
        let head = usize::from(!asked);
        let fits = self.box_room(head).saturating_sub(extra).max(1);
        let most = fits.min(PICKER_ROWS);
        let listed = picker.items.len().clamp(1, most);
        let typed = (!asked).then_some((picker.query.as_str(), picker.caret()));
        let frame = self.layout_box(&title, "", typed, listed + extra);
        let ground = Style::new(theme.text, theme.panel);
        // How many cells a row has room for.
        let across = frame.right.saturating_sub(frame.left).max(4);

        // The matches, moved just far enough for the selected one to be in
        // view: the list stays where it is while the selection moves about
        // within what is shown.
        let first = list_first(self.list_first, picker.selected, most, picker.items.len());
        self.list_first = first;
        if picker.items.is_empty() {
            let text = cut(picker.empty_text(), across);
            self.grid.put(
                frame.left,
                frame.content_top,
                &text,
                ground.ink(theme.dim),
                frame.right,
            );
        }
        for (at, item) in picker.items.iter().enumerate().skip(first).take(most) {
            let y = frame.content_top + (at - first);
            let chosen = at == picker.selected;
            let back = match chosen {
                true => theme.panel_selected,
                false => theme.panel,
            };
            let on = Style::new(theme.text, back);
            let rect = Rect::new(frame.left - 1, y, frame.right + 1, y + 1);
            if chosen {
                self.grid.fill((rect.left, y), (rect.right, y + 1), on);
            }
            self.overlay_targets.push((rect, Target::Row(at)));
            // Things that are on or off show which.
            let mark = match item.checked {
                Some(true) => "\u{2713} ",
                Some(false) => "  ",
                None => "",
            };
            // A row is no longer than its box, and the one that is chosen
            // stops short of its buttons: what does not fit is cut, with a
            // mark that it was, rather than run on under them.
            let buttons: usize = match chosen {
                true => (item.buttons.iter())
                    .map(|button| wide(button.label) + 3)
                    .sum(),
                false => 0,
            };
            let taken = wide(mark) + 1 + buttons;
            let named = cut(&item.label, across.saturating_sub(taken).max(2));
            let left = across.saturating_sub(taken + wide(&named) + 3);
            let detail = match left {
                0 => String::new(),
                left => cut(&item.detail, left),
            };
            let mut text: Run = run(mark, on.ink(theme.accent));
            // The characters that matched what was typed are picked out.
            // (Those of them that are still there, in a name that was cut.)
            let shown = named.chars().count() - usize::from(named != item.label);
            for (index, c) in named.chars().enumerate() {
                let matched = index < shown && item.matched.contains(&index);
                let style = match matched {
                    true => on.ink(theme.accent).bold(),
                    false => on,
                };
                text.push((c, style));
            }
            if !detail.is_empty() {
                text.extend(run("   ", on));
                // And, in a line that a search found, what was searched
                // for: if it is in the part of the line there was room to
                // show.
                let kept = detail.chars().count() - usize::from(detail != item.detail);
                let found = match !item.found.is_empty() && item.found.end <= kept {
                    true => item.found.clone(),
                    false => 0..0,
                };
                for (index, c) in detail.chars().enumerate() {
                    let style = match found.contains(&index) {
                        true => on,
                        false => on.ink(theme.dim),
                    };
                    text.push((c, style));
                }
            }
            draw(&mut self.grid, frame.left, y, &text, frame.right);

            // What else can be done with the selected row, as buttons at
            // its right-hand end.
            if chosen {
                let mut right = frame.right;
                for (index, button) in item.buttons.iter().enumerate().rev() {
                    let label = format!(" {} ", button.label);
                    let Some(from) = right.checked_sub(wide(&label)).filter(|x| *x > frame.left)
                    else {
                        break;
                    };
                    let style = Style::new(theme.status_text, theme.background);
                    self.grid.put(from, y, &label, style, right);
                    let place = Rect::new(from, y, right, y + 1);
                    self.overlay_targets
                        .push((place, Target::RowButton(at, index)));
                    right = from.saturating_sub(1);
                }
            }
        }
        if !hint.is_empty() {
            let y = frame.content_top + listed;
            let text = cut(hint, across);
            self.grid
                .put(frame.left, y, &text, ground.ink(theme.dim), frame.right);
        }
    }

    /// A single line to type into, such as a quick capture.
    pub(super) fn layout_input(&mut self, input: &InputBox) {
        let typed = Some((input.text.as_str(), input.caret()));
        let hint = input.hint();
        let frame = self.layout_box(&input.title, "", typed, usize::from(!hint.is_empty()));
        if !hint.is_empty() {
            let style = Style::new(self.theme.dim, self.theme.panel);
            self.grid
                .put(frame.left, frame.content_top, hint, style, frame.right);
        }
    }

    /// The settings, as a list over the note: a line to type in, which
    /// narrows them down, and under it sections of rows, each with what it
    /// is called on the left and what changes it on the right. The row that
    /// is chosen says what it does.
    pub(super) fn layout_settings(&mut self, page: &SettingsPage) {
        let theme = self.theme.clone();
        // Where everything goes down the list: the name of each section,
        // and under it its rows.
        let mut listed: Vec<Option<usize>> = Vec::new();
        let mut index = 0;
        for section in &page.sections {
            listed.push(None);
            for _ in &section.rows {
                listed.push(Some(index));
                index += 1;
            }
        }
        let tall = listed.len().max(1);
        // As much of it as fits down the screen is shown at once, in the
        // box that lists and questions have.
        let room = tall.min(self.box_room(1)).max(1);
        let caret = page.query.len();
        let frame = self.layout_box("Settings", &page.vault, Some((&page.query, caret)), room);
        let ground = Style::new(theme.text, theme.panel);

        // The list moves just far enough for the chosen row to be in view,
        // and with the first row of a section the section's name.
        if let Some(at) = listed.iter().position(|row| *row == Some(page.selected)) {
            let first = at > 0 && listed[at - 1].is_none();
            let above = if first { at - 1 } else { at };
            self.page_first = self.page_first.min(above);
            if at + 1 > self.page_first + room {
                self.page_first = at + 1 - room;
            }
        }
        self.page_first = self.page_first.min(tall.saturating_sub(room));

        if page.is_empty() {
            self.grid.put(
                frame.left,
                frame.content_top,
                "No matches",
                ground.ink(theme.dim),
                frame.right,
            );
        }
        let mut sections = page.sections.iter();
        let mut rows = page.rows();
        for (down, row) in listed.iter().enumerate() {
            // (Each is taken in turn, in view or not.)
            let (title, setting) = match row {
                None => (sections.next().map(|section| section.title), None),
                Some(index) => (None, rows.next().map(|row| (*index, row))),
            };
            let Some(y) = down
                .checked_sub(self.page_first)
                .filter(|seen| *seen < room)
                .map(|seen| frame.content_top + seen)
            else {
                continue;
            };
            if let Some(title) = title {
                // The name of a section, ruled off to the edge of the box.
                let end = self
                    .grid
                    .put(frame.left, y, title, ground.ink(theme.dim), frame.right);
                let rule = ground.ink(theme.panel_border);
                for x in end + 1..frame.right {
                    self.grid.set(x, y, '\u{2500}', rule);
                }
            }
            let Some((index, setting)) = setting else {
                continue;
            };
            let chosen = index == page.selected;
            let back = match chosen {
                true => theme.panel_selected,
                false => theme.panel,
            };
            let on = Style::new(theme.text, back);
            let rect = Rect::new(frame.left - 1, y, frame.right + 1, y + 1);
            if chosen {
                self.grid.fill((rect.left, y), (rect.right, y + 1), on);
            }
            self.overlay_targets.push((rect, Target::Setting(index)));
            let control_left =
                self.layout_control(&setting.control, (index, chosen), (frame.right, y));
            // What it is called; and, for the one chosen, what it does.
            let space = control_left.saturating_sub(frame.left + 1);
            let name = cut(setting.name, space);
            let mut text = run(&name, on);
            if chosen && !setting.about.is_empty() {
                let about = cut(setting.about, space.saturating_sub(wide(&name) + 3));
                if !about.is_empty() {
                    text.extend(run("   ", on));
                    text.extend(run(&about, on.ink(theme.status_text)));
                }
            }
            draw(
                &mut self.grid,
                frame.left,
                y,
                &text,
                control_left.saturating_sub(1),
            );
        }
    }

    /// What a row of the settings is changed with, at the row's right-hand
    /// end. Returns where it starts, across the screen.
    fn layout_control(
        &mut self,
        control: &Control,
        (index, chosen): (usize, bool),
        (right, y): (usize, usize),
    ) -> usize {
        let theme = self.theme.clone();
        let back = match chosen {
            true => theme.panel_selected,
            false => theme.panel,
        };
        let on = Style::new(theme.text, back);
        // A stretch of text with something to press under it.
        let part =
            |screen: &mut Screen, text: &str, x: usize, style: Style, target: Option<usize>| {
                let end = screen.grid.put(x, y, text, style, right);
                if let Some(target) = target {
                    let place = Rect::new(x, y, end, y + 1);
                    screen
                        .overlay_targets
                        .push((place, Target::SettingPart(index, target)));
                }
            };
        match control {
            Control::Switch(is_on) => {
                // A track with a knob in it: at the right-hand end, and in
                // the colour of what is chosen, when it is on.
                let (text, ink) = match is_on {
                    true => ("\u{2501}\u{2501}\u{25cf}", theme.accent),
                    false => ("\u{25cf}\u{2501}\u{2501}", theme.dim),
                };
                let x = right.saturating_sub(3);
                part(self, text, x, on.ink(ink), None);
                x
            }
            Control::Choice {
                options,
                chosen: which,
            } => {
                // All of them on one field, the one that is chosen marked.
                let cells: usize = options.iter().map(|option| wide(option) + 2).sum();
                let start = right.saturating_sub(cells);
                let mut x = start;
                for (at, option) in options.iter().enumerate() {
                    let text = format!(" {option} ");
                    let style = match at == *which {
                        true => Style::new(theme.background, theme.accent),
                        false => Style::new(theme.status_text, theme.background),
                    };
                    part(self, &text, x, style, Some(at));
                    x += wide(&text);
                }
                start
            }
            Control::Value(_) | Control::Number(_) => {
                let (now, less, more) = match control {
                    Control::Number(number) => (number.to_string(), " \u{2212} ", " + "),
                    Control::Value(now) => (cut(now, 30), " \u{2039} ", " \u{203a} "),
                    _ => unreachable!("matched above"),
                };
                let ends = match chosen {
                    true => on.ink(theme.status_text),
                    false => on.ink(theme.dim),
                };
                let start = right.saturating_sub(wide(&now) + 6);
                part(self, less, start, ends, Some(0));
                part(self, &now, start + 3, on, None);
                part(self, more, start + 3 + wide(&now), ends, Some(1));
                start
            }
            Control::Go(now) => {
                // The end of it, if it is long: that is the part that
                // tells one place from another.
                let text = format!("{} \u{203a} ", cut_start(now, 36));
                let x = right.saturating_sub(wide(&text));
                let ink = match chosen {
                    true => theme.status_text,
                    false => theme.dim,
                };
                part(self, &text, x, on.ink(ink), None);
                x
            }
        }
    }

    /// What could be typed next, listed under where it would go.
    pub(super) fn layout_completion(&mut self, completion: Option<&Completion>) {
        let Some(completion) = completion.filter(|completion| !completion.items.is_empty()) else {
            return;
        };
        let Some((x, y)) = self.cell_at(completion.line, completion.start) else {
            return;
        };
        let theme = self.theme.clone();
        let (top, foot) = (self.body_top, self.body_top + self.body_rows);
        // Each on a row: the thing, then what it is.
        let widest = completion.items.iter().map(|item| wide(&item.label));
        let widest = widest.max().unwrap_or(0);
        let hints = completion.items.iter().map(|item| wide(&item.hint));
        let (pane_left, pane_right) = (self.pane.left, self.pane.right);
        let room = pane_right.saturating_sub(pane_left).max(4);
        let width = (widest + 2 + hints.max().unwrap_or(0) + 2).min(room);
        // Under the line being typed on, or over it where there is no
        // room; and as many of them as there are rows for, round the one
        // that is chosen.
        let (under, over) = (foot.saturating_sub(y + 1), y.saturating_sub(top));
        let below = under >= completion.items.len().min(4) || under >= over;
        let most = match below {
            true => under,
            false => over,
        };
        let shown = completion.items.len().min(most);
        if shown == 0 {
            return;
        }
        let first = list_first(0, completion.selected, shown, completion.items.len());
        let from = match below {
            true => y + 1,
            false => y - shown,
        };
        let left = x
            .saturating_sub(1)
            .min(pane_right.saturating_sub(width))
            .max(pane_left);
        self.covers
            .push(Rect::new(left, from, left + width, from + shown));
        for (row, item) in completion.items.iter().enumerate().skip(first).take(shown) {
            let y = from + row - first;
            let back = match row == completion.selected {
                true => theme.panel_selected,
                false => theme.panel,
            };
            let on = Style::new(theme.text, back);
            self.grid.fill((left, y), (left + width, y + 1), on);
            let padding = " ".repeat(widest - wide(&item.label) + 2);
            let mut text = run(&item.label, on);
            text.extend(run(&padding, on));
            text.extend(run(&item.hint, on.ink(theme.dim)));
            draw(&mut self.grid, left + 1, y, &text, left + width - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_stays_where_it_is_while_what_is_selected_is_in_view() {
        // Twenty rows, twelve of them shown.
        assert_eq!(list_first(0, 0, 12, 20), 0);
        assert_eq!(list_first(0, 11, 12, 20), 0);
        assert_eq!(list_first(0, 12, 12, 20), 1);
        assert_eq!(list_first(5, 7, 12, 20), 5);
        assert_eq!(list_first(5, 2, 12, 20), 2);
        // Never so far that there is room left empty below the last row.
        assert_eq!(list_first(15, 19, 12, 20), 8);
        assert_eq!(list_first(3, 0, 12, 4), 0);
    }
}
