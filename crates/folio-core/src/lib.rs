//! Vault engine for a directory of plain note files and a `.folio` sidecar.
//! Each note is a text CRDT, [`NoteDoc`], with a path-independent identity,
//! [`DocId`]. The file on disk is a projection of the CRDT, and the vault diffs
//! external file edits back into the CRDT. The crate has no network and no
//! async code, and [`Vault`] enforces one owner per vault with a lock file.

mod error;
mod fsutil;
mod id;
mod index;
pub mod labels;
pub mod links;
mod manifest;
mod note;
mod path;
mod search;
pub mod structure;
mod vault;
pub mod version;

pub use error::{Error, Result};
pub use fsutil::{
    Hash, atomic_write, atomic_write_private, atomic_write_sibling, from_hex, hash_bytes, to_hex,
};
pub use id::DocId;
pub use links::Backlink;
pub use note::{Anchor, ChangeInfo, ImportOutcome, NoteDoc};
pub use path::{NOTE_EXTENSIONS, NotePath};
pub use search::{SearchHit, search_files};
pub use structure::NoteSummary;
pub use vault::{NoteInfo, SIDECAR_DIR, Taken, Trashed, Vault, VaultEvent};

/// Actor name for changes from the file system, not from a connected client.
pub const FS_ACTOR: &str = "fs";
