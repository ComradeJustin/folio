use std::{
    collections::HashSet,
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use folio_core::{DocId, Error, NotePath, Vault, VaultEvent, search_files};
use folio_ipc::{
    ErrorKind, Event, NoteRef, WireError,
    codec::{self, Bytes},
    proto::{Request, Response, ServerFrame},
};
use tokio::sync::{broadcast, oneshot};

use crate::Options;

pub(crate) type ConnId = u64;

pub(crate) enum Command {
    /// A client request. `actor` is the name the client introduced itself with.
    Request {
        conn: ConnId,
        actor: String,
        request: Request,
        reply: oneshot::Sender<Result<Response, WireError>>,
    },
    /// These files or directories may have changed.
    FsChanged(Vec<PathBuf>),
    Shutdown(oneshot::Sender<()>),
}

/// Who an event is for.
#[derive(Clone, Copy)]
pub(crate) enum Scope {
    Everyone,
    /// Only connections that have this note open.
    Subscribers(DocId),
}

/// An event on its way to the connections, encoded once.
#[derive(Clone)]
pub(crate) struct Broadcast {
    /// The connection that caused it, which must not get it echoed back.
    pub origin: Option<ConnId>,
    pub scope: Scope,
    pub frame: Bytes,
}

/// How long to wait before retrying a flush that failed.
const FLUSH_RETRY: Duration = Duration::from_secs(1);

/// The vault's single owner. Runs until shut down or until every command
/// sender is gone.
pub(crate) fn run(
    mut vault: Vault,
    inbox: Receiver<Command>,
    events: broadcast::Sender<Broadcast>,
    options: Options,
) {
    let mut fs_pending: HashSet<PathBuf> = HashSet::new();
    let mut fs_first: Option<Instant> = None;
    let mut fs_due: Option<Instant> = None;
    let mut flush_due: Option<Instant> = None;

    loop {
        let now = Instant::now();
        let next_timer = [fs_due, flush_due].into_iter().flatten().min();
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
                    // Searching reads every note file, which takes a while in
                    // a large vault. It needs nothing from the vault but the
                    // list of notes, so it runs on a thread of its own and
                    // edits keep flowing meanwhile.
                    let _ = vault.flush();
                    publish(&mut vault, &events);
                    let (root, notes) = (vault.root().to_path_buf(), vault.list());
                    std::thread::spawn(move || {
                        let hits = search_files(&root, &notes, &query, limit as usize);
                        let _ = reply.send(Ok(Response::Hits(hits)));
                    });
                } else {
                    let result = handle(&mut vault, &events, conn, &actor, request);
                    publish(&mut vault, &events);
                    let _ = reply.send(result);
                }
            }
            Some(Command::FsChanged(paths)) => {
                fs_pending.extend(paths);
                let first = *fs_first.get_or_insert(now);
                fs_due = Some((now + options.fs_quiet).min(first + options.fs_max_delay));
            }
            Some(Command::Shutdown(done)) => {
                final_flush(&mut vault);
                let _ = done.send(());
                return;
            }
            None => {
                if fs_due.is_some_and(|due| due <= now) {
                    let paths: Vec<PathBuf> = fs_pending.drain().collect();
                    fs_first = None;
                    fs_due = None;
                    if let Err(e) = vault.reconcile_paths(&paths) {
                        tracing::warn!(error = %e, "could not take in filesystem changes");
                    }
                    publish(&mut vault, &events);
                }
                if flush_due.is_some_and(|due| due <= now) {
                    flush_due = match fs_due {
                        // Something is still writing to the vault. Wait for it
                        // to finish rather than write over a half-written file.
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

        if vault.has_unflushed() && flush_due.is_none() {
            flush_due = Some(Instant::now() + options.flush_delay);
        }
    }

    final_flush(&mut vault);
}

fn final_flush(vault: &mut Vault) {
    if let Err(e) = vault.flush() {
        tracing::error!(error = %e, "could not write pending changes on shutdown");
    }
}

fn handle(
    vault: &mut Vault,
    events: &broadcast::Sender<Broadcast>,
    conn: ConnId,
    actor: &str,
    request: Request,
) -> Result<Response, WireError> {
    match request {
        Request::List => Ok(Response::Notes(vault.list())),
        Request::Create { path, text } => {
            let doc = vault.create(NotePath::parse(&path)?, &text, actor)?;
            Ok(Response::Created { doc })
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
            Ok(Response::Opened {
                doc,
                path,
                update: update.into(),
                version: version.into(),
            })
        }
        Request::Push { doc, update } => {
            let outcome = vault.import(doc, &update)?;
            // Everyone else with the note open gets the same blob.
            send(
                events,
                Some(conn),
                Scope::Subscribers(doc),
                Event::Update { doc, update },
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
            // Links are indexed as notes reach disk; make sure what clients
            // have just typed is counted.
            vault.flush()?;
            Ok(Response::Backlinks(vault.backlinks(doc)?))
        }
        Request::Overview => {
            vault.flush()?;
            Ok(Response::Overview(vault.overview()))
        }
        Request::Search { .. } => Err(WireError::new(
            ErrorKind::Internal,
            "search is answered before requests reach this point",
        )),
        Request::Hello { .. } | Request::Close { .. } => Err(WireError::new(
            ErrorKind::Protocol,
            "this request is handled by the connection",
        )),
    }
}

/// Send out whatever the vault has reported since last time.
fn publish(vault: &mut Vault, events: &broadcast::Sender<Broadcast>) {
    for event in vault.take_events() {
        let (scope, event) = match event {
            VaultEvent::Updated { id, update } => (
                Scope::Subscribers(id),
                Event::Update {
                    doc: id,
                    update: update.into(),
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

fn send(events: &broadcast::Sender<Broadcast>, origin: Option<ConnId>, scope: Scope, event: Event) {
    match codec::encode(&ServerFrame::Event(event)) {
        // An error here only means nobody is connected.
        Ok(frame) => drop(events.send(Broadcast {
            origin,
            scope,
            frame,
        })),
        Err(e) => tracing::error!(error = %e, "could not encode event"),
    }
}
