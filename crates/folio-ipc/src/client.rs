use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use folio_core::{Backlink, ChangeInfo, DocId, NoteDoc, NoteInfo, NoteSummary, SearchHit};
use futures::{SinkExt, StreamExt};
use serde_bytes::ByteBuf;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{broadcast, mpsc, oneshot, watch},
};
use tokio_util::bytes::Bytes;

use crate::{
    ErrorKind, IpcError, Result, codec,
    proto::{
        Event, NoteRef, PROTOCOL_VERSION, Request, RequestFrame, Response, ServerFrame, SyncStatus,
        WireError,
    },
    transport::Endpoint,
};

type Reply = oneshot::Sender<Result<Response, WireError>>;

/// A connection to a vault's daemon. Cheap to clone; the connection closes
/// when the last clone and every [`Note`] made from it are dropped.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    actor: String,
    /// Where frames for the daemon go: replaced when the client connects
    /// again.
    outgoing: Mutex<mpsc::UnboundedSender<Bytes>>,
    /// Which connection this is, counting from nothing: a reader that
    /// belonged to an earlier one has no say over this one.
    generation: AtomicU64,
    pending: Mutex<HashMap<u64, Reply>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    open: Mutex<HashMap<DocId, Arc<NoteState>>>,
    events: broadcast::Sender<Event>,
    /// `Some(id)` resynchronises one note, `None` all of them.
    resync: mpsc::UnboundedSender<Option<DocId>>,
    /// For work started from threads that are not part of the runtime, such
    /// as a UI thread.
    runtime: tokio::runtime::Handle,
    /// Dropping this stops the reader task.
    alive: Mutex<oneshot::Sender<()>>,
}

struct NoteState {
    id: DocId,
    path: Mutex<String>,
    doc: Arc<NoteDoc>,
    /// `Some` once the owner has asked to apply remote updates itself; they
    /// queue up here instead of being imported on arrival.
    held: Mutex<Option<Vec<Vec<u8>>>>,
    /// Bumped whenever the text may have changed, locally or remotely.
    changed: watch::Sender<u64>,
    removed: AtomicBool,
    holding: AtomicBool,
    draft: AtomicBool,
}

impl NoteState {
    fn bump(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    fn keeps_edits(&self) -> bool {
        self.holding.load(Ordering::SeqCst) || self.draft.load(Ordering::SeqCst)
    }

    /// Take in an update from the daemon. Returns false if the replica turned
    /// out to be missing something the update builds on.
    fn receive(&self, update: &[u8]) -> bool {
        let complete = match self.held.lock().unwrap().as_mut() {
            Some(queue) => {
                queue.push(update.to_vec());
                true
            }
            None => matches!(self.doc.import(update), Ok(outcome) if !outcome.pending),
        };
        self.bump();
        complete
    }
}

impl Client {
    /// Connect to the daemon of the vault at `vault_root`. `actor` is the
    /// name recorded in note history for edits made through this connection.
    pub async fn connect(vault_root: &Path, actor: &str) -> Result<Client> {
        let root = std::path::absolute(vault_root)?;
        let Some(endpoint) = Endpoint::read(&root)? else {
            return Err(IpcError::NotRunning(root));
        };
        let stream = match endpoint.connect().await {
            Ok(stream) => stream,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Err(IpcError::NotRunning(root));
            }
            Err(e) => return Err(e.into()),
        };
        Self::over(stream, actor).await
    }

    /// Speak the protocol over an already-established byte stream.
    pub async fn over<S>(stream: S, actor: &str) -> Result<Client>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (read_half, write_half) = tokio::io::split(stream);
        let (outgoing, outgoing_rx) = mpsc::unbounded_channel();
        let (resync, resync_rx) = mpsc::unbounded_channel();
        let (alive, alive_rx) = oneshot::channel();
        let (events, _) = broadcast::channel(256);

        let inner = Arc::new(Inner {
            actor: actor.to_owned(),
            outgoing: Mutex::new(outgoing),
            generation: AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            open: Mutex::new(HashMap::new()),
            events,
            resync,
            runtime: tokio::runtime::Handle::current(),
            alive: Mutex::new(alive),
        });

        tokio::spawn(write_loop(codec::writer(write_half), outgoing_rx));
        tokio::spawn(read_loop(
            Arc::downgrade(&inner),
            codec::reader(read_half),
            alive_rx,
            0,
        ));
        tokio::spawn(resync_loop(Arc::downgrade(&inner), resync_rx));

        let client = Client { inner };
        client.hello().await?;
        Ok(client)
    }

    /// Say who this is, and check that both ends speak the same protocol.
    async fn hello(&self) -> Result<()> {
        let hello = Request::Hello {
            client: self.inner.actor.clone(),
            protocol: PROTOCOL_VERSION,
        };
        match self.request(hello).await? {
            Response::Hello { protocol } if protocol == PROTOCOL_VERSION => Ok(()),
            Response::Hello { protocol } => Err(IpcError::VersionMismatch {
                ours: PROTOCOL_VERSION,
                theirs: protocol,
            }),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// Connect again, to whatever daemon the vault has now, after the one
    /// this client was connected to went away. The notes that are open stay
    /// open, with everything written in them meanwhile: each replica and
    /// the daemon exchange what the other lacks.
    pub async fn reconnect(&self, vault_root: &Path) -> Result<()> {
        let root = std::path::absolute(vault_root)?;
        let Some(endpoint) = Endpoint::read(&root)? else {
            return Err(IpcError::NotRunning(root));
        };
        let stream = match endpoint.connect().await {
            Ok(stream) => stream,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Err(IpcError::NotRunning(root));
            }
            Err(e) => return Err(e.into()),
        };
        let (read_half, write_half) = tokio::io::split(stream);
        let (outgoing, outgoing_rx) = mpsc::unbounded_channel();
        let (alive, alive_rx) = oneshot::channel();
        let inner = &self.inner;
        let generation = inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *inner.outgoing.lock().unwrap() = outgoing;
        *inner.alive.lock().unwrap() = alive;
        inner.pending.lock().unwrap().clear();
        inner.closed.store(false, Ordering::SeqCst);
        tokio::spawn(write_loop(codec::writer(write_half), outgoing_rx));
        tokio::spawn(read_loop(
            Arc::downgrade(inner),
            codec::reader(read_half),
            alive_rx,
            generation,
        ));
        self.hello().await?;
        let open: Vec<DocId> = inner.open.lock().unwrap().keys().copied().collect();
        for id in open {
            self.resync(id).await?;
        }
        Ok(())
    }

    pub fn actor(&self) -> &str {
        &self.inner.actor
    }

    /// Notes being created, renamed and removed, by anyone.
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    pub async fn list(&self) -> Result<Vec<NoteInfo>> {
        match self.request(Request::List).await? {
            Response::Notes(notes) => Ok(notes),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn create(&self, path: &str, text: &str) -> Result<DocId> {
        match self
            .request(Request::Create {
                path: path.to_owned(),
                text: text.to_owned(),
            })
            .await?
        {
            Response::Created { doc } => Ok(doc),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// Open a note by path and keep a live replica of it.
    pub async fn open(&self, path: &str) -> Result<Note> {
        self.open_ref(NoteRef::Path(path.to_owned())).await
    }

    pub async fn open_id(&self, id: DocId) -> Result<Note> {
        self.open_ref(NoteRef::Id(id)).await
    }

    pub fn draft(&self, path: &str, text: &str) -> Note {
        let state = Arc::new(NoteState {
            id: DocId::generate(),
            path: Mutex::new(path.to_owned()),
            doc: Arc::new(NoteDoc::with_text(text, &self.inner.actor)),
            held: Mutex::new(None),
            changed: watch::channel(0).0,
            removed: AtomicBool::new(false),
            holding: AtomicBool::new(false),
            draft: AtomicBool::new(true),
        });
        Note {
            client: self.clone(),
            state,
        }
    }

    pub async fn reopen(&self, id: DocId) -> Result<Note> {
        let was = self.inner.open.lock().unwrap().remove(&id);
        let opened = self.open_ref(NoteRef::Id(id)).await;
        if let (Err(_), Some(was)) = (&opened, was) {
            self.inner.open.lock().unwrap().entry(id).or_insert(was);
        }
        opened
    }

    async fn open_ref(&self, note: NoteRef) -> Result<Note> {
        // Open requests the full history. A retained Note uses sync() for incremental updates.
        let Response::Opened { doc, .. } = self
            .request(Request::Open {
                note,
                version: ByteBuf::new(),
            })
            .await?
        else {
            return Err(IpcError::UnexpectedResponse);
        };
        // The reader task created the replica when it saw the response.
        let state = self
            .inner
            .open
            .lock()
            .unwrap()
            .get(&doc)
            .cloned()
            .ok_or(IpcError::Disconnected)?;
        Ok(Note {
            client: self.clone(),
            state,
        })
    }

    pub async fn rename(&self, doc: DocId, to: &str) -> Result<()> {
        self.expect_done(Request::Rename {
            doc,
            to: to.to_owned(),
        })
        .await?;
        // The daemon tells everyone a moment later; whoever asked knows
        // already, and should not have to wait to see it.
        if let Some(state) = self.inner.open.lock().unwrap().get(&doc) {
            *state.path.lock().unwrap() = to.to_owned();
        }
        Ok(())
    }

    pub async fn delete(&self, doc: DocId) -> Result<()> {
        self.expect_done(Request::Delete { doc }).await
    }

    /// Move a folder, with everything in it, to another path. Returns how
    /// many notes moved.
    pub async fn rename_folder(&self, from: &str, to: &str) -> Result<u32> {
        let request = Request::RenameFolder {
            from: from.to_owned(),
            to: to.to_owned(),
        };
        let Response::Moved { notes } = self.request(request).await? else {
            return Err(IpcError::UnexpectedResponse);
        };
        // As for one note: whoever asked knows where the open ones are now.
        for state in self.inner.open.lock().unwrap().values() {
            let mut path = state.path.lock().unwrap();
            let inside = path.strip_prefix(from).filter(|rest| rest.starts_with('/'));
            if let Some(rest) = inside {
                *path = format!("{to}{rest}");
            }
        }
        Ok(notes)
    }

    /// The notes that have been deleted and can be brought back, the last
    /// deleted first.
    pub async fn trash(&self) -> Result<Vec<folio_core::Trashed>> {
        match self.request(Request::Trash).await? {
            Response::Trash(notes) => Ok(notes),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// Bring a deleted note back. Returns where it is.
    pub async fn restore(&self, doc: DocId) -> Result<String> {
        match self.request(Request::Restore { doc }).await? {
            Response::Restored { path } => Ok(path),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// Ask the daemon to write pending changes to disk now.
    pub async fn flush(&self) -> Result<()> {
        self.expect_done(Request::Flush).await
    }

    pub async fn flush_open_notes(&self) -> Result<()> {
        let open: Vec<_> = self
            .inner
            .open
            .lock()
            .unwrap()
            .values()
            .filter(|state| !state.removed.load(Ordering::SeqCst))
            .map(|state| state.id)
            .collect();
        for id in open {
            self.resync(id).await?;
        }
        self.flush().await
    }

    /// Every note with its title and labels, ordered by path.
    pub async fn overview(&self) -> Result<Vec<NoteSummary>> {
        self.filtered_overview("", None).await
    }

    pub async fn filtered_overview(
        &self,
        folder: &str,
        label: Option<&str>,
    ) -> Result<Vec<NoteSummary>> {
        match self
            .request(Request::Overview {
                folder: folder.to_owned(),
                label: label.map(str::to_owned),
            })
            .await?
        {
            Response::Overview(notes) => Ok(notes),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    pub async fn read_lines(&self, path: &str, skip: usize, limit: usize) -> Result<String> {
        match self
            .request(Request::ReadLines {
                path: path.to_owned(),
                skip,
                limit,
            })
            .await?
        {
            Response::Text(text) => Ok(text),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// The notes that link to `doc`, with the line each link is on.
    pub async fn backlinks(&self, doc: DocId) -> Result<Vec<Backlink>> {
        match self.request(Request::Backlinks { doc }).await? {
            Response::Backlinks(links) => Ok(links),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// Search the text of every note. Letter case is ignored unless the
    /// query contains an uppercase letter.
    pub async fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        let request = Request::Search {
            query: query.to_owned(),
            limit,
        };
        match self.request(request).await? {
            Response::Hits(hits) => Ok(hits),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// How the vault stands with its relay.
    pub async fn sync_status(&self) -> Result<SyncStatus> {
        match self.request(Request::SyncStatus).await? {
            Response::Sync(status) => Ok(status),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    /// Have the daemon read the vault's settings for syncing again, after
    /// they were written or removed, and do as they now say.
    pub async fn sync_reload(&self) -> Result<SyncStatus> {
        match self.request(Request::SyncReload).await? {
            Response::Sync(status) => Ok(status),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    async fn expect_done(&self, request: Request) -> Result<()> {
        match self.request(request).await? {
            Response::Done => Ok(()),
            _ => Err(IpcError::UnexpectedResponse),
        }
    }

    async fn request(&self, body: Request) -> Result<Response> {
        match self.send(body)?.await {
            Ok(result) => Ok(result?),
            Err(_) => Err(IpcError::Disconnected),
        }
    }

    /// Queue a request without waiting for its response. Requests go out in
    /// the order this is called.
    fn send(&self, body: Request) -> Result<oneshot::Receiver<Result<Response, WireError>>> {
        let inner = &self.inner;
        let id = inner.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = codec::encode(&RequestFrame { id, body })?;
        let (reply, response) = oneshot::channel();
        inner.pending.lock().unwrap().insert(id, reply);

        // The reader sets `closed` before it fails the pending requests, so
        // checking after registering cannot miss a disconnect.
        let sent = || inner.outgoing.lock().unwrap().send(frame).is_ok();
        if inner.closed.load(Ordering::SeqCst) || !sent() {
            inner.pending.lock().unwrap().remove(&id);
            return Err(IpcError::Disconnected);
        }
        Ok(response)
    }

    /// False once the connection to the daemon has been lost.
    pub fn is_connected(&self) -> bool {
        !self.inner.closed.load(Ordering::SeqCst)
    }

    /// Exchange whatever this replica and the daemon are missing from each
    /// other. Used after dropped events and after a push the daemon could not
    /// apply yet.
    async fn resync(&self, id: DocId) -> Result<()> {
        self.exchange(id, false).await
    }

    async fn exchange(&self, id: DocId, write: bool) -> Result<()> {
        let Some(state) = self.inner.open.lock().unwrap().get(&id).cloned() else {
            return Ok(());
        };
        let version = ByteBuf::from(state.doc.version());
        let Response::Opened {
            version: theirs, ..
        } = self
            .request(Request::Open {
                note: NoteRef::Id(id),
                version,
            })
            .await?
        else {
            return Err(IpcError::UnexpectedResponse);
        };
        // The reader task has already imported what we lacked.
        let sends = write || !state.holding.load(Ordering::SeqCst);
        if sends && state.doc.is_ahead_of(&theirs)? {
            let update = ByteBuf::from(state.doc.export_since(&theirs)?);
            match self.request(Request::Push { doc: id, update }).await? {
                Response::Pushed { pending: false } => {}
                Response::Pushed { pending: true } => {
                    return Err(IpcError::Remote(WireError::new(
                        ErrorKind::Internal,
                        "the daemon is still missing edits",
                    )));
                }
                _ => return Err(IpcError::UnexpectedResponse),
            }
        }
        Ok(())
    }
}

impl Inner {
    /// Runs on the reader task, in stream order, so that updates which follow
    /// an `Opened` response always find the replica already registered.
    fn on_opened(&self, id: DocId, path: &str, update: &[u8], devices: &[(u64, String)]) {
        let state = self
            .open
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(|| {
                Arc::new(NoteState {
                    id,
                    path: Mutex::new(path.to_owned()),
                    doc: Arc::new(NoteDoc::new()),
                    held: Mutex::new(None),
                    changed: watch::channel(0).0,
                    removed: AtomicBool::new(false),
                    holding: AtomicBool::new(false),
                    draft: AtomicBool::new(false),
                })
            })
            .clone();
        *state.path.lock().unwrap() = path.to_owned();
        // Whose the note's history is, before any of it is shown.
        state.doc.name_replicas(devices.iter().cloned());
        if update.is_empty() {
            state.bump();
        } else if !state.receive(update) {
            tracing::warn!(%id, "could not apply the daemon's state");
        }
    }

    fn on_event(&self, event: Event) {
        match &event {
            Event::Update {
                doc,
                update,
                devices,
            } => {
                let state = self.open.lock().unwrap().get(doc).cloned();
                if let Some(state) = state {
                    state.doc.name_replicas(devices.iter().cloned());
                    if !state.receive(update) {
                        // Something this update builds on never reached us.
                        let _ = self.resync.send(Some(*doc));
                    }
                }
                return;
            }
            Event::Renamed { doc, to, .. } => {
                if let Some(state) = self.open.lock().unwrap().get(doc) {
                    *state.path.lock().unwrap() = to.clone();
                    // Whoever shows the note shows where it is.
                    state.bump();
                }
            }
            Event::Removed { doc, .. } => {
                if let Some(state) = self.open.lock().unwrap().remove(doc) {
                    state.removed.store(true, Ordering::SeqCst);
                    state.bump();
                }
            }
            Event::Resync => drop(self.resync.send(None)),
            Event::Created { .. } | Event::Sync(_) => {}
        }
        let _ = self.events.send(event);
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(
    mut frames: codec::FrameWriter<W>,
    mut outgoing: mpsc::UnboundedReceiver<Bytes>,
) {
    while let Some(frame) = outgoing.recv().await {
        if frames.send(frame).await.is_err() {
            break;
        }
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    client: Weak<Inner>,
    mut frames: codec::FrameReader<R>,
    mut client_dropped: oneshot::Receiver<()>,
    generation: u64,
) {
    loop {
        let frame = tokio::select! {
            _ = &mut client_dropped => break,
            frame = frames.next() => frame,
        };
        let Some(Ok(bytes)) = frame else { break };
        let Some(inner) = client.upgrade() else { break };
        match codec::decode::<ServerFrame>(&bytes) {
            Ok(ServerFrame::Response { id, result }) => {
                if let Ok(Response::Opened {
                    doc,
                    path,
                    update,
                    devices,
                    ..
                }) = &result
                {
                    inner.on_opened(*doc, path, update, devices);
                }
                if let Some(reply) = inner.pending.lock().unwrap().remove(&id) {
                    let _ = reply.send(result);
                }
            }
            Ok(ServerFrame::Event(event)) => inner.on_event(event),
            Err(e) => {
                tracing::warn!(error = %e, "undecodable frame from the daemon; closing");
                break;
            }
        }
    }
    // The connection is over; unless the client has made another since, in
    // which case this one's end is no news.
    if let Some(inner) = client.upgrade()
        && inner.generation.load(Ordering::SeqCst) == generation
    {
        inner.closed.store(true, Ordering::SeqCst);
        inner.pending.lock().unwrap().clear();
        // Whoever is watching a note hears that something has happened.
        for state in inner.open.lock().unwrap().values() {
            state.bump();
        }
    }
}

async fn resync_loop(client: Weak<Inner>, mut requests: mpsc::UnboundedReceiver<Option<DocId>>) {
    while let Some(target) = requests.recv().await {
        let Some(inner) = client.upgrade() else { break };
        let client = Client { inner };
        let ids = match target {
            Some(id) => vec![id],
            None => client.inner.open.lock().unwrap().keys().copied().collect(),
        };
        for id in ids {
            if let Err(e) = client.resync(id).await {
                tracing::warn!(%id, error = %e, "resync failed");
            }
        }
    }
}

/// A live replica of one note.
///
/// Reads are local and instant. Edits apply to the local replica first and
/// are then sent to the daemon; edits made elsewhere arrive in the background
/// and merge in. Watch [`Note::changes`] to learn when the text has changed.
#[derive(Clone)]
pub struct Note {
    client: Client,
    state: Arc<NoteState>,
}

impl Note {
    pub fn id(&self) -> DocId {
        self.state.id
    }

    /// The note's current path; follows renames.
    pub fn path(&self) -> String {
        self.state.path.lock().unwrap().clone()
    }

    pub fn text(&self) -> String {
        self.state.doc.text()
    }

    /// Length in Unicode scalar values, the unit of edit positions.
    pub fn len_chars(&self) -> usize {
        self.state.doc.len_chars()
    }

    /// True once the note has been deleted from the vault.
    pub fn is_removed(&self) -> bool {
        self.state.removed.load(Ordering::SeqCst)
    }

    /// A counter that advances whenever the text may have changed.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.state.changed.subscribe()
    }

    /// Who changed the note and when, newest first.
    pub fn history(&self) -> Result<Vec<ChangeInfo>> {
        Ok(self.state.doc.history()?)
    }

    pub async fn insert(&self, pos: usize, text: &str) -> Result<()> {
        let update = self.state.doc.insert(self.client.actor(), pos, text)?;
        self.push(update).await
    }

    pub async fn delete(&self, pos: usize, len: usize) -> Result<()> {
        let update = self.state.doc.delete(self.client.actor(), pos, len)?;
        self.push(update).await
    }

    pub async fn append(&self, text: &str) -> Result<()> {
        let update = self.state.doc.append(self.client.actor(), text)?;
        self.push(update).await
    }

    pub async fn append_line(&self, text: &str) -> Result<()> {
        let update = self.state.doc.append_line(self.client.actor(), text)?;
        self.push(update).await
    }

    /// Replace `len` characters at `pos` with `text`, as one change.
    pub async fn splice(&self, pos: usize, len: usize, text: &str) -> Result<()> {
        let update = (self.state.doc).splice(self.client.actor(), pos, len, text)?;
        self.push(update).await
    }

    /// Count exact matches and replace them in a single CRDT update. An ambiguous
    /// match leaves the replica alone unless `all` is set.
    pub async fn replace_matches(&self, old: &str, new: &str, all: bool) -> Result<usize> {
        let (count, update) = self
            .state
            .doc
            .replace_matches(self.client.actor(), old, new, all)?;
        self.push(update).await?;
        Ok(count)
    }

    /// Replace the whole text by applying the smallest diff from the current
    /// text, so concurrent edits elsewhere in the note are kept.
    pub async fn set_text(&self, text: &str) -> Result<()> {
        let update = self.state.doc.set_text(self.client.actor(), text)?;
        self.push(update).await
    }

    /// Exchange anything this replica and the daemon are missing from each
    /// other, and wait until that is done.
    pub async fn sync(&self) -> Result<()> {
        self.client.resync(self.state.id).await
    }

    pub fn hold_edits(&self, hold: bool) {
        self.state.holding.store(hold, Ordering::SeqCst);
    }

    pub fn is_draft(&self) -> bool {
        self.state.draft.load(Ordering::SeqCst)
    }

    pub fn move_draft(&self, to: &str) {
        if self.is_draft() {
            *self.state.path.lock().unwrap() = to.to_owned();
            self.state.bump();
        }
    }

    pub async fn write(&self) -> Result<()> {
        let id = self.state.id;
        if self.is_draft() {
            let request = Request::Adopt {
                doc: id,
                path: self.path(),
                update: ByteBuf::from(self.state.doc.export_since(&[])?),
            };
            self.client.expect_done(request).await?;
            let open = &self.client.inner.open;
            open.lock().unwrap().insert(id, self.state.clone());
            self.state.draft.store(false, Ordering::SeqCst);
        }
        self.client.exchange(id, true).await
    }

    /// Stop receiving updates for this note.
    pub async fn close(self) -> Result<()> {
        if self.is_draft() {
            return Ok(());
        }
        self.client
            .inner
            .open
            .lock()
            .unwrap()
            .remove(&self.state.id);
        self.client
            .expect_done(Request::Close { doc: self.state.id })
            .await
    }

    // ---- for an owner that edits the replica itself (an editor UI) --------

    /// The replica. An editor holds this and edits it directly, then hands
    /// the resulting update blobs to [`Note::push_update`].
    pub fn doc(&self) -> Arc<NoteDoc> {
        self.state.doc.clone()
    }

    /// From now on, queue updates from the daemon instead of applying them
    /// as they arrive. The owner collects them with
    /// [`Note::take_remote_updates`] and imports them when it is ready, so
    /// the text never changes underneath it in the middle of an edit.
    pub fn hold_remote_updates(&self) {
        self.state.held.lock().unwrap().get_or_insert_with(Vec::new);
    }

    /// The updates that arrived since the last call, oldest first.
    pub fn take_remote_updates(&self) -> Vec<Vec<u8>> {
        self.state
            .held
            .lock()
            .unwrap()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Send an update produced by editing [`Note::doc`] directly. Returns at
    /// once and may be called from any thread. If the connection is down the
    /// edit stays in the replica and goes out with the next sync.
    pub fn push_update(&self, update: Vec<u8>) {
        if update.is_empty() || self.state.keeps_edits() {
            return;
        }
        let id = self.state.id;
        let request = Request::Push {
            doc: id,
            update: ByteBuf::from(update),
        };
        let Ok(response) = self.client.send(request) else {
            return;
        };
        let client = self.client.clone();
        self.client.inner.runtime.spawn(async move {
            match response.await {
                Ok(Ok(Response::Pushed { pending: true })) => {
                    let _ = client.inner.resync.send(Some(id));
                }
                Ok(Err(e)) => tracing::warn!(%id, error = %e, "the daemon rejected an edit"),
                _ => {}
            }
        });
    }

    /// Ask for a resync in the background, for example after importing an
    /// update that turned out to depend on something not yet received.
    pub fn request_sync(&self) {
        let _ = self.client.inner.resync.send(Some(self.state.id));
    }

    async fn push(&self, update: Vec<u8>) -> Result<()> {
        if update.is_empty() {
            return Ok(());
        }
        self.state.bump();
        if self.state.keeps_edits() {
            return Ok(());
        }
        let request = Request::Push {
            doc: self.state.id,
            update: ByteBuf::from(update),
        };
        match self.client.request(request).await? {
            Response::Pushed { pending: false } => Ok(()),
            Response::Pushed { pending: true } => self.client.resync(self.state.id).await,
            _ => Err(IpcError::UnexpectedResponse),
        }
    }
}
