//! The editor core.
//!
//! An [`Editor`] edits one note replica ([`folio_core::NoteDoc`]) and knows
//! nothing about windows, fonts or sockets. A frontend feeds it key presses,
//! draws what it exposes, forwards the update blobs it produces
//! ([`Editor::take_updates`]) and hands it the ones that arrive from elsewhere
//! ([`Editor::apply_remote`]).
//!
//! The editor is the only thing that changes its replica, and it does so on
//! one thread, so the text it shows and the text it edits are always the same
//! text. Undo reverts only this editor's own changes.

mod editor;
mod key;
mod text;

pub use editor::{Clipboard, Editor, Keymap, Mode, Request};
pub use key::{Key, KeyPress, parse_keys};
pub use ropey::Rope;
pub use text::{line_end, line_of, line_start};
