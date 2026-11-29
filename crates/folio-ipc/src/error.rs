use std::{io, path::PathBuf};

use crate::proto::WireError;

pub type Result<T, E = IpcError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("no daemon is running for the vault at {0}; start one with `folio daemon`")]
    NotRunning(PathBuf),

    #[error("the daemon closed the connection")]
    Disconnected,

    #[error("the daemon speaks protocol version {theirs}, this client speaks {ours}")]
    VersionMismatch { ours: u32, theirs: u32 },

    #[error(transparent)]
    Remote(#[from] WireError),

    #[error("malformed message: {0}")]
    Codec(String),

    #[error("unexpected response from the daemon")]
    UnexpectedResponse,

    #[error(transparent)]
    Core(#[from] folio_core::Error),

    #[error(transparent)]
    Io(#[from] io::Error),
}
