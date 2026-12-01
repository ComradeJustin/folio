//! Sync between machines.
//!
//! Each machine keeps its own copy of a vault. A **relay** that the user
//! hosts carries what changes between them: every device of a vault appends
//! what it changed to the vault's log on the relay, and hears what the
//! others appended. A device that was away asks for everything after the
//! last entry it has. Because notes are CRDTs, what is exchanged is their
//! updates and never their files: whatever order updates arrive in, and
//! however long two devices were apart, they end with the same notes.
//!
//! The relay can read none of it. A vault has one secret key, which only
//! its devices have; everything they send is sealed with a key made from
//! it, and the relay keeps and forwards what it cannot open.
//!
//! - [`keys`]: the vault's key, what is derived from it, sealing and
//!   opening.
//! - [`code`]: the pairing code that takes the key to another device.
//! - [`config`]: `.folio/sync.json`, what a device keeps to sync by.
//! - [`proto`]: what a device and the relay say to each other.
//! - [`relay`]: the relay.
//! - [`link`]: a device's connection to its relay.
//! - [`files`]: the files notes link to, on a device's disk.
//! - [`near`]: finding the vault's other devices on the same network, for
//!   a vault that has no relay or cannot reach it. One of them then runs
//!   the relay for the rest.
//!
//! What a device does with its vault as changes come and go is the vault's
//! daemon's business, and is in `folio-daemon`.

pub mod code;
pub mod config;
pub mod files;
pub mod keys;
pub mod link;
pub mod near;
pub mod proto;
pub mod relay;
mod store;

pub use config::Config;
pub use keys::{Keys, VaultKey};
pub use relay::{Limits, Relay};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Something did not open: it was not sealed with this vault's key, or
    /// it is not as it was sealed.
    #[error("it could not be opened with this vault's key")]
    Sealed,

    #[error("that is not a pairing code: {0}")]
    Code(&'static str),

    #[error("the system gave no random bytes: {0}")]
    Random(String),

    #[error("malformed message: {0}")]
    Codec(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
