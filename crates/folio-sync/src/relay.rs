//! The relay: what the devices of a vault reach each other through.
//!
//! It knows nothing of users or accounts, and nothing of notes. A device
//! names a room and shows the room's token; the relay keeps what the room's
//! devices append, in order, sends each entry on to the others that are
//! connected, and sends a device that was away everything after the last
//! entry it has. It keeps files for the room the same way, under whatever
//! names it is given. All of it is sealed before it gets here.
//!
//! A room nobody has named before is made for whoever names it first, and
//! their token becomes its token: the relay keeps the token's hash, and
//! lets in only who shows the token again.
//!
//! Each connection is a task. What one peer sends can end only its own
//! connection: a frame that is too long, something that is not a message,
//! a message out of turn, silence.

use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::{SinkExt, StreamExt};
use serde_bytes::ByteBuf;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{broadcast, watch},
    task::{JoinHandle, JoinSet},
    time::Instant,
};
use tokio_util::bytes::Bytes;

use crate::{
    keys::{self, BLOB_LEN, ROOM_LEN, TOKEN_LEN},
    proto::{self, FromRelay, PROTOCOL, Refusal, ToRelay},
    store::{self, Room},
};

/// What a relay holds its peers to.
#[derive(Debug, Clone)]
pub struct Limits {
    /// The largest frame taken, in bytes: the largest change to a note, or
    /// file, that can be carried.
    pub max_frame: usize,
    /// How long a peer may say nothing before it is taken to be gone.
    /// Devices say something more often than this by themselves.
    pub idle: Duration,
    /// How much one room may hold, in bytes: its log and its files.
    pub room_bytes: u64,
    /// How many rooms there may be.
    pub max_rooms: usize,
    /// The one room there may be, and what its token hashes to
    /// ([`keys::token_check`]): for a relay that one of a vault's devices
    /// runs, for that vault alone. No other room is let in, and nobody who
    /// names this one before the vault's devices do can make it theirs.
    pub only: Option<([u8; ROOM_LEN], [u8; 32])>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_frame: proto::DEFAULT_MAX_FRAME,
            idle: Duration::from_secs(120),
            room_bytes: 1024 * 1024 * 1024,
            max_rooms: 256,
            only: None,
        }
    }
}

/// How long a peer has to say which room it is for.
const GREETING_WAIT: Duration = Duration::from_secs(10);

/// How much of a room's log is read, and sent, at a time while a device
/// catches up.
const BACKLOG_CHUNK: usize = 1024 * 1024;

/// How many new entries may wait for a device that is slow to take them.
/// One that falls further behind is hung up on, and catches up from the
/// log when it comes back.
const LIVE_QUEUE: usize = 1024;

/// A running relay. Call [`Relay::shutdown`] to stop it.
pub struct Relay {
    addr: SocketAddr,
    stop: watch::Sender<bool>,
    accept: JoinHandle<()>,
}

struct Shared {
    data: PathBuf,
    limits: Limits,
    rooms: Mutex<HashMap<[u8; ROOM_LEN], Arc<Live>>>,
    next_conn: AtomicU64,
}

/// A room that some device has entered since the relay started.
struct Live {
    room: Mutex<Room>,
    entries: broadcast::Sender<Arc<Forward>>,
}

/// An entry on its way to the devices in its room.
struct Forward {
    seq: u64,
    /// The connection that appended it, which is told so and not sent it.
    conn: u64,
    /// What that connection called it.
    id: u64,
    data: Bytes,
}

impl Relay {
    /// Listen on `listen` and keep what is sent in `data`. Must be called
    /// from within a Tokio runtime.
    pub async fn start(listen: &str, data: &Path, limits: Limits) -> io::Result<Relay> {
        std::fs::create_dir_all(data.join("rooms"))?;
        let listener = TcpListener::bind(listen).await?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            data: data.to_path_buf(),
            limits,
            rooms: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
        });
        let (stop, stopped) = watch::channel(false);
        let accept = tokio::spawn(accept_loop(listener, shared, stopped));
        tracing::info!(%addr, data = %data.display(), "relay listening");
        Ok(Relay { addr, stop, accept })
    }

    /// Where the relay is listening: the port it was given, if it was left
    /// to choose one.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stop listening and hang up on everyone. What was kept stays kept.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.accept.await;
    }
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            // (Connections that have ended are forgotten as they do.)
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    let conn = shared.next_conn.fetch_add(1, Ordering::Relaxed);
                    tracing::debug!(conn, %peer, "connected");
                    connections.spawn(serve(stream, shared.clone(), conn, stop.clone()));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "failed to accept a connection");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
        }
    }
    drop(listener);
    connections.shutdown().await;
}

impl Shared {
    /// Let a peer into a room, if its token is the room's; make the room,
    /// if there is none by that name yet.
    fn enter(&self, room: &[u8], token: &[u8]) -> Result<Arc<Live>, Refusal> {
        let (Ok(room), true) = (<[u8; ROOM_LEN]>::try_from(room), token.len() == TOKEN_LEN) else {
            return Err(Refusal::Malformed);
        };
        let check = keys::token_check(token);
        if let Some((only, its_check)) = &self.limits.only {
            if room != *only {
                return Err(Refusal::Rooms);
            }
            if !keys::same_bytes(its_check, &check) {
                return Err(Refusal::Token);
            }
        }
        let mut rooms = self.rooms.lock().unwrap();
        if let Some(live) = rooms.get(&room) {
            let known = *live.room.lock().unwrap().check();
            return match keys::same_bytes(&known, &check) {
                true => Ok(live.clone()),
                false => Err(Refusal::Token),
            };
        }
        let dir = store::room_dir(&self.data, &room);
        let opened = if Room::exists(&dir) {
            Room::open(&dir)
        } else if store::count_rooms(&self.data) >= self.limits.max_rooms {
            return Err(Refusal::Rooms);
        } else {
            keys::random()
                .map_err(|e| io::Error::other(e.to_string()))
                .and_then(|epoch| Room::create(&dir, check, epoch))
        };
        let opened = opened.map_err(|e| {
            tracing::error!(dir = %dir.display(), error = %e, "could not open a room");
            Refusal::Malformed
        })?;
        if !keys::same_bytes(opened.check(), &check) {
            return Err(Refusal::Token);
        }
        let live = Arc::new(Live {
            room: Mutex::new(opened),
            entries: broadcast::channel(LIVE_QUEUE).0,
        });
        rooms.insert(room, live.clone());
        Ok(live)
    }
}

type Outgoing = proto::FrameWriter<tokio::net::tcp::OwnedWriteHalf>;

/// Say something to a peer, unless it has stopped listening.
async fn say(outgoing: &mut Outgoing, message: &FromRelay, patience: Duration) -> bool {
    let Ok(frame) = proto::encode(message) else {
        return false;
    };
    matches!(
        tokio::time::timeout(patience, outgoing.send(frame)).await,
        Ok(Ok(()))
    )
}

/// The next new entry of a room, for a peer that is hearing them.
async fn next_entry(
    entries: &mut Option<broadcast::Receiver<Arc<Forward>>>,
) -> Result<Arc<Forward>, broadcast::error::RecvError> {
    match entries {
        Some(entries) => entries.recv().await,
        None => std::future::pending().await,
    }
}

/// One peer, from its greeting to its going.
async fn serve(stream: TcpStream, shared: Arc<Shared>, conn: u64, mut stop: watch::Receiver<bool>) {
    let limits = shared.limits.clone();
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    // Nothing long is taken from a peer that has not shown a token.
    let mut incoming = proto::reader(read_half, proto::GREETING_MAX_FRAME);
    // (What is sent back is what was taken, and a few bytes to say what it
    // is.)
    let mut outgoing = proto::writer(write_half, limits.max_frame.saturating_add(1024));

    let wait = limits.idle.min(GREETING_WAIT);
    let greeting = match tokio::time::timeout(wait, incoming.next()).await {
        Ok(Some(Ok(frame))) => proto::decode::<ToRelay>(&frame).ok(),
        _ => None,
    };
    let entered = match greeting {
        Some(ToRelay::Hello { protocol, .. }) if protocol != PROTOCOL => Err(Refusal::Protocol),
        Some(ToRelay::Hello { room, token, .. }) => {
            // (Opening a room reads its log through: not on a thread that
            // other peers are served on.)
            let shared = shared.clone();
            let entering = tokio::task::spawn_blocking(move || shared.enter(&room, &token));
            entering.await.unwrap_or(Err(Refusal::Malformed))
        }
        _ => Err(Refusal::Malformed),
    };
    let live = match entered {
        Ok(live) => live,
        Err(refusal) => {
            tracing::debug!(conn, ?refusal, "refused");
            say(&mut outgoing, &FromRelay::Refused(refusal), wait).await;
            return;
        }
    };
    incoming
        .decoder_mut()
        .set_max_frame_length(limits.max_frame);
    let welcome = {
        let room = live.room.lock().unwrap();
        FromRelay::Welcome {
            protocol: PROTOCOL,
            epoch: ByteBuf::from(room.epoch().to_vec()),
            head: room.head(),
            max_frame: limits.max_frame as u64,
            idle: limits.idle.as_secs(),
        }
    };
    if !say(&mut outgoing, &welcome, limits.idle).await {
        return;
    }

    let mut heard = Instant::now();
    // The room's new entries, once the peer has been sent the old ones.
    let mut entries: Option<broadcast::Receiver<Arc<Forward>>> = None;
    // The next of the old ones to send, while there are any.
    let mut backlog: Option<u64> = None;
    let mut asked = false;
    let refusal = loop {
        let silent = tokio::time::sleep_until(heard + limits.idle);
        tokio::select! {
            biased;
            _ = stop.changed() => break None,
            frame = incoming.next() => {
                // (A frame that is too long ends here too: as an error,
                // before any of it was taken in.)
                let Some(Ok(frame)) = frame else { break None };
                heard = Instant::now();
                let Ok(message) = proto::decode::<ToRelay>(&frame) else {
                    break Some(Refusal::Malformed);
                };
                let answer = match message {
                    ToRelay::Since { after } if !asked => {
                        asked = true;
                        backlog = Some(after.saturating_add(1));
                        continue;
                    }
                    // Only a peer that has heard everything may add to it:
                    // what it is told then stays in the log's order.
                    ToRelay::Append { id, data } if entries.is_some() => {
                        let mut room = live.room.lock().unwrap();
                        let fits = room.used() + data.len() as u64 + 4 <= limits.room_bytes;
                        match fits.then(|| room.append(&data)) {
                            None => FromRelay::Full { id },
                            Some(Ok(seq)) => {
                                // Sent on while the room is still held, so
                                // that entries leave in the order they have.
                                let data = Bytes::from(data.into_vec());
                                let forward = Forward { seq, conn, id, data };
                                let _ = live.entries.send(Arc::new(forward));
                                // (The peer is told by its own copy of
                                // it, in its turn.)
                                continue;
                            }
                            Some(Err(e)) => {
                                tracing::error!(error = %e, "could not write to a room's log");
                                break None;
                            }
                        }
                    }
                    ToRelay::BlobHas { id, blobs } => {
                        let room = live.room.lock().unwrap();
                        let have = blobs.iter().map(|blob| {
                            <[u8; BLOB_LEN]>::try_from(blob.as_ref())
                                .is_ok_and(|name| room.blob_file(&name).is_file())
                        });
                        FromRelay::BlobHave { id, have: have.collect() }
                    }
                    ToRelay::BlobPut { id, blob, data } => {
                        let Ok(name) = <[u8; BLOB_LEN]>::try_from(blob.as_ref()) else {
                            break Some(Refusal::Malformed);
                        };
                        match put_blob(&live, &name, data.into_vec(), limits.room_bytes).await {
                            Ok(true) => FromRelay::BlobStored { id },
                            Ok(false) => FromRelay::Full { id },
                            Err(e) => {
                                tracing::error!(error = %e, "could not keep a blob");
                                break None;
                            }
                        }
                    }
                    ToRelay::BlobGet { id, blob } => {
                        let file = <[u8; BLOB_LEN]>::try_from(blob.as_ref())
                            .ok()
                            .map(|name| live.room.lock().unwrap().blob_file(&name));
                        let read = tokio::task::spawn_blocking(move || {
                            file.and_then(|file| std::fs::read(file).ok())
                        });
                        let data = read.await.ok().flatten().map(ByteBuf::from);
                        FromRelay::Blob { id, data }
                    }
                    ToRelay::Ping => FromRelay::Pong,
                    // Out of turn: a second greeting, a second asking, an
                    // entry before the old ones were heard.
                    ToRelay::Hello { .. } | ToRelay::Since { .. } | ToRelay::Append { .. } => {
                        break Some(Refusal::Malformed);
                    }
                };
                if !say(&mut outgoing, &answer, limits.idle).await {
                    break None;
                }
            }
            forward = next_entry(&mut entries) => {
                // A peer too slow to keep up is hung up on: it asks again
                // from where it had got to when it comes back.
                let Ok(forward) = forward else { break None };
                let message = match forward.conn == conn {
                    true => FromRelay::Appended { id: forward.id, seq: forward.seq },
                    false => FromRelay::Entry {
                        seq: forward.seq,
                        data: ByteBuf::from(forward.data.to_vec()),
                    },
                };
                if !say(&mut outgoing, &message, limits.idle).await {
                    break None;
                }
            }
            _ = std::future::ready(()), if backlog.is_some() => {
                let next = backlog.unwrap_or(1);
                let chunk = {
                    let room = live.room.lock().unwrap();
                    if next > room.head() {
                        // That was all of them. From here the peer hears
                        // what is appended, and nothing falls between:
                        // the room is held while it starts to listen.
                        entries = Some(live.entries.subscribe());
                        backlog = None;
                        Err(room.head())
                    } else {
                        Ok(room.read(next - 1, BACKLOG_CHUNK))
                    }
                };
                match chunk {
                    Err(head) => {
                        if !say(&mut outgoing, &FromRelay::UpToDate { head }, limits.idle).await {
                            break None;
                        }
                    }
                    Ok(Err(e)) => {
                        tracing::error!(error = %e, "could not read a room's log");
                        break None;
                    }
                    Ok(Ok(chunk)) => {
                        for (seq, data) in chunk {
                            backlog = Some(seq + 1);
                            let entry = FromRelay::Entry { seq, data: ByteBuf::from(data) };
                            if !say(&mut outgoing, &entry, limits.idle).await {
                                return;
                            }
                        }
                    }
                }
            }
            _ = silent => break None,
        }
    };
    if let Some(refusal) = refusal {
        tracing::debug!(conn, ?refusal, "hung up on");
        say(&mut outgoing, &FromRelay::Refused(refusal), wait).await;
    }
    tracing::debug!(conn, "disconnected");
}

/// Keep a blob for a room, unless the room has it or has no room for it.
/// Says whether the room has it now.
async fn put_blob(
    live: &Arc<Live>,
    name: &[u8; BLOB_LEN],
    data: Vec<u8>,
    room_bytes: u64,
) -> io::Result<bool> {
    let size = data.len() as u64;
    let file = {
        let mut room = live.room.lock().unwrap();
        let file = room.blob_file(name);
        if file.is_file() {
            return Ok(true);
        }
        if room.used() + size > room_bytes {
            return Ok(false);
        }
        // Counted before it is written, so that two at once cannot both
        // be let in to the last of the room.
        room.reserve(size);
        file
    };
    let written = tokio::task::spawn_blocking(move || store::write_blob(&file, &data)).await;
    match written {
        Ok(Ok(())) => Ok(true),
        failed => {
            live.room.lock().unwrap().release(size);
            failed.map_err(io::Error::other)?.map(|()| true)
        }
    }
}
