//! The vault engine.
//!
//! A vault is a directory of plain note files plus a `.folio` sidecar. Every
//! note is a text CRDT ([`NoteDoc`]) with an identity ([`DocId`]) that does not
//! depend on its path. The file on disk is a *projection* of the CRDT: writes
//! from clients go into the CRDT and are projected out, and edits made to the
//! file by anything else are diffed back in as CRDT operations.
//!
//! Deleting the sidecar loses history and nothing else.
//!
//! This crate does no networking and no async. [`Vault`] expects exactly one
//! owner per vault directory and enforces that with a lock file.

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
pub use fsutil::{Hash, atomic_write, from_hex, hash_bytes, to_hex};
pub use id::DocId;
pub use links::Backlink;
pub use note::{Anchor, ChangeInfo, ImportOutcome, NoteDoc};
pub use path::{NOTE_EXTENSIONS, NotePath};
pub use search::{SearchHit, search_files};
pub use structure::NoteSummary;
pub use vault::{NoteInfo, SIDECAR_DIR, Taken, Trashed, Vault, VaultEvent};

/// Actor name recorded on changes that came from the filesystem rather than
/// from a connected client.
pub const FS_ACTOR: &str = "fs";
