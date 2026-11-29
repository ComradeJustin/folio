use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use folio_core::{
    Anchor, Backlink, DocId, NotePath, NoteSummary, SearchHit,
    links::{Resolver, default_path},
    structure::{Heading, front_matter_value, headings},
};
use folio_editor::{
    Clipboard, Editor, Key, KeyPress, Keymap, LabelChange, Mode, Request, Scroll, parse_keys,
};
use folio_ipc::Note;
use tokio::task::JoinHandle;

use crate::{
    assist::{self, Suggestion, Typing},
    attach,
    commands::{COMMANDS, Command, Menu},
    markdown,
    picker::{Action, Item, Picker, PickerKind},
    presets, run,
    session::Session,
    settings::{Numbers, Settings},
    spell::{self, Speller},
};

/// Most search results a picker asks for.
const SEARCH_LIMIT: u32 = 200;

/// Where quick captures go.
const INBOX: &str = "inbox.md";

/// How old the side panel's view of the vault may get before it is fetched
/// again.
const PANEL_REFRESH: Duration = Duration::from_secs(2);

pub struct Options {
    /// Name recorded in note history for edits made here.
    pub actor: String,
    pub keymap: Keymap,
    /// Called from other threads when something has arrived (an edit from
    /// another writer, search results) and [`Workspace::pump`] should run.
    pub waker: Arc<dyn Fn() + Send + Sync>,
    /// Makes the clipboard each editor uses, if the frontend has one.
    pub clipboard: Option<ClipboardFactory>,
}

/// Makes a clipboard handle for a note; `None` if the system has none to
/// offer. It is told the vault and the note's path in it, so that a picture
/// on the clipboard can be saved there and pasted as a link to it.
pub type ClipboardFactory = Box<dyn Fn(&Path, &str) -> Option<Box<dyn Clipboard>>>;

/// Whether to keep running after an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

/// Something shown over the editor that takes the keys while it is up.
pub enum Overlay {
    None,
    /// The Space menu.
    Menu(Menu),
    Picker(Picker),
    /// A single line to type into.
    Input(InputBox),
}

pub struct InputBox {
    pub title: String,
    pub text: String,
    purpose: Purpose,
}

enum Purpose {
    Capture,
    /// Name a new note, which starts from this preset.
    NewNote {
        preset: String,
    },
    /// Say where a note moves to.
    Rename {
        path: String,
    },
}

/// One open note.
pub struct Tab {
    pub path: String,
    pub editor: Editor,
    /// First line on screen. Kept here so each tab remembers its place; the
    /// frontend reads and writes it.
    pub scroll_top: usize,
    note: Note,
    watcher: JoinHandle<()>,
    told_removed: bool,
    /// The note's Python, which the blocks run in it share.
    python: run::Session,
    /// The code that is running, if any is.
    running: Option<Running>,
    /// Labels and headings read from the text, and the revision of the text
    /// they were read from.
    labels: Vec<String>,
    outline: Vec<Heading>,
    typst_math: bool,
    derived_at: Option<u64>,
}

/// What could be typed next, offered while typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub items: Vec<Suggestion>,
    pub selected: usize,
    /// The line being typed on, and the column where what the suggestions
    /// would replace starts.
    pub line: usize,
    pub start: usize,
}

/// What the vault has that can be suggested: its notes, each with a line
/// about it, and its labels.
#[derive(Default)]
struct Known {
    notes: Vec<(String, String)>,
    labels: Vec<String>,
    read: Option<Instant>,
}

/// A code block being run.
struct Running {
    /// Which run this is, to tell its result from an earlier one's.
    id: u64,
    /// Where the block's opening line is, wherever that moves to meanwhile.
    anchor: Anchor,
    language: String,
    /// For stopping it.
    handle: run::Handle,
    /// The blocks to run after it, when a whole note is being run.
    queue: VecDeque<Anchor>,
}

/// A run that has finished: the note it was in, which run, and how it went.
type RunResult = (DocId, u64, run::Outcome);

/// What the side panel shows about the vault around the current note. The
/// note's own outline and labels come with the [`View`].
#[derive(Default)]
pub struct Panel {
    pub backlinks: Vec<Backlink>,
    pub notes: Vec<NoteSummary>,
    fetched_for: Option<DocId>,
    fetched_at: Option<Instant>,
    fetching: bool,
}

impl Panel {
    /// Whether the vault has been asked and has yet to answer.
    pub fn is_loading(&self) -> bool {
        self.fetching
    }
}

/// A place to come back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Location {
    doc: DocId,
    pos: usize,
}

/// What a frontend draws: the pieces of the workspace, borrowed apart so
/// that the active editor can be laid out while the rest is read.
pub struct View<'a> {
    /// A short name for each tab.
    pub tabs: Vec<String>,
    pub active: usize,
    /// The active note's path.
    pub path: &'a str,
    pub editor: &'a mut Editor,
    pub scroll_top: &'a mut usize,
    /// The active note's labels and headings.
    pub labels: &'a [String],
    pub outline: &'a [Heading],
    pub overlay: &'a Overlay,
    /// The side panel, if it is showing.
    pub panel: Option<&'a Panel>,
    /// Whether Markdown is shown rendered, with its markup hidden, or as
    /// source.
    pub rendered: bool,
    /// Whether math in this note is written as Typst (its front matter says
    /// `math: typst`) rather than as LaTeX.
    pub typst_math: bool,
    /// Whether a Typst note is shown with its typeset pages beside it.
    pub preview: bool,
    /// Whether lines are numbered down the side, and how.
    pub numbers: Numbers,
    /// The language of the code that is running in this note, if any is.
    pub running: Option<&'a str>,
    /// What to check spelling with, when that is on and the dictionary has
    /// been read.
    pub spelling: Option<&'a Speller>,
    /// What could be typed next, when there is something to suggest.
    pub completion: Option<&'a Completion>,
    /// The typeface to show the note in (nothing for the one that comes
    /// with the program), and the size of its text.
    pub font: &'a str,
    pub font_size: f32,
    pub connected: bool,
}

/// Search results on their way back from the daemon, tagged with the search
/// they answer.
type SearchResults = (u64, Vec<SearchHit>);

/// What the side panel asked the daemon for, tagged with the note it was
/// asked about.
type Surroundings = (DocId, Vec<Backlink>, Vec<NoteSummary>);

/// The application without a screen: open notes in tabs, and the menus and
/// navigation around them.
pub struct Workspace {
    session: Session,
    options: Options,
    tabs: Vec<Tab>,
    active: usize,
    overlay: Overlay,
    panel: Option<Panel>,
    settings: Settings,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// A change of view the editor asked for, until the frontend takes it.
    scroll: Option<Scroll>,
    search_results: (Sender<SearchResults>, Receiver<SearchResults>),
    search_generation: u64,
    surroundings: (Sender<Surroundings>, Receiver<Surroundings>),
    runs: (Sender<RunResult>, Receiver<RunResult>),
    next_run: u64,
    /// The spelling dictionary with this vault's own words, once read; and
    /// whether the dictionary is in memory yet, which another thread sees to.
    speller: Option<Speller>,
    dictionary: Arc<AtomicBool>,
    completion: Option<Completion>,
    /// Where suggestions were last waved away, so that they stay away until
    /// something else is being typed.
    dismissed: Option<(usize, usize)>,
    known: Known,
    /// The typefaces the frontend can show notes in.
    fonts: Vec<String>,
}

impl Workspace {
    /// Start a session on a vault with one note open.
    pub fn open(session: Session, first_note: &str, options: Options) -> anyhow::Result<Workspace> {
        let mut workspace = Workspace {
            session,
            options,
            tabs: Vec::new(),
            active: 0,
            overlay: Overlay::None,
            panel: None,
            settings: Settings::default(),
            back: Vec::new(),
            forward: Vec::new(),
            scroll: None,
            search_results: channel(),
            search_generation: 0,
            surroundings: channel(),
            runs: channel(),
            next_run: 0,
            speller: None,
            dictionary: Arc::default(),
            completion: None,
            dismissed: None,
            known: Known::default(),
            fonts: Vec::new(),
        };
        // What was switched on and off the last time this vault was open.
        workspace.settings = Settings::load(workspace.session.root());
        if workspace.settings.panel {
            workspace.panel = Some(Panel::default());
        }
        if workspace.settings.spelling {
            workspace.read_dictionary();
        }
        let template = workspace.template_for(first_note, None);
        let (note, created) = workspace.session.open(first_note, template)?;
        let mut tab = workspace.new_tab(note);
        if created {
            tab.editor.start_typing_at_end();
        }
        workspace.tabs.push(tab);
        Ok(workspace)
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> usize {
        self.active
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    pub fn panel(&self) -> Option<&Panel> {
        self.panel.as_ref()
    }

    /// Everything a frontend needs to draw a frame.
    pub fn view(&mut self) -> View<'_> {
        self.refresh_derived();
        self.speller();
        let tabs = self.tabs.iter().map(|tab| tab_label(&tab.path)).collect();
        let connected = self.session.is_connected();
        let tab = &mut self.tabs[self.active];
        View {
            tabs,
            active: self.active,
            path: &tab.path,
            editor: &mut tab.editor,
            scroll_top: &mut tab.scroll_top,
            labels: &tab.labels,
            outline: &tab.outline,
            overlay: &self.overlay,
            panel: self.panel.as_ref(),
            rendered: self.settings.rendered,
            typst_math: tab.typst_math,
            preview: self.settings.preview,
            numbers: self.settings.numbers,
            running: tab
                .running
                .as_ref()
                .map(|running| running.language.as_str()),
            spelling: self.speller.as_ref().filter(|_| self.settings.spelling),
            completion: self.completion.as_ref(),
            font: &self.settings.font,
            font_size: self.settings.font_size as f32,
            connected,
        }
    }

    /// Read the active note's labels and headings again if its text changed.
    fn refresh_derived(&mut self) {
        let tab = &mut self.tabs[self.active];
        let revision = tab.editor.revision();
        if tab.derived_at != Some(revision) {
            let text = tab.editor.text();
            // In a Typst note a `#word` is code, not a label.
            tab.labels = match tab.path.ends_with(".typ") {
                true => Vec::new(),
                false => tab.editor.labels(),
            };
            tab.outline = headings(&text, tab.path.ends_with(".typ"));
            tab.typst_math = front_matter_value(&text, "math")
                .is_some_and(|value| value.eq_ignore_ascii_case("typst"));
            tab.derived_at = Some(revision);
        }
    }

    /// A change of view the editor asked for (`zz`, Ctrl-E, ...), once.
    pub fn take_scroll(&mut self) -> Option<Scroll> {
        self.scroll.take()
    }

    // ---- input ---------------------------------------------------------

    pub fn key(&mut self, press: KeyPress) -> Flow {
        // Act on the latest text, not on what it was before others edited.
        self.pump();
        let flow = match self.overlay {
            Overlay::Menu(_) => self.menu_key(press),
            Overlay::Picker(_) => self.picker_key(press),
            Overlay::Input(_) => self.input_key(press),
            Overlay::None => match self.completion_key(press) {
                Some(flow) => flow,
                None => {
                    let request = self.tab_mut().editor.key(press);
                    self.after_editor(request)
                }
            },
        };
        self.refresh_completion();
        self.refresh_panel();
        flow
    }

    /// Type keys given in Vim notation; stops early if one of them quits.
    pub fn feed(&mut self, notation: &str) -> Flow {
        for press in parse_keys(notation) {
            if self.key(press) == Flow::Quit {
                return Flow::Quit;
            }
        }
        Flow::Continue
    }

    /// Text that arrives whole: an input method's committed text, or a paste.
    pub fn text_input(&mut self, text: &str) {
        self.pump();
        let clean = || text.chars().filter(|c| !c.is_control());
        match &mut self.overlay {
            Overlay::Picker(picker) => {
                picker.query.extend(clean());
                self.picker_changed();
            }
            Overlay::Input(input) => input.text.extend(clean()),
            Overlay::Menu(_) => {}
            Overlay::None => {
                self.tab_mut().editor.insert_text(text);
                self.after_editor(None);
                self.refresh_completion();
            }
        }
    }

    /// A click: on a text position, or somewhere else. It dismisses a menu
    /// or picker if one is up, and otherwise puts the cursor at the position.
    pub fn click(&mut self, pos: Option<usize>) {
        self.pump();
        if !matches!(self.overlay, Overlay::None) {
            self.overlay = Overlay::None;
        } else if let Some(pos) = pos {
            self.tab_mut().editor.set_cursor(pos);
        }
    }

    /// The mouse, dragged with its button down from one place in the text
    /// to another: what is between is selected.
    pub fn drag(&mut self, from: usize, to: usize) {
        self.pump();
        if matches!(self.overlay, Overlay::None) {
            self.tab_mut().editor.select(from, to);
            self.refresh_completion();
        }
    }

    /// A second click on the same place selects the word there, and a third
    /// the line.
    pub fn click_again(&mut self, pos: usize, clicks: u32) {
        self.pump();
        if !matches!(self.overlay, Overlay::None) {
            return;
        }
        let editor = &mut self.tab_mut().editor;
        match clicks {
            2 => editor.select_word(pos),
            _ => editor.select_line(pos),
        }
        self.refresh_completion();
    }

    /// Go to a line of the current note, as choosing a heading does.
    pub fn goto_line(&mut self, line: usize) {
        self.pump();
        self.overlay = Overlay::None;
        self.remember_here();
        self.place_cursor(|editor| editor.jump_to(line, 0));
        self.scroll = Some(Scroll::Top);
    }

    /// Show a note, as choosing it in a list does.
    pub fn open_path(&mut self, path: &str, at: Option<(usize, usize)>) {
        self.pump();
        self.overlay = Overlay::None;
        self.remember_here();
        self.open_note(path, at);
        self.refresh_panel();
    }

    /// Tick or untick the checkbox on a line, as clicking it does. The
    /// cursor stays where it was: ticking a box is not a reason to start
    /// editing its line.
    pub fn toggle_checkbox_at(&mut self, pos: usize) {
        self.pump();
        let cursor = self.tab().editor.cursor();
        self.tab_mut().editor.set_cursor(pos);
        self.run(Command::ToggleCheckbox);
        self.tab_mut().editor.set_cursor(cursor);
    }

    /// Whether code is running in the note being shown.
    pub fn is_running(&self) -> bool {
        self.tab().running.is_some()
    }

    /// Run the code block at an anchor in a tab's note, and after it the
    /// blocks in `queue`.
    fn start_run(&mut self, index: usize, anchor: Anchor, queue: VecDeque<Anchor>) {
        if self.tabs[index].running.is_some() {
            return self.message("Code is still running here; Space k stops it");
        }
        let tab = &self.tabs[index];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let block = tab.editor.resolve(&anchor).and_then(|pos| {
            run::block_at(
                &lines,
                tab.editor
                    .rope()
                    .char_to_line(pos.min(tab.editor.rope().len_chars())),
            )
        });
        let Some(block) = block else {
            return self.message("There is no code block here");
        };
        let Some(runner) = run::runner_for(&block.language, &self.settings.run) else {
            return self.message(match block.language.as_str() {
                "" => "This block does not say what language it is".to_owned(),
                language => format!("Nothing here runs {language}"),
            });
        };
        // The block is found again by its first line when the run is over.
        let Some(anchor) = tab
            .editor
            .anchor(folio_editor::line_start(tab.editor.rope(), block.open))
        else {
            return;
        };
        let folder = match tab.path.rsplit_once('/') {
            Some((folder, _)) => self.session.root().join(folder),
            None => self.session.root().to_path_buf(),
        };
        let job = run::Job {
            language: block.language.clone(),
            code: block.code,
            runner,
            folder,
        };
        let (id, doc) = (self.next_run, tab.note.id());
        self.next_run += 1;
        let handle = run::Handle::default();
        let (session, stopper) = (tab.python.clone(), handle.clone());
        let (results, waker) = (self.runs.0.clone(), self.options.waker.clone());
        std::thread::spawn(move || {
            let outcome = run::execute(&job, &session, &stopper);
            let _ = results.send((doc, id, outcome));
            waker();
        });
        self.tabs[index].running = Some(Running {
            id,
            anchor,
            language: block.language,
            handle,
            queue,
        });
    }

    /// Write what a finished run printed under its block, and go on to the
    /// next block if a whole note is being run.
    fn finish_run(&mut self, doc: DocId, id: u64, outcome: run::Outcome) {
        let found = self.tabs.iter().position(|tab| {
            tab.note.id() == doc && tab.running.as_ref().is_some_and(|running| running.id == id)
        });
        let Some(index) = found else { return };
        let Some(mut running) = self.tabs[index].running.take() else {
            return;
        };
        let root = self.session.root().to_path_buf();
        let tab = &mut self.tabs[index];

        // Pictures go into the vault; the note links to them.
        let mut pictures = Vec::new();
        for (extension, bytes) in &outcome.pictures {
            match attach::save_asset(&root, "run", extension, bytes) {
                Ok(saved) => pictures.push(attach::relative(&tab.path, &saved)),
                Err(e) => tracing::warn!("could not save a picture a run made: {e}"),
            }
        }
        let written = run::output_text(&outcome.text, &pictures);

        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let rope = tab.editor.rope();
        let block = tab
            .editor
            .resolve(&running.anchor)
            .and_then(|pos| run::block_at(&lines, rope.char_to_line(pos.min(rope.len_chars()))));
        if let Some(block) = block {
            // From the end of the line before the old output to the end of
            // its last line; or, with no old output, the end of the block.
            let end_of = |line: usize| folio_editor::line_end(rope, line);
            let (start, end) = match block.output {
                Some((first, last)) => (end_of(first - 1), end_of(last)),
                None => (end_of(block.close), end_of(block.close)),
            };
            let replacement = if written.is_empty() {
                String::new()
            } else {
                format!("\n{written}")
            };
            tab.editor.replace_range(start, end, &replacement);
            for update in tab.editor.take_updates() {
                tab.note.push_update(update);
            }
            if tab.editor.take_needs_sync() {
                tab.note.request_sync();
            }
        }

        let seconds = outcome.took.as_secs_f32();
        let took = if seconds < 10.0 {
            format!("{seconds:.1}s")
        } else {
            format!("{seconds:.0}s")
        };
        let language = &running.language;
        tab.editor
            .set_message(match (outcome.ok, written.is_empty()) {
                (true, false) => format!("Ran {language} in {took}"),
                (true, true) => format!("Ran {language} in {took}; it printed nothing"),
                (false, _) => format!("{language} did not finish cleanly ({took})"),
            });
        // A block that failed stops a run of the whole note.
        if outcome.ok
            && let Some(next) = running.queue.pop_front()
        {
            self.start_run(index, next, std::mem::take(&mut running.queue));
        }
    }

    /// Read the spelling dictionary into memory, off to one side: it takes
    /// a moment, and nothing should wait for it.
    fn read_dictionary(&self) {
        let (ready, waker) = (self.dictionary.clone(), self.options.waker.clone());
        std::thread::spawn(move || {
            spell::warm_up();
            ready.store(true, Ordering::Release);
            waker();
        });
    }

    /// What to check spelling with, if that is on and ready.
    fn speller(&mut self) -> Option<&mut Speller> {
        if !self.settings.spelling {
            return None;
        }
        if self.speller.is_none() && self.dictionary.load(Ordering::Acquire) {
            self.speller = Some(Speller::open(self.session.root()));
        }
        self.speller.as_mut()
    }

    /// Why spelling cannot be helped with just now.
    fn no_speller(&mut self) {
        self.message(if self.settings.spelling {
            "The dictionary is still being read"
        } else {
            "Spell check is off; Space z turns it on"
        });
    }

    /// The misspelled word the cursor is in: where it is in the note, in
    /// characters, and what it is.
    fn misspelling_here(&mut self) -> Option<(usize, usize, String)> {
        let editor = &self.tabs[self.active].editor;
        let (line, column) = editor.line_col();
        let text = editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let source = lines.get(line).copied().unwrap_or("");
        let start = folio_editor::line_start(editor.rope(), line);
        let speller = self.speller.as_ref()?;
        let word = speller.misspelling_at(source, spell::block_before(&lines, line), column)?;
        let written: String = source.chars().skip(word.start).take(word.len()).collect();
        Some((start + word.start, start + word.end, written))
    }

    /// `z=`: other spellings of the word under the cursor, to choose from.
    fn suggest_spelling(&mut self) {
        if self.speller().is_none() {
            return self.no_speller();
        }
        let Some((start, end, word)) = self.misspelling_here() else {
            return self.message("Nothing here is misspelled");
        };
        let suggestions = self
            .speller
            .as_ref()
            .map(|speller| speller.suggest(&word))
            .unwrap_or_default();
        if suggestions.is_empty() {
            return self.message(format!("No other spelling of \"{word}\" comes to mind"));
        }
        let items = suggestions
            .into_iter()
            .map(|text| Item::new(text.clone(), "", Action::Replace { start, end, text }))
            .collect();
        self.overlay = Overlay::Picker(Picker::new(PickerKind::Spelling, items));
    }

    /// `zg`: the word under the cursor is fine, here and from now on.
    fn accept_word(&mut self) {
        if self.speller().is_none() {
            return self.no_speller();
        }
        let Some((_, _, word)) = self.misspelling_here() else {
            return self.message("Nothing here is misspelled");
        };
        let saved = self.speller.as_mut().map(|speller| speller.accept(&word));
        self.message(match saved {
            Some(Err(e)) => format!("Could not keep \"{word}\": {e}"),
            _ => format!("\"{word}\" is a word in this vault now"),
        });
    }

    /// `]s` and `[s`: the next misspelled word, or the one before.
    fn go_to_misspelling(&mut self, forward: bool) {
        if self.speller().is_none() {
            return self.no_speller();
        }
        let editor = &self.tabs[self.active].editor;
        let text = editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let found = self
            .speller
            .as_ref()
            .and_then(|speller| speller.next_misspelling(&lines, editor.line_col(), forward));
        match found {
            Some((line, columns)) => {
                self.tab_mut().editor.jump_to(line, columns.start);
                self.after_editor(None);
            }
            None => self.message("Nothing is misspelled"),
        }
    }

    /// A key while suggestions are showing: one that chooses among them is
    /// taken here, and any other goes on to the editor as usual.
    fn completion_key(&mut self, press: KeyPress) -> Option<Flow> {
        let completion = self.completion.as_mut()?;
        let count = completion.items.len();
        match (press.key, press.ctrl) {
            (Key::Tab, false) if !press.shift => {
                let Completion {
                    items,
                    selected,
                    line,
                    start,
                } = self.completion.take()?;
                let chosen = &items[selected];
                let editor = &mut self.tab_mut().editor;
                let from = folio_editor::line_start(editor.rope(), line) + start;
                editor.put(from, &chosen.insert, chosen.back);
                self.after_editor(None);
            }
            (Key::Char('y'), true) => return self.completion_key(KeyPress::plain(Key::Tab)),
            (Key::Down, false) | (Key::Char('n'), true) => {
                completion.selected = (completion.selected + 1) % count
            }
            (Key::Up, false) | (Key::Char('p'), true) => {
                completion.selected = (completion.selected + count - 1) % count
            }
            (Key::Esc, _) => {
                // Away until something else is being typed; the key still
                // does what it does.
                self.dismissed = Some((completion.line, completion.start));
                self.completion = None;
                return None;
            }
            _ => return None,
        }
        Some(Flow::Continue)
    }

    /// Work out again what could be typed next, after something was.
    fn refresh_completion(&mut self) {
        let before = self.completion.take();
        if !self.settings.suggestions || !matches!(self.overlay, Overlay::None) {
            return;
        }
        let tab = &self.tabs[self.active];
        let editor = &tab.editor;
        let typing = editor.keymap() == Keymap::Plain || editor.mode() == Mode::Insert;
        if !typing || editor.prompt().is_some() || tab.path.ends_with(".typ") {
            // Having stopped typing, what was waved away may come back.
            self.dismissed = None;
            return;
        }
        let rope = editor.rope();
        let (line, column) = editor.line_col();
        let start = folio_editor::line_start(rope, line);
        let written: String = rope.slice(start..start + column).to_string();
        // Whether the line is in a block of math or of code matters only
        // if something on it could be the start of a suggestion.
        let block = if written.contains(['\\', '[', '#', '`']) {
            let mut block = markdown::Block::default();
            for above in 0..line {
                let text = rope.slice(
                    folio_editor::line_start(rope, above)..folio_editor::line_end(rope, above),
                );
                markdown::skip_line(&text.to_string(), &mut block);
            }
            block
        } else {
            markdown::Block::default()
        };
        if block.in_code() {
            return;
        }
        let Some((at, typing)) = assist::typing(&written, block.in_math()) else {
            self.dismissed = None;
            return;
        };
        if self.dismissed == Some((line, at)) {
            return;
        }
        self.dismissed = None;
        let closed = rope
            .slice(start + column..folio_editor::line_end(rope, line))
            .to_string()
            .starts_with("]]");
        let items = match typing {
            Typing::Command(typed) => assist::commands(&typed),
            Typing::Language(typed) => assist::languages(&typed),
            Typing::Link(typed) => {
                self.read_known();
                assist::links(&typed, &self.known.notes, closed)
            }
            Typing::Label(typed) => {
                self.read_known();
                assist::labels(&typed, &self.known.labels)
            }
        };
        if items.is_empty() {
            return;
        }
        // The same suggestions keep the place that had been moved to.
        let selected = before
            .filter(|before| before.items == items)
            .map_or(0, |before| before.selected);
        self.completion = Some(Completion {
            items,
            selected,
            line,
            start: at,
        });
    }

    /// Find out what notes and labels the vault has, unless that was done a
    /// moment ago.
    fn read_known(&mut self) {
        if self
            .known
            .read
            .is_some_and(|read| read.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        let Ok(notes) = self.session.overview() else {
            return;
        };
        let mut labels: Vec<String> = Vec::new();
        for label in notes.iter().flat_map(|note| &note.labels) {
            if !labels.iter().any(|known| known.eq_ignore_ascii_case(label)) {
                labels.push(label.clone());
            }
        }
        labels.sort_unstable();
        let about = |note: &NoteSummary| match (note.title.as_deref(), note.path.parent()) {
            (Some(title), _) if title != note.path.stem() => title.to_owned(),
            (_, folder) => folder.to_owned(),
        };
        self.known = Known {
            notes: notes
                .iter()
                .map(|note| (note.path.stem().to_owned(), about(note)))
                .collect(),
            labels,
            read: Some(Instant::now()),
        };
    }

    /// What is switched on and off.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Keep the settings for the next session. Failing to is not worth
    /// interrupting anyone for: the setting still holds for this one.
    fn save_settings(&self) {
        if let Err(e) = self.settings.save(self.session.root()) {
            tracing::warn!("could not save settings: {e}");
        }
    }

    /// A file dropped on the window: a picture is linked from the note where
    /// the cursor is (and copied into the vault if it is not in it), a note
    /// of this vault is opened.
    pub fn drop_file(&mut self, file: &Path) {
        self.pump();
        self.overlay = Overlay::None;
        let root = self.session.root().to_path_buf();
        if attach::is_image(file) {
            match attach::import_file(&root, file) {
                Ok(target) => {
                    let link = attach::image_link(&self.tab().path, &target, "");
                    self.insert_line(&link);
                }
                Err(e) => self.message(format!("Could not bring in {}: {e}", file.display())),
            }
            return;
        }
        let note = attach::import_path(&root, file).filter(|path| NotePath::parse(path).is_ok());
        match note {
            Some(path) => {
                self.remember_here();
                self.open_note(&path, None);
                self.refresh_panel();
            }
            None => self.message("Only pictures, and notes of this vault, can be dropped here"),
        }
    }

    /// Put text on a line of its own at the cursor: on the cursor's line if
    /// that is empty, and otherwise on a new line below it.
    fn insert_line(&mut self, text: &str) {
        let editor = &mut self.tab_mut().editor;
        let rope = editor.rope();
        let line = editor.line_col().0;
        let (start, end) = (
            folio_editor::line_start(rope, line),
            folio_editor::line_end(rope, line),
        );
        let blank = rope.slice(start..end).chars().all(char::is_whitespace);
        if blank {
            editor.replace_range(start, end, text);
        } else {
            editor.replace_range(end, end, &format!("\n{text}"));
        }
        self.after_editor(None);
    }

    /// Take in what has arrived since the last call: edits from other
    /// writers, for every open note; search results; and news of the vault
    /// for the side panel.
    pub fn pump(&mut self) {
        for tab in &mut self.tabs {
            let updates = tab.note.take_remote_updates();
            if !updates.is_empty() {
                tab.editor.apply_remote(&updates);
                if tab.editor.take_needs_sync() {
                    tab.note.request_sync();
                }
            }
            if tab.note.is_removed() && !std::mem::replace(&mut tab.told_removed, true) {
                tab.editor.set_message("This note was deleted");
            }
            tab.path = tab.note.path();
        }
        while let Ok((generation, hits)) = self.search_results.1.try_recv() {
            if let Overlay::Picker(picker) = &mut self.overlay
                && picker.kind == PickerKind::Search
                && picker.generation == generation
            {
                picker.loading = false;
                picker.set_items(hits.into_iter().map(search_item).collect());
            }
        }
        while let Ok((doc, id, outcome)) = self.runs.1.try_recv() {
            self.finish_run(doc, id, outcome);
        }
        let current = self.tab().note.id();
        while let Ok((doc, backlinks, notes)) = self.surroundings.1.try_recv() {
            if let Some(panel) = self.panel.as_mut() {
                panel.fetching = false;
                if doc == current {
                    panel.backlinks = backlinks;
                    panel.notes = notes;
                    panel.fetched_for = Some(doc);
                    panel.fetched_at = Some(Instant::now());
                }
            }
        }
        self.refresh_panel();
    }

    pub fn shutdown(self) {
        for tab in &self.tabs {
            tab.watcher.abort();
        }
        self.session.shutdown();
    }

    // ---- after the editor has handled a key -------------------------------

    fn after_editor(&mut self, request: Option<Request>) -> Flow {
        let tab = &mut self.tabs[self.active];
        for update in tab.editor.take_updates() {
            tab.note.push_update(update);
        }
        if tab.editor.take_needs_sync() {
            tab.note.request_sync();
        }
        if let Some(from) = tab.editor.take_jump() {
            let doc = tab.note.id();
            self.remember(Location { doc, pos: from });
        }
        match request {
            None => Flow::Continue,
            Some(Request::Quit) => Flow::Quit,
            Some(Request::Close) => self.run(Command::CloseTab),
            Some(Request::Save) => self.run(Command::Save),
            Some(Request::Open(path)) => {
                self.remember_here();
                self.open_note(&path, None);
                Flow::Continue
            }
            Some(Request::NextTab) => self.run(Command::NextTab),
            Some(Request::PrevTab) => self.run(Command::PrevTab),
            Some(Request::GotoTab(number)) => {
                self.goto_tab(number);
                Flow::Continue
            }
            Some(Request::FollowLink) => self.run(Command::FollowLink),
            Some(Request::Back) => self.run(Command::Back),
            Some(Request::Forward) => self.run(Command::Forward),
            Some(Request::Leader) => {
                self.overlay = Overlay::Menu(Menu::new());
                Flow::Continue
            }
            Some(Request::FindNote) => self.run(Command::FindNote),
            Some(Request::SearchNotes) => self.run(Command::SearchNotes),
            Some(Request::Backlinks) => self.run(Command::Backlinks),
            Some(Request::Commands) => self.run(Command::AllCommands),
            Some(Request::Scroll(scroll)) => {
                self.scroll = Some(scroll);
                Flow::Continue
            }
            Some(Request::Spelling) => {
                self.suggest_spelling();
                Flow::Continue
            }
            Some(Request::GoodWord) => {
                self.accept_word();
                Flow::Continue
            }
            Some(Request::Misspelling { forward }) => {
                self.go_to_misspelling(forward);
                Flow::Continue
            }
        }
    }

    fn run(&mut self, command: Command) -> Flow {
        match command {
            Command::Quit => return Flow::Quit,
            Command::CloseTab => return self.close_tab(),
            Command::Save => {
                let message = match self.session.flush() {
                    Ok(()) => "Written to disk".to_owned(),
                    Err(e) => format!("Could not write: {e}"),
                };
                self.message(message);
            }
            Command::NextTab => self.active = (self.active + 1) % self.tabs.len(),
            Command::PrevTab => self.active = (self.active + self.tabs.len() - 1) % self.tabs.len(),
            Command::FollowLink => self.follow_link(),
            Command::Back => self.go_back(),
            Command::Forward => self.go_forward(),
            Command::ClearHighlight => self.tab_mut().editor.clear_highlight(),
            Command::ToggleCheckbox => {
                self.tab_mut().editor.toggle_checkbox();
                self.after_editor(None);
            }
            Command::RunBlock => {
                let editor = &self.tab().editor;
                let line = editor.line_col().0;
                match editor.anchor(folio_editor::line_start(editor.rope(), line)) {
                    Some(here) => self.start_run(self.active, here, VecDeque::new()),
                    None => self.message("There is no code block here"),
                }
            }
            Command::RunAll => {
                let editor = &self.tab().editor;
                let text = editor.text();
                let lines: Vec<&str> = text.lines().collect();
                let runnable = |block: &run::Block| {
                    run::runner_for(&block.language, &self.settings.run).is_some()
                };
                let mut queue: VecDeque<Anchor> = run::blocks(&lines)
                    .iter()
                    .filter(|block| runnable(block))
                    .filter_map(|block| {
                        editor.anchor(folio_editor::line_start(editor.rope(), block.open))
                    })
                    .collect();
                match queue.pop_front() {
                    Some(first) => self.start_run(self.active, first, queue),
                    None => self.message("There is no code here to run"),
                }
            }
            Command::StopRun => {
                let stopped = match self.tab_mut().running.as_mut() {
                    Some(running) => {
                        running.queue.clear();
                        running.handle.stop()
                    }
                    None => false,
                };
                self.message(if stopped {
                    "Stopped"
                } else {
                    "Nothing is running"
                });
            }
            Command::TogglePanel => {
                self.panel = match self.panel.take() {
                    Some(_) => None,
                    None => Some(Panel::default()),
                };
                self.settings.panel = self.panel.is_some();
                self.save_settings();
            }
            Command::ToggleRendered => {
                self.settings.rendered = !self.settings.rendered;
                self.save_settings();
                self.message(if self.settings.rendered {
                    "Showing Markdown rendered"
                } else {
                    "Showing Markdown source"
                });
            }
            Command::TogglePreview => {
                self.settings.preview = !self.settings.preview;
                self.save_settings();
                self.message(if self.settings.preview {
                    "Typst preview on"
                } else {
                    "Typst preview off"
                });
            }
            Command::ToggleSuggestions => {
                self.settings.suggestions = !self.settings.suggestions;
                self.save_settings();
                self.message(if self.settings.suggestions {
                    "Suggestions while typing on"
                } else {
                    "Suggestions while typing off"
                });
            }
            Command::Reference => {
                let items = assist::REFERENCE
                    .iter()
                    .map(|(name, shown, text, back)| {
                        Item::new(*name, *shown, Action::Insert { text, back: *back })
                    })
                    .collect();
                self.overlay = Overlay::Picker(Picker::new(PickerKind::Reference, items));
            }
            Command::ToggleSpelling => {
                self.settings.spelling = !self.settings.spelling;
                self.save_settings();
                if self.settings.spelling && !self.dictionary.load(Ordering::Acquire) {
                    self.read_dictionary();
                }
                self.message(if self.settings.spelling {
                    "Spell check on"
                } else {
                    "Spell check off"
                });
            }
            Command::ToggleNumbers => {
                self.settings.numbers = self.settings.numbers.next();
                self.save_settings();
                self.message(self.settings.numbers.describe());
            }
            Command::DailyNote => self.daily_note(),
            Command::Capture => {
                self.overlay = Overlay::Input(InputBox {
                    title: "Capture to inbox".to_owned(),
                    text: String::new(),
                    purpose: Purpose::Capture,
                });
            }
            Command::FindNote => self.open_picker(PickerKind::Notes),
            Command::ManageNotes => self.open_picker(PickerKind::Manage),
            Command::NewNote => self.open_picker(PickerKind::Presets),
            Command::Settings => self.open_picker(PickerKind::Settings),
            Command::SearchNotes => self.open_picker(PickerKind::Search),
            Command::Outline => self.open_picker(PickerKind::Outline),
            Command::Labels => self.open_picker(PickerKind::Labels),
            Command::Backlinks => self.open_picker(PickerKind::Backlinks),
            Command::AllCommands => self.open_picker(PickerKind::Commands),
        }
        Flow::Continue
    }

    fn message(&mut self, text: impl Into<String>) {
        self.tab_mut().editor.set_message(text);
    }

    // ---- tabs ----------------------------------------------------------

    fn new_tab(&self, note: Note) -> Tab {
        let mut editor = Editor::new(note.doc(), &self.options.actor, self.options.keymap);
        let root = self.session.root();
        let made = self
            .options
            .clipboard
            .as_ref()
            .and_then(|make| make(root, &note.path()));
        if let Some(clipboard) = made {
            editor.set_clipboard(clipboard);
        }
        // Start on the note's own first line, below any front matter, which
        // is shown as labels rather than as something to edit.
        let below = folio_core::structure::front_matter_line_count(&editor.text());
        if below > 0 {
            editor.jump_to(below, 0);
            editor.take_jump();
        }
        let waker = self.options.waker.clone();
        let watcher = self.session.watch(&note, move || waker());
        Tab {
            path: note.path(),
            editor,
            scroll_top: 0,
            note,
            watcher,
            told_removed: false,
            python: run::Session::default(),
            running: None,
            labels: Vec::new(),
            outline: Vec::new(),
            typst_math: false,
            derived_at: None,
        }
    }

    /// What a new note at `path` starts with: the preset asked for, or the
    /// one for its kind (a day's note, or the usual one), filled in with its
    /// name. A Typst note starts with its name as a heading.
    fn template_for(&self, path: &str, preset: Option<&str>) -> impl FnOnce() -> String + use<> {
        let root: PathBuf = self.session.root().to_path_buf();
        let parsed = NotePath::parse(path).ok();
        let title = parsed
            .as_ref()
            .map_or_else(|| path.to_owned(), |p| p.stem().to_owned());
        let daily = parsed.as_ref().is_some_and(|p| p.parent() == "daily");
        let preset = match (preset, daily) {
            (Some(preset), _) => preset.to_owned(),
            (None, true) => presets::DAILY.to_owned(),
            (None, false) => self.settings.preset.clone(),
        };
        let typst = path.ends_with(".typ");
        move || match typst {
            true => format!("= {title}\n\n"),
            false => presets::fill(&presets::find(&root, &preset).text, &title),
        }
    }

    /// Show a note, in its existing tab or a new one, optionally at a line
    /// and column. Returns false (with a message) if it could not be opened.
    fn open_note(&mut self, path: &str, at: Option<(usize, usize)>) -> bool {
        self.open_note_from(path, at, None)
    }

    /// As [`Self::open_note`]; if the note has to be made, it starts from
    /// `preset` rather than the usual one.
    fn open_note_from(
        &mut self,
        path: &str,
        at: Option<(usize, usize)>,
        preset: Option<&str>,
    ) -> bool {
        // A bare name means a Markdown note.
        let parsed = NotePath::parse(path).or_else(|e| {
            if path.contains('.') {
                Err(e)
            } else {
                NotePath::parse(&format!("{path}.md"))
            }
        });
        let path = match parsed {
            Ok(path) => path.to_string(),
            Err(e) => {
                self.message(e.to_string());
                return false;
            }
        };
        match self.tabs.iter().position(|tab| tab.path == path) {
            Some(index) => self.active = index,
            None => match self.session.open(&path, self.template_for(&path, preset)) {
                Ok((note, created)) => {
                    let mut tab = self.new_tab(note);
                    if created {
                        // A new note is for writing in: start below what the
                        // template put there.
                        tab.editor.start_typing_at_end();
                        tab.editor.set_message(format!("Created {path}"));
                    }
                    self.active = (self.active + 1).min(self.tabs.len());
                    self.tabs.insert(self.active, tab);
                }
                Err(e) => {
                    self.message(format!("{e:#}"));
                    return false;
                }
            },
        }
        if let Some((line, column)) = at {
            self.place_cursor(|editor| editor.jump_to(line, column));
        }
        true
    }

    /// Show an open or known note by identity, at a text position.
    fn open_location(&mut self, location: Location) -> bool {
        match self
            .tabs
            .iter()
            .position(|tab| tab.note.id() == location.doc)
        {
            Some(index) => self.active = index,
            None => match self.session.open_id(location.doc) {
                Ok(note) => {
                    let tab = self.new_tab(note);
                    self.active = (self.active + 1).min(self.tabs.len());
                    self.tabs.insert(self.active, tab);
                }
                Err(_) => {
                    self.message("That note no longer exists");
                    return false;
                }
            },
        }
        self.place_cursor(|editor| editor.set_cursor(location.pos));
        true
    }

    /// Move the active editor's cursor as part of navigating, which is not
    /// itself a jump to remember.
    fn place_cursor(&mut self, place: impl FnOnce(&mut Editor)) {
        let editor = &mut self.tab_mut().editor;
        place(editor);
        editor.take_jump();
        self.scroll = Some(Scroll::Center);
    }

    fn goto_tab(&mut self, number: usize) {
        if (1..=self.tabs.len()).contains(&number) {
            self.active = number - 1;
        } else {
            self.message(format!("There is no tab {number}"));
        }
    }

    fn close_tab(&mut self) -> Flow {
        let _ = self.session.flush();
        if self.tabs.len() == 1 {
            return Flow::Quit;
        }
        let tab = self.tabs.remove(self.active);
        tab.watcher.abort();
        if let Some(running) = &tab.running {
            running.handle.stop();
        }
        self.session.close(tab.note);
        self.active = self.active.min(self.tabs.len() - 1);
        Flow::Continue
    }

    // ---- going places ----------------------------------------------------

    fn here(&self) -> Location {
        let tab = self.tab();
        Location {
            doc: tab.note.id(),
            pos: tab.editor.cursor(),
        }
    }

    /// Note a place worth coming back to. Going somewhere new forgets the
    /// places "forward" of here, as a browser does.
    fn remember(&mut self, location: Location) {
        if self.back.last() != Some(&location) {
            self.back.push(location);
        }
        self.forward.clear();
        if self.back.len() > 200 {
            self.back.remove(0);
        }
    }

    fn remember_here(&mut self) {
        self.remember(self.here());
    }

    fn go_back(&mut self) {
        let here = self.here();
        while let Some(location) = self.back.pop() {
            if location == here {
                continue;
            }
            if self.open_location(location) {
                self.forward.push(here);
            }
            return;
        }
        self.message("Nowhere to go back to");
    }

    fn go_forward(&mut self) {
        let here = self.here();
        match self.forward.pop() {
            Some(location) => {
                if self.open_location(location) {
                    self.back.push(here);
                }
            }
            None => self.message("Nowhere to go forward to"),
        }
    }

    /// Open the note the link under the cursor points at, creating it if it
    /// does not exist yet.
    fn follow_link(&mut self) {
        let Some(link) = self.tab().editor.link_under_cursor() else {
            return self.message("No link under the cursor");
        };
        let Ok(from) = NotePath::parse(&self.tab().path) else {
            return;
        };
        let notes = match self.session.overview() {
            Ok(notes) => notes.into_iter().map(|note| note.path).collect::<Vec<_>>(),
            Err(e) => return self.message(format!("{e:#}")),
        };
        let target = Resolver::new(&notes)
            .resolve(link.kind, &link.target, &from)
            .cloned()
            .or_else(|| default_path(link.kind, &link.target, &from));
        match target {
            Some(path) => {
                self.remember_here();
                self.open_note(path.as_str(), None);
            }
            None => self.message(format!("Cannot follow a link to {}", link.target)),
        }
    }

    /// Open the note for today, `daily/YYYY-MM-DD.md`, making it if this is
    /// the first visit of the day.
    fn daily_note(&mut self) {
        let today = chrono::Local::now().format("%Y-%m-%d");
        self.remember_here();
        self.open_note(&format!("daily/{today}.md"), None);
    }

    /// Add a line to the inbox without leaving the current note.
    fn capture(&mut self, thought: &str) {
        let thought = thought.trim();
        if thought.is_empty() {
            return;
        }
        let line = format!("- {thought}");
        match self.tabs.iter().position(|tab| tab.path == INBOX) {
            // The inbox is open here: add to it through its editor, so that
            // what is on screen stays true and the capture can be undone.
            Some(index) => {
                let tab = &mut self.tabs[index];
                tab.editor.append_line(&line);
                for update in tab.editor.take_updates() {
                    tab.note.push_update(update);
                }
            }
            None => {
                let opened = self.session.open(INBOX, || "# Inbox\n\n".to_owned());
                let (note, _) = match opened {
                    Ok(opened) => opened,
                    Err(e) => return self.message(format!("Could not capture: {e:#}")),
                };
                let doc = note.doc();
                let text = doc.text();
                let gap = if text.is_empty() || text.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                if let Ok(update) = doc.append(&self.options.actor, &format!("{gap}{line}\n")) {
                    note.push_update(update);
                }
                self.session.close(note);
            }
        }
        self.message(format!("Captured to {INBOX}"));
    }

    // ---- the side panel --------------------------------------------------

    /// Ask the daemon again for what the panel shows, if the panel is up and
    /// what it has is for another note or has gone stale.
    fn refresh_panel(&mut self) {
        let doc = self.tab().note.id();
        let Some(panel) = self.panel.as_mut() else {
            return;
        };
        let stale = panel.fetched_for != Some(doc)
            || panel
                .fetched_at
                .is_none_or(|at| at.elapsed() > PANEL_REFRESH);
        if !stale || panel.fetching {
            return;
        }
        if panel.fetched_for != Some(doc) {
            // Nothing is better than another note's backlinks.
            panel.backlinks.clear();
        }
        panel.fetching = true;
        let results = self.surroundings.0.clone();
        let waker = self.options.waker.clone();
        self.session
            .surroundings_in_background(doc, move |backlinks, notes| {
                let _ = results.send((doc, backlinks, notes));
                waker();
            });
    }

    // ---- the Space menu --------------------------------------------------

    fn menu_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Menu(menu) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return Flow::Continue;
        };
        // Any key closes the menu; one of its own also runs something.
        match press.key {
            Key::Char(digit @ '1'..='9') if !press.ctrl => {
                self.goto_tab(digit as usize - '0' as usize)
            }
            Key::Char(key) if !press.ctrl => {
                if let Some(command) = menu.command_for(key) {
                    return self.run(command);
                }
            }
            _ => {}
        }
        Flow::Continue
    }

    // ---- the input box ---------------------------------------------------

    fn input_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Input(input) = &mut self.overlay else {
            return Flow::Continue;
        };
        match (press.key, press.ctrl) {
            (Key::Esc, _) | (Key::Char('[' | 'c'), true) => self.overlay = Overlay::None,
            (Key::Enter, _) => {
                let Overlay::Input(input) = std::mem::replace(&mut self.overlay, Overlay::None)
                else {
                    return Flow::Continue;
                };
                match input.purpose {
                    Purpose::Capture => self.capture(&input.text),
                    Purpose::NewNote { preset } => self.create_note(input.text.trim(), &preset),
                    Purpose::Rename { path } => self.rename_note(&path, input.text.trim()),
                }
            }
            (Key::Backspace, _) | (Key::Char('h'), true) => {
                input.text.pop();
            }
            (Key::Char('u'), true) => input.text.clear(),
            (Key::Char('w'), true) => {
                let kept = input
                    .text
                    .trim_end()
                    .rfind(char::is_whitespace)
                    .map_or(0, |space| space + 1);
                input.text.truncate(kept);
            }
            (Key::Char(c), false) if !press.alt => input.text.push(c),
            _ => {}
        }
        Flow::Continue
    }

    // ---- pickers ---------------------------------------------------------

    fn open_picker(&mut self, kind: PickerKind) {
        let source = match kind {
            // Opened with its suggestions, not from here.
            PickerKind::Search
            | PickerKind::Spelling
            | PickerKind::Reference
            | PickerKind::Confirm => Vec::new(),
            PickerKind::Manage => match self.manage_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::Presets => self.preset_items(),
            PickerKind::Settings => self.settings_items(),
            PickerKind::Fonts => self.font_items(),
            PickerKind::Commands => COMMANDS
                .iter()
                .map(|info| Item::new(info.name, info.keys, Action::Run(info.command)))
                .collect(),
            PickerKind::Notes => match self.session.overview() {
                Ok(notes) => notes
                    .into_iter()
                    .map(|note| {
                        let path = note.path.to_string();
                        let labels: Vec<String> = note
                            .labels
                            .iter()
                            .map(|label| format!("#{label}"))
                            .collect();
                        Item::new(
                            path.clone(),
                            labels.join(" "),
                            Action::Open { path, at: None },
                        )
                    })
                    .collect(),
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::Outline => {
                self.refresh_derived();
                let tab = self.tab();
                if tab.outline.is_empty() {
                    return self.message("This note has no headings");
                }
                tab.outline
                    .iter()
                    .map(|heading| {
                        let label = format!(
                            "{}{}",
                            "  ".repeat(heading.level as usize - 1),
                            heading.text
                        );
                        let at = Some((heading.line, 0));
                        Item::new(
                            label,
                            format!("line {}", heading.line + 1),
                            Action::Open {
                                path: tab.path.clone(),
                                at,
                            },
                        )
                    })
                    .collect()
            }
            PickerKind::Labels => match self.label_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::Backlinks => match self.session.backlinks(self.tab().note.id()) {
                Ok(links) if links.is_empty() => return self.message("No other note links here"),
                Ok(links) => links
                    .into_iter()
                    .map(|link| {
                        let path = link.path.to_string();
                        let label = format!("{path}:{}", link.line + 1);
                        Item::new(
                            label,
                            link.context,
                            Action::Open {
                                path,
                                at: Some((link.line, 0)),
                            },
                        )
                    })
                    .collect(),
                Err(e) => return self.message(format!("{e:#}")),
            },
        };
        self.overlay = Overlay::Picker(Picker::new(kind, source));
    }

    /// Every label in the vault, those on the current note first and ticked,
    /// then the most used.
    fn label_items(&self) -> anyhow::Result<Vec<Item>> {
        let mine = self.tab().editor.labels();
        let on_note = |label: &str| {
            mine.iter()
                .any(|own| own.to_lowercase() == label.to_lowercase())
        };

        let mut counts: Vec<(String, usize)> = Vec::new();
        for label in self
            .session
            .overview()?
            .iter()
            .flat_map(|note| &note.labels)
        {
            match counts
                .iter_mut()
                .find(|(known, _)| known.to_lowercase() == label.to_lowercase())
            {
                Some((_, count)) => *count += 1,
                None => counts.push((label.clone(), 1)),
            }
        }
        // The daemon may be a moment behind what was just typed here.
        for label in &mine {
            if !counts
                .iter()
                .any(|(known, _)| known.to_lowercase() == label.to_lowercase())
            {
                counts.push((label.clone(), 1));
            }
        }
        counts.sort_by(|a, b| {
            (!on_note(&a.0), std::cmp::Reverse(a.1), &a.0).cmp(&(
                !on_note(&b.0),
                std::cmp::Reverse(b.1),
                &b.0,
            ))
        });

        Ok(counts
            .into_iter()
            .map(|(label, count)| {
                let used = if count == 1 {
                    "1 note".to_owned()
                } else {
                    format!("{count} notes")
                };
                let ticked = on_note(&label);
                Item::new(label.clone(), used, Action::ToggleLabel(label)).checked(ticked)
            })
            .collect())
    }

    fn picker_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Picker(picker) = &mut self.overlay else {
            return Flow::Continue;
        };
        let mut changed = false;
        match (press.key, press.ctrl) {
            (Key::Esc, _) | (Key::Char('[' | 'c'), true) => self.overlay = Overlay::None,
            (Key::Enter, _) => return self.accept_picker(),
            (Key::Delete, _) => return self.press_button("delete"),
            (Key::Char('r'), true) => return self.press_button("rename"),
            (Key::Char('e'), true) => return self.press_button("edit"),
            (Key::Left, _) => return self.press_button("smaller"),
            (Key::Right, _) => return self.press_button("larger"),
            (Key::Up, _) | (Key::Char('p' | 'k'), true) => picker.move_selection(-1),
            (Key::Tab, _) if press.shift => picker.move_selection(-1),
            (Key::Down | Key::Tab, _) | (Key::Char('n' | 'j'), true) => picker.move_selection(1),
            (Key::Backspace, _) | (Key::Char('h'), true) => changed = picker.query.pop().is_some(),
            (Key::Char('u'), true) => {
                changed = !picker.query.is_empty();
                picker.query.clear();
            }
            (Key::Char('w'), true) => {
                let kept = picker
                    .query
                    .trim_end()
                    .rfind(char::is_whitespace)
                    .map_or(0, |space| space + 1);
                changed = kept != picker.query.len();
                picker.query.truncate(kept);
            }
            (Key::Char(c), false) if !press.alt => {
                picker.query.push(c);
                changed = true;
            }
            _ => {}
        }
        if changed {
            self.picker_changed();
        }
        Flow::Continue
    }

    /// The query changed: filter again, or ask the daemon again.
    fn picker_changed(&mut self) {
        let Overlay::Picker(picker) = &mut self.overlay else {
            return;
        };
        if picker.kind != PickerKind::Search {
            return picker.refilter();
        }
        self.search_generation += 1;
        let generation = self.search_generation;
        picker.generation = generation;
        let query = picker.query.trim().to_owned();
        if query.chars().count() < 2 {
            picker.loading = false;
            picker.set_items(Vec::new());
            return;
        }
        picker.loading = true;
        let results = self.search_results.0.clone();
        let waker = self.options.waker.clone();
        self.session
            .search_in_background(query, SEARCH_LIMIT, move |hits| {
                let _ = results.send((generation, hits));
                waker();
            });
    }

    fn accept_picker(&mut self) -> Flow {
        let Overlay::Picker(picker) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return Flow::Continue;
        };
        match picker.selected_action().cloned() {
            Some(action) => self.act(action, picker),
            None => Flow::Continue,
        }
    }

    /// Press the button called `label` on the selected row, if it has one.
    fn press_button(&mut self, label: &str) -> Flow {
        let Overlay::Picker(picker) = &self.overlay else {
            return Flow::Continue;
        };
        let button = picker
            .items
            .get(picker.selected)
            .and_then(|item| item.buttons.iter().find(|button| button.label == label));
        let Some(action) = button.map(|button| button.action.clone()) else {
            return Flow::Continue;
        };
        let Overlay::Picker(picker) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return Flow::Continue;
        };
        self.act(action, picker)
    }

    /// A row of the list was clicked: choose it, or press one of its
    /// buttons.
    pub fn picker_click(&mut self, row: usize, button: Option<usize>) -> Flow {
        self.pump();
        let Overlay::Picker(picker) = &mut self.overlay else {
            return Flow::Continue;
        };
        let Some(item) = picker.items.get(row) else {
            return Flow::Continue;
        };
        let action = match button {
            None => item.action.clone(),
            Some(index) => match item.buttons.get(index) {
                Some(button) => button.action.clone(),
                None => return Flow::Continue,
            },
        };
        picker.selected = row;
        let Overlay::Picker(picker) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return Flow::Continue;
        };
        let flow = self.act(action, picker);
        self.refresh_panel();
        flow
    }

    /// The pointer is over a row of the list: that is the row selected.
    pub fn picker_point(&mut self, row: usize) {
        if let Overlay::Picker(picker) = &mut self.overlay
            && row < picker.items.len()
        {
            picker.selected = row;
        }
    }

    /// The wheel turned over the list: the selection moves.
    pub fn picker_scroll(&mut self, rows: isize) {
        if let Overlay::Picker(picker) = &mut self.overlay {
            let last = picker.items.len().saturating_sub(1) as isize;
            picker.selected = (picker.selected as isize + rows).clamp(0, last) as usize;
        }
    }

    /// An entry of the quick-action menu was clicked.
    pub fn menu_click(&mut self, index: usize) -> Flow {
        self.pump();
        let Overlay::Menu(menu) = &self.overlay else {
            return Flow::Continue;
        };
        let mut key = menu
            .entries
            .get(index)
            .map_or("", |entry| entry.key.as_str())
            .chars();
        let command = match (key.next(), key.next()) {
            (Some(key), None) => menu.command_for(key),
            _ => None,
        };
        self.overlay = Overlay::None;
        let flow = command.map_or(Flow::Continue, |command| self.run(command));
        self.refresh_panel();
        flow
    }

    /// Put up the menu of quick actions, as Space does.
    pub fn open_menu(&mut self) {
        self.pump();
        self.completion = None;
        self.overlay = Overlay::Menu(Menu::new());
    }

    /// Show a tab, counting from nothing, as clicking it does.
    pub fn show_tab(&mut self, index: usize) {
        self.pump();
        if index < self.tabs.len() {
            self.active = index;
            self.refresh_panel();
        }
    }

    /// Do what a command does, as its key or its menu entry would.
    pub fn run_command(&mut self, command: Command) -> Flow {
        self.pump();
        self.overlay = Overlay::None;
        let flow = self.run(command);
        self.refresh_completion();
        self.refresh_panel();
        flow
    }

    /// List the notes that have a label, as clicking the label does.
    pub fn find_by_label(&mut self, label: &str) {
        self.pump();
        self.open_picker(PickerKind::Notes);
        if let Overlay::Picker(picker) = &mut self.overlay {
            picker.query = format!("#{label}");
            picker.refilter();
        }
    }

    /// Tell the workspace which typefaces the frontend can show notes in,
    /// for the settings to offer.
    pub fn set_fonts(&mut self, fonts: Vec<String>) {
        self.fonts = fonts;
    }

    /// Do what choosing something in a list does. `picker` is the list it
    /// was chosen in, which some choices put back up.
    fn act(&mut self, action: Action, mut picker: Picker) -> Flow {
        match action {
            Action::Run(command) => {
                let flow = self.run(command);
                // Settings are often changed several at a time: stay there,
                // showing them as they now are.
                if picker.kind == PickerKind::Settings && matches!(self.overlay, Overlay::None) {
                    picker.replace_source(self.settings_items());
                    self.overlay = Overlay::Picker(picker);
                }
                return flow;
            }
            Action::Create { path } => {
                self.remember_here();
                self.open_note(&path, None);
            }
            Action::Open { path, at } => {
                self.remember_here();
                if self.open_note(&path, at) && picker.kind == PickerKind::Search {
                    // Carry the search into the note: matches are highlighted
                    // and `n` goes on to the next.
                    self.tab_mut().editor.set_search_text(picker.query.trim());
                }
                if picker.kind == PickerKind::Outline {
                    self.scroll = Some(Scroll::Top);
                }
            }
            Action::Replace { start, end, text } => {
                self.tab_mut().editor.replace_range(start, end, &text);
                self.after_editor(None);
            }
            Action::Insert { text, back } => {
                let editor = &mut self.tab_mut().editor;
                editor.put(editor.cursor(), text, back);
                self.after_editor(None);
            }
            Action::ToggleLabel(label) => {
                let change = self.tab_mut().editor.toggle_label(&label);
                self.after_editor(None);
                if change == LabelChange::WrittenInline {
                    self.message(format!("#{label} is written in the text; remove it there"));
                }
                // Labels are often set several at a time: stay open, showing
                // the note's labels as they now are.
                if let Ok(items) = self.label_items() {
                    picker.query.clear();
                    picker.replace_source(items);
                    self.overlay = Overlay::Picker(picker);
                }
            }
            Action::OpenPicker(kind) => self.open_picker(kind),
            Action::NewNote { preset } => {
                self.overlay = Overlay::Input(InputBox {
                    title: format!("Name the new note (it starts from \"{preset}\")"),
                    text: String::new(),
                    purpose: Purpose::NewNote { preset },
                });
            }
            Action::EditPreset(name) => {
                // A preset that comes with the program becomes one of the
                // vault's own once it is opened to be changed.
                let path = format!("{}/{name}.md", presets::FOLDER);
                let text = presets::find(self.session.root(), &name).text;
                self.remember_here();
                match self.session.open(&path, move || text) {
                    Ok((note, _)) => {
                        self.session.close(note);
                        self.open_note(&path, None);
                    }
                    Err(e) => self.message(format!("{e:#}")),
                }
            }
            Action::SetPreset(name) => {
                self.settings.preset = name;
                self.save_settings();
                picker.replace_source(self.preset_items());
                self.overlay = Overlay::Picker(picker);
            }
            Action::RenameNote { path } => {
                self.overlay = Overlay::Input(InputBox {
                    title: format!("Move {path} to"),
                    text: path.clone(),
                    purpose: Purpose::Rename { path },
                });
            }
            Action::DeleteNote { path } => {
                let ask = vec![
                    Item::new(
                        format!("Delete {path}"),
                        "it is kept in the vault's trash",
                        Action::ConfirmDelete { path },
                    ),
                    Item::new("Keep it", "", Action::OpenPicker(PickerKind::Manage)),
                ];
                let mut confirm = Picker::new(PickerKind::Confirm, ask);
                // The harmless answer is the one a stray Enter gives.
                confirm.selected = 1;
                self.overlay = Overlay::Picker(confirm);
            }
            Action::ConfirmDelete { path } => {
                self.delete_note(&path);
                self.open_picker(PickerKind::Manage);
            }
            Action::SetFont(name) => {
                self.settings.font = name;
                self.save_settings();
                self.open_picker(PickerKind::Settings);
            }
            Action::Resize(by) => {
                let size = self.settings.font_size as i32 + by;
                self.settings.font_size = size.clamp(9, 40) as u32;
                self.save_settings();
                picker.replace_source(self.settings_items());
                self.overlay = Overlay::Picker(picker);
            }
        }
        Flow::Continue
    }

    /// Every note, with what can be done to it, under a way to make more.
    fn manage_items(&self) -> anyhow::Result<Vec<Item>> {
        let new = Item::new(
            "+ New note",
            "choose what it starts from",
            Action::OpenPicker(PickerKind::Presets),
        );
        let notes = self.session.overview()?.into_iter().map(|note| {
            let path = note.path.to_string();
            let labels: Vec<String> = note
                .labels
                .iter()
                .map(|label| format!("#{label}"))
                .collect();
            Item::new(
                path.clone(),
                labels.join(" "),
                Action::Open {
                    path: path.clone(),
                    at: None,
                },
            )
            .button("rename", Action::RenameNote { path: path.clone() })
            .button("delete", Action::DeleteNote { path })
        });
        Ok(std::iter::once(new).chain(notes).collect())
    }

    /// What a new note can start from, the usual one marked.
    fn preset_items(&self) -> Vec<Item> {
        let usual = &self.settings.preset;
        presets::all(self.session.root())
            .into_iter()
            .map(|preset| {
                let name = preset.name;
                Item::new(
                    name.clone(),
                    preset.about,
                    Action::NewNote {
                        preset: name.clone(),
                    },
                )
                .checked(name == *usual)
                .button("edit", Action::EditPreset(name.clone()))
                .button("make usual", Action::SetPreset(name))
            })
            .collect()
    }

    /// What can be switched and chosen, as it stands.
    fn settings_items(&self) -> Vec<Item> {
        let settings = &self.settings;
        let switch = |name: &'static str, on: bool, command: Command| {
            Item::new(name, if on { "on" } else { "off" }, Action::Run(command)).checked(on)
        };
        let numbers = match settings.numbers {
            Numbers::Off => "off",
            Numbers::On => "on",
            Numbers::Relative => "relative to the cursor",
        };
        let font = match settings.font.as_str() {
            "" => "the one that comes with folio",
            font => font,
        };
        vec![
            Item::new("Line numbers", numbers, Action::Run(Command::ToggleNumbers))
                .checked(settings.numbers != Numbers::Off),
            switch("Spell check", settings.spelling, Command::ToggleSpelling),
            switch(
                "Suggestions while typing",
                settings.suggestions,
                Command::ToggleSuggestions,
            ),
            switch(
                "Markdown shown rendered",
                settings.rendered,
                Command::ToggleRendered,
            ),
            switch("Side panel", settings.panel, Command::TogglePanel),
            switch("Typst preview", settings.preview, Command::TogglePreview),
            Item::new("Font", font, Action::OpenPicker(PickerKind::Fonts)),
            Item::new(
                "Text size",
                settings.font_size.to_string(),
                Action::Resize(1),
            )
            .button("smaller", Action::Resize(-1))
            .button("larger", Action::Resize(1)),
            Item::new(
                "New notes start from",
                settings.preset.clone(),
                Action::OpenPicker(PickerKind::Presets),
            ),
        ]
    }

    /// The typefaces to choose from, the one in use marked.
    fn font_items(&self) -> Vec<Item> {
        let current = &self.settings.font;
        let own = Item::new(
            "The one that comes with folio",
            "JetBrains Mono",
            Action::SetFont(String::new()),
        )
        .checked(current.is_empty());
        let others = self.fonts.iter().map(|name| {
            Item::new(name.clone(), "", Action::SetFont(name.clone())).checked(name == current)
        });
        std::iter::once(own).chain(others).collect()
    }

    /// Make a note called `name`, starting from a preset, and show it.
    fn create_note(&mut self, name: &str, preset: &str) {
        if name.is_empty() {
            return self.message("A note needs a name");
        }
        self.remember_here();
        self.open_note_from(name, None, Some(preset));
    }

    /// Move a note to another path.
    fn rename_note(&mut self, from: &str, to: &str) {
        let to = if to.contains('.') {
            to.to_owned()
        } else {
            format!("{to}.md")
        };
        if to.is_empty() || to == from {
            return self.open_picker(PickerKind::Manage);
        }
        let moved = self
            .note_id(from)
            .and_then(|id| self.session.rename(id, &to));
        match moved {
            Ok(()) => {
                self.pump();
                self.open_picker(PickerKind::Manage);
                self.message(format!("Moved {from} to {to}"));
            }
            Err(e) => self.message(format!("Could not move {from}: {e:#}")),
        }
    }

    /// Delete a note, and stop showing it.
    fn delete_note(&mut self, path: &str) {
        let deleted = self.note_id(path).and_then(|id| self.session.delete(id));
        if let Err(e) = deleted {
            return self.message(format!("Could not delete {path}: {e:#}"));
        }
        // A tab cannot go on showing a note that is gone; and there is
        // always a tab, so the last one turns to the inbox.
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            if self.tabs.len() == 1 {
                self.open_note(INBOX, None);
            }
            let index = self
                .tabs
                .iter()
                .position(|tab| tab.path == path)
                .unwrap_or(index);
            let tab = self.tabs.remove(index);
            tab.watcher.abort();
            if let Some(running) = &tab.running {
                running.handle.stop();
            }
            self.session.close(tab.note);
            self.active = self.active.min(self.tabs.len() - 1);
            if self.active > index {
                self.active -= 1;
            }
        }
        self.message(format!("Deleted {path}; it is in the vault's trash"));
    }

    /// Which note is at a path.
    fn note_id(&self, path: &str) -> anyhow::Result<DocId> {
        let notes = self.session.overview()?;
        let found = notes.into_iter().find(|note| note.path.as_str() == path);
        found
            .map(|note| note.id)
            .ok_or_else(|| anyhow::anyhow!("there is no note at {path}"))
    }
}

fn search_item(hit: SearchHit) -> Item {
    let path = hit.path.to_string();
    let label = format!("{path}:{}", hit.line + 1);
    Item::new(
        label,
        hit.context,
        Action::Open {
            path,
            at: Some((hit.line, hit.column)),
        },
    )
}

/// A tab's label: the note's name without folder or extension.
fn tab_label(path: &str) -> String {
    NotePath::parse(path).map_or_else(|_| path.to_owned(), |parsed| parsed.stem().to_owned())
}
