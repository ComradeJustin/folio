//! Wire messages.
//!
//! Clients send [`RequestFrame`]s; the daemon answers each with a
//! [`ServerFrame::Response`] carrying the same id, and may send
//! [`ServerFrame::Event`]s at any time. Frames are MessagePack maps with named
//! fields, so the protocol can be spoken from other languages.

use std::fmt;

use folio_core::{Backlink, DocId, NoteInfo, NoteSummary, SearchHit, Trashed};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

/// Bumped on incompatible changes.
pub const PROTOCOL_VERSION: u32 = 4;

/// Largest accepted frame. A note's full history travels in one frame.
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct RequestFrame {
    pub id: u64,
    pub body: Request,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ServerFrame {
    Response {
        id: u64,
        result: Result<Response, WireError>,
    },
    Event(Event),
}

/// A note named either by its stable id or by its current path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum NoteRef {
    Id(DocId),
    Path(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    /// Must be the first request. `client` is the actor name recorded in
    /// history for this connection's edits.
    Hello {
        client: String,
        protocol: u32,
    },
    List,
    Create {
        path: String,
        text: String,
    },
    /// Subscribe to a note and fetch what the caller is missing. `version` is
    /// the caller's version vector (empty for a fresh replica). Opening a note
    /// that is already open is how a client resynchronises.
    Open {
        note: NoteRef,
        version: ByteBuf,
    },
    /// Send local changes.
    Push {
        doc: DocId,
        update: ByteBuf,
    },
    Close {
        doc: DocId,
    },
    Rename {
        doc: DocId,
        to: String,
    },
    Delete {
        doc: DocId,
    },
    /// Move a folder, with everything in it, to another path.
    RenameFolder {
        from: String,
        to: String,
    },
    /// The notes that have been deleted and are kept in the trash.
    Trash,
    /// Bring a deleted note back.
    Restore {
        doc: DocId,
    },
    /// Write all pending changes to disk now instead of after the usual delay.
    Flush,
    /// Every note with its title and labels.
    Overview,
    /// The notes that link to this one.
    Backlinks {
        doc: DocId,
    },
    /// Literal text search across every note. At most `limit` hits.
    Search {
        query: String,
        limit: u32,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Hello {
        protocol: u32,
    },
    Notes(Vec<NoteInfo>),
    Created {
        doc: DocId,
    },
    /// `update` is what the caller lacked; `version` is the daemon's version
    /// vector, so the caller can tell whether it has changes to push back.
    Opened {
        doc: DocId,
        path: String,
        update: ByteBuf,
        version: ByteBuf,
    },
    /// `pending` means the update depended on changes the daemon has not
    /// seen; the client should resynchronise.
    Pushed {
        pending: bool,
    },
    Done,
    /// How many notes moved with the folder.
    Moved {
        notes: u32,
    },
    Trash(Vec<Trashed>),
    /// Where the note that was brought back is.
    Restored {
        path: String,
    },
    Backlinks(Vec<Backlink>),
    Hits(Vec<SearchHit>),
    Overview(Vec<NoteSummary>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    /// Someone else changed a note this connection has open.
    Update {
        doc: DocId,
        update: ByteBuf,
    },
    Created {
        doc: DocId,
        path: String,
    },
    Renamed {
        doc: DocId,
        from: String,
        to: String,
    },
    Removed {
        doc: DocId,
        path: String,
    },
    /// This connection fell behind and events were dropped. Every open note
    /// must be resynchronised.
    Resync,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorKind {
    NotFound,
    AlreadyExists,
    InvalidPath,
    /// The client broke the protocol.
    Protocol,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireError {
    pub kind: ErrorKind,
    pub message: String,
}

impl WireError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        WireError {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WireError {}

impl From<folio_core::Error> for WireError {
    fn from(e: folio_core::Error) -> Self {
        use folio_core::Error as E;
        let kind = match &e {
            E::NoSuchNote(_) | E::UnknownDoc(_) => ErrorKind::NotFound,
            E::AlreadyExists(_) => ErrorKind::AlreadyExists,
            E::InvalidPath { .. } => ErrorKind::InvalidPath,
            _ => ErrorKind::Internal,
        };
        WireError::new(kind, e.to_string())
    }
}
