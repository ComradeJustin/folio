//! Shared editor workspace, commands, and vault sessions. Frontends send input
//! through [`Workspace::key`] and draw [`Workspace::view`].

pub mod agent;
pub mod assist;
pub mod attach;
pub mod check;
pub mod clipboard;
mod commands;
mod config;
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
pub use picker::{Button, Item, Picker, PickerKind, first_visible_row};
pub use session::{Session, locate};
pub use settings::{Numbers, Settings};
pub use spell::Speller;
pub use trust::Trust;
pub use workspace::Export;
pub use workspace::{
    Beside, ClipboardFactory, Completion, Flow, InputBox, Opener, Options, OtherPane, Output,
    Overlay, Panel, Tab, View, Workspace,
};
