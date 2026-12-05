//! Settings page: all settings in sections, each with its value and a control.
//! The page shows as a list over the note, with a filter line, as the note and
//! command lists do. The page is a snapshot of the settings and changes
//! nothing. The workspace applies each control request and rebuilds the page.

/// The setting that a row is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Theme,
    Font,
    FontSize,
    Numbers,
    Rendered,
    SmoothScroll,
    Panel,
    Preview,
    FullScreen,
    Spelling,
    Autocorrect,
    Autosave,
    Suggestions,
    FetchPackages,
    Preset,
    Checking,
    KeepOutput,
    RunOnOpen,
    Kernels,
    EmbedOutput,
    Agent,
    Vault,
    Sync,
    Trust,
}

/// Control that changes a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// On or off.
    Switch(bool),
    /// One of a few options, all shown, with the index of the chosen option.
    Choice {
        options: Vec<&'static str>,
        chosen: usize,
    },
    /// One of many options, by name. The previous option, the next option and a
    /// list of all options are each one key away.
    Value(String),
    /// A number that the user can increase or decrease.
    Number(u32),
    /// A destination, with its current content.
    Go(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub what: What,
    pub name: &'static str,
    /// Description of the setting, shown while the row is selected.
    pub about: &'static str,
    pub control: Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

/// Snapshot of the settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPage {
    /// The vault whose settings these are.
    pub vault: String,
    /// Filter text for settings. The sections contain only the rows that match.
    pub query: String,
    pub sections: Vec<Section>,
    /// Index of the selected row, across all sections.
    pub selected: usize,
}

/// Request for a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Enter action: a switch toggles, a choice moves to the next option, a
    /// value opens its list.
    Press,
    /// Step to the previous or next value, or down or up for a number.
    Step(i32),
    /// One option of a choice, by its index.
    Pick(usize),
}

impl SettingsPage {
    /// Returns all rows, in order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.sections.iter().flat_map(|section| &section.rows)
    }

    pub fn len(&self) -> usize {
        self.rows().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the selected row.
    pub fn row(&self) -> Option<&Row> {
        self.rows().nth(self.selected)
    }

    /// Moves the selection by `by` rows, and stops at the first or last row.
    pub(crate) fn move_selection(&mut self, by: isize) {
        let last = self.len().saturating_sub(1) as isize;
        self.selected = (self.selected as isize + by).clamp(0, last) as usize;
    }

    /// Selects the first row of the next or previous section.
    pub(crate) fn move_section(&mut self, forward: bool) {
        let mut starts = Vec::with_capacity(self.sections.len());
        let mut at = 0;
        for section in &self.sections {
            starts.push(at);
            at += section.rows.len();
        }
        let here = starts
            .iter()
            .rposition(|start| *start <= self.selected)
            .unwrap_or(0);
        let to = match forward {
            true => (here + 1).min(starts.len().saturating_sub(1)),
            false if starts.get(here) == Some(&self.selected) => here.saturating_sub(1),
            false => here,
        };
        if let Some(start) = starts.get(to) {
            self.selected = *start;
        }
    }
}
