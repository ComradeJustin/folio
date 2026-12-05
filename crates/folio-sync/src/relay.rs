//! The relay through which the devices of a vault exchange data. It has no
//! users, accounts or notes: it stores sealed entries and files per room and
//! forwards new entries. The first device that names a room sets its token, and
//! the relay stores the token hash. Each connection is a task, and a peer can
//! end only its own connection.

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

/// The limits that a relay applies to its peers.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Maximum frame size, in bytes. It is the largest note change or file that
    /// the relay can carry.
    pub max_frame: usize,
    /// Maximum silence of a peer before the relay treats it as gone. Devices
    /// send messages more often than this without a request.
    pub idle: Duration,
    /// Maximum size of one room, its log and files included, in bytes.
    pub room_bytes: u64,
    /// Maximum number of rooms.
    pub max_rooms: usize,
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

/// Maximum wait for the greeting of a peer.
const GREETING_WAIT: Duration = Duration::from_secs(10);

/// Size of each log read for a device that catches up, in bytes.
const BACKLOG_CHUNK: usize = 1024 * 1024;

/// Maximum number of new entries that wait for a slow device. The relay closes
/// the connection of a device further behind, and the device catches up from
/// the log later.
const LIVE_QUEUE: usize = 1024;

/// A started relay. [`Relay::shutdown`] stops it.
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

/// A room that a device entered since the relay start.
struct Live {
    room: Mutex<Room>,
    entries: broadcast::Sender<Arc<Forward>>,
}

/// An entry for the devices in its room.
struct Forward {
    seq: u64,
    /// The connection that appended the entry, which gets a confirmation
    /// instead of the entry.
    conn: u64,
    /// The id that this connection gave to the entry.
    id: u64,
    data: Bytes,
}

impl Relay {
    /// Listens on `listen` and stores the device data in `data`. Requires a
    /// current Tokio runtime.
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
        tracing::info!(%addr, data = %data.display(), "the relay listens");
        Ok(Relay { addr, stop, accept })
    }

    /// Returns the listen address, with the chosen port if the relay chose the
    /// port.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops the listener and closes all connections. The stored data stays.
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
            // Join ended connection tasks, so the set does not grow.
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    let conn = shared.next_conn.fetch_add(1, Ordering::Relaxed);
                    tracing::debug!(conn, %peer, "connected");
                    connections.spawn(serve(stream, shared.clone(), conn, stop.clone()));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "cannot accept a connection");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
        }
    }
    drop(listener);
    connections.shutdown().await;
}

impl Shared {
    /// Admits a peer to a room if its token matches, and creates the room if it
    /// does not exist. Fails with a [`Refusal`] otherwise.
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
            tracing::error!(dir = %dir.display(), error = %e, "cannot open a room");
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

/// Sends `message` to a peer. Returns false if the send fails or exceeds
/// `patience`.
async fn say(outgoing: &mut Outgoing, message: &FromRelay, patience: Duration) -> bool {
    let Ok(frame) = proto::encode(message) else {
        return false;
    };
    matches!(
        tokio::time::timeout(patience, outgoing.send(frame)).await,
        Ok(Ok(()))
    )
}

/// Returns the next new entry of a room, for a peer that receives live entries.
/// Waits forever if `entries` is `None`.
async fn next_entry(
    entries: &mut Option<broadcast::Receiver<Arc<Forward>>>,
) -> Result<Arc<Forward>, broadcast::error::RecvError> {
    match entries {
        Some(entries) => entries.recv().await,
        None => std::future::pending().await,
    }
}

/// Serves one peer from its greeting to its disconnect.
async fn serve(stream: TcpStream, shared: Arc<Shared>, conn: u64, mut stop: watch::Receiver<bool>) {
    let limits = shared.limits.clone();
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    // Accept no long frame from a peer before it shows a token.
    let mut incoming = proto::reader(read_half, proto::GREETING_MAX_FRAME);
    // A reply holds at most an accepted frame plus a few bytes for the message
    // type.
    let mut outgoing = proto::writer(write_half, limits.max_frame.saturating_add(1024));

    let wait = limits.idle.min(GREETING_WAIT);
    let greeting = match tokio::time::timeout(wait, incoming.next()).await {
        Ok(Some(Ok(frame))) => proto::decode::<ToRelay>(&frame).ok(),
        _ => None,
    };
    let entered = match greeting {
        Some(ToRelay::Hello { protocol, .. }) if protocol != PROTOCOL => Err(Refusal::Protocol),
        Some(ToRelay::Hello { room, token, .. }) => {
            // The room open reads the whole log, so it runs on a
            // `spawn_blocking` thread.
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
    // New entries of the room, after the peer receives the old entries.
    let mut entries: Option<broadcast::Receiver<Arc<Forward>>> = None;
    // The next old entry to send, while old entries remain.
    let mut backlog: Option<u64> = None;
    let mut asked = false;
    let refusal = loop {
        let silent = tokio::time::sleep_until(heard + limits.idle);
        tokio::select! {
            biased;
            _ = stop.changed() => break None,
            frame = incoming.next() => {
                // A frame that is too long also ends here, as an error, before
                // the relay accepts any of it.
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
                    // Only a peer that received all old entries can append, so
                    // its received entries stay in log order.
                    ToRelay::Append { id, data } if entries.is_some() => {
                        let mut room = live.room.lock().unwrap();
                        let fits = room.used() + data.len() as u64 + 4 <= limits.room_bytes;
                        match fits.then(|| room.append(&data)) {
                            None => FromRelay::Full { id },
                            Some(Ok(seq)) => {
                                // Forward while the room lock is held, so
                                // entries leave in log order.
                                let data = Bytes::from(data.into_vec());
                                let forward = Forward { seq, conn, id, data };
                                let _ = live.entries.send(Arc::new(forward));
                                // The peer gets its confirmation from its own
                                // copy of the entry.
                                continue;
                            }
                            Some(Err(e)) => {
                                tracing::error!(error = %e, "cannot write to a room's log");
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
                                tracing::error!(error = %e, "cannot keep a blob");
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
                    // Out of turn: a second greeting, a second `Since`, or an
                    // append before the old entries.
                    ToRelay::Hello { .. } | ToRelay::Since { .. } | ToRelay::Append { .. } => {
                        break Some(Refusal::Malformed);
                    }
                };
                if !say(&mut outgoing, &answer, limits.idle).await {
                    break None;
                }
            }
            forward = next_entry(&mut entries) => {
                // A peer that falls behind is disconnected, and it resumes from
                // its last entry on reconnection.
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
                        // No old entries remain: subscribe while the room lock
                        // is held, so no new entry falls between the old
                        // entries and the live entries.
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
                        tracing::error!(error = %e, "cannot read a room's log");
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
        tracing::debug!(conn, ?refusal, "closed the connection");
        say(&mut outgoing, &FromRelay::Refused(refusal), wait).await;
    }
    tracing::debug!(conn, "disconnected");
}

/// Stores a blob for a room, unless the room has it or has no space for it.
/// Returns true if the room has the blob afterwards.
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
        // Reserve the size before the write, so two concurrent writes cannot
        // both take the last space of the room.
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
