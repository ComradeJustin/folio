//! What a device and the relay say to each other, and what devices say to
//! each other through it.
//!
//! Over TCP, each message is a frame: a length of four bytes, the most
//! significant first, then one MessagePack value, as the daemon and its
//! clients have it locally. A device says [`ToRelay`] and the relay
//! [`FromRelay`].
//!
//! A vault is a **room**. The relay keeps, for a room:
//!
//! - a **log**: what the room's devices appended, in the order it took
//!   them, each entry numbered from one. A device says after which entry it
//!   wants to hear ([`ToRelay::Since`]) and is sent every entry after it
//!   and then every new one as it is appended;
//! - **blobs**: files, each under a name its sender chose.
//!
//! Entries and blobs are sealed by the devices ([`crate::keys`]). The relay
//! reads neither: an entry, opened, is an [`Envelope`], which the relay
//! never sees.

use folio_core::DocId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_bytes::ByteBuf;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::{
    bytes::Bytes,
    codec::{FramedRead, FramedWrite, LengthDelimitedCodec},
};

use crate::{Error, Result};

/// Bumped when a device and a relay of different makes could not talk.
pub const PROTOCOL: u32 = 1;

/// The largest frame a relay takes unless it is told otherwise: room for
/// the whole history of a long note, or a large picture.
pub const DEFAULT_MAX_FRAME: usize = 64 * 1024 * 1024;

/// The largest frame taken from a peer that has not yet shown it belongs
/// to a room: a greeting, and no more.
pub const GREETING_MAX_FRAME: usize = 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum ToRelay {
    /// The first thing said: which room, and the token that shows the
    /// device belongs to it. A room nobody has named before is made, and
    /// this token becomes its token.
    Hello {
        protocol: u32,
        room: ByteBuf,
        token: ByteBuf,
    },
    /// Send every entry after this one, and then each new one. Said once.
    Since {
        after: u64,
    },
    /// Add an entry to the log. Only after [`FromRelay::UpToDate`], so
    /// that what a device hears stays in the log's order. `id` comes back
    /// in the answer.
    Append {
        id: u64,
        data: ByteBuf,
    },
    /// Which of these blobs does the room have?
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
    /// Nothing to say, said so that the relay knows the device is there.
    Ping,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FromRelay {
    /// The device is in the room.
    Welcome {
        protocol: u32,
        /// Made when the room was. A device that finds another here than
        /// it knew is talking to a room that has been made anew, and has
        /// everything to send again.
        epoch: ByteBuf,
        /// The number of the log's last entry.
        head: u64,
        /// The largest frame this relay takes, in bytes.
        max_frame: u64,
        /// How long this relay waits for a silent device, in seconds.
        idle: u64,
    },
    /// The device is not let in, or broke the protocol. The relay says
    /// this and hangs up.
    Refused(Refusal),
    /// An entry of the log, appended by another device.
    Entry {
        seq: u64,
        data: ByteBuf,
    },
    /// Every entry there was when [`ToRelay::Since`] was said has been
    /// sent. What follows is new.
    UpToDate {
        head: u64,
    },
    /// The entry this device appended is in the log, as this number.
    Appended {
        id: u64,
        seq: u64,
    },
    /// What was sent was not kept: the room holds as much as it may.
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
    /// The blob, or nothing if the room has none by that name.
    Blob {
        id: u64,
        data: Option<ByteBuf>,
    },
    Pong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// The device speaks another version of the protocol.
    Protocol,
    /// The token is not the room's.
    Token,
    /// What was said made no sense where it was said.
    Malformed,
    /// The relay has as many rooms as it may.
    Rooms,
}

/// What a device seals into an entry of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// What the device that sent it is called.
    pub device: String,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Body {
    /// Changes to a note: an update for its CRDT.
    Note {
        doc: DocId,
        update: ByteBuf,
        /// The replicas in the update that are of the sending device: the
        /// windows, commands and agents that wrote there.
        own: Vec<u64>,
    },
    /// Changes to which note is where: an update for the CRDT that maps
    /// notes to paths. Notes made, moved, deleted and brought back.
    Manifest { update: ByteBuf },
    /// A file that notes link to is now this: the hash of its content, by
    /// which its blob is named. Of two said of one path, the one with the
    /// later `clock` stands; of two with the same, the one from the device
    /// whose name sorts last. `was` is the hash of what the file was on
    /// the sending device before: a device whose file is that has nothing
    /// to lose by taking the new one, and one whose file is something else
    /// keeps its own beside it.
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

/// Read frames no longer than `max_frame`. A longer one ends the reading
/// with an error, before any of it is taken in.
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
