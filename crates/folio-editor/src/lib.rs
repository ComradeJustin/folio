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
//!
//! The modal keymap follows Neovim. Where it differs on purpose: Space opens
//! the host's menu of quick actions, Enter on a link follows it, yanks go to
//! the system clipboard, and searches ignore case unless the pattern has an
//! uppercase letter.

mod editor;
mod insert;
mod key;
mod labels;
mod lists;
mod normal;
mod prompt;
mod search;
mod tables;
mod text;
mod words;

pub use editor::{Aside, Clipboard, Editor, Focus, Keymap, Mode, Request, Scroll};
pub use key::{Key, KeyPress, parse_keys};
pub use labels::LabelChange;
pub use ropey::Rope;
pub use text::{before_last_word, line_end, line_of, line_start};
