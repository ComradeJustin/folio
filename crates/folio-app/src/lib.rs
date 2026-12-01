//! The application without a screen.
//!
//! A [`Workspace`] is everything between the keys a user presses and the
//! frame a frontend draws: the notes open in tabs, each with its own editor,
//! and the one or two panes that show them; the Space menu of quick actions;
//! the picker for notes, headings, labels, search results, backlinks and
//! commands; following links and going back; today's note and quick capture;
//! and what the side panel shows.
//!
//! Frontends stay thin. They translate input into [`Workspace::key`], call
//! [`Workspace::pump`] when woken, and draw [`Workspace::view`]. Because
//! nothing here knows about pixels or terminals, all of it can be driven and
//! checked from tests.

pub mod agent;
pub mod assist;
pub mod attach;
pub mod check;
mod commands;
pub mod extend;
pub mod field;
pub mod folders;
pub mod highlight;
pub mod kernel;
pub mod markdown;
pub mod page;
mod picker;
pub mod presets;
pub mod run;
mod session;
mod settings;
pub mod spell;
pub mod talk;
pub mod terminal;
mod theirs;
pub mod theme;
pub mod trust;
pub mod vaults;
mod workspace;

pub use commands::{Bound, COMMANDS, Command, CommandInfo, GROUPS, Icon, Menu, MenuEntry, Pressed};
pub use picker::{Button, Item, Picker, PickerKind};
pub use session::{Session, locate};
pub use settings::{Numbers, Settings};
pub use spell::Speller;
pub use trust::Trust;
pub use workspace::Export;
pub use workspace::{
    Beside, ClipboardFactory, Completion, Flow, InputBox, Opener, Options, OtherPane, Output,
    Overlay, Panel, Tab, View, Workspace,
};
