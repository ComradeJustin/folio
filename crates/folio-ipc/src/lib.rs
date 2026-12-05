//! Protocol between the daemon of a vault and its clients: editor windows, the
//! command line and agent bridges. One daemon owns each vault, and each client
//! keeps a CRDT replica of each open note. Replicas merge, so the order of
//! writes between clients does not matter. The main types are [`Client`] and
//! [`Note`], with messages in [`proto`], frames in [`codec`] and endpoints in
//! [`transport`].

mod client;
pub mod codec;
mod error;
pub mod proto;
pub mod transport;

pub use client::{Client, Note};
pub use error::{IpcError, Result};
pub use proto::{ErrorKind, Event, NoteRef, SyncState, SyncStatus, WireError};
