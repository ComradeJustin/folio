//! The protocol between a device and the relay, and the sealed messages between
//! devices. Each TCP frame is a four-byte big-endian length and one MessagePack
//! value, a [`ToRelay`] or a [`FromRelay`]. For each vault room, the relay
//! keeps a log of entries, numbered from one, and named blobs. Devices seal
//! entries and blobs, so the relay never reads an [`Envelope`].

use folio_core::DocId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_bytes::ByteBuf;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::{
    bytes::Bytes,
    codec::{FramedRead, FramedWrite, LengthDelimitedCodec},
};

use crate::{Error, Result};

/// Protocol version, which changes for each incompatible protocol change.
pub const PROTOCOL: u32 = 1;

/// Default maximum frame size of a relay, in bytes. It fits the full history of
/// a long note, or a large picture.
pub const DEFAULT_MAX_FRAME: usize = 64 * 1024 * 1024;

/// Maximum frame size from a peer before it proves room membership, in bytes.
/// It fits a greeting only.
pub const GREETING_MAX_FRAME: usize = 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum ToRelay {
    /// The first message: the room and the token that proves membership. An
    /// unknown room is created with this token.
    Hello {
        protocol: u32,
        room: ByteBuf,
        token: ByteBuf,
    },
    /// A request for all entries after `after` and all new entries, sent once
    /// per connection.
    Since {
        after: u64,
    },
    /// A request to append an entry to the log, permitted only after
    /// [`FromRelay::UpToDate`]. This keeps received entries in log order.
    Append {
        id: u64,
        data: ByteBuf,
    },
    /// A request for the blobs among `blobs` that the room has.
    BlobHas {
        id: u64,
        blobs: Vec<ByteBuf>,
    },
    BlobPut {
        id: u64,
        blob: ByteBuf,
        data: ByteBuf,
    },
    BlobGet {
        id: u64,
        blob: ByteBuf,
    },
    /// An empty message that shows the relay that the device is present.
    Ping,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FromRelay {
    /// Admission of the device to the room.
    Welcome {
        protocol: u32,
        /// Room identifier that the relay creates with the room. A changed
        /// value means a recreated room, and the device sends all data again.
        epoch: ByteBuf,
        /// Number of the last log entry.
        head: u64,
        /// Maximum frame size of this relay, in bytes.
        max_frame: u64,
        /// Maximum silence that this relay accepts from a device, in seconds.
        idle: u64,
    },
    /// Refusal of admission, or a protocol violation. The relay sends it and
    /// closes the connection.
    Refused(Refusal),
    /// A log entry that another device appended.
    Entry {
        seq: u64,
        data: ByteBuf,
    },
    /// End of the entries that existed at [`ToRelay::Since`]. Later entries are
    /// new.
    UpToDate {
        head: u64,
    },
    /// Confirmation that the entry from this device is in the log as `seq`.
    Appended {
        id: u64,
        seq: u64,
    },
    /// Notice that the relay did not store the data, because the room is at its
    /// data limit.
    Full {
        id: u64,
    },
    BlobHave {
        id: u64,
        have: Vec<bool>,
    },
    BlobStored {
        id: u64,
    },
    /// The blob data, or `None` if the room has no blob with that name.
    Blob {
        id: u64,
        data: Option<ByteBuf>,
    },
    Pong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// A device with another protocol version.
    Protocol,
    /// A token that is not the room token.
    Token,
    /// A message that is not valid at that point of the exchange.
    Malformed,
    /// A relay at its maximum number of rooms.
    Rooms,
}

/// The data that a device seals into a log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Name of the device that sent the entry.
    pub device: String,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Body {
    /// Changes to a note, as an update for its CRDT.
    Note {
        doc: DocId,
        update: ByteBuf,
        /// The replicas in the update that belong to the sender: its windows,
        /// commands and agents.
        own: Vec<u64>,
    },
    /// Changes to note paths, as an update for the manifest CRDT. It covers
    /// notes that writers create, move, delete and restore.
    Manifest { update: ByteBuf },
    /// The new state of a linked file, with its content hash as blob name and
    /// `was` as its previous hash. Of two statements on one path, the later
    /// `clock` stands, and on a tie, the device name that sorts last.
    File {
        path: String,
        hash: ByteBuf,
        size: u64,
        clock: u64,
        was: Option<ByteBuf>,
    },
}

pub type FrameReader<R> = FramedRead<R, LengthDelimitedCodec>;
pub type FrameWriter<W> = FramedWrite<W, LengthDelimitedCodec>;

fn framing(max_frame: usize) -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .max_frame_length(max_frame)
        .new_codec()
}

/// Returns a frame reader with a limit of `max_frame` bytes. A longer frame
/// fails the read before the frame data is accepted.
pub fn reader<R: AsyncRead>(io: R, max_frame: usize) -> FrameReader<R> {
    FramedRead::new(io, framing(max_frame))
}

pub fn writer<W: AsyncWrite>(io: W, max_frame: usize) -> FrameWriter<W> {
    FramedWrite::new(io, framing(max_frame))
}

pub fn encode<T: Serialize>(message: &T) -> Result<Bytes> {
    rmp_serde::to_vec_named(message)
        .map(Bytes::from)
        .map_err(|e| Error::Codec(e.to_string()))
}

pub fn decode<T: DeserializeOwned>(frame: &[u8]) -> Result<T> {
    rmp_serde::from_slice(frame).map_err(|e| Error::Codec(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_go_there_and_back() {
        let hello = ToRelay::Hello {
            protocol: PROTOCOL,
            room: ByteBuf::from(vec![1; 16]),
            token: ByteBuf::from(vec![2; 32]),
        };
        let back: ToRelay = decode(&encode(&hello).unwrap()).unwrap();
        assert!(matches!(
            back,
            ToRelay::Hello { protocol: PROTOCOL, room, token }
                if room.as_ref() == [1; 16] && token.as_ref() == [2; 32]
        ));

        let blob = FromRelay::Blob { id: 9, data: None };
        let back: FromRelay = decode(&encode(&blob).unwrap()).unwrap();
        assert!(matches!(back, FromRelay::Blob { id: 9, data: None }));

        let envelope = Envelope {
            device: "laptop".to_owned(),
            body: Body::Note {
                doc: DocId::generate(),
                update: ByteBuf::from(vec![0, 159, 255]),
                own: vec![u64::MAX, 7],
            },
        };
        let back: Envelope = decode(&encode(&envelope).unwrap()).unwrap();
        assert_eq!(back, envelope);
    }

    #[test]
    fn what_is_not_a_message_is_an_error_and_not_a_panic() {
        assert!(decode::<ToRelay>(b"").is_err());
        assert!(decode::<ToRelay>(b"\xff\xff\xff\xff garbage").is_err());
        assert!(decode::<Envelope>(&[0x93, 1, 2, 3]).is_err());
    }
}
