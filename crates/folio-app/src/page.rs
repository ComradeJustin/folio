//! The settings: everything that can be switched or chosen, in sections,
//! each with what it is now and a control to change it by. They are shown
//! as a list over the note, with a line to type in that narrows them down,
//! as the lists of notes and of commands are.
//!
//! The page is a picture of the settings as they stand. It changes nothing
//! itself: the workspace does what a control asks, and makes the page
//! again.

/// Which setting a row is of.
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

/// What a row is changed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// On or off.
    Switch(bool),
    /// One of a few, all of them shown: which is chosen.
    Choice {
        options: Vec<&'static str>,
        chosen: usize,
    },
    /// One of many, by its name. The one before and the one after are a
    /// key away, and so is a list of them all.
    Value(String),
    /// A number, to make larger or smaller.
    Number(u32),
    /// Somewhere to go, and what is there now.
    Go(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub what: What,
    pub name: &'static str,
    /// What it does, said while it is the row chosen.
    pub about: &'static str,
    pub control: Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

/// The page, as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPage {
    /// The vault whose settings these are.
    pub vault: String,
    /// What has been typed to find a setting by. The sections hold only
    /// the rows it finds.
    pub query: String,
    pub sections: Vec<Section>,
    /// The row chosen, counting through every section.
    pub selected: usize,
}

/// What is asked of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// What Enter does: a switch goes over, a choice goes on to the next,
    /// a list of values opens.
    Press,
    /// The one before or after, or a number down or up.
    Step(i32),
    /// One of a choice's options, by where it is among them.
    Pick(usize),
}

impl SettingsPage {
    /// Every row, in order.
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.sections.iter().flat_map(|section| &section.rows)
    }

    pub fn len(&self) -> usize {
        self.rows().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The row chosen.
    pub fn row(&self) -> Option<&Row> {
        self.rows().nth(self.selected)
    }

    /// Choose the row so many further on, stopping at either end.
    pub(crate) fn move_selection(&mut self, by: isize) {
        let last = self.len().saturating_sub(1) as isize;
        self.selected = (self.selected as isize + by).clamp(0, last) as usize;
    }

    /// Choose the first row of the section after this one, or of the one
    /// before.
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
