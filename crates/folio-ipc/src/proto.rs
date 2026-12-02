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
pub const PROTOCOL_VERSION: u32 = 7;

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
    Adopt {
        doc: DocId,
        path: String,
        update: ByteBuf,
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
    Overview {
        folder: String,
        label: Option<String>,
    },
    ReadLines {
        path: String,
        skip: usize,
        limit: usize,
    },
    /// The notes that link to this one.
    Backlinks {
        doc: DocId,
    },
    /// Literal text search across every note. At most `limit` hits.
    Search {
        query: String,
        limit: u32,
    },
    /// How the vault stands with its relay.
    SyncStatus,
    /// Read the vault's settings for syncing again, and do as they now
    /// say: start, stop, or start afresh with another relay or key.
    SyncReload,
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
    /// `devices` names the replicas in the note that are on other devices,
    /// each with what its device is called.
    Opened {
        doc: DocId,
        path: String,
        update: ByteBuf,
        version: ByteBuf,
        devices: Vec<(u64, String)>,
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
    Text(String),
    Sync(SyncStatus),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    /// Someone else changed a note this connection has open. If they are
    /// on another device, `devices` names the replicas they wrote as, each
    /// with what the device is called.
    Update {
        doc: DocId,
        update: ByteBuf,
        devices: Vec<(u64, String)>,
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
    /// How the vault stands with its relay has changed.
    Sync(SyncStatus),
}

/// Whether a vault is connected to its relay: the one its settings name,
/// or a device of the vault on the same network that carries it for the
/// others there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncState {
    /// The vault is not synced.
    Off,
    /// The relay is being reached, or has been and is still saying what
    /// happened while this device was away; or the vault's devices are
    /// being looked for on this network.
    Connecting,
    /// The relay is reached and everything it had has been heard.
    Connected,
    /// The relay could not be reached, or the connection to it was lost,
    /// and none of the vault's devices was found on this network. Both are
    /// tried again by themselves.
    Unreached,
}

/// How a vault stands with its relay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub state: SyncState,
    /// How many changes are waiting: notes and files changed here that the
    /// relay has not taken yet, and what the relay has that has not been
    /// taken in here.
    pub waiting: u32,
    /// When this vault and its relay last had nothing to tell each other,
    /// in seconds since the Unix epoch.
    pub in_step_at: Option<i64>,
    /// Where the relay is. Empty when the vault is not synced, and when it
    /// has no relay: it is then synced with its devices on the same
    /// network.
    pub relay: String,
    /// What this device is called on the others.
    pub device: String,
    /// Why the relay is not reached, or is not taking what it is sent,
    /// when there is something to say of it.
    pub trouble: Option<String>,
    /// The vault's other devices on this network that it is kept in step
    /// with, by name, while it is kept in step that way.
    #[serde(default)]
    pub nearby: Vec<String>,
    /// Whether the vault's devices are being looked for on this network:
    /// it has no relay, or its relay is not reached.
    #[serde(default)]
    pub looking: bool,
}

impl SyncStatus {
    /// The status of a vault that is not synced.
    pub fn off() -> SyncStatus {
        SyncStatus {
            state: SyncState::Off,
            waiting: 0,
            in_step_at: None,
            relay: String::new(),
            device: String::new(),
            trouble: None,
            nearby: Vec::new(),
            looking: false,
        }
    }

    /// Whether the vault and its relay have nothing to tell each other.
    pub fn in_step(&self) -> bool {
        self.state == SyncState::Connected && self.waiting == 0
    }

    /// The status in a few words, as it is said wherever it is said.
    pub fn said(&self) -> String {
        let no_relay = self.relay.is_empty();
        match (self.state, self.waiting) {
            (SyncState::Off, _) => "off".to_owned(),
            (SyncState::Unreached, _) if no_relay => "no device nearby".to_owned(),
            (SyncState::Unreached, _) => "relay not reached".to_owned(),
            (SyncState::Connected, 0) if !self.nearby.is_empty() => "in step nearby".to_owned(),
            (SyncState::Connected, 0) => "in step".to_owned(),
            (SyncState::Connecting, 0) if no_relay => "looking nearby".to_owned(),
            (SyncState::Connecting, 0) => "connecting".to_owned(),
            (_, 1) => "1 change waiting".to_owned(),
            (_, waiting) => format!("{waiting} changes waiting"),
        }
    }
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
