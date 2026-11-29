//! The application without a screen.
//!
//! A [`Workspace`] is everything between the keys a user presses and the
//! frame a frontend draws: the notes open in tabs, each with its own editor;
//! the Space menu of quick actions; the picker for notes, search results,
//! backlinks and commands; following links and going back.
//!
//! Frontends stay thin. They translate input into [`Workspace::key`], call
//! [`Workspace::pump`] when woken, and draw [`Workspace::view`]. Because
//! nothing here knows about pixels or terminals, all of it can be driven and
//! checked from tests.

mod commands;
mod picker;
mod session;
mod workspace;

pub use commands::{COMMANDS, Command, CommandInfo, Menu, MenuEntry};
pub use picker::{Item, Picker, PickerKind};
pub use session::{Session, locate};
pub use workspace::{Flow, Options, Overlay, Tab, View, Workspace};
