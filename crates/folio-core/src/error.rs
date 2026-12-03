use std::{io, path::PathBuf};

use crate::DocId;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} is not a vault (no .folio directory): run `folio init` first")]
    NotAVault(PathBuf),

    #[error("the vault at {0} is already open in another process")]
    VaultLocked(PathBuf),

    #[error("no such note: {0}")]
    NoSuchNote(String),

    #[error("unknown document id {0}")]
    UnknownDoc(DocId),

    #[error("a note already exists at {0}")]
    AlreadyExists(String),

    #[error("invalid note path {path:?}: {reason}")]
    InvalidPath { path: String, reason: &'static str },

    #[error("{path} is not valid UTF-8")]
    NotUtf8 { path: String },

    #[error("corrupt sidecar data: {0}")]
    Corrupt(String),

    #[error("crdt error: {0}")]
    Crdt(String),

    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

impl Error {
    pub(crate) fn io(context: impl Into<String>, source: io::Error) -> Self {
        Error::Io {
            context: context.into(),
            source,
        }
    }

    pub(crate) fn crdt(e: impl std::fmt::Display) -> Self {
        Error::Crdt(e.to_string())
    }
}

/// Extension trait that attaches a path to an `io::Result`.
pub(crate) trait IoContext<T> {
    fn at(self, path: &std::path::Path) -> Result<T>;
}

impl<T> IoContext<T> for io::Result<T> {
    fn at(self, path: &std::path::Path) -> Result<T> {
        self.map_err(|e| Error::io(path.display().to_string(), e))
    }
}
