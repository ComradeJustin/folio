use std::{
    collections::HashSet,
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use folio_core::{DocId, Error, NotePath, Vault, VaultEvent, search_files};
use folio_ipc::{
    ErrorKind, Event, NoteRef, SyncStatus, WireError,
    codec::{self, Bytes},
    proto::{Request, Response, ServerFrame},
};
use tokio::sync::{broadcast, oneshot};

use crate::{
    Options,
    seek::Found,
    synced::{self, Synced},
};

pub(crate) type ConnId = u64;

pub(crate) enum Command {
    /// A client request. `actor` is the name that the client supplies.
    Request {
        conn: ConnId,
        actor: String,
        request: Request,
        reply: oneshot::Sender<Result<Response, WireError>>,
    },
    /// Paths of files or directories that possibly changed.
    FsChanged(Vec<PathBuf>),
    /// An inbound message from a relay link. `link` identifies the sender,
    /// because a stopped link can still deliver messages for an old room.
    Sync {
        link: u64,
        inbound: folio_sync::link::Inbound,
    },
    Found {
        seeker: u64,
        found: Found,
        commands: std::sync::mpsc::Sender<Command>,
    },
    /// Reload of the vault's sync settings, with `commands` as the channel for
    /// the new link's messages. The vault thread holds no sender to itself, so
    /// the thread ends when all other senders close.
    SyncReload {
        commands: std::sync::mpsc::Sender<Command>,
        reply: oneshot::Sender<Result<Response, WireError>>,
    },
    Shutdown,
}

/// The receivers of an event.
#[derive(Clone, Copy)]
pub(crate) enum Scope {
    Everyone,
    /// Only connections that have this note open.
    Subscribers(DocId),
}

/// An event for the connections, encoded once.
#[derive(Clone)]
pub(crate) struct Broadcast {
    /// The connection that caused the event, which does not receive it back.
    pub origin: Option<ConnId>,
    pub scope: Scope,
    pub frame: Bytes,
}

/// Delay before the retry of a failed flush.
const FLUSH_RETRY: Duration = Duration::from_secs(1);

/// Owns the vault and processes commands until a shutdown or until all command
/// senders are gone.
pub(crate) fn run(
    mut vault: Vault,
    inbox: Receiver<Command>,
    events: broadcast::Sender<Broadcast>,
    options: Options,
    mut sync: Option<Synced>,
    runtime: tokio::runtime::Handle,
) -> folio_core::Result<()> {
    if let Some(sync) = &mut sync {
        sync.begin(&mut vault);
    }
    let mut fs_pending: HashSet<PathBuf> = HashSet::new();
    let mut fs_first: Option<Instant> = None;
    let mut fs_due: Option<Instant> = None;
    let mut flush_due: Option<Instant> = None;

    loop {
        let now = Instant::now();
        let sync_due = sync.as_ref().and_then(Synced::due);
        let next_timer = [fs_due, flush_due, sync_due].into_iter().flatten().min();
        let command = match next_timer {
            Some(due) if due <= now => None,
            Some(due) => match inbox.recv_timeout(due - now) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match inbox.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            },
        };
        let now = Instant::now();

        match command {
            Some(Command::Request {
                conn,
                actor,
                request,
                reply,
            }) => {
                if let Request::Search { query, limit } = request {
                    // Search reads every note file, so a separate thread runs
                    // it and edits do not wait.
                    let _ = vault.flush();
                    publish(&mut vault, &events);
                    let (root, notes) = (vault.root().to_path_buf(), vault.list());
                    std::thread::spawn(move || {
                        let hits = search_files(&root, &notes, &query, limit as usize);
                        let _ = reply.send(Ok(Response::Hits(hits)));
                    });
                } else {
                    let result = handle(&mut vault, &events, conn, &actor, request, sync.as_ref());
                    publish(&mut vault, &events);
                    let _ = reply.send(result);
                }
            }
            Some(Command::Sync { link, inbound }) => {
                if let Some(sync) = &mut sync {
                    sync.handle(link, inbound, &mut vault, &events);
                    publish(&mut vault, &events);
                }
            }
            Some(Command::Found {
                seeker,
                found,
                commands,
            }) => {
                if let Some(sync) = sync.as_mut().filter(|sync| sync.seeker() == seeker) {
                    sync.found(found, commands, &mut vault, &runtime);
                    publish(&mut vault, &events);
                }
            }
            Some(Command::SyncReload { commands, reply }) => {
                // The old sync saves its progress when it stops, and its link
                // closes with it.
                if let Some(old) = sync.take() {
                    old.stop(&mut vault, &runtime);
                    publish(&mut vault, &events);
                }
                synced::forget_if_stopped(vault.root());
                sync = Synced::start(vault.root(), &options, commands, &runtime);
                if let Some(sync) = &mut sync {
                    sync.begin(&mut vault);
                }
                let status = status_of(sync.as_ref());
                send(&events, None, Scope::Everyone, Event::Sync(status.clone()));
                let _ = reply.send(Ok(Response::Sync(status)));
            }
            Some(Command::FsChanged(paths)) => {
                if let Some(sync) = &mut sync {
                    sync.files_changed(&paths);
                }
                fs_pending.extend(paths);
                let first = *fs_first.get_or_insert(now);
                fs_due = Some((now + options.fs_quiet).min(first + options.fs_max_delay));
            }
            Some(Command::Shutdown) => break,
            None => {
                if fs_due.is_some_and(|due| due <= now) {
                    let paths: Vec<PathBuf> = fs_pending.drain().collect();
                    fs_first = None;
                    fs_due = None;
                    if let Err(e) = vault.reconcile_paths(&paths) {
                        tracing::warn!(error = %e, "cannot apply the filesystem changes");
                    }
                    publish(&mut vault, &events);
                }
                if flush_due.is_some_and(|due| due <= now) {
                    flush_due = match fs_due {
                        // Delay the flush while file changes are pending, to
                        // avoid a write over a partial file.
                        Some(fs_due) => Some(fs_due),
                        None => match vault.flush() {
                            Ok(()) => None,
                            Err(_) => Some(now + FLUSH_RETRY),
                        },
                    };
                    publish(&mut vault, &events);
                }
            }
        }

        if let Some(sync) = &mut sync {
            sync.tick(&mut vault, Some(&events));
            if sync.save_is_due(Instant::now()) {
                // The saved relay log position must not exceed the disk state,
                // so flush first, unless file changes are pending.
                if vault.has_unflushed() && fs_due.is_none() {
                    let _ = vault.flush();
                    publish(&mut vault, &events);
                }
                match vault.has_unflushed() {
                    false => sync.save(),
                    true => sync.save_later(),
                }
            }
        }

        if vault.has_unflushed() && flush_due.is_none() {
            flush_due = Some(Instant::now() + options.flush_delay);
        }
    }

    let flushed = vault.flush();
    if let Some(sync) = sync.take() {
        sync.stop(&mut vault, &runtime);
    }
    folio_ipc::transport::Endpoint::unpublish(vault.root());
    flushed
}

/// Returns the sync status of the vault, or off if no sync is active.
fn status_of(sync: Option<&Synced>) -> SyncStatus {
    sync.map_or_else(SyncStatus::off, Synced::status)
}

fn handle(
    vault: &mut Vault,
    events: &broadcast::Sender<Broadcast>,
    conn: ConnId,
    actor: &str,
    request: Request,
    sync: Option<&Synced>,
) -> Result<Response, WireError> {
    match request {
        Request::List => Ok(Response::Notes(vault.list())),
        Request::Create { path, text } => {
            let doc = vault.create(NotePath::parse(&path)?, &text, actor)?;
            Ok(Response::Created { doc })
        }
        Request::Adopt { doc, path, update } => {
            let known = vault.path_of(doc).is_some();
            vault.take_draft(doc, NotePath::parse(&path)?, &update)?;
            if known {
                let devices = Vec::new();
                send(
                    events,
                    Some(conn),
                    Scope::Subscribers(doc),
                    Event::Update {
                        doc,
                        update,
                        devices,
                    },
                );
            }
            Ok(Response::Done)
        }
        Request::Open { note, version } => {
            let doc = match note {
                NoteRef::Id(id) => id,
                NoteRef::Path(path) => {
                    let path = NotePath::parse(&path)?;
                    vault
                        .resolve(&path)
                        .ok_or_else(|| Error::NoSuchNote(path.to_string()))?
                }
            };
            let path = vault
                .path_of(doc)
                .ok_or(Error::UnknownDoc(doc))?
                .to_string();
            let update = vault.export_since(doc, &version)?;
            let version = vault.version(doc)?;
            let devices = sync.map_or_else(Vec::new, |sync| sync.devices_of(&version));
            Ok(Response::Opened {
                doc,
                path,
                update: update.into(),
                version: version.into(),
                devices,
            })
        }
        Request::Push { doc, update } => {
            let outcome = vault.import(doc, &update)?;
            let devices = Vec::new();
            send(
                events,
                Some(conn),
                Scope::Subscribers(doc),
                Event::Update {
                    doc,
                    update,
                    devices,
                },
            );
            Ok(Response::Pushed {
                pending: outcome.pending,
            })
        }
        Request::Rename { doc, to } => {
            vault.rename(doc, NotePath::parse(&to)?, actor)?;
            Ok(Response::Done)
        }
        Request::RenameFolder { from, to } => {
            let notes = vault.rename_folder(&from, &to, actor)? as u32;
            Ok(Response::Moved { notes })
        }
        Request::Trash => Ok(Response::Trash(vault.trashed())),
        Request::Restore { doc } => {
            let path = vault.restore_trashed(doc)?.to_string();
            Ok(Response::Restored { path })
        }
        Request::Delete { doc } => {
            vault.delete(doc)?;
            Ok(Response::Done)
        }
        Request::Flush => {
            vault.flush()?;
            Ok(Response::Done)
        }
        Request::Backlinks { doc } => {
            // Flush first: the link index reads the files on disk, and it must
            // include recent client edits.
            let _ = vault.flush();
            Ok(Response::Backlinks(vault.backlinks(doc)?))
        }
        Request::Overview { folder, label } => {
            let _ = vault.flush();
            Ok(Response::Overview(
                vault.filtered_overview(&folder, label.as_deref()),
            ))
        }
        Request::ReadLines { path, skip, limit } => Ok(Response::Text(vault.read_lines(
            &NotePath::parse(&path)?,
            skip,
            limit,
        )?)),
        Request::Search { .. } => Err(WireError::new(
            ErrorKind::Internal,
            "search is answered before requests reach this point",
        )),
        Request::SyncStatus => Ok(Response::Sync(status_of(sync))),
        Request::Hello { .. } | Request::Close { .. } | Request::SyncReload => Err(WireError::new(
            ErrorKind::Protocol,
            "the connection handles this request",
        )),
    }
}

/// Sends all events that the vault reported since the last call.
fn publish(vault: &mut Vault, events: &broadcast::Sender<Broadcast>) {
    for event in vault.take_events() {
        let (scope, event) = match event {
            VaultEvent::Updated { id, update } => (
                Scope::Subscribers(id),
                Event::Update {
                    doc: id,
                    update: update.into(),
                    devices: Vec::new(),
                },
            ),
            VaultEvent::Created { id, path } => (
                Scope::Everyone,
                Event::Created {
                    doc: id,
                    path: path.to_string(),
                },
            ),
            VaultEvent::Renamed { id, from, to } => (
                Scope::Everyone,
                Event::Renamed {
                    doc: id,
                    from: from.to_string(),
                    to: to.to_string(),
                },
            ),
            VaultEvent::Removed { id, path } => (
                Scope::Everyone,
                Event::Removed {
                    doc: id,
                    path: path.to_string(),
                },
            ),
        };
        send(events, None, scope, event);
    }
}

pub(crate) fn send(
    events: &broadcast::Sender<Broadcast>,
    origin: Option<ConnId>,
    scope: Scope,
    event: Event,
) {
    match codec::encode(&ServerFrame::Event(event)) {
        // A send error means only that no connection is open.
        Ok(frame) => drop(events.send(Broadcast {
            origin,
            scope,
            frame,
        })),
        Err(e) => tracing::error!(error = %e, "cannot encode the event"),
    }
}
