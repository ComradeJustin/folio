//! How clients talk to a vault's daemon.
//!
//! One daemon owns each vault. Everything else (editor windows, the command
//! line, agent bridges) is a client holding its own CRDT replica of each note
//! it has open and exchanging update blobs with the daemon over a local
//! socket. Because replicas merge, it never matters who wrote first.
//!
//! - [`proto`]: the messages.
//! - [`codec`]: length-prefixed MessagePack framing.
//! - [`transport`]: where a vault's daemon listens and how to reach it.
//! - [`Client`] / [`Note`]: the async client.

mod client;
pub mod codec;
mod error;
pub mod proto;
pub mod transport;

pub use client::{Client, Note};
pub use error::{IpcError, Result};
pub use proto::{ErrorKind, Event, NoteRef, SyncState, SyncStatus, WireError};
