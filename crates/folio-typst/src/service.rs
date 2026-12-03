//! Typesets on a separate thread. A compilation takes from a millisecond to
//! seconds, so a frontend never compiles. It requests pictures from a
//! [`Renderer`], draws the ready ones, and receives a wake call when more are
//! ready.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SendError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::engine::{Document, Engine, Look, Piece, Place, Unset};
use crate::packages::Packages;
use crate::picture::Picture;
use crate::world::Problem;

/// Maximum number of piece pictures kept. Beyond it, the least recently used
/// picture is removed.
const MOST_PIECES: usize = 600;
/// Maximum number of page pictures kept, which are large.
const MOST_PAGES: usize = 12;

/// Result of a piece.
#[derive(Debug, Clone)]
pub enum Outcome {
    Picture(Arc<Picture>),
    /// Reason for the typeset failure.
    Failed(Arc<str>),
    /// Name of an imported package in fetch. The piece is valid and typesets
    /// after the package arrives.
    Fetching(Arc<str>),
}

/// One page of a compiled document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInfo {
    pub width_pt: f32,
    pub height_pt: f32,
    /// Hash of the page contents, which changes when they change.
    stamp: u128,
}

/// A compiled Typst document, with the data that a frontend needs.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// Revision of the text in the last compilation.
    pub revision: u64,
    /// Pages from the last successful compilation.
    pub pages: Vec<PageInfo>,
    /// Compiler problems from the last compilation.
    pub problems: Vec<Problem>,
    /// Position of the cursor text on the pages, if known.
    pub cursor: Option<Place>,
    /// Imported packages in fetch. The text compiles again after they arrive,
    /// and `problems` excludes errors from their absence.
    pub fetching: Vec<String>,
}

impl Preview {
    /// Returns true if the text has errors or waits for a package, so the pages
    /// show an earlier version.
    pub fn is_stale(&self) -> bool {
        self.problems.iter().any(|problem| !problem.warning) || !self.fetching.is_empty()
    }
}

/// Source position of an item on a page of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// Document path.
    pub path: String,
    /// Byte offset in the text of the last compilation.
    pub byte: usize,
}

enum Task {
    Piece(Piece, Look),
    /// Request to compile a document again if `text` is set, and to locate the
    /// cursor.
    Document {
        path: String,
        text: Option<String>,
        revision: u64,
        cursor: Option<usize>,
    },
    Page {
        path: String,
        index: usize,
        stamp: u128,
        scale: u32,
    },
    Forget(String),
    Export(Export),
    /// Request for the source position of the content at a point of a page.
    Written {
        path: String,
        page: usize,
        x_pt: f32,
        y_pt: f32,
    },
    /// End of a package fetch, with or without an error. The pieces that wait
    /// for the package typeset again.
    Fetched,
    /// Request to typeset failed items again, sent when the fetch setting
    /// changes.
    Again,
}

/// A PDF export request: the document text and the destination file.
struct Export {
    path: String,
    text: String,
    file: PathBuf,
    /// Callback on the typesetting thread with the write result or the failure
    /// reason.
    done: Box<dyn FnOnce(Result<(), String>) + Send>,
}

impl Export {
    /// Compiles the PDF, writes it to `file` and calls `done`. Returns the
    /// export if it waits for a package.
    fn attempt(self, engine: &Engine) -> Option<Export> {
        // The export does not change the shown pages, and the compiler reuses
        // the work that they share.
        let written = match engine.export(&self.path, self.text.clone()) {
            Err(Unset::Fetching(_)) => return Some(self),
            Err(Unset::Failed(why)) => Err(why),
            Ok(pdf) => std::fs::write(&self.file, pdf)
                .map_err(|e| format!("cannot write {}: {e}", self.file.display())),
        };
        (self.done)(written);
        None
    }
}

struct Slot<T> {
    /// Result, `None` while the work is in progress.
    value: Option<T>,
    used: u64,
}

#[derive(Default)]
struct Cache {
    tick: u64,
    pieces: HashMap<(Piece, Look), Slot<Outcome>>,
    pages: HashMap<(u128, u32), Slot<Arc<Picture>>>,
    previews: HashMap<String, Arc<Preview>>,
    /// Last revision and cursor sent for each document, by path.
    asked: HashMap<String, (u64, Option<usize>)>,
    /// Source position for the last `find_written` request, until a caller
    /// takes it.
    written: Option<Written>,
}

impl Cache {
    fn touch(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }
}

struct State {
    cache: Mutex<Cache>,
    /// Number of unfinished tasks and package fetches.
    outstanding: Mutex<usize>,
    idle: Condvar,
    generation: AtomicU64,
    waker: Box<dyn Fn() + Send + Sync>,
}

impl State {
    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Increments the count of unfinished tasks.
    fn begin(&self) {
        *self.outstanding.lock().unwrap_or_else(|p| p.into_inner()) += 1;
    }

    /// Subtracts `count` from the unfinished tasks and wakes each waiter at
    /// zero.
    fn finish(&self, count: usize) {
        let mut outstanding = self.outstanding.lock().unwrap_or_else(|p| p.into_inner());
        *outstanding = outstanding.saturating_sub(count);
        if *outstanding == 0 {
            self.idle.notify_all();
        }
    }
}

/// A typesetter on a background thread, with a cache of results.
pub struct Renderer {
    state: Arc<State>,
    /// Only strong reference to the task sender. The thread stops when it
    /// drops.
    tasks: Arc<Sender<Task>>,
    packages: Packages,
}

impl Renderer {
    /// Creates a renderer that reads files only from `root` and packages from
    /// the Typst command-line folder. Calls `waker` on another thread for each
    /// new result.
    pub fn new(root: Option<&Path>, waker: impl Fn() + Send + Sync + 'static) -> Self {
        Self::with_packages(root, Packages::system(), waker)
    }

    /// Creates a renderer as [`Self::new`] does, with the given `packages`.
    pub fn with_packages(
        root: Option<&Path>,
        packages: Packages,
        waker: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let state = Arc::new(State {
            cache: Mutex::default(),
            outstanding: Mutex::new(0),
            idle: Condvar::new(),
            generation: AtomicU64::new(0),
            waker: Box::new(waker),
        });
        let (tasks, inbox) = channel();
        let tasks = Arc::new(tasks);
        // A pending fetch holds only a weak sender, and the thread stops when
        // the renderer drops.
        let (began, over, telling) = (state.clone(), state.clone(), Arc::downgrade(&tasks));
        packages.watch(
            move || began.begin(),
            move || {
                let tasks = telling.upgrade();
                if !tasks.is_some_and(|tasks| tasks.send(Task::Fetched).is_ok()) {
                    over.finish(1);
                }
            },
        );
        let root = root.map(Path::to_path_buf);
        let (worker, found) = (state.clone(), packages.clone());
        std::thread::Builder::new()
            .name("typst".to_owned())
            .spawn(move || work(root, found, inbox, worker))
            .expect("could not start the typesetting thread");
        Renderer {
            state,
            tasks,
            packages,
        }
    }

    fn send(&self, task: Task) {
        self.state.begin();
        if let Err(SendError(task)) = self.tasks.send(task) {
            // The thread stopped, and the task gives no result.
            self.state.finish(1);
            if let Task::Export(export) = task {
                (export.done)(Err("typesetting stopped".to_owned()));
            }
        }
    }

    /// Sets whether the renderer fetches packages that are not on the device
    /// from the registry. A change retries each failed item, because a missing
    /// package is a possible cause.
    pub fn set_fetching(&self, on: bool) {
        if !self.packages.set_fetching(on) {
            return;
        }
        // Skip the retry if there is no request, to avoid a compiler start
        // without work.
        let cache = self.state.cache();
        let nothing = cache.pieces.is_empty() && cache.asked.is_empty();
        drop(cache);
        if !nothing {
            self.send(Task::Again);
        }
    }

    /// Returns the name of the package that the renderer fetches now, if any.
    pub fn fetching(&self) -> Option<String> {
        self.packages.fetching()
    }

    /// Returns the outcome for `piece`, if it is ready. Requests it on the
    /// first call.
    pub fn piece(&self, piece: &Piece, look: &Look) -> Option<Outcome> {
        let mut cache = self.state.cache();
        let now = cache.touch();
        let key = (piece.clone(), *look);
        if let Some(slot) = cache.pieces.get_mut(&key) {
            slot.used = now;
            return slot.value.clone();
        }
        cache.pieces.insert(
            key,
            Slot {
                value: None,
                used: now,
            },
        );
        drop(cache);
        self.send(Task::Piece(piece.clone(), *look));
        None
    }

    /// Sets the revision of a `.typ` note and the cursor byte offset for its
    /// preview. Calls `text` only for a new revision.
    pub fn show(
        &self,
        path: &str,
        revision: u64,
        cursor: Option<usize>,
        text: impl FnOnce() -> String,
    ) {
        let mut cache = self.state.cache();
        let before = cache.asked.insert(path.to_owned(), (revision, cursor));
        drop(cache);
        let new_text = before.is_none_or(|(old, _)| old != revision);
        if new_text || before.is_some_and(|(_, old)| old != cursor) {
            let text = new_text.then(text);
            self.send(Task::Document {
                path: path.to_owned(),
                text,
                revision,
                cursor,
            });
        }
    }

    /// Returns the compiled preview of the document at `path`, if any.
    pub fn preview(&self, path: &str) -> Option<Arc<Preview>> {
        self.state.cache().previews.get(path).cloned()
    }

    /// Returns the picture of page `index` of a document preview, if it is
    /// ready.
    pub fn page(&self, path: &str, index: usize, pixels_per_pt: f32) -> Option<Arc<Picture>> {
        let mut cache = self.state.cache();
        let stamp = cache.previews.get(path)?.pages.get(index)?.stamp;
        let scale = (pixels_per_pt.clamp(0.01, 100.0) * 1000.0).round() as u32;
        let now = cache.touch();
        if let Some(slot) = cache.pages.get_mut(&(stamp, scale)) {
            slot.used = now;
            return slot.value.clone();
        }
        cache.pages.insert(
            (stamp, scale),
            Slot {
                value: None,
                used: now,
            },
        );
        drop(cache);
        self.send(Task::Page {
            path: path.to_owned(),
            index,
            stamp,
            scale,
        });
        None
    }

    /// Removes the cached preview of the document at `path`, for a closed note.
    pub fn forget(&self, path: &str) {
        let mut cache = self.state.cache();
        cache.asked.remove(path);
        cache.previews.remove(path);
        drop(cache);
        self.send(Task::Forget(path.to_owned()));
    }

    /// Writes the PDF of the `.typ` note at `path` with content `text` to
    /// `file`. Calls `done` on another thread with the result or the first
    /// error.
    pub fn export(
        &self,
        path: &str,
        text: String,
        file: PathBuf,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        self.send(Task::Export(Export {
            path: path.to_owned(),
            text,
            file,
            done: Box::new(done),
        }));
    }

    /// Requests the source position under point `x_pt`, `y_pt` on zero-based
    /// `page`, in points from the top left. Calls the waker when the result is
    /// ready for [`Self::take_written`].
    pub fn find_written(&self, path: &str, page: usize, x_pt: f32, y_pt: f32) {
        // Clear the untaken result: it does not belong to this request.
        self.state.cache().written = None;
        self.send(Task::Written {
            path: path.to_owned(),
            page,
            x_pt,
            y_pt,
        });
    }

    /// Returns and clears the result of the last [`Self::find_written`]
    /// request.
    pub fn take_written(&self) -> Option<Written> {
        self.state.cache().written.take()
    }

    /// Returns a counter that increases with each new result.
    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    /// Blocks until all requests finish and each requested package arrives or
    /// fails. Returns false if the wait exceeds `limit`.
    pub fn wait_idle(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let mut outstanding = self
            .state
            .outstanding
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        while *outstanding > 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            outstanding = self
                .state
                .idle
                .wait_timeout(outstanding, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        true
    }
}

fn work(root: Option<PathBuf>, packages: Packages, inbox: Receiver<Task>, state: Arc<State>) {
    // Start the engine only on the first task: many notes contain no math.
    let Ok(mut next) = inbox.recv() else { return };
    let engine = Engine::with_packages(root.as_deref(), packages);
    let mut documents: HashMap<String, Document<'_>> = HashMap::new();
    // Exports that wait for a package.
    let mut exports: Vec<Export> = Vec::new();

    loop {
        let first = next;
        // Drain the queue to compile a fast-typed document once for its newest
        // text, not once per key.
        let mut batch = vec![first];
        batch.extend(inbox.try_iter());
        let count = batch.len();
        let mut newest: HashMap<String, usize> = HashMap::new();
        for (index, task) in batch.iter().enumerate() {
            if let Task::Document { path, .. } = task {
                newest.insert(path.clone(), index);
            }
        }
        // A cursor-only request that follows new text must not hide it.
        let mut texts: HashMap<String, String> = HashMap::new();
        for task in &mut batch {
            if let Task::Document { path, text, .. } = task
                && let Some(text) = text.take()
            {
                texts.insert(path.clone(), text);
            }
        }

        for (index, task) in batch.into_iter().enumerate() {
            match task {
                Task::Piece(piece, look) => {
                    let outcome = match engine.typeset(&piece, &look) {
                        Ok(picture) => Outcome::Picture(Arc::new(picture)),
                        Err(Unset::Failed(why)) => Outcome::Failed(why.into()),
                        Err(Unset::Fetching(wanted)) => Outcome::Fetching(wanted.join(", ").into()),
                    };
                    let mut cache = state.cache();
                    if let Some(slot) = cache.pieces.get_mut(&(piece, look)) {
                        slot.value = Some(outcome);
                    }
                    trim(&mut cache.pieces, MOST_PIECES);
                    typst::comemo::evict(30);
                }
                Task::Document {
                    path,
                    revision,
                    cursor,
                    ..
                } => {
                    if newest.get(&path) != Some(&index) {
                        continue;
                    }
                    let document = match documents.get_mut(&path) {
                        Some(document) => document,
                        None => match engine.document(&path) {
                            Ok(document) => documents.entry(path.clone()).or_insert(document),
                            Err(_) => continue,
                        },
                    };
                    let earlier = state.cache().previews.get(&path).cloned();
                    let problems = match texts.remove(&path) {
                        Some(text) => document.update(text),
                        None => earlier
                            .as_ref()
                            .map(|preview| preview.problems.clone())
                            .unwrap_or_default(),
                    };
                    publish(&state, &path, document, revision, cursor, problems);
                }
                Task::Page {
                    path,
                    index,
                    stamp,
                    scale,
                } => {
                    // Draw only if the page stamp still matches the request.
                    let picture = documents
                        .get(&path)
                        .filter(|document| document.page_stamp(index) == Some(stamp))
                        .and_then(|document| document.page(index, scale as f32 / 1000.0));
                    let mut cache = state.cache();
                    match picture {
                        Some(picture) => {
                            if let Some(slot) = cache.pages.get_mut(&(stamp, scale)) {
                                slot.value = Some(Arc::new(picture));
                            }
                        }
                        None => {
                            cache.pages.remove(&(stamp, scale));
                        }
                    }
                    trim(&mut cache.pages, MOST_PAGES);
                }
                Task::Forget(path) => {
                    documents.remove(&path);
                }
                Task::Export(export) => {
                    exports.extend(export.attempt(&engine));
                    typst::comemo::evict(30);
                }
                Task::Written {
                    path,
                    page,
                    x_pt,
                    y_pt,
                } => {
                    // Use the last compiled pages: the click position refers to
                    // those.
                    let found = documents
                        .get(&path)
                        .and_then(|document| document.written_at(page, x_pt, y_pt));
                    if let Some(byte) = found {
                        state.cache().written = Some(Written { path, byte });
                    }
                }
                again @ (Task::Fetched | Task::Again) => {
                    // Retry items that wait for a package, and after
                    // `Task::Again` also failed items.
                    let failed = matches!(again, Task::Again);
                    // Remove the piece: the renderer typesets it again on the
                    // next request.
                    state.cache().pieces.retain(|_, slot| match &slot.value {
                        Some(Outcome::Fetching(_)) => false,
                        Some(Outcome::Failed(_)) => !failed,
                        _ => true,
                    });
                    for (path, document) in &mut documents {
                        if !failed && document.fetching().is_empty() {
                            continue;
                        }
                        let cache = state.cache();
                        let Some(revision) = cache.previews.get(path).map(|is| is.revision) else {
                            continue;
                        };
                        let cursor = cache.asked.get(path).and_then(|(_, cursor)| *cursor);
                        drop(cache);
                        let problems = document.again();
                        publish(&state, path, document, revision, cursor, problems);
                    }
                    let waiting = std::mem::take(&mut exports);
                    exports.extend(
                        waiting
                            .into_iter()
                            .filter_map(|export| export.attempt(&engine)),
                    );
                }
            }
            state.generation.fetch_add(1, Ordering::AcqRel);
            (state.waker)();
        }

        state.finish(count);

        match inbox.recv() {
            Ok(task) => next = task,
            // The renderer dropped the task sender.
            Err(_) => break,
        }
    }
    for export in exports {
        (export.done)(Err("typesetting stopped".to_owned()));
    }
}

/// Stores the current state of a document: its pages, the problems at
/// `revision`, and the cursor position.
fn publish(
    state: &State,
    path: &str,
    document: &Document<'_>,
    revision: u64,
    cursor: Option<usize>,
    mut problems: Vec<Problem>,
) {
    let fetching = document.fetching().to_vec();
    // Keep only warnings during a fetch: the errors come from the missing
    // package, not from the text.
    if !fetching.is_empty() {
        problems.retain(|problem| problem.warning);
    }
    let pages = document.page_sizes().into_iter().enumerate();
    let pages = pages.filter_map(|(page, (width_pt, height_pt))| {
        Some(PageInfo {
            width_pt,
            height_pt,
            stamp: document.page_stamp(page)?,
        })
    });
    let preview = Preview {
        revision,
        pages: pages.collect(),
        problems,
        cursor: cursor.and_then(|byte| document.locate(byte)),
        fetching,
    };
    let mut cache = state.cache();
    cache.previews.insert(path.to_owned(), Arc::new(preview));
}

/// Removes the least recently used finished entries beyond `most`.
fn trim<K: std::hash::Hash + Eq + Clone, T>(slots: &mut HashMap<K, Slot<T>>, most: usize) {
    if slots.len() <= most {
        return;
    }
    let mut finished: Vec<(u64, K)> = slots
        .iter()
        .filter(|(_, slot)| slot.value.is_some())
        .map(|(key, slot)| (slot.used, key.clone()))
        .collect();
    finished.sort_unstable_by_key(|(used, _)| *used);
    let excess = slots.len() - most * 3 / 4;
    for (_, key) in finished.into_iter().take(excess) {
        slots.remove(&key);
    }
}
