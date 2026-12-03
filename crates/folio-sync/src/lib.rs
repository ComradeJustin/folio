//! Sync between devices through a relay that the user hosts. Each device
//! appends its changes to the vault's log on the relay and reads the entries of
//! the other devices. Notes are CRDTs, so devices exchange updates, not files,
//! and reach the same notes in any order. Devices seal all data with a key from
//! the vault secret, so the relay cannot read it.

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
    /// Data that did not open: not sealed with this vault key, or altered after
    /// the seal.
    #[error("cannot open it with this vault's key")]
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
