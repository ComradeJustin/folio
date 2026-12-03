//! Wire messages between a client and the daemon. A client sends
//! [`RequestFrame`] values, and the daemon replies to each with a
//! [`ServerFrame::Response`] with the same id. The daemon sends
//! [`ServerFrame::Event`] values at any time. Frames are MessagePack maps with
//! named fields, for use from other languages.

use std::fmt;

use folio_core::{Backlink, DocId, NoteInfo, NoteSummary, SearchHit, Trashed};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

/// Protocol version, incremented for each incompatible change.
pub const PROTOCOL_VERSION: u32 = 7;

/// Maximum frame size, in bytes. One frame carries the full history of a note.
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
    /// First request of a connection, with `client` as the actor name for its
    /// edits in history.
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
    /// Subscription to a note, with a request for the updates that the caller
    /// lacks. `version` is the version vector of the caller, empty for a new
    /// replica.
    Open {
        note: NoteRef,
        version: ByteBuf,
    },
    /// Local changes from a client.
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
    /// Move of a folder and its contents to another path.
    RenameFolder {
        from: String,
        to: String,
    },
    /// Request for the deleted notes in the trash.
    Trash,
    /// Restore of a deleted note.
    Restore {
        doc: DocId,
    },
    /// Immediate write of all pending changes to disk, without the usual delay.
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
    /// Request for the notes that link to `doc`.
    Backlinks {
        doc: DocId,
    },
    /// Literal text search across all notes, with at most `limit` hits.
    Search {
        query: String,
        limit: u32,
    },
    /// Request for the sync state of the vault with its relay.
    SyncStatus,
    /// Reload of the vault sync settings: start, stop, or restart with another
    /// relay or key.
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
    /// Reply to `Open`: `update` holds the changes that the caller lacks,
    /// `version` holds the version vector of the daemon. `devices` maps each
    /// replica from another device to the name of that device.
    Opened {
        doc: DocId,
        path: String,
        update: ByteBuf,
        version: ByteBuf,
        devices: Vec<(u64, String)>,
    },
    /// Reply to `Push`, with `pending` true if the update depends on changes
    /// that the daemon lacks. The client resyncs when `pending` is true.
    Pushed {
        pending: bool,
    },
    Done,
    /// Number of notes that moved with the folder.
    Moved {
        notes: u32,
    },
    Trash(Vec<Trashed>),
    /// Path of the restored note.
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
    /// Change by another writer to a note that this connection has open.
    /// `devices` maps each replica from another device to the name of that
    /// device.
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
    /// Notice that events were dropped because this connection fell behind. The
    /// client must resync each open note.
    Resync,
    /// Change of the sync state of the vault with its relay.
    Sync(SyncStatus),
}

/// Connection state of a vault with its relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncState {
    /// No sync for this vault.
    Off,
    /// Connection in progress, or replay of the events that occurred during the
    /// absence of this device.
    Connecting,
    /// Connection to the relay, with all relay data received.
    Connected,
    /// Relay not reached, or connection lost, with automatic retries.
    Unreached,
}

/// Sync status of a vault with its relay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub state: SyncState,
    /// Number of changes that wait: local notes and files that the relay lacks,
    /// and relay changes that this device lacks.
    pub waiting: u32,
    /// Time when the vault and its relay were last in sync, in seconds since
    /// the Unix epoch.
    pub in_step_at: Option<i64>,
    /// Location of the relay, empty if the vault is not synced.
    pub relay: String,
    /// Name of this device on the other devices.
    pub device: String,
    /// Reason why the vault does not reach the relay or the relay rejects its
    /// data, if any.
    pub trouble: Option<String>,
    #[serde(default)]
    pub nearby: Vec<String>,
    #[serde(default)]
    pub looking: bool,
}

impl SyncStatus {
    /// Returns the status of a vault that is not synced.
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

    /// Returns true if the vault and its relay are in sync.
    pub fn in_step(&self) -> bool {
        self.state == SyncState::Connected && self.waiting == 0
    }

    /// Returns the status in a few words, for display in each program.
    pub fn said(&self) -> String {
        let no_relay = self.relay.is_empty();
        match (self.state, self.waiting) {
            (SyncState::Off, _) => "off".to_owned(),
            (SyncState::Unreached, _) if no_relay => "no device nearby".to_owned(),
            (SyncState::Unreached, _) => "relay not reached".to_owned(),
            (SyncState::Connected, 0) if !self.nearby.is_empty() => "in sync nearby".to_owned(),
            (SyncState::Connected, 0) => "in sync".to_owned(),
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
    /// Protocol violation by the client.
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
