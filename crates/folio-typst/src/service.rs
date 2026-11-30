//! Typesetting off to one side.
//!
//! Compiling takes anything from a millisecond to seconds, so a frontend
//! never does it itself. It asks a [`Renderer`] for what it wants to draw,
//! draws what is ready, and is woken when more is.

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

/// Most pictures of pieces kept before the least recently used are dropped.
const MOST_PIECES: usize = 600;
/// Most pictures of pages kept. These are large.
const MOST_PAGES: usize = 12;

/// How a piece came out.
#[derive(Debug, Clone)]
pub enum Outcome {
    Picture(Arc<Picture>),
    /// Why it could not be typeset.
    Failed(Arc<str>),
    /// It imports a package that is being fetched: which one. Nothing is
    /// wrong with it, and it is typeset when the package has arrived.
    Fetching(Arc<str>),
}

/// One page of a compiled document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInfo {
    pub width_pt: f32,
    pub height_pt: f32,
    /// Changes when the page's contents do.
    stamp: u128,
}

/// A compiled Typst document, as far as a frontend needs to know it.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// The revision of the text that was last compiled.
    pub revision: u64,
    /// The pages, from the last compilation that worked.
    pub pages: Vec<PageInfo>,
    /// What the compiler said the last time.
    pub problems: Vec<Problem>,
    /// Where the cursor's text is on the pages, when that is known.
    pub cursor: Option<Place>,
    /// The packages the text imports that are being fetched. It is typeset
    /// again when they have arrived; what the compiler said for want of
    /// them is not among the problems.
    pub fetching: Vec<String>,
}

impl Preview {
    /// Whether the text as it is now has errors, or is waiting for a
    /// package, so that the pages shown are those of an earlier version.
    pub fn is_stale(&self) -> bool {
        self.problems.iter().any(|problem| !problem.warning) || !self.fetching.is_empty()
    }
}

/// Where something on a page of a document was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The document.
    pub path: String,
    /// How many bytes into its text, as that was when last compiled.
    pub byte: usize,
}

enum Task {
    Piece(Piece, Look),
    /// Compile a document again (when there is new text), and find the
    /// cursor in it.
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
    /// Find where in a document's text what is at a point of one of its
    /// pages was written.
    Written {
        path: String,
        page: usize,
        x_pt: f32,
        y_pt: f32,
    },
    /// A fetch of a package is over, however it went: what was waiting for
    /// one is typeset again.
    Fetched,
    /// Whether packages are fetched has changed: what could not be typeset
    /// is tried again.
    Again,
}

/// The PDF of a document, as its text is given, to be written to a file.
struct Export {
    path: String,
    text: String,
    file: PathBuf,
    /// Called when it has been written, or with why it could not be. It is
    /// called on the typesetting thread.
    done: Box<dyn FnOnce(Result<(), String>) + Send>,
}

impl Export {
    /// Make the PDF and write it, and say how that went. An export that is
    /// waiting for a package says nothing yet, and is given back to be
    /// tried again when the package has arrived.
    fn attempt(self, engine: &Engine) -> Option<Export> {
        // Compiled apart from the pages being shown, which are left as they
        // are; what the two have in common is remembered by the compiler,
        // and is not done twice.
        let written = match engine.export(&self.path, self.text.clone()) {
            Err(Unset::Fetching(_)) => return Some(self),
            Err(Unset::Failed(why)) => Err(why),
            Ok(pdf) => std::fs::write(&self.file, pdf)
                .map_err(|e| format!("could not write {}: {e}", self.file.display())),
        };
        (self.done)(written);
        None
    }
}

struct Slot<T> {
    /// `None` while it is being made.
    value: Option<T>,
    used: u64,
}

#[derive(Default)]
struct Cache {
    tick: u64,
    pieces: HashMap<(Piece, Look), Slot<Outcome>>,
    pages: HashMap<(u128, u32), Slot<Arc<Picture>>>,
    previews: HashMap<String, Arc<Preview>>,
    /// The revision and cursor last sent off for each document.
    asked: HashMap<String, (u64, Option<usize>)>,
    /// Where what was last asked after was written, until that is taken.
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
    /// Tasks sent and not yet finished, and packages being fetched.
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

    /// Something has been set going that is not yet done.
    fn begin(&self) {
        *self.outstanding.lock().unwrap_or_else(|p| p.into_inner()) += 1;
    }

    /// So many things that were going are done.
    fn finish(&self, count: usize) {
        let mut outstanding = self.outstanding.lock().unwrap_or_else(|p| p.into_inner());
        *outstanding = outstanding.saturating_sub(count);
        if *outstanding == 0 {
            self.idle.notify_all();
        }
    }
}

/// Typesets on a thread of its own and remembers the results.
pub struct Renderer {
    state: Arc<State>,
    /// (Held here alone: the thread stops when this has gone.)
    tasks: Arc<Sender<Task>>,
    packages: Packages,
}

impl Renderer {
    /// `root` is the vault, the only place files are read from. `waker` is
    /// called, from another thread, each time something new is ready.
    /// Packages are looked for where the Typst command line keeps them; one
    /// that is not there is not fetched unless [`Self::set_fetching`] says
    /// that it may be.
    pub fn new(root: Option<&Path>, waker: impl Fn() + Send + Sync + 'static) -> Self {
        Self::with_packages(root, Packages::system(), waker)
    }

    /// The same, with packages from wherever they are given as being.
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
        // A package being fetched is something asked for and not yet done,
        // until what was waiting for it has been typeset again. The thread
        // is told when a fetch is over; by way of what is held here, so
        // that a fetch does not keep the thread going when this has gone.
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
            // The thread is gone; nothing will come of this.
            self.state.finish(1);
            // (Whoever is waiting to hear of a PDF is told so.)
            if let Task::Export(export) = task {
                (export.done)(Err("typesetting has stopped".to_owned()));
            }
        }
    }

    /// Say whether a package that is not on the machine is fetched from the
    /// registry. When that changes, what could not be typeset is tried
    /// again: it may have been for want of a package.
    pub fn set_fetching(&self, on: bool) {
        if !self.packages.set_fetching(on) {
            return;
        }
        // (Where nothing has been asked for, there is nothing to try again,
        // and no reason to set the compiler up.)
        let cache = self.state.cache();
        let nothing = cache.pieces.is_empty() && cache.asked.is_empty();
        drop(cache);
        if !nothing {
            self.send(Task::Again);
        }
    }

    /// A package that is being fetched at present, by name, if any is: to
    /// say so while whatever wanted it waits.
    pub fn fetching(&self) -> Option<String> {
        self.packages.fetching()
    }

    /// The picture of a piece, if it is ready. If it has not been asked for
    /// before, it is now.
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

    /// Keep the preview of a `.typ` note up to date: say what revision its
    /// text is at and where in it (as a byte offset) the cursor is. `text`
    /// is called only if that revision has not been seen.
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

    /// The preview of a document, once it has been compiled.
    pub fn preview(&self, path: &str) -> Option<Arc<Preview>> {
        self.state.cache().previews.get(path).cloned()
    }

    /// The picture of one page of a document's preview, if it is ready.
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

    /// Stop keeping a document's preview, when its note is closed.
    pub fn forget(&self, path: &str) {
        let mut cache = self.state.cache();
        cache.asked.remove(path);
        cache.previews.remove(path);
        drop(cache);
        self.send(Task::Forget(path.to_owned()));
    }

    /// Write the PDF of a `.typ` note to `file`: the note at `path` in the
    /// vault, as its `text` is. `done` is called, on another thread, when
    /// the file has been written; or with why it could not be, which for a
    /// text with errors is the first of them. A text that imports a package
    /// that is being fetched is exported when the package has arrived.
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

    /// Ask where in the text of a document what is at a point of one of its
    /// pages was written: a click on the page, to go to the source. `page`
    /// counts from nothing, and the point is in the page's own points, from
    /// its top left corner. The answer is not waited for: it is there to
    /// be taken ([`Self::take_written`]) once it is found, and the waker is
    /// called. Where nothing of the document's own text is at the point,
    /// there is never an answer.
    pub fn find_written(&self, path: &str, page: usize, x_pt: f32, y_pt: f32) {
        // (An answer nobody took is not the answer to this.)
        self.state.cache().written = None;
        self.send(Task::Written {
            path: path.to_owned(),
            page,
            x_pt,
            y_pt,
        });
    }

    /// Where what was last asked after was written, if that has been found:
    /// once.
    pub fn take_written(&self) -> Option<Written> {
        self.state.cache().written.take()
    }

    /// Goes up each time something new is ready.
    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    /// Wait until everything asked for so far is done, and every package
    /// that was sent for has arrived or will not. Returns false if that
    /// took longer than `limit`.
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
    // Nothing is set up until there is something to typeset: many notes
    // have no math in them at all.
    let Ok(mut next) = inbox.recv() else { return };
    let engine = Engine::with_packages(root.as_deref(), packages);
    let mut documents: HashMap<String, Document<'_>> = HashMap::new();
    // PDFs that were asked for and are waiting for a package.
    let mut exports: Vec<Export> = Vec::new();

    loop {
        let first = next;
        // Take everything that is waiting, so that a document typed into
        // quickly is compiled once for its newest text, not once per key.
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
                    // Only if the page is still what was asked for.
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
                    // On the pages as they were last compiled, which are
                    // the ones that were pointed at.
                    let found = documents
                        .get(&path)
                        .and_then(|document| document.written_at(page, x_pt, y_pt));
                    if let Some(byte) = found {
                        state.cache().written = Some(Written { path, byte });
                    }
                }
                again @ (Task::Fetched | Task::Again) => {
                    // After a fetch, what was waiting for a package; when
                    // fetching is switched over, what failed as well.
                    let failed = matches!(again, Task::Again);
                    // A piece is let go, and typeset when whoever shows it
                    // asks for it again.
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
            // Whoever was asking has gone.
            Err(_) => break,
        }
    }
    for export in exports {
        (export.done)(Err("typesetting has stopped".to_owned()));
    }
}

/// Say what a document now is: its pages, what the compiler had to say of
/// the text at `revision`, and where the cursor's text is.
fn publish(
    state: &State,
    path: &str,
    document: &Document<'_>,
    revision: u64,
    cursor: Option<usize>,
    mut problems: Vec<Problem>,
) {
    let fetching = document.fetching().to_vec();
    // An error for want of a package that is on its way is no fault of the
    // text: it is said that the package is being fetched, and no more.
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

/// Drop the least recently used finished entries beyond `most`.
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
