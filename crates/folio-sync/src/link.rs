//! A device's link to its relay.
//!
//! The link is a task that keeps a connection to the relay for as long as
//! it is wanted: it connects, shows the room's token, and when the
//! connection is lost it waits and connects again, waiting longer each time
//! it fails. It seals what goes out and opens what comes in, so nothing
//! outside it handles anything sealed.
//!
//! It owns nothing of the vault. Whoever does (the vault's daemon, on its
//! one thread) tells the link what to do with [`Outbound`] and is told what
//! happened with [`Inbound`], and neither ever waits for the other: the
//! link is told through a queue, and tells through a function that must not
//! block.
//!
//! What the log says is handed on in the log's order, a batch at a time,
//! and the next batch only when the last has been asked for
//! ([`Outbound::Next`]): a device that is catching up on a long log takes
//! it at the pace it can apply it, with room between batches for whatever
//! else it has to do.
//!
//! Reading and writing the files that notes link to happens here too, off
//! the vault's thread.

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

/// How a link waits.
#[derive(Debug, Clone)]
pub struct LinkOptions {
    /// How long to wait before connecting again after the first failure.
    /// Each failure after it doubles the wait.
    pub retry: Duration,
    /// The longest such wait.
    pub retry_max: Duration,
    /// How long the relay has to answer a connection.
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

/// What the vault's owner asks of the link. What is for a connection says
/// which, and is dropped if that connection has gone meanwhile.
#[derive(Debug)]
pub enum Outbound {
    /// Ask for the log after this entry. Once, for each connection.
    Since { conn: u64, after: u64 },
    /// The last batch of the log has been dealt with: hand on the next.
    Next { conn: u64 },
    /// Drop this connection and make another, after the wait there is for
    /// one that failed: something the log said could not be taken in, and
    /// is to be asked for again.
    Again { conn: u64 },
    /// Seal this and add it to the log. `tag` comes back when it is there.
    Append { conn: u64, tag: u64, body: Body },
    /// Say what the file at a path of the vault is now. Needs no relay.
    Look { path: String, known: Option<Seen> },
    /// Give the relay the file at a path, if it has not got it. `hash` is
    /// what the file is thought to be.
    Upload { conn: u64, path: String, hash: Hash },
    /// Get the file with this hash from the relay and put it at a path. If
    /// a file is there and `keep_as` names a device, that file is kept
    /// beside the new one.
    Fetch {
        conn: u64,
        path: String,
        hash: Hash,
        keep_as: Option<String>,
    },
}

/// What the link tells the vault's owner.
#[derive(Debug)]
pub enum Inbound {
    /// The device is in its room on the relay.
    Connected {
        conn: u64,
        /// What tells this room from one made later under the same name.
        epoch: [u8; 16],
        /// The number of the log's last entry.
        head: u64,
        /// The largest frame the relay takes.
        max_frame: usize,
    },
    /// The relay could not be reached, or the connection to it ended. The
    /// link tries again by itself.
    Lost {
        /// The connection that ended, if there was one.
        conn: Option<u64>,
        why: String,
    },
    /// What the log says next, in its order.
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
    /// An entry another device appended.
    Entry { seq: u64, envelope: Envelope },
    /// An entry that did not open: not sealed with this vault's key, or
    /// changed since it was. It is passed over.
    Unreadable { seq: u64 },
    /// What this device appended as `tag` is in the log.
    Stored { seq: u64, tag: u64 },
    /// What this device sent as `tag` was not kept.
    Dropped { tag: u64, why: Trouble },
    /// Everything that was in the log when it was asked for has been
    /// heard. What follows is new, and the device may now add to it.
    CaughtUp { head: u64 },
}

/// Why something to do with a file, or an entry, came to nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The file is not what it was thought to be: it changed meanwhile.
    Changed,
    /// It is larger than the relay takes in one piece.
    TooLarge,
    /// The room holds as much as it may.
    Full,
    /// The relay has no such file.
    Missing,
    /// What the relay sent did not open, or was not the file asked for.
    Damaged,
    /// The path is not one a file may be carried at.
    Refused,
    Io(String),
}

/// What the link needs to know of the device and its vault.
pub struct Device {
    /// The vault's folder.
    pub root: PathBuf,
    /// Where the relay is: `host:port`.
    pub relay: String,
    pub keys: Keys,
    /// What this device is called.
    pub name: String,
}

/// How many of the log's entries are handed on at a time.
const BATCH: usize = 64;

/// How many may be held, opened and waiting to be handed on, before the
/// link stops reading from the relay until some have been.
const HELD: usize = 256;

/// Blob requests are numbered apart from entries, which the owner numbers.
const BLOB_IDS: u64 = 1 << 63;

type Deliver = Arc<dyn Fn(Inbound) + Send + Sync>;

/// Start a link. It runs until the sender it returns is dropped.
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
        // A connection that was made and then lost is tried again soon; one
        // that could not be made, after a wait that grows.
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
                    // What needs no relay is still done.
                    Some(Outbound::Look { path, known }) => look(&device, &deliver, path, known),
                    // The rest was for a connection that has gone.
                    Some(_) => {}
                },
            }
        }
    }
}

/// A wait, a little longer or shorter than asked: so that the devices of a
/// room do not all come back to a relay at the same moment.
fn spread(wait: Duration) -> Duration {
    let byte = crate::keys::random::<1>().map_or(128, |bytes| bytes[0]);
    wait.mul_f64(0.8 + f64::from(byte) / 640.0)
}

enum Ended {
    /// Nobody wants the link any more.
    Unwanted,
    Lost {
        /// Whether the relay had let the device in.
        welcomed: bool,
        why: String,
    },
}

/// What a blob request to the relay was for.
enum Job {
    /// Asked whether the relay has the file.
    Has { path: String, hash: Hash },
    /// Sent the file.
    Put { path: String, hash: Hash },
    Get {
        path: String,
        hash: Hash,
        keep_as: Option<String>,
    },
}

fn look(device: &Device, deliver: &Deliver, path: String, known: Option<Seen>) {
    let (root, deliver) = (device.root.clone(), deliver.clone());
    // (Reading a file to hash it is not for a thread that serves others.)
    tokio::task::spawn_blocking(move || {
        let seen = match files::is_carried(&path) {
            true => files::look(&root, &path, known.as_ref()),
            false => None,
        };
        deliver(Inbound::Looked { path, seen });
    });
}

/// One connection, from making it to losing it.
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
            Err(_) => return lost(false, "what answered is not a relay".to_owned()),
        },
        Ok(Some(FromRelay::Refused(refusal))) => {
            let why = match refusal {
                Refusal::Token => "the relay refused this vault's key",
                Refusal::Protocol => "the relay speaks another version of the protocol",
                Refusal::Rooms => "the relay has no room for another vault",
                Refusal::Malformed => "the relay did not understand",
            };
            return lost(false, why.to_owned());
        }
        Ok(_) => return lost(false, "what answered is not a relay".to_owned()),
        Err(_) => return lost(false, "the relay did not answer".to_owned()),
    };
    // What the relay sends back is what it took, and a few bytes more.
    incoming
        .decoder_mut()
        .set_max_frame_length(max_frame.saturating_add(1024));
    deliver(Inbound::Connected {
        conn,
        epoch,
        head,
        max_frame,
    });

    // Said often enough that the relay never takes the device for gone;
    // and a relay that says nothing for twice that long is taken for gone.
    let beat = Duration::from_secs((idle / 3).clamp(1, 30));
    let silence = beat * 2 + options.connect;
    let mut beats = tokio::time::interval_at(Instant::now() + beat, beat);
    beats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    let mut listened = true;

    // What the log said, opened, in order, waiting to be handed on.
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
        // While as much is held as may be, nothing more is read: and the
        // relay is not taken for silent while it is not being listened to.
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
                        return lost(false, "starting again from where the log was taken in".to_owned());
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
                    // For a connection that has gone.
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
                        // The relay has not got it: read it, seal it, send it.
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
                            // It opens only if it is whole and was sealed
                            // as this blob; and it is the file asked for
                            // only if it hashes to what was asked for.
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
                        return lost(true, "the relay hung up".to_owned());
                    }
                    FromRelay::Pong | FromRelay::Welcome { .. } => {}
                }
            }
            _ = beats.tick() => say!(ToRelay::Ping),
            _ = tokio::time::sleep_until(heard + silence), if listening => {
                return lost(true, "the relay went silent".to_owned());
            }
        }
    }
}
