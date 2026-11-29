//! Tables that keep themselves in order.
//!
//! In a row of a Markdown table, Tab goes on to the next cell and Shift-Tab
//! back to the one before, and each time the table is written again with
//! its columns in line: every cell as wide as the widest in its column.
//! Tab in the last cell of the last row starts another row. A row typed by
//! itself becomes a table the first time Tab is pressed at its end: the
//! rule that makes it one is put under it. Leaving off typing in a table
//! puts its columns in line too.

use crate::{
    editor::Editor,
    text::{line_end, line_start, line_string},
};

/// How a column's cells are set, as the rule under the head says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Centre,
    Right,
    /// As the rule has it without saying: to the left, and left unsaid.
    Unsaid,
}

/// The cells of a line that is a row of a table, each without the spaces
/// round it: a row starts with a `|`. A `|` after a backslash is not the
/// end of a cell.
fn cells(line: &str) -> Option<Vec<String>> {
    let inner = line.trim().strip_prefix('|')?;
    let inner = match inner.strip_suffix('|') {
        Some(inner) if !inner.ends_with('\\') => inner,
        _ => inner,
    };
    let mut found = vec![String::new()];
    let mut escaped = false;
    for c in inner.chars() {
        match c {
            '|' if !escaped => found.push(String::new()),
            _ => found.last_mut()?.push(c),
        }
        escaped = c == '\\' && !escaped;
    }
    Some(found.iter().map(|cell| cell.trim().to_owned()).collect())
}

/// What a row says of its columns, if it is the rule under a table's head:
/// `|---|:-:|--:|`.
fn rule(cells: &[String]) -> Option<Vec<Align>> {
    let align = |cell: &String| {
        let ruled = cell.contains('-') && cell.chars().all(|c| matches!(c, '-' | ':'));
        ruled.then(|| match (cell.starts_with(':'), cell.ends_with(':')) {
            (true, true) => Align::Centre,
            (false, true) => Align::Right,
            (true, false) => Align::Left,
            (false, false) => Align::Unsaid,
        })
    };
    cells.iter().map(align).collect()
}

/// Which cell of a row a column of the line is in: the bars before it, less
/// the one the row starts with.
fn cell_at(line: &str, column: usize) -> usize {
    let mut bars = 0usize;
    let mut escaped = false;
    for c in line.chars().take(column) {
        bars += usize::from(c == '|' && !escaped);
        escaped = c == '\\' && !escaped;
    }
    bars.saturating_sub(1)
}

impl Editor {
    /// In a row of a table: go to the next cell, or the one before, and set
    /// the table out in columns. Returns whether the cursor was in a table,
    /// and so whether anything was done.
    pub(crate) fn table_tab(&mut self, forward: bool) -> bool {
        self.table_go(Some(forward))
    }

    /// In a row of a table: set the table out in columns, leaving the
    /// cursor in the cell it is in. Only what is a table already is touched:
    /// a line that merely starts with a bar is left alone.
    pub(crate) fn table_tidy(&mut self) -> bool {
        self.table_go(None)
    }

    /// Set out the table the cursor is in, going a cell on (`Some(true)`),
    /// a cell back, or nowhere.
    fn table_go(&mut self, forward: Option<bool>) -> bool {
        let here = self.line();
        let row_of = |line: usize| cells(&line_string(&self.rope, line));
        if row_of(here).is_none() {
            return false;
        }
        // The table: the run of rows this line is one of.
        let last_line = self.rope.len_lines().saturating_sub(1);
        let mut first = here;
        while first > 0 && row_of(first - 1).is_some() {
            first -= 1;
        }
        let mut last = here;
        while last < last_line && row_of(last + 1).is_some() {
            last += 1;
        }
        let mut rows: Vec<Vec<String>> = (first..=last).filter_map(row_of).collect();
        let indent: String = line_string(&self.rope, first)
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect();
        let column = self.cursor - line_start(&self.rope, here);
        let (mut row, mut cell) = (here - first, 0);
        cell = cell_at(&line_string(&self.rope, here), column)
            .min(rows[row].len() - 1)
            .max(cell);

        // A head by itself is not a table yet: going on from it puts the
        // rule under it.
        let mut aligns = rows.get(1).and_then(|second| rule(second));
        if aligns.is_none() && forward.is_none() {
            return false;
        }
        if aligns.is_none() && rows.len() == 1 {
            rows.push(vec!["---".to_owned(); rows[0].len()]);
            aligns = Some(vec![Align::Unsaid; rows[0].len()]);
        }
        let ruled = aligns.is_some();
        let body = |row: usize| !(ruled && row == 1);

        // Where the cursor goes: along the row, on to the next (or back to
        // the one before) at its end, and past the last row to a new one.
        let across = rows.iter().map(Vec::len).max().unwrap_or(1);
        if forward == Some(true) {
            cell += 1;
            if cell >= across {
                cell = 0;
                row += 1;
                while row < rows.len() && !body(row) {
                    row += 1;
                }
                if row >= rows.len() {
                    rows.push(vec![String::new(); across]);
                }
            }
        } else if forward == Some(false) && cell > 0 {
            cell -= 1;
        } else if forward == Some(false) {
            let before = (0..row).rev().find(|row| body(*row));
            if let Some(before) = before {
                (row, cell) = (before, across - 1);
            }
        }

        // Every row as many cells as the longest, every cell as wide as
        // the widest in its column.
        let aligns = aligns.unwrap_or_default();
        let mut widths = vec![3usize; across];
        for (at, cells) in rows.iter_mut().enumerate() {
            cells.resize(across, String::new());
            for (width, text) in widths.iter_mut().zip(cells.iter()) {
                if body(at) {
                    *width = (*width).max(text.chars().count());
                }
            }
        }
        let mut written = String::new();
        let mut cursor = 0;
        for (at, cells) in rows.iter().enumerate() {
            if at > 0 {
                written.push('\n');
            }
            written.push_str(&indent);
            written.push('|');
            for (index, text) in cells.iter().enumerate() {
                let width = widths[index];
                let align = aligns.get(index).copied().unwrap_or(Align::Unsaid);
                written.push(' ');
                if !body(at) {
                    // The rule, saying how its column is set where it did.
                    let (open, close) = match align {
                        Align::Centre => (":", ":"),
                        Align::Right => ("-", ":"),
                        Align::Left => (":", "-"),
                        Align::Unsaid => ("-", "-"),
                    };
                    written.push_str(open);
                    written.push_str(&"-".repeat(width - 2));
                    written.push_str(close);
                } else {
                    let room = width - text.chars().count();
                    let before = match align {
                        Align::Right => room,
                        Align::Centre => room / 2,
                        _ => 0,
                    };
                    written.push_str(&" ".repeat(before));
                    written.push_str(text);
                    if (at, index) == (row, cell) {
                        cursor = written.chars().count();
                    }
                    written.push_str(&" ".repeat(room - before));
                }
                written.push_str(" |");
            }
        }

        let start = line_start(&self.rope, first);
        let end = line_end(&self.rope, last);
        let unchanged = self.rope.slice(start..end) == written.as_str();
        if !unchanged {
            self.replace(start, end, &written);
        }
        self.cursor = start + cursor;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_taken_apart() {
        let row = |line: &str| cells(line).map(|cells| cells.join("/"));
        assert_eq!(row("| a | b |").as_deref(), Some("a/b"));
        assert_eq!(
            row("  |a|  b  ").as_deref(),
            Some("a/b"),
            "the last bar is optional"
        );
        assert_eq!(row("| a \\| b | c |").as_deref(), Some("a \\| b/c"));
        assert_eq!(row("||").as_deref(), Some(""));
        assert_eq!(row("not | a row"), None);
        assert_eq!(row(""), None);

        let said = |line: &str| rule(&cells(line).unwrap());
        assert_eq!(
            said("|---|:-:|--:|:--|"),
            Some(vec![
                Align::Unsaid,
                Align::Centre,
                Align::Right,
                Align::Left
            ])
        );
        assert_eq!(said("| a | - |"), None);

        assert_eq!(cell_at("| a | b |", 2), 0);
        assert_eq!(cell_at("| a | b |", 5), 1);
        assert_eq!(
            cell_at("| a \\| b | c |", 8),
            0,
            "not at a bar that is text"
        );
    }
}
