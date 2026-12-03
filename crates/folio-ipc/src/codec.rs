//! Encodes and decodes frames for the protocol between a client and the daemon.
//! Each frame is a 4-byte big-endian length and one MessagePack value. The main
//! types are `FrameReader` and `FrameWriter`.

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncWrite};
pub use tokio_util::bytes::Bytes;
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};

use crate::{IpcError, Result, proto::MAX_FRAME_BYTES};

pub type FrameReader<R> = FramedRead<R, LengthDelimitedCodec>;
pub type FrameWriter<W> = FramedWrite<W, LengthDelimitedCodec>;

fn framing() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .max_frame_length(MAX_FRAME_BYTES)
        .new_codec()
}

pub fn reader<R: AsyncRead>(io: R) -> FrameReader<R> {
    FramedRead::new(io, framing())
}

pub fn writer<W: AsyncWrite>(io: W) -> FrameWriter<W> {
    FramedWrite::new(io, framing())
}

pub fn encode<T: Serialize>(message: &T) -> Result<Bytes> {
    rmp_serde::to_vec_named(message)
        .map(Bytes::from)
        .map_err(|e| IpcError::Codec(e.to_string()))
}

pub fn decode<T: DeserializeOwned>(frame: &[u8]) -> Result<T> {
    rmp_serde::from_slice(frame).map_err(|e| IpcError::Codec(e.to_string()))
}

#[cfg(test)]
mod tests {
    use folio_core::DocId;
    use serde_bytes::ByteBuf;

    use super::*;
    use crate::proto::{ErrorKind, Request, RequestFrame, Response, ServerFrame, WireError};

    #[test]
    fn frames_round_trip() {
        let doc = DocId::generate();
        let frame = RequestFrame {
            id: 7,
            body: Request::Push {
                doc,
                update: ByteBuf::from(vec![0, 159, 255]),
            },
        };
        let back: RequestFrame = decode(&encode(&frame).unwrap()).unwrap();
        assert!(
            matches!(back.body, Request::Push { doc: d, update } if d == doc && update.as_ref() == [0, 159, 255])
        );

        let err = ServerFrame::Response {
            id: 7,
            result: Err(WireError::new(ErrorKind::NotFound, "gone")),
        };
        let back: ServerFrame = decode(&encode(&err).unwrap()).unwrap();
        assert!(
            matches!(back, ServerFrame::Response { id: 7, result: Err(e) } if e.kind == ErrorKind::NotFound)
        );

        let ok = ServerFrame::Response {
            id: 8,
            result: Ok(Response::Done),
        };
        let back: ServerFrame = decode(&encode(&ok).unwrap()).unwrap();
        assert!(matches!(
            back,
            ServerFrame::Response {
                id: 8,
                result: Ok(Response::Done)
            }
        ));
    }
}
