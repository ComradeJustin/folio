//! The link task of a device: it connects to the relay, presents the room token
//! and reconnects after a failure. It seals all outbound data and opens all
//! inbound data, and does the file reads and writes off the vault thread. The
//! vault owner sends [`Outbound`] requests through a queue and receives
//! [`Inbound`] messages through a function that must not block. Log entries
//! arrive in log order, one batch at a time, and each next batch waits for
//! [`Outbound::Next`].

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use folio_core::{Hash, hash_bytes};
use futures::{SinkExt, StreamExt};
use serde_bytes::ByteBuf;
use tokio::{net::TcpStream, sync::mpsc, task::JoinHandle, time::Instant};

use crate::{
    files::{self, Seen},
    keys::{Keys, Kind, SEAL_OVERHEAD},
    proto::{self, Body, Envelope, FromRelay, PROTOCOL, Refusal, ToRelay},
};

/// Wait settings of a link.
#[derive(Debug, Clone)]
pub struct LinkOptions {
    /// Delay before the first reconnection after a failure. Each further
    /// failure doubles the delay.
    pub retry: Duration,
    /// Maximum reconnection delay.
    pub retry_max: Duration,
    /// Maximum time for the relay to answer a connection.
    pub connect: Duration,
}

impl Default for LinkOptions {
    fn default() -> Self {
        LinkOptions {
            retry: Duration::from_secs(1),
            retry_max: Duration::from_secs(60),
            connect: Duration::from_secs(10),
        }
    }
}

/// A request from the vault owner to the link. A request for a connection names
/// it, and the link drops it if that connection closed.
#[derive(Debug)]
pub enum Outbound {
    /// A request for the log after entry `after`, once per connection.
    Since { conn: u64, after: u64 },
    /// A request for the next log batch, after the owner processed the last
    /// one.
    Next { conn: u64 },
    /// A request to drop the connection and reconnect after the failure delay.
    /// The owner failed to apply a log entry and requests it again.
    Again { conn: u64 },
    /// A request to seal `body` and append it to the log. `tag` returns when
    /// the entry is in the log.
    Append { conn: u64, tag: u64, body: Body },
    /// A request for the current state of the file at `path`. Needs no relay.
    Look { path: String, known: Option<Seen> },
    /// A request to upload the file at `path` if the relay does not have it.
    /// `hash` is the expected hash of the file.
    Upload { conn: u64, path: String, hash: Hash },
    /// A request to fetch the file with `hash` from the relay into `path`. If a
    /// file is there and `keep_as` names a device, the old file stays beside
    /// it.
    Fetch {
        conn: u64,
        path: String,
        hash: Hash,
        keep_as: Option<String>,
    },
}

/// A message from the link to the vault owner.
#[derive(Debug)]
pub enum Inbound {
    /// Admission of the device to its room on the relay.
    Connected {
        conn: u64,
        /// Identifier that distinguishes this room from a later room with the
        /// same name.
        epoch: [u8; 16],
        /// Number of the last log entry.
        head: u64,
        /// Largest frame that the relay accepts.
        max_frame: usize,
    },
    /// Failure to reach the relay, or the end of the connection. The link
    /// reconnects automatically.
    Lost {
        /// The connection that ended, if there was one.
        conn: Option<u64>,
        why: String,
    },
    /// The next log items, in log order.
    Log {
        conn: u64,
        items: Vec<LogItem>,
    },
    Looked {
        path: String,
        seen: Option<Seen>,
    },
    Uploaded {
        conn: u64,
        path: String,
        hash: Hash,
        outcome: Result<(), Trouble>,
    },
    Fetched {
        conn: u64,
        path: String,
        hash: Hash,
        outcome: Result<Seen, Trouble>,
    },
}

#[derive(Debug)]
pub enum LogItem {
    /// An entry that another device appended.
    Entry { seq: u64, envelope: Envelope },
    /// An entry that did not open: not sealed with this vault key, or altered
    /// after the seal. The link skips it.
    Unreadable { seq: u64 },
    /// Confirmation that the data appended as `tag` is in the log.
    Stored { seq: u64, tag: u64 },
    /// Notice that the relay did not store the data sent as `tag`.
    Dropped { tag: u64, why: Trouble },
    /// End of the log as it was at the request. Later entries are new, and the
    /// device can now append.
    CaughtUp { head: u64 },
}

/// The reason for the failure of a file action or an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The file differs from the expected state, because it changed during the
    /// action.
    Changed,
    /// Data that is larger than the relay accepts in one piece.
    TooLarge,
    /// The room is at its data limit.
    Full,
    /// A file that the relay does not have.
    Missing,
    /// Relay data that did not open, or that is not the requested file.
    Damaged,
    /// A path at which no file can be carried.
    Refused,
    Io(String),
}

/// The device and vault data that the link needs.
pub struct Device {
    /// The vault folder.
    pub root: PathBuf,
    /// Address of the relay, as `host:port`.
    pub relay: String,
    pub keys: Keys,
    /// Name of this device.
    pub name: String,
}

/// Number of log entries per batch to the owner.
const BATCH: usize = 64;

/// Maximum number of opened entries that wait for delivery. At this limit, the
/// link stops reads from the relay.
const HELD: usize = 256;

/// Start of the blob request numbers, separate from the entry numbers that the
/// owner assigns.
const BLOB_IDS: u64 = 1 << 63;

type Deliver = Arc<dyn Fn(Inbound) + Send + Sync>;

/// Starts a link. It runs until the returned sender is dropped.
pub fn spawn(
    device: Device,
    options: LinkOptions,
    deliver: impl Fn(Inbound) + Send + Sync + 'static,
) -> (mpsc::UnboundedSender<Outbound>, JoinHandle<()>) {
    let (asks, asked) = mpsc::unbounded_channel();
    let task = tokio::spawn(run(device, options, Arc::new(deliver), asked));
    (asks, task)
}

async fn run(
    device: Device,
    options: LinkOptions,
    deliver: Deliver,
    mut asked: mpsc::UnboundedReceiver<Outbound>,
) {
    let mut wait = options.retry;
    let mut conn = 0;
    loop {
        conn += 1;
        let ended = session(conn, &device, &options, &deliver, &mut asked).await;
        let (welcomed, why) = match ended {
            Ended::Unwanted => return,
            Ended::Lost { welcomed, why } => (welcomed, why),
        };
        tracing::debug!(relay = %device.relay, why, "not connected to the relay");
        deliver(Inbound::Lost {
            conn: welcomed.then_some(conn),
            why,
        });
        // Reset the delay after a connection that the relay admitted, else
        // double it up to the maximum.
        if welcomed {
            wait = options.retry;
        }
        let until = Instant::now() + spread(wait);
        wait = (wait * 2).min(options.retry_max);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => break,
                ask = asked.recv() => match ask {
                    None => return,
                    // Look requests need no relay, so the link still does them.
                    Some(Outbound::Look { path, known }) => look(&device, &deliver, path, known),
                    // Other requests were for a closed connection.
                    Some(_) => {}
                },
            }
        }
    }
}

/// Returns `wait` with a random change of up to 20 percent, so devices do not
/// reconnect at the same moment.
fn spread(wait: Duration) -> Duration {
    let byte = crate::keys::random::<1>().map_or(128, |bytes| bytes[0]);
    wait.mul_f64(0.8 + f64::from(byte) / 640.0)
}

enum Ended {
    /// The link is no longer in use.
    Unwanted,
    Lost {
        /// True if the relay admitted the device.
        welcomed: bool,
        why: String,
    },
}

/// The purpose of a blob request to the relay.
enum Job {
    /// A request to check if the relay has the file.
    Has { path: String, hash: Hash },
    /// An upload of the file.
    Put { path: String, hash: Hash },
    Get {
        path: String,
        hash: Hash,
        keep_as: Option<String>,
    },
}

fn look(device: &Device, deliver: &Deliver, path: String, known: Option<Seen>) {
    let (root, deliver) = (device.root.clone(), deliver.clone());
    // Hash the file on a `spawn_blocking` thread, because the read blocks a
    // thread that serves other tasks.
    tokio::task::spawn_blocking(move || {
        let seen = match files::is_carried(&path) {
            true => files::look(&root, &path, known.as_ref()),
            false => None,
        };
        deliver(Inbound::Looked { path, seen });
    });
}

/// Runs one relay connection until it ends, and returns the reason.
async fn session(
    conn: u64,
    device: &Device,
    options: &LinkOptions,
    deliver: &Deliver,
    asked: &mut mpsc::UnboundedReceiver<Outbound>,
) -> Ended {
    let lost = |welcomed: bool, why: String| Ended::Lost { welcomed, why };
    let keys = &device.keys;

    let connecting = tokio::time::timeout(options.connect, TcpStream::connect(&device.relay));
    let stream = match connecting.await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => return lost(false, e.to_string()),
        Err(_) => return lost(false, "the relay did not answer".to_owned()),
    };
    let _ = stream.set_nodelay(true);
    let (read_half, write_half) = stream.into_split();
    let mut incoming = proto::reader(read_half, proto::GREETING_MAX_FRAME);
    let mut outgoing = proto::writer(write_half, usize::MAX >> 1);

    let hello = ToRelay::Hello {
        protocol: PROTOCOL,
        room: ByteBuf::from(keys.room().to_vec()),
        token: ByteBuf::from(keys.token().to_vec()),
    };
    let greeted = async {
        outgoing.send(proto::encode(&hello).ok()?).await.ok()?;
        proto::decode::<FromRelay>(&incoming.next().await?.ok()?).ok()
    };
    let (epoch, head, max_frame, idle) = match tokio::time::timeout(options.connect, greeted).await
    {
        Ok(Some(FromRelay::Welcome {
            epoch,
            head,
            max_frame,
            idle,
            ..
        })) => match <[u8; 16]>::try_from(epoch.as_ref()) {
            Ok(epoch) => (epoch, head, max_frame as usize, idle),
            Err(_) => return lost(false, "the server that answered is not a relay".to_owned()),
        },
        Ok(Some(FromRelay::Refused(refusal))) => {
            let why = match refusal {
                Refusal::Token => "the relay refused this vault's key",
                Refusal::Protocol => "the relay uses a different version of the protocol",
                Refusal::Rooms => "the relay has no room for another vault",
                Refusal::Malformed => "the relay cannot decode the message",
            };
            return lost(false, why.to_owned());
        }
        Ok(_) => return lost(false, "the server that answered is not a relay".to_owned()),
        Err(_) => return lost(false, "the relay did not answer".to_owned()),
    };
    // Relay frames hold at most an accepted frame plus a few bytes, so allow
    // 1024 bytes above `max_frame`.
    incoming
        .decoder_mut()
        .set_max_frame_length(max_frame.saturating_add(1024));
    deliver(Inbound::Connected {
        conn,
        epoch,
        head,
        max_frame,
    });

    // Send pings often enough that the relay never drops the device, and treat
    // two silent beats as a loss.
    let beat = Duration::from_secs((idle / 3).clamp(1, 30));
    let silence = beat * 2 + options.connect;
    let mut beats = tokio::time::interval_at(Instant::now() + beat, beat);
    beats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    let mut listened = true;

    // Opened log items, in log order, that wait for delivery.
    let mut held: VecDeque<LogItem> = VecDeque::new();
    let mut ready = true;
    let mut jobs: HashMap<u64, Job> = HashMap::new();
    let mut next_job = BLOB_IDS;

    macro_rules! say {
        ($message:expr) => {{
            let sent = match proto::encode(&$message) {
                Ok(frame) => outgoing.send(frame).await.is_ok(),
                Err(_) => false,
            };
            if !sent {
                return lost(true, "the connection to the relay was lost".to_owned());
            }
        }};
    }

    loop {
        if ready && !held.is_empty() {
            let items: Vec<LogItem> = held.drain(..held.len().min(BATCH)).collect();
            ready = false;
            deliver(Inbound::Log { conn, items });
        }
        // At the `HELD` limit the link reads nothing, and the silence timer
        // restarts when reads resume.
        let listening = held.len() < HELD;
        if listening && !std::mem::replace(&mut listened, listening) {
            heard = Instant::now();
        }
        listened = listening;
        tokio::select! {
            ask = asked.recv() => {
                let Some(ask) = ask else { return Ended::Unwanted };
                match ask {
                    Outbound::Look { path, known } => look(device, deliver, path, known),
                    Outbound::Next { conn: of } if of == conn => ready = true,
                    Outbound::Again { conn: of } if of == conn => {
                        return lost(false, "starts again from the last applied log entry".to_owned());
                    }
                    Outbound::Since { conn: of, after } if of == conn => {
                        say!(ToRelay::Since { after });
                    }
                    Outbound::Append { conn: of, tag, body } if of == conn => {
                        let envelope = Envelope { device: device.name.clone(), body };
                        let sealed = proto::encode(&envelope)
                            .ok()
                            .and_then(|plain| keys.seal(Kind::Entry, b"", &plain).ok());
                        match sealed {
                            Some(sealed) if sealed.len() + 64 <= max_frame => {
                                say!(ToRelay::Append { id: tag, data: ByteBuf::from(sealed) });
                            }
                            _ => held.push_back(LogItem::Dropped { tag, why: Trouble::TooLarge }),
                        }
                    }
                    Outbound::Upload { conn: of, path, hash } if of == conn => {
                        let blob = ByteBuf::from(keys.blob_name(&hash).to_vec());
                        jobs.insert(next_job, Job::Has { path, hash });
                        say!(ToRelay::BlobHas { id: next_job, blobs: vec![blob] });
                        next_job += 1;
                    }
                    Outbound::Fetch { conn: of, path, hash, keep_as } if of == conn => {
                        let blob = ByteBuf::from(keys.blob_name(&hash).to_vec());
                        jobs.insert(next_job, Job::Get { path, hash, keep_as });
                        say!(ToRelay::BlobGet { id: next_job, blob });
                        next_job += 1;
                    }
                    // Ignore requests for a closed connection.
                    _ => {}
                }
            }
            frame = incoming.next(), if listening => {
                let message = match frame {
                    Some(Ok(frame)) => proto::decode::<FromRelay>(&frame).ok(),
                    _ => None,
                };
                let Some(message) = message else {
                    return lost(true, "the connection to the relay was lost".to_owned());
                };
                heard = Instant::now();
                match message {
                    FromRelay::Entry { seq, data } => {
                        let opened = keys
                            .open(Kind::Entry, b"", &data)
                            .ok()
                            .and_then(|plain| proto::decode::<Envelope>(&plain).ok());
                        held.push_back(match opened {
                            Some(envelope) => LogItem::Entry { seq, envelope },
                            None => LogItem::Unreadable { seq },
                        });
                    }
                    FromRelay::Appended { id, seq } => {
                        held.push_back(LogItem::Stored { seq, tag: id });
                    }
                    FromRelay::UpToDate { head } => held.push_back(LogItem::CaughtUp { head }),
                    FromRelay::Full { id } => match jobs.remove(&id) {
                        Some(Job::Put { path, hash } | Job::Has { path, hash }) => {
                            let outcome = Err(Trouble::Full);
                            deliver(Inbound::Uploaded { conn, path, hash, outcome });
                        }
                        Some(Job::Get { .. }) => {}
                        None => held.push_back(LogItem::Dropped { tag: id, why: Trouble::Full }),
                    },
                    FromRelay::BlobHave { id, have } => {
                        let Some(Job::Has { path, hash }) = jobs.remove(&id) else { continue };
                        if have.first() == Some(&true) {
                            deliver(Inbound::Uploaded { conn, path, hash, outcome: Ok(()) });
                            continue;
                        }
                        // The relay does not have the file: read, seal and
                        // upload it.
                        let name = keys.blob_name(&hash);
                        let (root, keys, file) = (device.root.clone(), keys.clone(), path.clone());
                        let sealing = tokio::task::spawn_blocking(move || {
                            if !files::is_carried(&file) {
                                return Err(Trouble::Refused);
                            }
                            let bytes = std::fs::read(files::on_disk(&root, &file))
                                .map_err(|e| Trouble::Io(e.to_string()))?;
                            if hash_bytes(&bytes) != hash {
                                return Err(Trouble::Changed);
                            }
                            if bytes.len() + SEAL_OVERHEAD + 128 > max_frame {
                                return Err(Trouble::TooLarge);
                            }
                            keys.seal(Kind::Blob, &name, &bytes)
                                .map_err(|e| Trouble::Io(e.to_string()))
                        });
                        match sealing.await.unwrap_or(Err(Trouble::Io("stopped".to_owned()))) {
                            Ok(sealed) => {
                                jobs.insert(next_job, Job::Put { path, hash });
                                say!(ToRelay::BlobPut {
                                    id: next_job,
                                    blob: ByteBuf::from(name.to_vec()),
                                    data: ByteBuf::from(sealed),
                                });
                                next_job += 1;
                            }
                            Err(why) => {
                                deliver(Inbound::Uploaded { conn, path, hash, outcome: Err(why) });
                            }
                        }
                    }
                    FromRelay::BlobStored { id } => {
                        if let Some(Job::Put { path, hash }) = jobs.remove(&id) {
                            deliver(Inbound::Uploaded { conn, path, hash, outcome: Ok(()) });
                        }
                    }
                    FromRelay::Blob { id, data } => {
                        let Some(Job::Get { path, hash, keep_as }) = jobs.remove(&id) else {
                            continue;
                        };
                        let name = keys.blob_name(&hash);
                        let (root, keys, file) = (device.root.clone(), keys.clone(), path.clone());
                        let placing = tokio::task::spawn_blocking(move || {
                            let sealed = data.ok_or(Trouble::Missing)?;
                            if !files::is_carried(&file) {
                                return Err(Trouble::Refused);
                            }
                            // The open fails unless the data is intact and
                            // sealed as this blob, and the hash must match.
                            let bytes = keys
                                .open(Kind::Blob, &name, &sealed)
                                .map_err(|_| Trouble::Damaged)?;
                            if hash_bytes(&bytes) != hash {
                                return Err(Trouble::Damaged);
                            }
                            files::place(&root, &file, &bytes, keep_as.as_deref())
                                .map_err(|e| Trouble::Io(e.to_string()))
                        });
                        let outcome = placing.await.unwrap_or(Err(Trouble::Io("stopped".to_owned())));
                        deliver(Inbound::Fetched { conn, path, hash, outcome });
                    }
                    FromRelay::Refused(_) => {
                        return lost(true, "the relay closed the connection".to_owned());
                    }
                    FromRelay::Pong | FromRelay::Welcome { .. } => {}
                }
            }
            _ = beats.tick() => say!(ToRelay::Ping),
            _ = tokio::time::sleep_until(heard + silence), if listening => {
                return lost(true, "the relay sent nothing for too long".to_owned());
            }
        }
    }
}
