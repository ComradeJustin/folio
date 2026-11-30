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

use crate::engine::{Document, Engine, Look, Piece, Place};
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
}

impl Preview {
    /// Whether the text as it is now has errors, so that the pages shown are
    /// those of an earlier version.
    pub fn is_stale(&self) -> bool {
        self.problems.iter().any(|problem| !problem.warning)
    }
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
    /// Write the PDF of a document, as its text is given, to a file; and
    /// say how that went.
    Export {
        path: String,
        text: String,
        file: PathBuf,
        done: Done,
    },
}

/// What is called when a PDF has been written, or could not be: with why
/// not. It is called on the typesetting thread.
type Done = Box<dyn FnOnce(Result<(), String>) + Send>;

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
}

impl Cache {
    fn touch(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }
}

struct State {
    cache: Mutex<Cache>,
    /// Tasks sent and not yet finished.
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
}

/// Typesets on a thread of its own and remembers the results.
pub struct Renderer {
    state: Arc<State>,
    tasks: Sender<Task>,
}

impl Renderer {
    /// `root` is the vault, the only place files are read from. `waker` is
    /// called, from another thread, each time something new is ready.
    pub fn new(root: Option<&Path>, waker: impl Fn() + Send + Sync + 'static) -> Self {
        let state = Arc::new(State {
            cache: Mutex::default(),
            outstanding: Mutex::new(0),
            idle: Condvar::new(),
            generation: AtomicU64::new(0),
            waker: Box::new(waker),
        });
        let (tasks, inbox) = channel();
        let root = root.map(Path::to_path_buf);
        let worker = state.clone();
        std::thread::Builder::new()
            .name("typst".to_owned())
            .spawn(move || work(root, inbox, worker))
            .expect("could not start the typesetting thread");
        Renderer { state, tasks }
    }

    fn send(&self, task: Task) {
        *self
            .state
            .outstanding
            .lock()
            .unwrap_or_else(|p| p.into_inner()) += 1;
        if let Err(SendError(task)) = self.tasks.send(task) {
            // The thread is gone; nothing will come of this.
            *self
                .state
                .outstanding
                .lock()
                .unwrap_or_else(|p| p.into_inner()) -= 1;
            // (Whoever is waiting to hear of a PDF is told so.)
            if let Task::Export { done, .. } = task {
                done(Err("typesetting has stopped".to_owned()));
            }
        }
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
    /// text with errors is the first of them.
    pub fn export(
        &self,
        path: &str,
        text: String,
        file: PathBuf,
        done: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        self.send(Task::Export {
            path: path.to_owned(),
            text,
            file,
            done: Box::new(done),
        });
    }

    /// Goes up each time something new is ready.
    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    /// Wait until everything asked for so far is done. Returns false if that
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

fn work(root: Option<PathBuf>, inbox: Receiver<Task>, state: Arc<State>) {
    // Nothing is set up until there is something to typeset: many notes
    // have no math in them at all.
    let Ok(mut next) = inbox.recv() else { return };
    let engine = Engine::new(root.as_deref());
    let mut documents: HashMap<String, Document<'_>> = HashMap::new();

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
                    let outcome = match engine.picture(&piece, &look) {
                        Ok(picture) => Outcome::Picture(Arc::new(picture)),
                        Err(why) => Outcome::Failed(why.into()),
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
                    };
                    state.cache().previews.insert(path, Arc::new(preview));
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
                Task::Export {
                    path,
                    text,
                    file,
                    done,
                } => {
                    // Compiled apart from the pages being shown, which are
                    // left as they are; what the two have in common is
                    // remembered by the compiler, and is not done twice.
                    let written = engine.pdf(&path, text).and_then(|pdf| {
                        std::fs::write(&file, pdf)
                            .map_err(|e| format!("could not write {}: {e}", file.display()))
                    });
                    done(written);
                    typst::comemo::evict(30);
                }
            }
            state.generation.fetch_add(1, Ordering::AcqRel);
            (state.waker)();
        }

        let mut outstanding = state.outstanding.lock().unwrap_or_else(|p| p.into_inner());
        *outstanding = outstanding.saturating_sub(count);
        if *outstanding == 0 {
            state.idle.notify_all();
        }
        drop(outstanding);

        match inbox.recv() {
            Ok(task) => next = task,
            // Whoever was asking has gone.
            Err(_) => break,
        }
    }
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
