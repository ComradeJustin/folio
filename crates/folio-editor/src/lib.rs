//! An [`Editor`] edits one note replica, [`folio_core::NoteDoc`], and has no
//! windows, fonts or sockets. A frontend moves updates with
//! [`Editor::take_updates`] and [`Editor::apply_remote`], and undo reverts only
//! local changes. Only the editor changes its replica, on one thread, so the
//! shown text always equals the edited text. The modal keymap follows Neovim,
//! except Space for the host menu, Enter on links, clipboard yanks and
//! smart-case search.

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
