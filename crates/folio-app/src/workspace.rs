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
use folio_daemon::pair::{self, Refused};
use folio_editor::{
    Aside, Clipboard, Editor, Focus, Key, KeyPress, Keymap, LabelChange, Mode, Request, Scroll,
    parse_keys,
};
use folio_ipc::{Note, SyncState, SyncStatus};
use tokio::task::JoinHandle;

use crate::{
    agent::{Agent, Event as Asked, Tools},
    assist::{self, Suggestion, Typing},
    attach,
    check::{Checker, Names, Problem},
    commands::{self, Bound, COMMANDS, Command, Menu, Pressed},
    extend::{self, Custom},
    field::{self, Did},
    folders,
    page::{Change, Control, Row, Section, SettingsPage, What},
    picker::{Action, Item, Picker, PickerKind, When},
    presets, run,
    session::Session,
    settings::{Numbers, Settings},
    spell::{self, Speller},
    talk::{Status, Talk},
    terminal::{self, Terminal},
    theme::{self, Colours},
    trust::{self, Answer, Asks, Standing, Trust},
    vaults::{self, Registry},
};

const SEARCH_LIMIT: u32 = 200;

pub(crate) const INBOX: &str = "inbox.md";

const PANEL_REFRESH: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Options {
    /// Name recorded in note history for edits made here.
    pub actor: String,
    pub keymap: Keymap,
    /// Called from other threads when something has arrived (an edit from
    /// another writer, search results) and [`Workspace::pump`] should run.
    pub waker: Arc<dyn Fn() + Send + Sync>,
    pub clipboard: Option<ClipboardFactory>,
    /// User configuration directory for preferences shared across vaults.
    pub own: Option<PathBuf>,
    pub trust: Trust,
}

/// A note-scoped clipboard can save pasted images relative to the note.
pub type ClipboardFactory = Arc<dyn Fn(&Path, &str) -> Option<Box<dyn Clipboard>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

/// Something shown over the editor that takes the keys while it is up.
pub enum Overlay {
    None,
    Menu(Menu),
    Picker(Picker),
    Input(InputBox),
    Settings(SettingsPage),
}

pub struct InputBox {
    pub title: String,
    pub text: String,
    /// How far back from the end of the text the cursor is, in characters.
    pub back: usize,
    purpose: Purpose,
}

impl InputBox {
    /// Where in the text the cursor is, in bytes.
    pub fn caret(&self) -> usize {
        field::caret(&self.text, self.back)
    }

    pub fn hint(&self) -> &'static str {
        match self.purpose {
            Purpose::Vault { .. } | Purpose::JoinFolder { .. } => "Tab completes",
            Purpose::Relay => "host:port",
            _ => "",
        }
    }
}

enum Purpose {
    Capture,
    NewNote { preset: String },
    Rename { path: String },
    NewFolder,
    RenameFolder { path: String },
    Vault { new: bool },
    RenameLabel { label: String },
    Relay,
    Code { folder: bool },
    JoinFolder { code: String },
    Device,
}

enum Wait {
    Started(folio_sync::Config),
    Joined {
        /// Open the newly joined vault when pairing finishes.
        open: bool,
    },
}

struct Paired {
    root: PathBuf,
    said: Result<String, String>,
    /// Open the joined folder on success.
    open: bool,
    /// How many keys had been typed in the window when it was asked for.
    asked: u64,
}

pub struct Tab {
    pub path: String,
    pub editor: Editor,
    /// First visible line, retained per tab.
    pub scroll_top: usize,
    note: Note,
    watcher: JoinHandle<()>,
    told_removed: bool,
    unwritten: bool,
    /// Execution sessions shared by code blocks in this note.
    python: run::Session,
    running: Option<Running>,
    /// Labels and headings cached at `derived_at`.
    labels: Vec<String>,
    outline: Vec<Heading>,
    typst_math: bool,
    derived_at: Option<u64>,
    /// Diagnostics and names from the asynchronous code checker.
    problems: Vec<Problem>,
    names: Names,
    asked: Option<u64>,
    /// Revision that produced the current diagnostics.
    checked: Option<u64>,
    /// Transient block output and its revision.
    shown: Vec<Shown>,
    shown_version: u64,
    /// Outputs positioned for a specific text and output revision.
    outputs: Vec<Output>,
    outputs_at: Option<(u64, u64)>,
    /// What other writers have lately changed here, the latest last.
    others: Vec<Foreign>,
    /// Inactive pane state when both panes share this tab.
    second: Option<Second>,
}

/// Cursor and scroll position for the inactive view of a shared editor.
struct Second {
    aside: Aside,
    scroll_top: usize,
}

/// Two tabs shown side by side. The active tab receives input.
struct Split {
    /// Tab shown in the inactive pane. May equal the active tab.
    other: DocId,
    /// True when the right pane has focus.
    right: bool,
}

/// Remote edit retained for highlighting and undo.
struct Foreign {
    who: String,
    at: Instant,
    /// Where what they wrote starts, and where what follows it starts
    /// (nothing, if it runs to the end of the note).
    start: Anchor,
    end: Option<Anchor>,
    was: String,
    is: String,
}

const MARKED_FOR: Duration = Duration::from_secs(300);

/// What a block of code printed, kept here and not in the note.
struct Shown {
    /// Where the block's opening line is.
    anchor: Anchor,
    text: String,
    /// The pictures it made, as their paths in the vault.
    pictures: Vec<String>,
    /// The page of what it showed that can only be shown as HTML, if it
    /// showed any: its path in the vault.
    page: Option<String>,
}

/// Resolve the block by line because rewriting its opening fence can move the anchor within it.
fn line_of(editor: &Editor, anchor: &Anchor) -> Option<usize> {
    let rope = editor.rope();
    let at = editor.resolve(anchor)?;
    Some(rope.char_to_line(at.min(rope.len_chars())))
}

/// Transient code output positioned beneath a source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The line of the note it goes under: the one that closes the block.
    pub after: usize,
    pub text: String,
    /// The pictures the block made, each as a link to it from the note
    /// would be written.
    pub pictures: Vec<String>,
    /// Vault-relative HTML path and run ID. A new run can reuse a path.
    pub page: Option<(String, u64)>,
}

impl Output {
    pub const PREVIEW_ROWS: usize = 16;

    pub fn preview_lines(&self) -> Vec<String> {
        let mut lines = self.text.lines();
        let mut rows: Vec<_> = lines
            .by_ref()
            .take(Self::PREVIEW_ROWS - 1)
            .map(str::to_owned)
            .collect();
        if let Some(last) = lines.next() {
            let remaining = lines.count();
            rows.push(match remaining {
                0 => last.to_owned(),
                _ => format!("… {} more lines", remaining + 1),
            });
        }
        rows
    }
}

/// A slip in spelling that was put right as it was typed, for as long as it
/// can be taken back with Backspace.
struct Corrected {
    doc: DocId,
    start: usize,
    typed: String,
    meant: String,
    /// Where the cursor was left: just past what was typed after the word.
    cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub items: Vec<Suggestion>,
    pub selected: usize,
    /// The line being typed on, and the column where what the suggestions
    /// would replace starts.
    pub line: usize,
    pub start: usize,
}

#[derive(Default)]
struct Known {
    notes: Vec<(String, String)>,
    labels: Vec<String>,
    read: Option<Instant>,
}

struct Running {
    /// Which run this is, to tell its result from an earlier one's.
    id: u64,
    /// Where the block's opening line is, wherever that moves to meanwhile.
    anchor: Anchor,
    language: String,
    handle: run::Handle,
    /// The blocks to run after it, when a whole note is being run.
    queue: VecDeque<Anchor>,
    /// Run because the note was opened, to have something to show: what is
    /// written in the note is left as it is.
    opening: bool,
    /// What it has printed so far, how much of that has been shown under
    /// the block, and whether any of it is to be: not what a block prints
    /// that was run only for the blocks after it to build on.
    printed: run::Printed,
    seen: u64,
    silent: bool,
}

type RunResult = (DocId, u64, run::Outcome);

/// What the side panel shows about the vault around the current note. The
/// note's own outline and labels come with the [`View`].
#[derive(Default)]
pub struct Panel {
    pub backlinks: Vec<Backlink>,
    pub notes: Vec<NoteSummary>,
    /// Every folder of the vault, and those of them that are shown closed.
    pub folders: Vec<String>,
    pub folded: Vec<String>,
    fetched_for: Option<DocId>,
    fetched_at: Option<Instant>,
    fetching: bool,
    /// What is being fetched was asked for before the notes there are
    /// changed: what it brings is out of date, and is not kept.
    superseded: bool,
}

impl Panel {
    pub fn is_loading(&self) -> bool {
        self.fetching
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Location {
    doc: DocId,
    pos: usize,
}

/// Borrows the visible editors and their surrounding UI for one frame.
pub struct View<'a> {
    pub tabs: Vec<String>,
    pub active: usize,
    pub path: &'a str,
    pub editor: &'a mut Editor,
    pub scroll_top: &'a mut usize,
    pub labels: &'a [String],
    pub outline: &'a [Heading],
    pub overlay: &'a Overlay,
    pub panel: Option<&'a Panel>,
    pub rendered: bool,
    /// Whether math in this note is written as Typst (its front matter says
    /// `math: typst`) rather than as LaTeX.
    pub typst_math: bool,
    pub preview: bool,
    pub numbers: Numbers,
    pub running: Option<&'a str>,
    pub spelling: Option<&'a Speller>,
    pub completion: Option<&'a Completion>,
    pub agent: Option<&'a Talk>,
    pub terminal: Option<&'a Terminal>,
    pub theme: &'a Colours,
    /// The lines that other writers have lately changed: the first and last
    /// line of each stretch.
    pub others: Vec<(usize, usize)>,
    /// What was found wrong with the note's code, when it is being checked;
    /// and what is wrong where the cursor is, to say so. (An agent that is
    /// out of sight and asking leave for something is said there too, and
    /// before anything else: it is waiting.)
    pub problems: &'a [Problem],
    pub problem: Option<&'a str>,
    /// What code printed that is shown under it and is not in the note; and
    /// a number that changes when any of it does.
    pub outputs: &'a [Output],
    pub outputs_version: u64,
    pub in_output: bool,
    /// The typeface to show the note in (nothing for the one that comes
    /// with the program), and the size of its text.
    pub font: &'a str,
    pub font_size: f32,
    pub connected: bool,
    pub unsaved: bool,
    pub smooth: bool,
    /// The pane beside this one, where the window is split in two. All of
    /// the above is of the pane that has the keys.
    pub other: Option<OtherPane<'a>>,
}

/// The pane that has not got the keys, as a frontend draws it.
pub struct OtherPane<'a> {
    pub left: bool,
    pub tab: usize,
    pub path: &'a str,
    pub note: Beside<'a>,
    pub scroll_top: &'a mut usize,
    pub typst_math: bool,
    pub others: Vec<(usize, usize)>,
    pub problems: &'a [Problem],
    pub outputs: &'a [Output],
    pub outputs_version: u64,
}

/// What the pane without the keys shows.
pub enum Beside<'a> {
    /// Another note, which has an editor of its own.
    Note(&'a mut Editor),
    /// The note the pane with the keys shows, from somewhere else in it.
    /// To lay it out, the one editor is made to look from there
    /// ([`Editor::swap_view`]), and then back.
    Same(&'a mut Aside),
}

/// Search results on their way back from the daemon, tagged with the search
/// they answer.
type SearchResults = (u64, Vec<SearchHit>);

/// What the side panel asked the daemon for, tagged with the note it was
/// asked about.
type Surroundings = (DocId, Vec<Backlink>, Vec<NoteSummary>, Vec<String>);

/// The application without a screen: open notes in tabs, and the menus and
/// navigation around them.
pub struct Workspace {
    session: Session,
    options: Options,
    tabs: Vec<Tab>,
    active: usize,
    split: Option<Split>,
    overlay: Overlay,
    panel: Option<Panel>,
    settings: Settings,
    /// The settings as they were last read from the vault's file, or
    /// written to it: what has changed in the file since is someone
    /// else's doing, and is kept.
    saved: Settings,
    /// The settings as they were when the user's own were last read or kept:
    /// what has changed since is what is kept of them.
    saved_own: Settings,
    /// What the vault asks to run, as it was when last looked at; and how
    /// it stands with that. Unless it is in force, `settings` has none of
    /// it: the commands, keys, agents and runners there are folio's own.
    vault_asks: Asks,
    standing: Standing,
    /// What was answered here that is kept nowhere: there is no record to
    /// keep it in, or it could not be written.
    unkept: Option<Answer>,
    /// What has been put to the user in this window, by its fingerprint,
    /// so that it is put to them once; and whether there is something to
    /// put to them when nothing else is up.
    asked_about: Option<String>,
    trust_due: bool,
    picker_columns: usize,
    /// Whether the agent the settings name here stands in for one of the
    /// vault's that is not in force: the vault's file keeps its own.
    stands_in: bool,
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
    fonts: Vec<String>,
    checker: Option<Checker>,
    /// The last slip in spelling put right, while Backspace still takes
    /// that back.
    corrected: Option<Corrected>,
    /// The folder that the page of all notes is showing, and whether that
    /// page is where what is being done to a note was asked for.
    browsing: String,
    from_page: bool,
    /// Whether the list of every label is where what is being done to a
    /// label was asked for: it is gone back to when that is done.
    from_labels: bool,
    /// How that page was when it was left to do something: what was typed
    /// there, and which row was chosen (what it said, and where it was).
    page_left: Option<(String, Option<String>, usize)>,
    /// The note whose labels are being set from that page, and the labels
    /// it has: nothing, when it is the note being shown.
    labelling: Option<(String, Vec<String>)>,
    /// The folder a note about to be named is to go in.
    new_in: Option<String>,
    /// When to try next to find the vault's daemon again, while it is gone.
    retry: Option<Instant>,
    /// The conversation with an agent, once one has been started: the one
    /// that is shown, which is with the agent the settings choose.
    talk: Option<Talk>,
    /// The conversations with the other agents that have been chosen: each
    /// keeps its session, and goes on with its work out of sight.
    away: Vec<Talk>,
    /// What an agent that is out of sight is asking leave for, to say so
    /// where it will be seen.
    asks: Option<String>,
    /// When this window opened the vault, in seconds since the Unix epoch:
    /// what others have changed since is what there is to show of theirs.
    began: i64,
    /// The terminal, once one has been opened and while its shell runs; and
    /// how many rows and columns the frontend last said one has room for.
    terminal: Option<Terminal>,
    terminal_size: (u16, u16),
    colours: Colours,
    customs: (Sender<Finished>, Receiver<Finished>),
    registry: Option<Registry>,
    /// Whether another vault has been gone to since the frontend last asked.
    vault_changed: bool,
    /// Whether the list that is up was come to from the page of settings,
    /// to go back to it.
    from_settings: bool,
    /// The setting that was last chosen in the list of them, and what has
    /// been typed there to find one by.
    settings_at: Option<What>,
    settings_query: String,
    fullscreen: bool,
    fullscreen_request: Option<bool>,
    /// The theme whose colours are being shown: the one chosen, or the one
    /// being looked at in the list of them.
    theme_shown: String,
    browsed: (Sender<PathBuf>, Receiver<PathBuf>),
    /// The PDF that has been asked for of a Typst note, until the frontend
    /// takes it to make it; how those that were taken came out, on their
    /// way back; and how many have yet to come back.
    export: Option<Export>,
    exported: (Sender<Exported>, Receiver<Exported>),
    exporting: usize,
    /// What shows a page of output: the system's browser, unless something
    /// else has been put in its place.
    opener: Opener,
    /// Whether the frontend shows a page of output in the note itself, as
    /// it has said; which run made each page, by the page's path in the
    /// vault; and the page that has the keys, if one has, with the note it
    /// is in and whether Ctrl-\ was the last key it was given.
    embeds: bool,
    page_runs: std::collections::HashMap<String, u64>,
    in_output: Option<(DocId, String)>,
    output_held: bool,
    /// How the vault stands with its relay, as last heard; and whether the
    /// relay is known to be out of reach, which is said once when it is
    /// lost and once when it is back.
    sync: SyncStatus,
    relay_lost: bool,
    /// What was asked of syncing and is waiting on the relay, off to one
    /// side: how each went, on its way back; and how many of them were
    /// asked of this vault and have yet to come back.
    paired: (Sender<Paired>, Receiver<Paired>),
    pairing: usize,
    /// What this machine is to be called on the others by a vault that is
    /// started or joined from here, if that has been said: otherwise it is
    /// what the machine calls itself.
    device: Option<String>,
    /// How many times something has been typed here: a key, or text that
    /// arrived whole. Whoever has gone on typing since asking for a folder
    /// to be joined has not waited for it, and is not taken there from
    /// what they are typing when it is done.
    typed: u64,
    /// Set when a close was refused over unsaved edits: `typed` then, and whether a key asked.
    close_refused: Option<(u64, bool)>,
    holds: bool,
}

/// A Typst PDF export requested from the frontend renderer.
pub struct Export {
    pub path: String,
    pub text: String,
    /// The file to write: beside the note, by the note's name.
    pub file: PathBuf,
    /// The file as it is said, from the top of the vault.
    name: String,
    results: Sender<Exported>,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl Export {
    /// Say that the file has been written; or why it could not be, which
    /// for a text with errors is the first of them. From any thread.
    pub fn done(self, written: Result<(), String>) {
        if self.results.send((self.name, written)).is_ok() {
            (self.waker)();
        }
    }
}

type Exported = (String, Result<(), String>);

/// Shows a page, given the file it is in. Whether it could.
pub type Opener = Arc<dyn Fn(&Path) -> bool>;

/// One of the vault's own commands, run: the note it was run on, what is to
/// be done with what it printed, where in the note what it was given was,
/// and how it came out.
struct Finished {
    doc: DocId,
    command: Custom,
    given: Option<(Anchor, Option<Anchor>)>,
    /// Whether what it was given ended with the end of a line.
    whole_lines: bool,
    ran: extend::Ran,
}

impl Workspace {
    pub fn open(session: Session, first_note: &str, options: Options) -> anyhow::Result<Workspace> {
        let mut workspace = Workspace {
            session,
            options,
            tabs: Vec::new(),
            active: 0,
            split: None,
            overlay: Overlay::None,
            panel: None,
            settings: Settings::default(),
            saved: Settings::default(),
            saved_own: Settings::default(),
            vault_asks: Asks::default(),
            standing: Standing::Nothing,
            unkept: None,
            asked_about: None,
            trust_due: false,
            picker_columns: usize::MAX,
            stands_in: false,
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
            checker: None,
            corrected: None,
            browsing: String::new(),
            from_page: false,
            from_labels: false,
            page_left: None,
            labelling: None,
            new_in: None,
            retry: None,
            talk: None,
            away: Vec::new(),
            asks: None,
            began: crate::theirs::now(),
            terminal: None,
            terminal_size: terminal::USUAL_SIZE,
            colours: Colours::default(),
            customs: channel(),
            registry: None,
            vault_changed: false,
            from_settings: false,
            settings_at: None,
            settings_query: String::new(),
            fullscreen: false,
            fullscreen_request: None,
            theme_shown: String::new(),
            browsed: channel(),
            export: None,
            exported: channel(),
            exporting: 0,
            opener: Arc::new(|page| run::open_page(page).is_ok()),
            embeds: false,
            page_runs: std::collections::HashMap::new(),
            in_output: None,
            output_held: false,
            sync: SyncStatus::off(),
            relay_lost: false,
            paired: channel(),
            pairing: 0,
            device: None,
            typed: 0,
            close_refused: None,
            holds: false,
        };
        let waker = workspace.options.waker.clone();
        workspace.sync = workspace.session.watch_sync(move || waker());
        workspace.relay_lost = workspace.sync.state == SyncState::Unreached;
        let (settings, unread) = Settings::read(workspace.session.root());
        workspace.saved = settings.clone();
        // What is the user's own is as it was last chosen, in whichever
        // vault; and the first time, what this vault has is what has been
        // chosen so far.
        let settings = match &workspace.options.own {
            Some(folder) => {
                let first = !Settings::has_own(folder);
                let settings = settings.with_own(folder);
                if first && let Err(e) = settings.save_own(folder, None) {
                    tracing::warn!("could not keep your own settings: {e}");
                }
                settings
            }
            None => settings,
        };
        workspace.saved_own = settings.clone();
        workspace.holds = !settings.autosave;
        workspace.settings = settings;
        // What the vault asks to run is used only if it has been allowed:
        // which is settled before anything is run, or looked over.
        workspace.look_again();
        workspace.colours = theme::load(workspace.session.root(), &workspace.settings.theme);
        workspace.theme_shown = workspace.settings.theme.clone();
        if workspace.settings.panel {
            workspace.panel = Some(workspace.fresh_panel());
        }
        if workspace.settings.spelling || workspace.settings.autocorrect {
            workspace.read_dictionary();
        }
        // Pictures that were only shown the last time are not kept; a
        // window that joins one already open leaves that one's alone.
        if workspace.session.is_host() {
            let shown = workspace.session.root().join(run::shown_folder());
            let _ = std::fs::remove_dir_all(shown);
        }
        let template = workspace.template_for(first_note, None);
        let (note, created) = workspace.open_or_draft(first_note, template)?;
        let mut tab = workspace.new_tab(note);
        if created {
            tab.editor.start_typing_at_end();
        }
        workspace.tabs.push(tab);
        workspace.opened(0);
        if let Some(unread) = unread {
            workspace.message(unread);
        }
        workspace.raise_trust();
        Ok(workspace)
    }

    fn fresh_panel(&self) -> Panel {
        Panel {
            folded: self.settings.folded.clone(),
            ..Panel::default()
        }
    }

    /// The folder on disk that a note is in, which its code runs in.
    fn folder_of(&self, path: &str) -> PathBuf {
        match path.rsplit_once('/') {
            Some((folder, _)) => self.session.root().join(folder),
            None => self.session.root().to_path_buf(),
        }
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

    /// Supply the available picker label width in character cells.
    pub fn view_for_width(&mut self, picker_columns: usize) -> View<'_> {
        let width = picker_columns.max(4);
        if self.picker_columns != width {
            self.picker_columns = width;
            if matches!(&self.overlay, Overlay::Picker(p) if p.kind == PickerKind::Trust) {
                let items = self.trust_items();
                if let Overlay::Picker(picker) = &mut self.overlay {
                    picker.replace_source(items);
                }
            }
        }
        self.view()
    }

    pub fn view(&mut self) -> View<'_> {
        // (Something the vault asks to run that was found while a list or
        // the settings were up is asked about once they are put away.)
        self.raise_trust();
        self.mend_split();
        let beside = self.other_tab();
        for index in [Some(self.active), beside].into_iter().flatten() {
            self.refresh_derived(index);
            self.ask_check(index);
        }
        self.mend_output();
        self.speller();
        self.show_theme();
        self.asks = self.who_asks();
        let paths: Vec<&str> = self.tabs.iter().map(|tab| tab.path.as_str()).collect();
        let mut tabs = tab_labels(&paths);
        for (index, label) in tabs.iter_mut().enumerate() {
            if self.is_unsaved(index) {
                label.insert_str(0, "+ ");
            }
        }
        let active = self.active;
        let unsaved = self.is_unsaved(active);
        let connected = self.session.is_connected();
        let checking = self.settings.checking;
        let left = self.split.as_ref().is_some_and(|split| split.right);
        // The two panes show two tabs, or the one tab from two places.
        let (tab, apart) = match beside.filter(|index| *index != active) {
            Some(index) => match self.tabs.get_disjoint_mut([active, index]) {
                Ok([tab, apart]) => (tab, Some((index, apart))),
                Err(_) => unreachable!("two tabs that are not the same tab"),
            },
            None => (&mut self.tabs[active], None),
        };
        let others = marked(tab);
        let problems: &[Problem] = match checking {
            true => &tab.problems,
            false => &[],
        };
        let other = match (apart, tab.second.as_mut()) {
            (Some((index, apart)), _) => {
                let others = marked(apart);
                Some(OtherPane {
                    left,
                    tab: index,
                    path: &apart.path,
                    note: Beside::Note(&mut apart.editor),
                    scroll_top: &mut apart.scroll_top,
                    typst_math: apart.typst_math,
                    others,
                    problems: match checking {
                        true => &apart.problems,
                        false => &[],
                    },
                    outputs: &apart.outputs,
                    outputs_version: apart.shown_version,
                })
            }
            (None, Some(second)) if beside == Some(active) => Some(OtherPane {
                left,
                tab: active,
                path: &tab.path,
                note: Beside::Same(&mut second.aside),
                scroll_top: &mut second.scroll_top,
                typst_math: tab.typst_math,
                others: others.clone(),
                problems,
                outputs: &tab.outputs,
                outputs_version: tab.shown_version,
            }),
            _ => None,
        };
        // Of what is wrong on the cursor's line, what the cursor is on.
        let (line, column) = tab.editor.line_col();
        let problem = problems
            .iter()
            .filter(|problem| problem.line == line)
            .min_by_key(|problem| !(problem.columns.start..=problem.columns.end).contains(&column))
            .map(|problem| problem.message.as_str());
        // (An agent that is waiting to be answered is said first.)
        let problem = self.asks.as_deref().or(problem);
        View {
            tabs,
            active,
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
            agent: self.talk.as_ref().filter(|talk| !talk.hidden),
            terminal: (self.terminal.as_ref()).filter(|terminal| !terminal.hidden()),
            theme: &self.colours,
            others,
            problems,
            problem,
            outputs: &tab.outputs,
            outputs_version: tab.shown_version,
            in_output: self.in_output.is_some(),
            font: &self.settings.font,
            font_size: self.settings.font_size as f32,
            connected,
            unsaved,
            smooth: self.settings.smooth_scroll,
            other,
        }
    }

    /// Read a note's labels and headings again if its text changed.
    fn refresh_derived(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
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
        // Where what is only shown goes, in the text as it now is. What
        // belonged to a block that is gone is gone with it.
        let showing = (revision, tab.shown_version);
        if tab.outputs_at != Some(showing) {
            tab.outputs_at = Some(showing);
            tab.outputs.clear();
            if !tab.shown.is_empty() {
                let text = tab.editor.text();
                let lines: Vec<&str> = text.lines().collect();
                let blocks = run::blocks(&lines);
                let rope = tab.editor.rope();
                let (editor, path) = (&tab.editor, &tab.path);
                let mut outputs = Vec::new();
                tab.shown.retain(|shown| {
                    let line = editor
                        .resolve(&shown.anchor)
                        .map(|pos| rope.char_to_line(pos.min(rope.len_chars())));
                    let block = blocks.iter().find(|block| Some(block.open) == line);
                    if let Some(block) = block {
                        outputs.push(Output {
                            after: block.close,
                            text: shown.text.clone(),
                            pictures: (shown.pictures.iter())
                                .map(|picture| attach::relative(path, picture))
                                .collect(),
                            page: None,
                        });
                    }
                    block.is_some()
                });
                tab.outputs = outputs;
            }
            // A page that is only shown, where pages are not shown in the
            // note, is named as it would have been linked had it been
            // kept: nothing else says that it is there to be opened.
            if !(self.embeds && self.settings.embed_output) {
                for (output, shown) in tab.outputs.iter_mut().zip(&tab.shown) {
                    let Some(page) = &shown.page else { continue };
                    let page = attach::relative(&tab.path, page);
                    let link = run::output_with_page("", &[], Some(&page));
                    if !output.text.is_empty() && !output.text.ends_with('\n') {
                        output.text.push('\n');
                    }
                    output.text.push_str(&link);
                }
            }
            // Where the frontend shows pages in the note, what is shown
            // has its page with it; and a page that is linked under a
            // block's output in the note is shown under that output, of
            // which the rest is the note's own text.
            if self.embeds && self.settings.embed_output {
                let (root, runs) = (self.session.root(), &self.page_runs);
                let made = |page: String| {
                    let run = runs.get(&page).copied().unwrap_or(0);
                    root.join(&page).is_file().then_some((page, run))
                };
                for (output, shown) in tab.outputs.iter_mut().zip(&tab.shown) {
                    output.page = shown.page.clone().and_then(made);
                }
                let text = tab.editor.text();
                if text.contains(&format!("[{}](", run::OUTPUT)) {
                    let lines: Vec<&str> = text.lines().collect();
                    for block in run::blocks(&lines) {
                        let Some((_, last)) = block.output else {
                            continue;
                        };
                        let page = run::written_page(&lines, &block)
                            .and_then(|written| attach::resolve(&tab.path, &written))
                            .and_then(made);
                        if page.is_some() {
                            tab.outputs.push(Output {
                                after: last,
                                text: String::new(),
                                pictures: Vec::new(),
                                page,
                            });
                        }
                    }
                }
            }
        }
    }

    /// The keys are a page's only while its block still has it to show, in
    /// the note that has the keys: once it is cleared, or another note is
    /// gone to, they are the note's again.
    fn mend_output(&mut self) {
        let Some((doc, page)) = &self.in_output else {
            return;
        };
        let tab = &self.tabs[self.active];
        let shows = |output: &Output| output.page.as_ref().is_some_and(|(of, _)| of == page);
        if tab.note.id() != *doc || !tab.outputs.iter().any(shows) {
            self.leave_output();
        }
    }

    /// Say whether the frontend shows a page of output in the note itself
    /// (a window with a web view in it does): [`Output::page`] is given
    /// only where it does, and only there can a page have the keys. A
    /// frontend that finds it cannot after all says so the same way.
    pub fn set_embedding(&mut self, embeds: bool) {
        if std::mem::replace(&mut self.embeds, embeds) != embeds {
            self.pages_changed();
        }
    }

    /// Whether pages are shown in the note has changed: what each note has
    /// to show is worked out again, and no page that is gone has the keys.
    fn pages_changed(&mut self) {
        for tab in &mut self.tabs {
            tab.outputs_at = None;
            tab.shown_version += 1;
        }
        if !(self.embeds && self.settings.embed_output) {
            self.leave_output();
        }
    }

    /// The page of output that has the keys, if one has: its path in the
    /// vault. The frontend gives the page the keys, and takes them back.
    pub fn in_output(&self) -> Option<&str> {
        self.in_output.as_ref().map(|(_, page)| page.as_str())
    }

    /// Give the keys back to the note from a page of output: as Ctrl-\ and
    /// then Ctrl-N does, and a click on the note.
    pub fn leave_output(&mut self) {
        (self.in_output, self.output_held) = (None, false);
    }

    /// Give the keys to what the block the cursor is in showed as HTML,
    /// where that is shown in the note as a page.
    fn enter_output(&mut self) {
        self.refresh_derived(self.active);
        let tab = &self.tabs[self.active];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let Some(block) = run::block_at(&lines, tab.editor.line_col().0) else {
            return self.message("There is no code block here");
        };
        if !(self.embeds && self.settings.embed_output) {
            return self.message("Output is not shown in the note here");
        }
        // Its page is under the block, or under what is written of its
        // output in the note.
        let under = [Some(block.close), block.output.map(|(_, last)| last)];
        let outputs = tab.outputs.iter();
        let page = outputs
            .filter(|output| under.contains(&Some(output.after)))
            .find_map(|output| output.page.as_ref());
        let Some((page, _)) = page else {
            return self.message("This block has no page");
        };
        let taken = (tab.note.id(), page.clone());
        // The note is left as it is when an agent or a terminal is given
        // the keys; and neither of those has them now.
        self.leave_typing();
        self.focus_agent(false);
        (self.in_output, self.output_held) = (Some(taken), false);
    }

    /// Have a note that is being shown looked over for mistakes in its
    /// code, if its text has changed since it last was.
    fn ask_check(&mut self, index: usize) {
        if !self.settings.checking {
            return;
        }
        let tab = &self.tabs[index];
        let revision = tab.editor.revision();
        if tab.asked == Some(revision) {
            return;
        }
        let text = tab.editor.text();
        // Only code and math can have anything found wrong with them.
        let nothing_to_read = tab.path.ends_with(".typ")
            || !["```", "~~~", "$$"].iter().any(|mark| text.contains(mark));
        if nothing_to_read {
            let tab = &mut self.tabs[index];
            tab.problems.clear();
            tab.asked = Some(revision);
            tab.checked = Some(revision);
            return;
        }
        let python = match run::runner_for("python", &self.settings.run) {
            Some(run::Runner::Python(programs)) => programs,
            _ => Vec::new(),
        };
        let (doc, folder) = (tab.note.id(), self.folder_of(&tab.path));
        let waker = &self.options.waker;
        let checker = self
            .checker
            .get_or_insert_with(|| Checker::start(waker.clone()));
        checker.check(doc, revision, text, folder, python);
        self.tabs[index].asked = Some(revision);
    }

    /// A change of view the editor asked for (`zz`, Ctrl-E, ...), once.
    pub fn take_scroll(&mut self) -> Option<Scroll> {
        self.scroll.take()
    }

    /// Ask for the PDF of the note being shown, to be written beside it by
    /// the same name. Typesetting is the frontend's, so the frontend makes
    /// it: what is asked for waits here until it is taken.
    fn export_pdf(&mut self) {
        let tab = self.tab();
        let Some(stem) = tab.path.strip_suffix(".typ") else {
            return self.message("Only a Typst note can be exported");
        };
        let name = format!("{stem}.pdf");
        let export = Export {
            path: tab.path.clone(),
            text: tab.editor.text(),
            file: self.session.root().join(&name),
            name: name.clone(),
            results: self.exported.0.clone(),
            waker: self.options.waker.clone(),
        };
        // (One that was never taken is not one that will come back.)
        if self.export.replace(export).is_none() {
            self.exporting += 1;
        }
        self.message(format!("Writing {name}\u{2026}"));
    }

    /// The PDF that was last asked for, once: for the frontend to make.
    pub fn take_export(&mut self) -> Option<Export> {
        self.export.take()
    }

    /// Whether a PDF has been asked for and has yet to be written.
    pub fn is_exporting(&self) -> bool {
        self.exporting > 0
    }

    // ---- input ---------------------------------------------------------

    pub fn key(&mut self, press: KeyPress) -> Flow {
        // (Counted before what has arrived is taken in: a key is never
        // typed into a vault that was gone to under it.)
        self.typed = self.typed.wrapping_add(1);
        // Act on the latest text, not on what it was before others edited.
        self.pump();
        if matches!(self.overlay, Overlay::None) && self.talking() {
            return self.agent_key(press);
        }
        // A terminal that has the keys has every one of them.
        if matches!(self.overlay, Overlay::None)
            && self.in_terminal()
            && let Some(terminal) = self.terminal.as_mut()
        {
            terminal.key(press);
            return Flow::Continue;
        }
        // So has a page of output that has them, which the frontend gives
        // them to: one that comes here is not the note's. But Ctrl-\ and
        // then Ctrl-N gives the keys back to the note, as from a terminal.
        if matches!(self.overlay, Overlay::None) && self.in_output.is_some() {
            let control = |c: char| press.ctrl && !press.alt && press.key == Key::Char(c);
            if std::mem::take(&mut self.output_held) && control('n') {
                self.leave_output();
            } else {
                self.output_held = control('\\');
            }
            return Flow::Continue;
        }
        let flow = match self.overlay {
            Overlay::Menu(_) => self.menu_key(press),
            Overlay::Picker(_) => self.picker_key(press),
            Overlay::Input(_) => self.input_key(press),
            Overlay::Settings(_) => self.settings_key(press),
            Overlay::None => match self
                .completion_key(press)
                .or_else(|| self.take_back_correction(press))
            {
                Some(flow) => flow,
                None => {
                    let request = self.tab_mut().editor.key(press);
                    let flow = self.after_editor(request);
                    self.corrected = None;
                    self.autocorrect(press);
                    flow
                }
            },
        };
        // (What a key did may have had the vault's settings read again,
        // and found it asking to run something new.)
        self.raise_trust();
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

    /// Whether what is typed goes into a line of the window's own (the line
    /// a list is searched by, a name that is asked for, what is said to an
    /// agent) rather than into the note.
    pub fn in_field(&self) -> bool {
        match &self.overlay {
            Overlay::None => self.talking(),
            Overlay::Picker(picker) => picker.kind != PickerKind::Confirm,
            Overlay::Input(_) | Overlay::Settings(_) => true,
            Overlay::Menu(_) => false,
        }
    }

    /// Text that arrives whole: an input method's committed text, or a paste.
    pub fn text_input(&mut self, text: &str) {
        self.typed = self.typed.wrapping_add(1);
        self.pump();
        // (To a terminal that has the keys it goes as it is.)
        if matches!(self.overlay, Overlay::None)
            && self.in_terminal()
            && let Some(terminal) = self.terminal.as_mut()
        {
            return terminal.text_input(text);
        }
        // (Into a line of the window's own it goes as one line, where the
        // cursor is in it.)
        let clean = field::one_line(text);
        if matches!(self.overlay, Overlay::None)
            && self.talking()
            && let Some(talk) = self.talk.as_mut()
        {
            field::insert(&mut talk.input, &mut talk.back, &clean);
            talk.version += 1;
            return;
        }
        match &mut self.overlay {
            // (A question has nothing typed into it.)
            Overlay::Picker(picker) if picker.kind == PickerKind::Confirm => {}
            Overlay::Picker(picker) => {
                field::insert(&mut picker.query, &mut picker.back, &clean);
                self.picker_changed();
            }
            Overlay::Input(input) => field::insert(&mut input.text, &mut input.back, &clean),
            Overlay::Settings(_) => {
                self.settings_query.push_str(&clean);
                self.settings_at = None;
                self.overlay = Overlay::Settings(self.settings_page());
            }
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
            self.leave_overlay();
        } else if let Some(pos) = pos {
            self.tab_mut().editor.set_cursor(pos);
            // The keys are for the note again.
            self.focus_agent(false);
            self.focus_terminal(false);
            self.leave_output();
            // (And what was being suggested was for somewhere else.)
            self.refresh_completion();
        }
    }

    /// Put away whatever is up over the note. A list that was come to from
    /// the page of settings goes back to that page.
    fn leave_overlay(&mut self) {
        // A step of something asked for in the list of every label (what
        // to call one, whether to take one off) goes back to that list.
        let of_labels = match &self.overlay {
            Overlay::Picker(picker) => picker.kind == PickerKind::Confirm,
            Overlay::Input(input) => matches!(input.purpose, Purpose::RenameLabel { .. }),
            _ => false,
        };
        if self.from_labels && of_labels {
            return self.open_labels(None);
        }
        let of_settings = |kind: PickerKind| {
            use PickerKind::{
                Agents, Confirm, DefaultPreset, Fonts, Pairing, Sync, Themes, Trust, Vaults,
            };
            // (The one question that is asked from there is whether to stop
            // syncing.)
            matches!(
                kind,
                Themes | Fonts | Agents | DefaultPreset | Vaults | Pairing | Sync | Trust | Confirm
            )
        };
        let back = self.from_settings
            && matches!(&self.overlay, Overlay::Picker(picker) if of_settings(picker.kind));
        // And a step of something asked for on the page of notes goes back
        // to that page, as it was.
        let of_page = match &self.overlay {
            Overlay::Picker(picker) => match picker.kind {
                PickerKind::Confirm | PickerKind::Folders | PickerKind::Trash => true,
                PickerKind::Presets => self.new_in.is_some(),
                PickerKind::Labels => self.labelling.is_some(),
                _ => false,
            },
            Overlay::Input(input) => !matches!(
                input.purpose,
                Purpose::Capture
                    | Purpose::Vault { .. }
                    | Purpose::Relay
                    | Purpose::Code { .. }
                    | Purpose::JoinFolder { .. }
                    | Purpose::Device
            ),
            _ => false,
        };
        let to_page = self.from_page && of_page;
        if matches!(&self.overlay, Overlay::Picker(picker) if picker.kind == PickerKind::Manage) {
            self.from_page = false;
        }
        self.overlay = Overlay::None;
        self.from_settings = false;
        if back {
            self.open_settings();
        } else if to_page {
            self.open_picker(PickerKind::Manage);
        }
    }

    /// Ask what a note should be called: its path, to be changed.
    fn ask_rename(&mut self, path: String) {
        self.overlay = Overlay::Input(InputBox {
            title: format!("Rename {path}"),
            text: path.clone(),
            back: 0,
            purpose: Purpose::Rename { path },
        });
    }

    /// Ask whether a note should really be deleted.
    fn ask_delete(&mut self, path: String) {
        let ask = vec![
            Item::new(
                format!("Delete {path}"),
                "it is kept in the vault's trash",
                Action::ConfirmDelete { path },
            ),
            Item::new("Keep it", "", Action::Back),
        ];
        let mut confirm = Picker::new(PickerKind::Confirm, ask);
        confirm.selected = 1;
        self.overlay = Overlay::Picker(confirm);
    }

    /// Put a label on a note, or take it off: the note being shown, or the
    /// one whose labels are being set from the page of notes, which need
    /// not be open here.
    fn toggle_label(&mut self, label: &str) -> anyhow::Result<LabelChange> {
        let path = self.labelling.as_ref().map(|(path, _)| path.clone());
        let open = match &path {
            None => Some(self.active),
            Some(path) => self.tabs.iter().position(|tab| tab.path == *path),
        };
        let (change, labels) = match (open, &path) {
            // Open here: through its editor, so that what is on screen
            // stays true and the change can be undone.
            (Some(index), _) => {
                let tab = &mut self.tabs[index];
                let change = tab.editor.toggle_label(label);
                for update in tab.editor.take_updates() {
                    tab.note.push_update(update);
                }
                if tab.editor.take_needs_sync() {
                    tab.note.request_sync();
                }
                (change, tab.editor.labels())
            }
            (None, Some(path)) => {
                let note = self.session.open_id(self.note_id(path)?)?;
                let mut editor = Editor::new(note.doc(), &self.options.actor, self.options.keymap);
                let change = editor.toggle_label(label);
                for update in editor.take_updates() {
                    note.push_update(update);
                }
                let labels = editor.labels();
                self.session.close(note);
                (change, labels)
            }
            (None, None) => unreachable!("the note being shown is open"),
        };
        if let Some((_, mine)) = &mut self.labelling {
            *mine = labels;
        }
        Ok(change)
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
        self.refresh_completion();
    }

    /// Put the cursor where a byte of a note's text is, and bring that into
    /// view: as a click does on what the text became, on a page of a Typst
    /// note's preview. Where that is, is the frontend's to find out, and it
    /// may be a moment about it: so nothing is done if another note is
    /// being shown by now, or something is up over the note. Returns
    /// whether the cursor was put there.
    pub fn show_written(&mut self, path: &str, byte: usize) -> bool {
        self.pump();
        if !matches!(self.overlay, Overlay::None) || self.tab().path != path {
            return false;
        }
        let rope = self.tab().editor.rope();
        let pos = rope.byte_to_char(byte.min(rope.len_bytes()));
        // (Somewhere to come back from, as from any other going.)
        self.remember_here();
        self.place_cursor(|editor| editor.set_cursor(pos));
        // The keys are for the note again.
        self.focus_agent(false);
        self.refresh_completion();
        true
    }

    /// Show a note, as choosing it in a list does.
    pub fn open_path(&mut self, path: &str, at: Option<(usize, usize)>) {
        self.pump();
        self.overlay = Overlay::None;
        // What is listed may have gone since it was listed, moved or
        // deleted by someone else: that is said, and no note is made by
        // pointing at where one was.
        let open = self.tabs.iter().any(|tab| tab.path == path);
        if !open && self.note_id(path).is_err() {
            self.panel_changed(path, None);
            self.refresh_panel();
            return self.message(format!("{path} is no longer there"));
        }
        self.remember_here();
        self.open_note(path, at);
        self.refresh_completion();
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

    /// The notes being shown: the one in the pane with the keys, and the
    /// other pane's where there are two panes and it is another note.
    fn in_view(&self) -> impl Iterator<Item = &Tab> {
        let beside = self.other_tab().filter(|index| *index != self.active);
        [Some(self.active), beside]
            .into_iter()
            .flatten()
            .map(|index| &self.tabs[index])
    }

    /// Whether a note being shown has been sent to have its code looked
    /// over and what was found has yet to come back.
    pub fn is_checking(&self) -> bool {
        let waiting = |tab: &Tab| tab.asked.is_some() && tab.checked != tab.asked;
        self.settings.checking && self.in_view().any(waiting)
    }

    /// Whether code is running in a note being shown.
    pub fn is_running(&self) -> bool {
        self.in_view().any(|tab| tab.running.is_some())
    }

    /// Run the code block at an anchor in a tab's note, and after it the
    /// blocks in `queue`. `opening` is whether this is because the note was
    /// opened.
    fn start_run(&mut self, index: usize, anchor: Anchor, queue: VecDeque<Anchor>, opening: bool) {
        if self.tabs[index].running.is_some() {
            return self.message("Code is still running");
        }
        // (What the vault runs a language with is used only while what the
        // vault asks to run is, now, what was allowed.)
        self.look_again();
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
        let settings = &self.settings;
        let Some(runner) = run::runner(&block.language, &settings.run, settings.kernels) else {
            return self.message(match block.language.as_str() {
                "" => "No language on this block".to_owned(),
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
        let folder = self.folder_of(&tab.path);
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
        let printed = run::Printed::new(waker.clone());
        let printing = printed.clone();
        std::thread::spawn(move || {
            let outcome = run::execute(&job, &session, &stopper, &printing);
            let _ = results.send((doc, id, outcome));
            waker();
        });
        self.tabs[index].running = Some(Running {
            id,
            anchor,
            language: block.language,
            handle,
            queue,
            opening,
            printed,
            seen: 0,
            silent: opening && block.keep.unwrap_or(self.settings.keep_output),
        });
    }

    /// Show what the code that is running has printed so far under its
    /// block, as what is only shown is. It is not in the note until the run
    /// is over, if it is to be there at all.
    fn show_printed(&mut self) {
        for tab in &mut self.tabs {
            let Some(running) = tab.running.as_mut().filter(|running| !running.silent) else {
                continue;
            };
            let version = running.printed.version();
            if std::mem::replace(&mut running.seen, version) == version {
                continue;
            }
            let text = running.printed.text();
            let at = line_of(&tab.editor, &running.anchor);
            let editor = &tab.editor;
            let shown = tab
                .shown
                .iter_mut()
                .find(|shown| line_of(editor, &shown.anchor) == at);
            match shown {
                // (What the block printed the last time, and the pictures
                // it made then, give way to what it prints now.)
                Some(shown) => {
                    (shown.text, shown.pictures, shown.page) = (text, Vec::new(), None);
                }
                None if text.is_empty() => continue,
                None => tab.shown.push(Shown {
                    anchor: running.anchor.clone(),
                    text,
                    pictures: Vec::new(),
                    page: None,
                }),
            }
            tab.shown_version += 1;
        }
    }

    /// A note has just been opened in a tab. If code is to be run when that
    /// happens, the blocks whose output is only shown are run, so that
    /// there is something to show; and with them the note's other Python,
    /// which they may build on.
    fn opened(&mut self, index: usize) {
        if !self.settings.run_on_open {
            return;
        }
        let editor = &self.tabs[index].editor;
        let text = editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let blocks = run::blocks(&lines);
        let settings = &self.settings;
        let runs = |block: &run::Block| {
            run::runner(&block.language, &settings.run, settings.kernels).is_some()
        };
        let kept = |block: &run::Block| block.keep.unwrap_or(self.settings.keep_output);
        if !blocks.iter().any(|block| runs(block) && !kept(block)) {
            return;
        }
        let mut queue: VecDeque<Anchor> = blocks
            .iter()
            .filter(|block| runs(block) && (!kept(block) || run::is_python(&block.language)))
            .filter_map(|block| editor.anchor(folio_editor::line_start(editor.rope(), block.open)))
            .collect();
        if let Some(first) = queue.pop_front() {
            self.start_run(index, first, queue, true);
        }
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
        let keep_usually = self.settings.keep_output;
        let tab = &mut self.tabs[index];

        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let rope = tab.editor.rope();
        let at = tab.editor.resolve(&running.anchor);
        let block =
            at.and_then(|pos| run::block_at(&lines, rope.char_to_line(pos.min(rope.len_chars()))));
        let nothing =
            outcome.text.is_empty() && outcome.pictures.is_empty() && outcome.page.is_none();
        if let Some(block) = block {
            let keep = block.keep.unwrap_or(keep_usually);
            // Pictures go into the vault: among its own if the note is to
            // link to them, and out of the way if they are only shown.
            let folder = match keep {
                true => attach::ASSETS.to_owned(),
                false => run::shown_folder(),
            };
            // (A run made by opening the note writes nothing into it.)
            let quiet = keep && running.opening;
            let mut pictures = Vec::new();
            for (extension, bytes) in outcome.pictures.iter().filter(|_| !quiet) {
                match attach::save_in(&root, &folder, "run", extension, bytes) {
                    Ok(saved) => pictures.push(saved),
                    Err(e) => tracing::warn!("could not save a picture a run made: {e}"),
                }
            }
            // What it showed that can only be shown as HTML is a page beside
            // them, to be opened in a browser.
            let page = outcome.page.as_ref().filter(|_| !quiet).and_then(|page| {
                let saved = attach::save_in(&root, &folder, "run", "html", page.as_bytes());
                saved
                    .inspect_err(|e| tracing::warn!("could not save a page a run made: {e}"))
                    .ok()
            });
            // Which run made it: a frontend that shows pages in the note
            // shows one afresh that has been made again, the same or not.
            // (Counted from one: a page from before this window is of none.)
            if let Some(page) = &page {
                self.page_runs.insert(page.clone(), id + 1);
                tab.shown_version += 1;
            }
            // What is written under the block, from the end of the line
            // before it to the end of its last line; or, with nothing
            // written there, the end of the block.
            let end_of = |line: usize| folio_editor::line_end(rope, line);
            let (start, end) = match block.output {
                Some((first, last)) => (end_of(first - 1), end_of(last)),
                None => (end_of(block.close), end_of(block.close)),
            };
            let was_shown = tab.shown.len();
            tab.shown
                .retain(|shown| line_of(&tab.editor, &shown.anchor) != Some(block.open));
            let mut replacement = None;
            if !keep {
                // Shown, and what was written before taken away.
                if !nothing {
                    tab.shown.push(Shown {
                        anchor: running.anchor.clone(),
                        text: outcome.text.clone(),
                        pictures,
                        page,
                    });
                }
                replacement = Some(String::new());
            } else if !quiet {
                let links: Vec<String> = (pictures.iter())
                    .map(|saved| attach::relative(&tab.path, saved))
                    .collect();
                let page = page.map(|saved| attach::relative(&tab.path, &saved));
                let written = run::output_with_page(&outcome.text, &links, page.as_deref());
                replacement = Some(match written.is_empty() {
                    true => String::new(),
                    false => format!("\n{written}"),
                });
            }
            if !keep || tab.shown.len() != was_shown {
                tab.shown_version += 1;
            }
            if let Some(replacement) = replacement.filter(|with| start != end || !with.is_empty()) {
                tab.editor.replace_range(start, end, &replacement);
                for update in tab.editor.take_updates() {
                    tab.note.push_update(update);
                }
                if tab.editor.take_needs_sync() {
                    tab.note.request_sync();
                }
            }
        }

        let seconds = outcome.took.as_secs_f32();
        let took = if seconds < 10.0 {
            format!("{seconds:.1}s")
        } else {
            format!("{seconds:.0}s")
        };
        let language = &running.language;
        tab.editor.set_message(match (outcome.ok, nothing) {
            (true, false) => format!("Ran {language} in {took}"),
            (true, true) => format!("Ran {language} in {took}; it printed nothing"),
            (false, _) => format!("{language} did not finish cleanly ({took})"),
        });
        // A block that failed stops a run of the whole note.
        if outcome.ok
            && let Some(next) = running.queue.pop_front()
        {
            let opening = running.opening;
            self.start_run(index, next, std::mem::take(&mut running.queue), opening);
        }
    }

    /// End what the note's code is running in: its kernels, and the
    /// sessions that are kept for it otherwise. Whatever its blocks had
    /// defined is forgotten, and the next block that is run starts afresh.
    fn restart_kernel(&mut self) {
        let tab = &mut self.tabs[self.active];
        // (A block that is running is stopped: what it runs in is going.)
        let running = tab.running.as_mut().is_some_and(|running| {
            running.queue.clear();
            running.handle.stop()
        });
        let started = running || tab.python.is_started();
        // What was running is ended as it is let go of: now, or when the
        // block that was using it has been stopped.
        tab.python = run::Session::default();
        self.message(match started {
            true => "Restarted",
            false => "Nothing to restart",
        });
    }

    /// Show, in the system's browser, what the block the cursor is in
    /// showed that can only be shown as HTML: the page that was saved of it
    /// when it ran.
    fn open_output(&mut self) {
        let tab = &self.tabs[self.active];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let Some(block) = run::block_at(&lines, tab.editor.line_col().0) else {
            return self.message("There is no code block here");
        };
        // Shown under the block, or linked under it in the note.
        let shown = (tab.shown.iter())
            .find(|shown| line_of(&tab.editor, &shown.anchor) == Some(block.open))
            .and_then(|shown| shown.page.clone());
        let page = shown.or_else(|| {
            let written = run::written_page(&lines, &block)?;
            attach::resolve(&tab.path, &written)
        });
        // (Only a page: what is opened is handed to the system, which
        // would run a program that a note from someone else linked there.)
        let page = page.filter(|page| run::is_page(page));
        let file = page.map(|page| self.session.root().join(page));
        let Some(file) = file.filter(|file| file.is_file()) else {
            return self.message("This block has no page to open");
        };
        let opened = (self.opener)(&file);
        self.message(match opened {
            true => "Opened in the browser",
            false => "Could not open the browser",
        });
    }

    /// Have pages of output shown by something other than the system's
    /// browser: for a frontend that has its own way, and for tests, which
    /// must not bring a browser up.
    pub fn set_opener(&mut self, opener: Opener) {
        self.opener = opener;
    }

    /// Take away what code printed: under the block the cursor is in, or
    /// under every block of the note. What is written in the note is taken
    /// out of it, which `u` puts back; what is only shown is shown no
    /// longer. The code is left as it is, to be run again.
    fn clear_output(&mut self, all: bool) {
        let tab = &mut self.tabs[self.active];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let blocks = match all {
            true => run::blocks(&lines),
            false => match run::block_at(&lines, tab.editor.line_col().0) {
                Some(block) => vec![block],
                None => return self.message("There is no code block here"),
            },
        };
        let rope = tab.editor.rope();
        let end_of = |line: usize| folio_editor::line_end(rope, line);
        // (From the end of the note back, so that the places of what is
        // still to be taken out stay where they are.)
        let mut written = Vec::new();
        let mut cleared = 0;
        for block in blocks.iter().rev() {
            let before = tab.shown.len();
            tab.shown
                .retain(|shown| line_of(&tab.editor, &shown.anchor) != Some(block.open));
            // (With the empty line between the block and what it printed,
            // if there is one: it was only there to set them apart.)
            if let Some((_, last)) = block.output {
                written.push((end_of(block.close), end_of(last)));
            }
            if block.output.is_some() || tab.shown.len() != before {
                cleared += 1;
            }
        }
        for (start, end) in written {
            tab.editor.replace_range(start, end, "");
        }
        tab.shown_version += 1;
        self.after_editor(None);
        self.message(match (all, cleared) {
            (_, 0) => "There is no output to clear".to_owned(),
            (false, _) => "Cleared this block's output".to_owned(),
            (true, 1) => "Cleared the output of 1 block".to_owned(),
            (true, blocks) => format!("Cleared the output of {blocks} blocks"),
        });
    }

    /// Change whether the output of the block the cursor is in is kept in
    /// the note, and have the block say so. What it last printed goes with
    /// the change: out of the note to be only shown, or into it.
    fn toggle_block_output(&mut self) {
        let root = self.session.root().to_path_buf();
        let keep_usually = self.settings.keep_output;
        let tab = &mut self.tabs[self.active];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let Some(block) = run::block_at(&lines, tab.editor.line_col().0) else {
            return self.message("There is no code block here");
        };
        let keep = !block.keep.unwrap_or(keep_usually);
        let rope = tab.editor.rope();
        let end_of = |line: usize| folio_editor::line_end(rope, line);
        let opens = folio_editor::line_start(rope, block.open);
        let fence = (opens, end_of(block.open));
        let said = run::fence_with(lines[block.open], keep);
        let Some(anchor) = tab.editor.anchor(opens) else {
            return;
        };
        // What is shown for this block now, if anything is.
        let had = tab
            .shown
            .iter()
            .position(|shown| line_of(&tab.editor, &shown.anchor) == Some(block.open))
            .map(|index| tab.shown.remove(index));
        // Changes are made from the end of the note back, so that the
        // places of those still to be made stay where they are.
        if keep {
            let mut links = Vec::new();
            for picture in had.iter().flat_map(|shown| &shown.pictures) {
                let extension = picture.rsplit('.').next().unwrap_or("png");
                let saved = std::fs::read(root.join(picture))
                    .and_then(|bytes| attach::save_asset(&root, "run", extension, &bytes));
                if let Ok(saved) = saved {
                    links.push(attach::relative(&tab.path, &saved));
                }
            }
            let page = had.as_ref().and_then(|shown| shown.page.as_ref());
            let page = page.and_then(|page| {
                let saved = std::fs::read(root.join(page))
                    .and_then(|bytes| attach::save_asset(&root, "run", "html", &bytes));
                saved.ok().map(|saved| attach::relative(&tab.path, &saved))
            });
            let written = had.map_or(String::new(), |shown| {
                run::output_with_page(&shown.text, &links, page.as_deref())
            });
            if !written.is_empty() && block.output.is_none() {
                let under = end_of(block.close);
                tab.editor
                    .replace_range(under, under, &format!("\n{written}"));
            }
        } else if let Some((first, last)) = block.output {
            let (text, written) = run::written_output(&lines, &block);
            let pictures = (written.iter())
                .filter_map(|written| attach::resolve(&tab.path, written))
                .collect();
            let page = run::written_page(&lines, &block)
                .and_then(|written| attach::resolve(&tab.path, &written));
            tab.editor
                .replace_range(end_of(first - 1), end_of(last), "");
            tab.shown.push(Shown {
                anchor,
                text,
                pictures,
                page,
            });
        } else if let Some(shown) = had {
            tab.shown.push(shown);
        }
        tab.editor.replace_range(fence.0, fence.1, &said);
        tab.shown_version += 1;
        self.after_editor(None);
        self.message(match keep {
            true => "This block's output is kept",
            false => "This block's output is only shown",
        });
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
        if !self.settings.spelling && !self.settings.autocorrect {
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
            "Spell check is off"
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
        let mut items: Vec<Item> = suggestions
            .into_iter()
            .map(|text| Item::new(text.clone(), "", Action::Replace { start, end, text }))
            .collect();
        // Or it is right as it is, and the dictionary is what is missing it.
        items.push(Item::new(
            format!("Keep \"{word}\" as a word"),
            "it is not marked again in this vault",
            Action::AcceptWord(word),
        ));
        self.overlay = Overlay::Picker(Picker::new(PickerKind::Spelling, items));
    }

    /// `zg`: the word under the cursor is fine, here and from now on.
    fn accept_word(&mut self) {
        if self.speller().is_none() {
            return self.no_speller();
        }
        match self.misspelling_here() {
            Some((_, _, word)) => self.keep_word(&word),
            None => self.message("Nothing here is misspelled"),
        }
    }

    /// Take a word as spelled correctly from now on, in this vault.
    fn keep_word(&mut self, word: &str) {
        let saved = self.speller.as_mut().map(|speller| speller.accept(word));
        self.message(match saved {
            Some(Err(e)) => format!("Could not keep \"{word}\": {e}"),
            _ => format!("\"{word}\" is a word in this vault now"),
        });
    }

    /// A key has been typed. If it ended a word that is misspelled, and it
    /// is clear what the word was meant to be, that is put in its place.
    fn autocorrect(&mut self, press: KeyPress) {
        if !self.settings.autocorrect || press.ctrl || press.alt {
            return;
        }
        let ends_word = match press.key {
            Key::Char(c) => {
                c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')')
            }
            Key::Enter => true,
            _ => false,
        };
        if !ends_word || self.speller().is_none() {
            return;
        }
        let tab = &self.tabs[self.active];
        let editor = &tab.editor;
        let typing = editor.keymap() == Keymap::Plain || editor.mode() == Mode::Insert;
        if !typing || tab.path.ends_with(".typ") {
            return;
        }
        // Where the word ended: just before what was typed, which after
        // Enter is the end of the line above.
        let rope = editor.rope();
        let (line, column) = editor.line_col();
        let text = editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let (line, end) = match press.key {
            Key::Enter if line > 0 => {
                let above = lines.get(line - 1).map_or(0, |above| above.chars().count());
                (line - 1, above)
            }
            Key::Enter => return,
            _ => (line, column.saturating_sub(1)),
        };
        let (Some(source), Some(speller)) = (lines.get(line), self.speller.as_ref()) else {
            return;
        };
        let found = speller
            .misspelling_at(source, spell::block_before(&lines, line), end)
            .filter(|word| word.end == end && end > 0);
        let Some(word) = found else { return };
        let typed: String = source.chars().skip(word.start).take(word.len()).collect();
        let Some(meant) = speller.correction(&typed) else {
            return;
        };
        let start = folio_editor::line_start(rope, line) + word.start;
        let doc = tab.note.id();
        let editor = &mut self.tabs[self.active].editor;
        editor.replace_range(start, start + word.len(), &meant);
        let cursor = editor.cursor();
        self.after_editor(None);
        self.message(format!(
            "{typed} \u{2192} {meant}   (Backspace puts it back)"
        ));
        self.corrected = Some(Corrected {
            doc,
            start,
            typed,
            meant,
            cursor,
        });
    }

    /// Backspace, straight after a word was put right for the typist: what
    /// was typed is put back. Any other key leaves the correction be.
    fn take_back_correction(&mut self, press: KeyPress) -> Option<Flow> {
        let corrected = self.corrected.as_ref()?;
        let tab = &self.tabs[self.active];
        let wanted = press.key == Key::Backspace
            && !press.ctrl
            && !press.alt
            && tab.note.id() == corrected.doc
            && tab.editor.cursor() == corrected.cursor;
        if !wanted {
            return None;
        }
        let Corrected {
            start,
            typed,
            meant,
            ..
        } = self.corrected.take()?;
        self.tab_mut()
            .editor
            .replace_range(start, start + meant.chars().count(), &typed);
        self.after_editor(None);
        self.message(format!("Left as \"{typed}\""));
        Some(Flow::Continue)
    }

    /// The other button of the mouse, on a place in the text: other
    /// spellings if the word there is misspelled, and otherwise the menu of
    /// quick actions, as it is anywhere else.
    pub fn context_click(&mut self, pos: Option<usize>) {
        self.pump();
        if !matches!(self.overlay, Overlay::None) {
            self.overlay = Overlay::None;
            return;
        }
        self.completion = None;
        // What is selected stays selected when it is what was pointed at:
        // the menu has things to do to it.
        let selected = self.tab().editor.selection();
        let pos = pos.filter(|pos| !selected.is_some_and(|(from, to)| (from..to).contains(pos)));
        if let Some(pos) = pos {
            self.tab_mut().editor.set_cursor(pos);
            if self.settings.spelling
                && self.speller().is_some()
                && self.misspelling_here().is_some()
            {
                return self.suggest_spelling();
            }
        }
        self.show_menu();
    }

    /// The things found wrong with the note's code, to choose one to go to.
    fn problem_items(&self) -> Vec<Item> {
        let tab = self.tab();
        let listed = tab.problems.iter().map(|problem| {
            let at = Some((problem.line, problem.columns.start));
            let path = tab.path.clone();
            Item::new(
                format!("line {}", problem.line + 1),
                problem.message.clone(),
                Action::Open { path, at },
            )
        });
        listed.collect()
    }

    /// `]d` and `[d`: the next thing found wrong, or the one before.
    fn go_to_problem(&mut self, forward: bool) {
        if !self.settings.checking {
            return self.message("Code checking is off");
        }
        let tab = self.tab();
        let here = tab.editor.line_col();
        let place = |problem: &Problem| (problem.line, problem.columns.start);
        let problems = &tab.problems;
        let found = if forward {
            let after = problems.iter().find(|problem| place(problem) > here);
            after.or(problems.first())
        } else {
            let before = problems.iter().rev().find(|problem| place(problem) < here);
            before.or(problems.last())
        };
        match found.map(|problem| (place(problem), problem.message.clone())) {
            Some(((line, column), message)) => {
                self.tab_mut().editor.jump_to(line, column);
                self.after_editor(None);
                self.message(message);
            }
            None => self.message("Nothing was found wrong"),
        }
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
        // What is on offer is for where the cursor was when it was offered.
        // If the cursor has been put somewhere else since (by the pointer,
        // say), there is nothing on offer there.
        let (line, column) = self.tab().editor.line_col();
        let stale = |offered: &Completion| offered.line != line || column < offered.start;
        if self.completion.as_ref().is_some_and(stale) {
            self.completion = None;
        }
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
        if !typing || editor.prompt().is_some() {
            // Having stopped typing, what was waved away may come back.
            self.dismissed = None;
            return;
        }
        let rope = editor.rope();
        let (line, column) = editor.line_col();
        let start = folio_editor::line_start(rope, line);
        let written: String = rope.slice(start..start + column).to_string();
        // What the line is part of says what could be meant: a Typst note,
        // code in some language, math, or prose.
        let text = editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let typst_note = tab.path.ends_with(".typ");
        let language = match typst_note {
            true => None,
            false => run::language_at(&lines, line),
        };
        let found = match language.as_deref() {
            _ if typst_note => assist::typing_typst(&written),
            Some("typst") => assist::typing_typst(&written),
            Some(run::OUTPUT) => None,
            Some(language) => assist::typing_code(&written, language),
            None => {
                let in_math = written.contains('\\') && spell::block_before(&lines, line).in_math();
                // A label in the note's header is written without its `#`.
                assist::typing_tag(&lines, line, &written)
                    .or_else(|| assist::typing(&written, in_math))
            }
        };
        let Some((at, typing)) = found else {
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
            Typing::Tag { typed, already } => {
                self.read_known();
                assist::tags(&typed, &self.known.labels, &already)
            }
            Typing::Typst(typed) => assist::typst(&typed),
            Typing::Code { owner, typed } => {
                // The names already written in the note's code of the kind.
                let language = language.unwrap_or_default();
                let alike: Vec<String> = run::blocks(&lines)
                    .into_iter()
                    .filter(|block| block.language == language)
                    .map(|block| block.code)
                    .collect();
                let written = assist::words(&alike.join("\n"));
                assist::code(&language, &owner, &typed, &tab.names, &written)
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
        // (And those the vault keeps that no note has yet.)
        for label in folio_core::labels::kept(self.session.root()) {
            if !labels
                .iter()
                .any(|known| known.eq_ignore_ascii_case(&label))
            {
                labels.push(label);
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

    /// If the vault's daemon has gone away (it was run by another window,
    /// or by an agent, that has closed), find the one there is now or run
    /// one here. What is typed meanwhile is kept, and reaches the vault once
    /// there is a daemon again.
    fn stay_connected(&mut self) {
        if self.session.is_connected() {
            self.retry = None;
            return;
        }
        if self.retry.is_some_and(|at| Instant::now() < at) {
            return;
        }
        if self.session.reconnect() {
            self.retry = None;
            return;
        }
        // Not yet: look again in a moment, whether or not a key is pressed.
        let pause = Duration::from_millis(400);
        self.retry = Some(Instant::now() + pause);
        let waker = self.options.waker.clone();
        self.session.runtime().spawn(async move {
            tokio::time::sleep(pause + Duration::from_millis(50)).await;
            waker();
        });
    }

    // ---- what a vault adds ----------------------------------------------------

    /// The vault's own commands: those in its settings, then those of its
    /// plugins. None of them, unless what the vault asks to run has been
    /// allowed.
    fn custom_commands(&self) -> Vec<Custom> {
        if !self.standing.in_force() {
            return Vec::new();
        }
        let asks = &self.vault_asks;
        asks.commands.iter().chain(&asks.plugins).cloned().collect()
    }

    // ---- whether what a vault asks to run is allowed --------------------------

    /// How it stands with what the vault asks to run.
    pub fn standing(&self) -> Standing {
        self.standing
    }

    /// What the vault asks to run, as it was when last looked at.
    pub fn vault_asks(&self) -> &Asks {
        &self.vault_asks
    }

    /// How it stands with some asks of this vault's: as the user has
    /// answered, where they are asked.
    fn standing_of(&self, asks: &Asks) -> Standing {
        if asks.is_empty() {
            return Standing::Nothing;
        }
        let answer = match (&self.options.trust, &self.unkept) {
            (Trust::Given, _) => return Standing::Allowed,
            (Trust::Asked(_), Some(here)) => here.clone(),
            (Trust::Asked(Some(record)), None) => record.answer(self.session.root()),
            (Trust::Asked(None), None) => Answer::default(),
        };
        answer.standing(&asks.fingerprint())
    }

    /// Look again at what the vault asks to run: what its settings ask, as
    /// they were last read, and what its plugins now ask. This is done
    /// when the vault is opened, when its settings are read again (which
    /// is when one is changed here), and before its own commands are
    /// listed or run, since a plugin is a folder that can be put there at
    /// any time. What is found is in force only if it is what was allowed;
    /// and what has had no answer is to be put to the user.
    fn look_again(&mut self) {
        let plugins = extend::plugins(self.session.root());
        self.take_asks(Asks::of(&self.saved, plugins));
    }

    /// Have these be what the vault asks, and the settings as that leaves
    /// them: with what it asks, or with none of it.
    fn take_asks(&mut self, asks: Asks) {
        let was = self.standing.in_force();
        self.standing = self.standing_of(&asks);
        let before = std::mem::replace(&mut self.vault_asks, asks);
        let ran = std::mem::take(&mut self.settings.run);
        // (The agent that is talked to is the vault's again, if another
        // was only standing in for it.)
        if std::mem::take(&mut self.stands_in) {
            self.settings.agent = self.saved.agent.clone();
        }
        match self.standing.in_force() {
            true => trust::grant(&mut self.settings, &self.saved),
            false => self.stands_in = trust::withhold(&mut self.settings),
        }
        // What the vault ran code with is not what runs it now. So what was
        // kept going with it is let go of: the Python that looks code over,
        // which is the one that runs it, and what each note's blocks have
        // been running in. And a block that a command of the vault's is
        // running is stopped.
        if self.settings.run != ran {
            self.checker = None;
            for tab in &mut self.tabs {
                tab.asked = None;
                tab.python = run::Session::default();
                let theirs = |running: &&mut Running| was && ran.contains_key(&running.language);
                if let Some(running) = tab.running.as_mut().filter(theirs) {
                    running.queue.clear();
                    running.handle.stop();
                }
            }
        }
        // Nor does an agent of the vault's go on running once it is not
        // one of the agents there are.
        let agents = &self.settings.agents;
        let gone = |spec: &&crate::agent::Spec| was && !agents.contains(spec);
        let gone: Vec<&str> = (before.agents.iter().filter(gone))
            .map(|spec| spec.name.as_str())
            .collect();
        let root = self.session.root();
        for talk in self.talk.iter_mut().chain(&mut self.away) {
            if gone.contains(&talk.spec.as_str())
                && let Some(link) = &talk.link
            {
                link.stop();
                talk.keep(root, true);
            }
        }
        let unasked = self.asked_about.as_deref() != Some(&self.vault_asks.fingerprint());
        self.trust_due = self.standing == Standing::Unanswered && unasked;
    }

    /// Put to the user what the vault asks to run, if that is waiting to
    /// be put to them and nothing else is up.
    fn raise_trust(&mut self) {
        if self.trust_due && matches!(self.overlay, Overlay::None) {
            self.ask_trust();
        }
    }

    /// List what the vault asks to run, to be allowed or left off.
    fn ask_trust(&mut self) {
        self.trust_due = false;
        self.asked_about = Some(self.vault_asks.fingerprint());
        self.completion = None;
        self.from_settings = false;
        self.open_picker(PickerKind::Trust);
    }

    fn trust_items(&self) -> Vec<Item> {
        let width = self.picker_columns;
        let asked = self.vault_asks.fingerprint();
        let answer = |allow: bool, standing: Standing| {
            let action = Action::Trust {
                allow,
                asked: asked.clone(),
            };
            let label = if allow { "Allow" } else { "Leave off" };
            Item::new(label, "", action)
                .checked(self.standing == standing)
                .when(When::Browsing)
        };
        let mut items = vec![
            answer(false, Standing::Refused),
            answer(true, Standing::Allowed),
        ];
        let read =
            |label: String, detail: String| Item::new(label, detail, Action::Read).checked(false);
        for asked in self.vault_asks.listed() {
            let mut name = trust::folded(&asked.name, width).into_iter();
            let first = name.next().unwrap_or_default();
            let fits = name.len() == 0
                && first
                    .chars()
                    .chain(asked.kind.chars())
                    .map(crate::markdown::columns_of)
                    .sum::<usize>()
                    + 3
                    <= width;
            if fits {
                items.push(Item::new(first, asked.kind, Action::TrustHeading).checked(false));
            } else {
                items.push(Item::new(first, "", Action::TrustHeading).checked(false));
                items.extend(name.map(|more| read(more, String::new())));
                items.extend(
                    trust::folded(&asked.kind, width)
                        .into_iter()
                        .map(|line| read(line, String::new())),
                );
            }
            let runs = trust::folded(&asked.runs, width - 2).into_iter();
            items.extend(runs.map(|row| read(format!("  {row}"), String::new())));
        }
        items
    }

    /// Take the user's answer to what the vault asks to run: to what was
    /// listed for them, which is what `asked` is the fingerprint of. If the
    /// vault asks something else by now, that has not been answered.
    fn answer_trust(&mut self, allow: bool, asked: &str) {
        self.keep_answer(allow, asked);
        self.look_again();
        match (allow, self.standing) {
            (true, Standing::Allowed) => self.message("Allowed"),
            (false, Standing::Refused) => self.message("Left off"),
            _ => {}
        }
    }

    /// Keep an answer to asks of a fingerprint: in the user's record, where
    /// there is one. An answer that is kept nowhere holds here, for as
    /// long as the vault is open.
    fn keep_answer(&mut self, allow: bool, asked: &str) {
        let kept = match &self.options.trust {
            Trust::Asked(Some(record)) => record.take(self.session.root(), allow, asked),
            Trust::Asked(None) | Trust::Given => Err(std::io::ErrorKind::Unsupported.into()),
        };
        match kept {
            Ok(()) => self.unkept = None,
            Err(e) => {
                if matches!(self.options.trust, Trust::Asked(Some(_))) {
                    tracing::warn!("could not keep what was answered: {e}");
                }
                self.unkept.get_or_insert_default().take(allow, asked);
            }
        }
    }

    /// The Space menu as this vault has it: with its own commands, and the
    /// keys it has changed.
    fn menu(&self) -> Menu {
        let settings = &self.settings;
        let states = vec![
            (Command::TogglePanel, settings.panel),
            (Command::ToggleRendered, settings.rendered),
            (Command::TogglePreview, settings.preview),
            (Command::ToggleFetchPackages, settings.fetch_packages),
            (Command::ToggleNumbers, settings.numbers != Numbers::Off),
            (Command::ToggleSpelling, settings.spelling),
            (Command::ToggleSuggestions, settings.suggestions),
            (Command::ToggleChecking, settings.checking),
            (Command::ToggleAutocorrect, settings.autocorrect),
            (Command::ToggleAutosave, settings.autosave),
            (Command::ToggleKeepOutput, settings.keep_output),
            (Command::ToggleRunOnOpen, settings.run_on_open),
            (Command::ToggleSmoothScroll, settings.smooth_scroll),
            (Command::ToggleFullscreen, self.fullscreen),
        ];
        Menu::with(&self.settings.keys, &self.custom_commands()).showing(states)
    }

    /// Put up the Space menu. What the vault asks to run is looked at
    /// again first; and if that is something it has not asked before, it
    /// is put to the user in the menu's place, since what is on the menu
    /// goes by the answer.
    fn show_menu(&mut self) {
        self.look_again();
        match self.trust_due {
            true => self.ask_trust(),
            false => self.overlay = Overlay::Menu(self.menu()),
        }
    }

    /// Run one of the vault's own commands on the note being shown. It runs
    /// off to one side; what it prints is dealt with when it has finished.
    fn run_custom(&mut self, index: usize) {
        // (As the vault's commands are now, and are allowed now: not as
        // they were when the list they were chosen from was made.)
        let listed = self.custom_commands();
        self.look_again();
        let command = self.custom_commands().into_iter().nth(index);
        let Some(command) = command.filter(|command| listed.get(index) == Some(command)) else {
            return self.message("That command is no longer there");
        };
        let tab = &self.tabs[self.active];
        let editor = &tab.editor;
        let rope = editor.rope();
        let line = editor.line_col().0;
        // What it is given: what is selected, or the cursor's line; all of
        // the note; or nothing.
        let stretch = match command.input.as_str() {
            "note" => Some((0, rope.len_chars())),
            "selection" => Some(editor.selection().unwrap_or((
                folio_editor::line_start(rope, line),
                folio_editor::line_end(rope, line),
            ))),
            _ => None,
        };
        let input = stretch.map(|(start, end)| rope.slice(start..end).to_string());
        let given = stretch.and_then(|(start, end)| {
            let after = (end < rope.len_chars())
                .then(|| editor.anchor(end))
                .flatten();
            Some((editor.anchor(start)?, after))
        });
        let whole_lines = input.as_deref().is_some_and(|text| text.ends_with('\n'));
        let (doc, note) = (tab.note.id(), tab.path.clone());
        let root = self.session.root().to_path_buf();
        let (finished, waker) = (self.customs.0.clone(), self.options.waker.clone());
        self.message(format!("Running {}\u{2026}", command.name));
        std::thread::spawn(move || {
            let ran = extend::run(&command, &root, &note, line, input.as_deref());
            let done = Finished {
                doc,
                command,
                given,
                whole_lines,
                ran,
            };
            if finished.send(done).is_ok() {
                waker();
            }
        });
    }

    /// Do with what one of the vault's commands printed what the command
    /// says is to be done with it.
    fn finish_custom(&mut self, done: Finished) {
        let Some(index) = self.tabs.iter().position(|tab| tab.note.id() == done.doc) else {
            return;
        };
        let Finished {
            command,
            given,
            whole_lines,
            ran,
            ..
        } = done;
        let name = &command.name;
        let editor = &mut self.tabs[index].editor;
        if !ran.ok {
            editor.set_message(ran.text);
            return self.settle(index);
        }
        let printed = ran.text.trim_end_matches('\n');
        let length = editor.rope().len_chars();
        match command.output.as_str() {
            "insert" => {
                let at = editor.cursor().min(length);
                editor.replace_range(at, at, printed);
                editor.set_message(format!("{name}: put in at the cursor"));
            }
            "replace" => {
                let place = given.as_ref().and_then(|(start, end)| {
                    let end = match end {
                        Some(end) => editor.resolve(end)?,
                        None => length,
                    };
                    Some((editor.resolve(start)?, end))
                });
                match place.filter(|(start, end)| start <= end) {
                    Some((start, end)) => {
                        // Whole lines stay whole lines.
                        let ending = if whole_lines { "\n" } else { "" };
                        editor.replace_range(start, end, &format!("{printed}{ending}"));
                        editor.set_message(format!("{name}: done"));
                    }
                    None => editor.set_message(format!(
                        "{name}: what it was given is no longer there to replace"
                    )),
                }
            }
            "append" => {
                let text = editor.text();
                let lead = if text.is_empty() || text.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                editor.replace_range(length, length, &format!("{lead}{printed}\n"));
                editor.set_message(format!("{name}: added to the end of the note"));
            }
            _ => {
                // Said on the status line, as much of it as fits there.
                let said = printed.lines().find(|line| !line.trim().is_empty());
                editor.set_message(match said {
                    Some(said) => format!("{name}: {}", said.trim()),
                    None => format!("{name}: done"),
                });
            }
        }
        self.settle(index);
    }

    /// Send on what was just written in a tab's note that was not typed.
    fn settle(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        for update in tab.editor.take_updates() {
            tab.note.push_update(update);
        }
        if tab.editor.take_needs_sync() {
            tab.note.request_sync();
        }
    }

    // ---- an agent ----------------------------------------------------------

    /// The conversation with an agent, if one has been started: the one
    /// that is shown.
    pub fn agent(&self) -> Option<&Talk> {
        self.talk.as_ref()
    }

    /// Every conversation there is: the one that is shown, and then those
    /// that are going on out of sight.
    pub fn agents(&self) -> impl Iterator<Item = &Talk> {
        self.talk.iter().chain(&self.away)
    }

    /// Have the conversation with one of the agents be the one that is
    /// shown. The one that was goes on with what it is doing, out of
    /// sight. If that agent has not been talked to since the vault was
    /// opened, nothing is shown until it is.
    fn show_agent(&mut self, name: &str) {
        if let Some(mut shown) = self.talk.take_if(|talk| talk.spec != name) {
            shown.focused = false;
            shown.keep(self.session.root(), true);
            self.away.push(shown);
        }
        if let Some(at) = self.away.iter().position(|talk| talk.spec == name) {
            let mut talk = self.away.remove(at);
            talk.shown_anew();
            self.talk = Some(talk);
        }
    }

    /// What an agent is doing, in a word, for the list of them: nothing,
    /// for one that is not running.
    fn agent_doing(&self, name: &str) -> &'static str {
        match self.agents().find(|talk| talk.spec == name) {
            Some(talk) if talk.asking.is_some() => "asking",
            Some(talk) => match talk.status {
                Status::Starting => "starting",
                Status::Working => "working",
                Status::Ready => "idle",
                Status::Stopped => "",
            },
            None => "",
        }
    }

    /// The agents there are to talk to, the one that is chosen marked, each
    /// with what it is doing.
    fn agent_items(&self) -> Vec<Item> {
        let current = &self.settings.agent;
        let row = |spec: &crate::agent::Spec| {
            let doing = self.agent_doing(&spec.name);
            Item::new(
                spec.name.clone(),
                doing,
                Action::SetAgent(spec.name.clone()),
            )
            .checked(spec.name == *current)
        };
        self.settings.agents.iter().map(row).collect()
    }

    /// What an agent that cannot be seen is asking leave for: one that is
    /// not the one shown, or whose panel is out of sight. Nobody would
    /// know it was waiting.
    fn who_asks(&self) -> Option<String> {
        let hidden = self.talk.iter().filter(|talk| talk.hidden);
        hidden.chain(&self.away).find_map(|talk| {
            let asking = talk.asking.as_ref()?;
            Some(format!("{} asks: {}", talk.spec, asking.title))
        })
    }

    /// Whether the keys are going to the agent rather than to the note.
    fn talking(&self) -> bool {
        (self.talk.as_ref()).is_some_and(|talk| talk.focused && !talk.hidden)
    }

    /// Have the keys go to the agent's panel, or back to the note: as a
    /// click on one or the other does.
    pub fn focus_agent(&mut self, focused: bool) {
        let mut taken = false;
        if let Some(talk) = self.talk.as_mut().filter(|talk| talk.focused != focused) {
            talk.focused = focused && !talk.hidden;
            talk.version += 1;
            taken = talk.focused;
        }
        if taken {
            self.leave_typing();
        }
    }

    /// Leave off typing in the note, or selecting in it, when the keys go
    /// somewhere else: coming back to the note is then coming back to
    /// Normal mode, whatever it was left in.
    fn leave_typing(&mut self) {
        self.completion = None;
        // (Nor has a terminal got them: whatever asked has them next.)
        self.focus_terminal(false);
        let editor = &self.tab().editor;
        if editor.keymap() == Keymap::Modal && editor.mode() != Mode::Normal {
            let request = self.tab_mut().editor.key(KeyPress::plain(Key::Esc));
            self.after_editor(request);
        }
    }

    /// The keys of the Space menu that have to do with the agent's panel,
    /// as they are said, for the panel to say them.
    fn agent_keys(&self) -> crate::talk::Keys {
        let menu = self.menu();
        let said = |command: Command| {
            let keys = menu.key_of(Bound::Command(command));
            keys.map_or(String::new(), commands::spoken)
        };
        crate::talk::Keys {
            talk: said(Command::Agent),
            hide: said(Command::HideAgent),
            end: said(Command::StopAgent),
        }
    }

    /// Answer what the agent is asking leave for with one of its choices,
    /// as a click on it does.
    pub fn agent_choice(&mut self, choice: usize) {
        if let Some(talk) = self.talk.as_mut()
            && talk
                .asking
                .as_ref()
                .is_some_and(|asking| choice < asking.choices.len())
        {
            talk.answer(Some(choice));
        }
    }

    /// List the values one of the agent's settings can have (its models,
    /// say), the one it has marked and selected.
    fn choose_agent_value(&mut self, id: &str) {
        let settings = self.talk.iter().flat_map(|talk| &talk.settings);
        let Some(setting) = settings.into_iter().find(|setting| setting.id == id) else {
            return;
        };
        let item = |offer: &crate::agent::Offer| {
            let action = Action::SetAgentValue {
                id: id.to_owned(),
                value: offer.value.clone(),
            };
            Item::new(offer.name.clone(), offer.about.clone(), action)
                .checked(offer.value == setting.current)
        };
        let mut picker = Picker::new(
            PickerKind::AgentValues,
            setting.values.iter().map(item).collect(),
        );
        picker.named = Some(setting.name.clone());
        let current = |offer: &crate::agent::Offer| offer.value == setting.current;
        picker.selected = setting.values.iter().position(current).unwrap_or(0);
        self.overlay = Overlay::Picker(picker);
    }

    /// Have one of the agent's settings be a value, now and whenever this
    /// agent is started again.
    fn set_agent_value(&mut self, id: String, value: String) {
        let Some(talk) = self.talk.as_ref() else {
            return self.message("No agent running");
        };
        if !(talk.link.as_ref()).is_some_and(|link| link.set(&id, &value)) {
            return self.message("No agent running");
        }
        let setting = talk.settings.iter().find(|setting| setting.id == id);
        let said = setting.map(|setting| {
            let offer = setting.values.iter().find(|offer| offer.value == value);
            let named = offer.map_or(value.as_str(), |offer| offer.name.as_str());
            format!("{}: {named}", setting.name)
        });
        let agent = talk.spec.clone();
        let chosen = self.settings.agent_choices.entry(agent).or_default();
        chosen.insert(id, value);
        self.save_settings();
        if let Some(said) = said {
            self.message(said);
        }
    }

    /// Put back what another writer last changed in the note being shown,
    /// if it is still as they left it. It is put back as a change of one's
    /// own, which `u` undoes like any other.
    fn undo_others(&mut self) {
        let tab = &mut self.tabs[self.active];
        let Some(change) = tab.others.pop() else {
            return self.message("Nothing of anyone else's to undo");
        };
        let editor = &mut tab.editor;
        let length = editor.rope().len_chars();
        let start = editor.resolve(&change.start);
        let end = match &change.end {
            Some(end) => editor.resolve(end),
            None => Some(length),
        };
        let who = change.who;
        let place = start
            .zip(end)
            .filter(|(start, end)| start <= end && *end <= length);
        let unchanged = place.filter(|(start, end)| editor.rope().slice(*start..*end) == change.is);
        let Some((start, end)) = unchanged else {
            return self.message(format!("{who}'s change has been edited since"));
        };
        editor.replace_range(start, end, &change.was);
        self.after_editor(None);
        self.message(format!("Put back what {who} changed"));
    }

    /// What someone else last did to a note since this window opened the
    /// vault, if the note is still as they left it: whether or not the
    /// note is open here.
    fn theirs_in(&self, id: DocId) -> anyhow::Result<Option<crate::theirs::Theirs>> {
        let (me, since) = (&self.options.actor, self.began);
        if let Some(tab) = self.tabs.iter().find(|tab| tab.note.id() == id) {
            return Ok(crate::theirs::last(&tab.note.doc(), me, since)?);
        }
        let note = self.session.open_id(id)?;
        let found = crate::theirs::last(&note.doc(), me, since);
        self.session.close(note);
        Ok(found?)
    }

    /// The notes that someone else has changed since this window opened
    /// the vault and that are still as they left them, the last changed
    /// first: each with who it was and how long ago, and what can be done
    /// about it. A note of theirs that was not there before is one of
    /// them.
    fn changed_items(&self) -> anyhow::Result<Vec<Item>> {
        // What has been changed has been written down by now: a note
        // whose file is older than this window's time here is as it was.
        self.session.flush()?;
        let root = self.session.root();
        let written = |path: &str| {
            let file = std::fs::metadata(root.join(path)).ok()?;
            let since = file.modified().ok()?.duration_since(std::time::UNIX_EPOCH);
            Some(since.ok()?.as_secs() as i64)
        };
        let now = crate::theirs::now();
        let mut found = Vec::new();
        for note in self.session.overview()? {
            let path = note.path.to_string();
            let open = self.tabs.iter().any(|tab| tab.note.id() == note.id);
            // (To within what a clock, or a kind of disk, can be out by.)
            let lately = written(&path).is_some_and(|at| at + 2 >= self.began);
            if !open && !lately {
                continue;
            }
            // (A note that cannot be read just now is passed over.)
            if let Ok(Some(theirs)) = self.theirs_in(note.id) {
                found.push((path, theirs));
            }
        }
        found.sort_by(|(one, a), (other, b)| b.when.cmp(&a.when).then_with(|| one.cmp(other)));
        let row = |(path, theirs): (String, crate::theirs::Theirs)| {
            let when = ago(now - theirs.when);
            let open = Action::ShowChange { path: path.clone() };
            match theirs.before {
                Some(_) => Item::new(path.clone(), format!("{}  {when}", theirs.who), open)
                    .button("undo", Action::UndoChange { path }),
                // What was not there before is put back by deleting it,
                // which is asked about like any deleting.
                None => Item::new(path.clone(), format!("{}  {when}  new", theirs.who), open)
                    .button("delete", Action::DeleteNote { path }),
            }
        };
        Ok(found.into_iter().map(row).collect())
    }

    /// Show a note that someone else has changed, with what they changed
    /// marked as it is when a note is changed while it is open, and the
    /// cursor on it: `Space a u` then puts it back.
    fn show_change(&mut self, path: &str) {
        self.remember_here();
        if !self.open_note(path, None) {
            return;
        }
        let id = self.tab().note.id();
        let before = match self.theirs_in(id) {
            Ok(Some(theirs)) => theirs.before.map(|before| (theirs.who, before)),
            Ok(None) => None,
            Err(e) => return self.message(format!("{e:#}")),
        };
        // (A note they made is all theirs: there is nothing in it to mark.)
        let Some((who, before)) = before else {
            return;
        };
        let line = mark_theirs(&mut self.tabs[self.active], who, &before);
        if let Some(line) = line {
            self.place_cursor(|editor| editor.jump_to(line, 0));
        }
    }

    /// Put a note back as it was before what someone else last changed in
    /// it, without its having to be open: as one change of one's own, which
    /// is in the note's history like any other.
    fn undo_change(&mut self, path: &str) {
        let found = self.note_id(path).and_then(|id| {
            let theirs = self.theirs_in(id)?;
            Ok(theirs.map(|theirs| (id, theirs)))
        });
        let (id, who, before) = match found {
            Ok(Some((id, theirs))) => match theirs.before {
                Some(before) => (id, theirs.who, before),
                None => return self.message(format!("{} made {path}", theirs.who)),
            },
            Ok(None) => return self.message(format!("{path} is not as anyone else left it")),
            Err(e) => return self.message(format!("{e:#}")),
        };
        let edits = |text: &str| crate::theirs::back_to(&before, text);
        match self.edit_note(id, edits) {
            Ok(_) => self.message(format!("Put back what {who} changed in {path}")),
            Err(e) => self.message(format!("Could not change {path}: {e:#}")),
        }
    }

    /// Bring up the conversation with the agent, starting the agent if it
    /// is not running.
    fn open_agent(&mut self) {
        self.leave_typing();
        // An agent of the vault's is started only while what the vault asks
        // to run is, now, what was allowed. If it asks something it has
        // not asked before, that is put to the user first: which agent
        // there is to start goes by the answer.
        self.look_again();
        if self.trust_due {
            return self.ask_trust();
        }
        // (The agent that is chosen is the one whose conversation is shown.)
        let chosen = self.settings.agent.clone();
        self.show_agent(&chosen);
        let keys = self.agent_keys();
        if let Some(talk) = self.talk.as_mut() {
            talk.hidden = false;
            talk.focused = true;
            talk.keys = keys.clone();
            talk.version += 1;
            if talk.link.is_some() {
                return;
            }
        }
        let wanted = &self.settings.agent;
        let mut known = self.settings.agents.iter();
        let Some(spec) = known.find(|spec| spec.name == *wanted).cloned() else {
            return self.message(format!("No agent called {wanted}"));
        };
        // The agent is given the vault's own tools, so that what it writes
        // goes through the vault like anyone else's writing, under its name.
        let root = self.session.root().to_path_buf();
        let tools = folio_binary().map(|command| Tools {
            name: "folio".to_owned(),
            command,
            args: vec![
                "--vault".to_owned(),
                root.to_string_lossy().into_owned(),
                "--as".to_owned(),
                slug(&spec.name),
                "mcp".to_owned(),
            ],
        });
        // What was said with it before, here or another day, is where the
        // conversation goes on from; and the agent is asked for the session
        // it had then, so that it goes on from there as well.
        let mut talk = match self.talk.take() {
            Some(talk) => talk,
            None => Talk::open(&root, spec.name.clone()),
        };
        let waker = self.options.waker.clone();
        talk.start(Agent::start(
            &spec,
            &root,
            tools,
            talk.session.clone(),
            waker,
        ));
        talk.keys = keys;
        self.talk = Some(talk);
    }

    /// Put away what has been said with the agent that is talked to, and
    /// start with it afresh. What was said is kept where it was put.
    fn new_conversation(&mut self) {
        let root = self.session.root().to_path_buf();
        let spec = match self.talk.take() {
            Some(mut talk) => {
                if let Some(link) = &talk.link {
                    link.stop();
                }
                talk.keep(&root, true);
                talk.spec
            }
            None => self.settings.agent.clone(),
        };
        if let Err(e) = crate::talk::put_away(&root, &spec) {
            return self.message(format!("Could not put the conversation away: {e}"));
        }
        self.open_agent();
    }

    /// A key while the agent's panel has the keys.
    fn agent_key(&mut self, press: KeyPress) -> Flow {
        let Some(talk) = self.talk.as_mut() else {
            return Flow::Continue;
        };
        talk.version += 1;
        // What the agent is asking leave for comes before anything else.
        if let Some(asking) = &talk.asking {
            let offered = asking.choices.len();
            match press.key {
                Key::Char(digit @ '1'..='9') if (digit as usize - '1' as usize) < offered => {
                    talk.answer(Some(digit as usize - '1' as usize))
                }
                Key::Char('y') | Key::Enter => talk.answer(talk.choice_of("allow")),
                Key::Char('n') => talk.answer(talk.choice_of("reject")),
                Key::Esc => talk.answer(None),
                _ => {}
            }
            return Flow::Continue;
        }
        match (press.key, press.ctrl) {
            (Key::Esc, _) => talk.focused = false,
            (Key::Char('c'), true) => match (&talk.link, talk.status) {
                (Some(link), Status::Working) => link.cancel(),
                _ => talk.focused = false,
            },
            (Key::Enter, _) => self.say_to_agent(),
            (Key::Char('w'), true) if talk.input.is_empty() => {
                talk.hidden = true;
                talk.focused = false;
            }
            // Anything else is for the line that is typed in.
            _ => {
                field::key(&mut talk.input, &mut talk.back, press);
            }
        }
        Flow::Continue
    }

    /// Say to the agent what has been typed to it. It is told which note is
    /// being shown, as what "this" is.
    fn say_to_agent(&mut self) {
        let path = self.tab().path.clone();
        let file = self.session.root().join(&path);
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        let typed = std::mem::take(&mut talk.input);
        talk.back = 0;
        let text = typed.trim();
        if text.is_empty() {
            return;
        }
        let blocks = vec![
            serde_json::json!({ "type": "resource_link", "uri": file_uri(&file), "name": path }),
            serde_json::json!({ "type": "text", "text": text }),
        ];
        talk.say(text.to_owned(), blocks);
    }

    /// Take in what the agents have said, done and asked since the last
    /// look: the one that is shown, and those going on out of sight.
    fn pump_agent(&mut self) {
        let working = |all: &Workspace| {
            let at_work = |talk: &&Talk| talk.status == Status::Working;
            all.agents().filter(at_work).count()
        };
        let before = working(self);
        if let Some(talk) = self.talk.take() {
            self.talk = Some(self.pump_talk(talk));
        }
        let away = std::mem::take(&mut self.away);
        self.away = (away.into_iter())
            .map(|talk| self.pump_talk(talk))
            .collect();
        // The list of agents, while it is up, says what each is doing now;
        // and the list of what others have changed is made again when an
        // agent has finished what it was at, which may have been changing
        // notes.
        let finished = working(self) < before;
        let items = match &self.overlay {
            Overlay::Picker(picker) if picker.kind == PickerKind::Agents => self.agent_items(),
            Overlay::Picker(picker) if picker.kind == PickerKind::Changed && finished => {
                match self.changed_items() {
                    Ok(items) => items,
                    Err(_) => return,
                }
            }
            _ => return,
        };
        if let Overlay::Picker(picker) = &mut self.overlay {
            picker.replace_source(items);
        }
    }

    /// The same for one of them. (It is taken out of where it is kept
    /// while this is done, so that the vault can answer what it asks.)
    fn pump_talk(&mut self, mut talk: Talk) -> Talk {
        // (One that has stopped has nothing new to say.)
        let events = talk.link.as_ref().map_or(Vec::new(), Agent::take);
        let mut asked = Vec::new();
        for event in events {
            // What was chosen for this agent before is chosen again, ahead
            // of anything that is said to it.
            if matches!(event, Asked::Ready(_)) {
                let chosen = self.settings.agent_choices.get(&talk.spec);
                for (id, value) in chosen.into_iter().flatten() {
                    let can = |setting: &crate::agent::Setting| {
                        let offered = setting.values.iter().any(|offer| offer.value == *value);
                        setting.id == *id && setting.current != *value && offered
                    };
                    if let (true, Some(link)) = (talk.settings.iter().any(can), &talk.link) {
                        link.set(id, value);
                    }
                }
            }
            asked.extend(talk.take(event));
        }
        // What has been said since it was last written down is written
        // down, to be there another day.
        talk.keep(self.session.root(), false);
        // What it asks of the vault, the vault answers.
        for ask in asked {
            let answer = match &ask {
                Asked::Read {
                    path, line, limit, ..
                } => self
                    .read_for_agent(
                        path,
                        line.unwrap_or(1).saturating_sub(1),
                        limit.unwrap_or(usize::MAX),
                    )
                    .map(|content| serde_json::json!({ "content": content })),
                Asked::Write { path, content, .. } => self
                    .write_for_agent(&slug(&talk.spec), path, content)
                    .map(|()| serde_json::json!({})),
                _ => continue,
            };
            let (Asked::Read { request, .. } | Asked::Write { request, .. }) = &ask else {
                continue;
            };
            match (&talk.link, answer) {
                (Some(link), Ok(result)) => link.respond(request, result),
                (Some(link), Err(e)) => link.refuse(request, &format!("{e:#}")),
                (None, _) => {}
            }
        }
        talk
    }

    fn read_for_agent(&self, path: &str, first: usize, limit: usize) -> anyhow::Result<String> {
        use std::io::{BufRead, BufReader};
        let root = self.session.root();
        let inside = vault_path(root, Path::new(path))
            .ok_or_else(|| anyhow::anyhow!("{path} is outside the vault"))?;
        if let Some(tab) = self.tabs.iter().find(|tab| tab.path == inside) {
            let rope = tab.editor.rope();
            let start = rope.line_to_char(first.min(rope.len_lines()));
            let end = rope.line_to_char(first.saturating_add(limit).min(rope.len_lines()));
            return Ok(rope.slice(start..end).to_string());
        }
        self.session.flush()?;
        let file = root.join(&inside);
        if first == 0 && limit == usize::MAX {
            return Ok(std::fs::read_to_string(file)?);
        }
        let mut reader = BufReader::new(std::fs::File::open(file)?);
        for _ in 0..first {
            if reader.skip_until(b'\n')? == 0 {
                return Ok(String::new());
            }
        }
        let mut content = String::new();
        for _ in 0..limit {
            if reader.read_line(&mut content)? == 0 {
                break;
            }
        }
        Ok(content)
    }

    /// Write a file of the vault for an agent. A note is written through
    /// the vault, as the agent's own change: it merges with what is being
    /// typed, and is in the note's history under the agent's name.
    fn write_for_agent(&mut self, agent: &str, path: &str, content: &str) -> anyhow::Result<()> {
        let root = self.session.root().to_path_buf();
        let inside = vault_path(&root, Path::new(path)).ok_or_else(|| {
            anyhow::anyhow!("{path} is not in the vault, and folio writes only what is")
        })?;
        if NotePath::parse(&inside).is_err() {
            // Not a note: a file like any other.
            let file = root.join(&inside);
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            return Ok(std::fs::write(file, content)?);
        }
        let holds = self.holds;
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == inside) {
            // Open here: the change is made on a copy of the note and taken
            // in as another writer's, so that the cursor keeps its place.
            let copy = folio_core::NoteDoc::from_bytes(&tab.note.doc().snapshot()?)?;
            let update = copy.set_text(agent, content)?;
            take_in(tab, std::slice::from_ref(&update));
            tab.unwritten |= !update.is_empty() && (holds || tab.note.is_draft());
            tab.note.push_update(update);
            if tab.editor.take_needs_sync() {
                tab.note.request_sync();
            }
            return Ok(());
        }
        // (A note that is not there yet is made with nothing in it, so
        // that what is written in it is the agent's writing, in its
        // history as elsewhere, and not this window's.)
        let (note, _) = self.session.open(&inside, String::new)?;
        let update = note.doc().set_text(agent, content)?;
        note.push_update(update);
        self.session.close(note);
        self.session.flush()
    }

    /// What is switched on and off.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Merge local changes with the current settings file. Preserve pending vault commands until their fingerprint is approved.
    fn save_settings(&mut self) {
        let mut ours = self.settings.clone();
        if !self.standing.in_force() {
            trust::grant(&mut ours, &self.saved);
        }
        if self.stands_in {
            ours.agent = self.saved.agent.clone();
        }
        // What these settings ask, if nobody else has changed the file;
        // and whether that is in force, which it is if it was allowed or
        // if it was changed here, by whoever is at the window.
        let plugins = self.vault_asks.plugins.clone();
        let here = Asks::of(&ours, plugins.clone());
        let held = self.standing.in_force();
        match ours.save_over(self.session.root(), &self.saved) {
            Ok(now) => {
                // An allowance follows a change that was made here.
                let written = Asks::of(&now, plugins);
                if held && written == here && written != self.vault_asks {
                    self.keep_answer(true, &written.fingerprint());
                }
                // What is the user's own is as it is here, whatever the
                // file has come to say of it.
                let mut settings = match self.options.own {
                    Some(_) => now.clone().with_own_of(&self.settings),
                    None => now.clone(),
                };
                // (And what the vault asks is as it is in force here,
                // until it has been looked at again.)
                trust::grant(&mut settings, &self.settings);
                self.settings = settings;
                self.saved = now;
                self.look_again();
            }
            Err(e) => tracing::warn!("could not save settings: {e}"),
        }
        // And what is the user's own, where every vault has it from.
        if let Some(folder) = &self.options.own {
            match self.settings.save_own(folder, Some(&self.saved_own)) {
                Ok(replaced) => {
                    self.saved_own = self.settings.clone();
                    if replaced {
                        self.message(
                            "Your settings.json could not be read; it is kept as settings.unreadable.json",
                        );
                    }
                }
                Err(e) => tracing::warn!("could not keep your own settings: {e}"),
            }
        }
    }

    /// A file dropped on the window: a picture is linked from the note where
    /// the cursor is (and copied into the vault if it is not in it), a note
    /// of this vault is opened.
    pub fn drop_file(&mut self, file: &Path) {
        self.pump();
        self.overlay = Overlay::None;
        self.from_page = false;
        let root = self.session.root().to_path_buf();
        // A folder is a vault to open, once it has been said that it is
        // meant: a folder that is not one yet has folio's own put in it.
        if file.is_dir() {
            let name = vaults::name(file);
            let ask = vec![
                Item::new(
                    format!("Open {name} as a vault"),
                    file.display().to_string(),
                    Action::OpenVault(file.to_path_buf()),
                ),
                Item::new("Stay here", "", Action::Back),
            ];
            self.overlay = Overlay::Picker(Picker::new(PickerKind::Confirm, ask));
            return;
        }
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
            None => self.message("Only pictures and this vault's notes can be dropped"),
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

    // ---- a terminal ---------------------------------------------------------

    /// The terminal, if one is open: in sight or not.
    pub fn terminal(&self) -> Option<&Terminal> {
        self.terminal.as_ref()
    }

    /// Whether the keys are going to the shell in the terminal rather than
    /// to the note.
    pub fn in_terminal(&self) -> bool {
        (self.terminal.as_ref()).is_some_and(Terminal::focused)
    }

    /// Close the terminal and end its shell, for a frontend with no pane
    /// to show one in: the note has the keys again. Says whether there was
    /// one to close.
    pub fn close_terminal(&mut self) -> bool {
        self.terminal.take().is_some()
    }

    /// Have the keys go to the terminal, or back to the note: as a click on
    /// one or the other does.
    pub fn focus_terminal(&mut self, focused: bool) {
        if !(self.terminal.as_ref()).is_some_and(|terminal| terminal.focused() != focused) {
            return;
        }
        if focused {
            // The note is left as it is when an agent is given the keys;
            // and an agent has not got them now.
            self.leave_typing();
            if let Some(talk) = self.talk.as_mut().filter(|talk| talk.focused) {
                talk.focused = false;
                talk.version += 1;
            }
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.focus(focused);
        }
    }

    /// What the command for the terminal does. With none open, one is
    /// opened: a shell started in the vault's folder, with the keys. One
    /// that has the keys is put out of sight, its shell still running; and
    /// one that has not, in sight or out of it, is given them.
    fn open_terminal(&mut self) {
        match self.terminal.as_mut() {
            Some(terminal) if terminal.focused() => terminal.hide(),
            Some(_) => self.focus_terminal(true),
            None => {
                let (root, size) = (self.session.root(), self.terminal_size);
                let waker = self.options.waker.clone();
                match Terminal::start(&self.settings.shell, root, size, waker) {
                    Ok(terminal) => {
                        self.terminal = Some(terminal);
                        self.focus_terminal(true);
                    }
                    Err(why) => self.message(why),
                }
            }
        }
    }

    /// Say how many rows and columns a terminal has room for, as the
    /// frontend lays it out: the one that is open is made that size, and
    /// one opened later starts at it. Returns whether the open one changed.
    pub fn resize_terminal(&mut self, rows: u16, columns: u16) -> bool {
        self.terminal_size = (rows.max(1), columns.max(1));
        let terminal = self.terminal.as_mut();
        terminal.is_some_and(|terminal| terminal.resize(rows, columns))
    }

    /// Go back through what the terminal has printed, by so many rows: up
    /// it for a number below nothing, as the wheel turned that way does.
    pub fn scroll_terminal(&mut self, rows: isize) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.scroll(rows);
        }
    }

    /// Put what has been copied into the terminal, as if it were typed.
    pub fn terminal_paste(&mut self, text: &str) {
        self.pump();
        if let Some(terminal) = self.terminal.as_mut().filter(|terminal| terminal.focused()) {
            terminal.paste(text);
        }
    }

    /// A key that only a terminal has a use for (a function key, Insert),
    /// with whether Ctrl, Alt and Shift are held.
    pub fn terminal_key(&mut self, key: terminal::Other, held: (bool, bool, bool)) {
        self.pump();
        if let Some(terminal) = self.terminal.as_mut().filter(|terminal| terminal.focused()) {
            terminal.other_key(key, held);
        }
    }

    /// Take in what the shell has printed. A shell that has ended takes
    /// its terminal with it, and the note has the keys.
    fn pump_terminal(&mut self) {
        let ended = self.terminal.as_mut().is_some_and(Terminal::take);
        if let Some(terminal) = self.terminal.take_if(|_| ended)
            && let Some(said) = terminal.parting()
        {
            self.message(said);
        }
    }

    /// Take in what has arrived since the last call: edits from other
    /// writers, for every open note; search results; and news of the vault
    /// for the side panel.
    pub fn pump(&mut self) {
        // A folder chosen in the system's dialog is a vault to go to.
        if let Ok(folder) = self.browsed.1.try_recv() {
            self.overlay = Overlay::None;
            self.switch_vault(&folder);
        }
        self.stay_connected();
        self.pump_sync();
        self.pump_pairing();
        self.pump_agent();
        self.pump_terminal();
        for tab in &mut self.tabs {
            let updates = tab.note.take_remote_updates();
            if !updates.is_empty() {
                take_in(tab, &updates);
                if tab.editor.take_needs_sync() {
                    tab.note.request_sync();
                }
            }
            if tab.note.is_removed() && !std::mem::replace(&mut tab.told_removed, true) {
                tab.editor.set_message("This note was deleted");
            }
            let path = tab.note.path();
            if path != tab.path {
                // A note that has moved pastes pictures from where it is now.
                tab.path = path;
                let made = self.options.clipboard.as_ref();
                if let Some(clipboard) = made.and_then(|make| make(self.session.root(), &tab.path))
                {
                    tab.editor.set_clipboard(clipboard);
                }
            }
        }
        let reports = self.checker.as_ref().map(Checker::take);
        let showing = self.tabs[self.active].note.id();
        let mut heard = false;
        for report in reports.into_iter().flatten() {
            heard |= report.doc == showing;
            let Some(tab) = self.tabs.iter_mut().find(|tab| tab.note.id() == report.doc) else {
                continue;
            };
            // Code that is half typed does not parse, and so says nothing
            // of the names in it: those known before are kept meanwhile.
            let unread = report.problems.iter().any(|problem| !problem.warning);
            let Names { defined, members } = report.names;
            if unread {
                let known = std::mem::take(&mut tab.names.defined);
                let before = known
                    .into_iter()
                    .filter(|(name, _)| !defined.iter().any(|(new, _)| new == name));
                tab.names.defined = defined.iter().cloned().chain(before).collect();
            } else {
                tab.names.defined = defined;
            }
            tab.names.members.extend(members);
            tab.problems = report.problems;
            tab.checked = Some(report.revision);
        }
        if heard {
            // There may be more to suggest for what is being typed.
            self.refresh_completion();
        }
        while let Ok((generation, hits)) = self.search_results.1.try_recv() {
            if let Overlay::Picker(picker) = &mut self.overlay
                && picker.kind == PickerKind::Search
                && picker.generation == generation
            {
                picker.loading = false;
                let query = picker.query.trim().to_owned();
                let found = hits.into_iter().map(|hit| search_item(hit, &query));
                picker.set_items(found.collect());
            }
        }
        self.show_printed();
        while let Ok((doc, id, outcome)) = self.runs.1.try_recv() {
            self.finish_run(doc, id, outcome);
        }
        while let Ok(done) = self.customs.1.try_recv() {
            self.finish_custom(done);
        }
        while let Ok((file, written)) = self.exported.1.try_recv() {
            self.exporting = self.exporting.saturating_sub(1);
            self.message(match written {
                Ok(()) => format!("Wrote {file}"),
                Err(why) => why,
            });
        }
        let current = self.tab().note.id();
        while let Ok((doc, backlinks, notes, folders)) = self.surroundings.1.try_recv() {
            if let Some(panel) = self.panel.as_mut() {
                panel.fetching = false;
                if std::mem::take(&mut panel.superseded) {
                    continue;
                }
                if doc == current {
                    panel.backlinks = backlinks;
                    panel.notes = notes;
                    panel.folders = folders;
                    panel.fetched_for = Some(doc);
                    panel.fetched_at = Some(Instant::now());
                }
            }
        }
        self.refresh_panel();
    }

    fn pump_sync(&mut self) {
        let Some(status) = self.session.take_sync_news() else {
            return;
        };
        let was = std::mem::replace(&mut self.sync, status);
        // Whether the vault was, and is, kept in step with its machines on
        // this network rather than through a relay.
        let (near_was, near) = (!was.nearby.is_empty(), !self.sync.nearby.is_empty());
        let has_relay = !self.sync.relay.is_empty();
        // Pairing reports its own connection errors.
        let quiet = self.pairing != 0;
        match (self.sync.state, self.relay_lost) {
            (SyncState::Unreached, false) => {
                self.relay_lost = true;
                if !quiet {
                    self.message(format!("Sync: {}", self.sync.said()));
                }
            }
            // Found on this network: said once, with who.
            (SyncState::Connected, _) if near && !near_was => {
                self.relay_lost = false;
                if !quiet {
                    let who = self.sync.nearby.join(", ");
                    self.message(format!("Sync: with {who} nearby"));
                }
            }
            (SyncState::Connected, lost) if !near && has_relay && (lost || near_was) => {
                self.relay_lost = false;
                self.message("Sync: relay reached again");
            }
            (SyncState::Connected, _) | (SyncState::Off, _) => self.relay_lost = false,
            _ => {}
        }
        self.remake_settings();
    }

    fn pump_pairing(&mut self) {
        while let Ok(done) = self.paired.1.try_recv() {
            let here = vaults::same(&done.root, self.session.root());
            if here {
                self.pairing = self.pairing.saturating_sub(1);
                self.sync = self.session.sync_status();
                self.relay_lost = self.sync.state == SyncState::Unreached;
                self.remake_settings();
            }
            let stopped = here && self.sync.state == SyncState::Off;
            let said = match (done.said, done.open, here) {
                // Keep the current vault open if the user typed during pairing.
                (Ok(said), true, false) if done.asked == self.typed => {
                    self.switch_vault(&done.root);
                    if !vaults::same(&done.root, self.session.root()) {
                        continue;
                    }
                    said
                }
                (Ok(said), true, false) => {
                    if let Some(registry) = &self.registry {
                        registry.remember(&done.root, None);
                        self.remember_vault();
                    }
                    said
                }
                (_, false, false) => continue,
                (Ok(_), _, _) if stopped => continue,
                (Ok(said), _, _) => said,
                (Err(why), _, _) => sentence(&why),
            };
            self.message(said);
        }
    }

    pub fn request_quit(&mut self) -> Flow {
        match self.may_close(false, None) {
            true => Flow::Quit,
            false => Flow::Continue,
        }
    }

    fn quit(&mut self) -> Flow {
        match self.may_close(true, None) {
            true => Flow::Quit,
            false => Flow::Continue,
        }
    }

    /// Refuses to close while edits cannot be saved, unless asked again straight away.
    fn may_close(&mut self, by_key: bool, only: Option<usize>) -> bool {
        let count = self.tabs.len();
        let unsaved = match only {
            Some(index) => Some(index).filter(|index| self.is_unsaved(*index)),
            None => (0..count)
                .map(|step| (self.active + step) % count)
                .find(|index| self.is_unsaved(*index)),
        };
        let failed = match unsaved {
            Some(_) => None,
            None => self.session.flush_edits().err(),
        };
        if unsaved.is_none() && failed.is_none() {
            self.close_refused = None;
            return true;
        }
        let again = |(at, key): (u64, bool)| {
            key == by_key && self.typed.wrapping_sub(at) == u64::from(by_key)
        };
        if self.close_refused.is_some_and(again) {
            self.close_refused = None;
            return true;
        }
        self.close_refused = Some((self.typed, by_key));
        let modal = by_key && self.options.keymap == Keymap::Modal;
        let way = match modal {
            true => " (add ! to override)",
            false => ". Close again to leave anyway.",
        };
        let said = match (unsaved, failed) {
            (Some(index), _) if modal && index != self.active => {
                self.show(index);
                let path = &self.tabs[index].path;
                format!("E162: No write since last change for buffer \"{path}\"")
            }
            (Some(_), _) if modal => format!("E37: No write since last change{way}"),
            (Some(index), _) => {
                self.show(index);
                format!("No write since last change{way}")
            }
            (None, Some(e)) => format!("Could not save edits: {e:#}{way}"),
            (None, None) => unreachable!("something keeps the window open"),
        };
        self.message(said);
        false
    }

    fn is_unsaved(&self, index: usize) -> bool {
        let tab = &self.tabs[index];
        (self.holds || tab.note.is_draft()) && (tab.editor.is_modified() || tab.unwritten)
    }

    fn write_tab(&mut self, index: usize) -> anyhow::Result<()> {
        let tab = &mut self.tabs[index];
        self.session.write(&tab.note)?;
        tab.editor.mark_written();
        tab.unwritten = false;
        Ok(())
    }

    fn written_said(&self, index: usize, new: bool) -> String {
        let tab = &self.tabs[index];
        let text = tab.editor.text();
        let new = if new { " [New]" } else { "" };
        let (lines, bytes) = (text.lines().count(), text.len());
        format!("\"{}\"{new} {lines}L, {bytes}B written", tab.path)
    }

    fn save(&mut self) {
        let index = self.active;
        let new = self.tabs[index].note.is_draft();
        let written = match self.holds || new {
            true => self.write_tab(index),
            false => self.session.flush_edits(),
        };
        let message = match written {
            Ok(()) if self.holds || new => self.written_said(index, new),
            Ok(()) => "Written to disk".to_owned(),
            Err(e) => format!("Could not write: {e}"),
        };
        self.message(message);
    }

    fn write_changed(&mut self) -> bool {
        let mut said = None;
        for index in 0..self.tabs.len() {
            if !self.is_unsaved(index) {
                continue;
            }
            let new = self.tabs[index].note.is_draft();
            if let Err(e) = self.write_tab(index) {
                self.show(index);
                self.message(format!("Could not write: {e}"));
                return false;
            }
            said = Some(self.written_said(index, new));
        }
        if let Some(said) = said {
            self.message(said);
        }
        true
    }

    fn revert(&mut self, index: usize) {
        if !self.is_unsaved(index) {
            return;
        }
        let tab = &self.tabs[index];
        let (line, column) = tab.editor.line_col();
        let fresh = match tab.note.is_draft() {
            true => Ok(self
                .session
                .draft(&tab.path, &(self.template_for(&tab.path, None))())),
            false => self.session.reopen(tab.note.id()),
        };
        let note = match fresh {
            Ok(note) => note,
            Err(e) => return self.message(format!("{e:#}")),
        };
        let mut fresh = self.new_tab(note);
        fresh.editor.jump_to(line, column);
        fresh.editor.take_jump();
        // Dropped, not closed: closing would end this window's hearing of the note.
        let was = std::mem::replace(&mut self.tabs[index], fresh);
        was.watcher.abort();
        if let Some(running) = &was.running {
            running.handle.stop();
        }
        self.tabs[index].scroll_top = was.scroll_top;
    }

    fn apply_autosave(&mut self) -> Option<String> {
        let holds = !self.settings.autosave;
        if holds == self.holds {
            return None;
        }
        let mut failed = None;
        if !holds {
            for index in 0..self.tabs.len() {
                if let Err(e) = self.write_tab(index) {
                    let path = &self.tabs[index].path;
                    failed.get_or_insert(format!("Could not write {path}: {e}"));
                }
            }
        }
        self.holds = holds;
        for tab in &mut self.tabs {
            tab.note.hold_edits(holds);
            if holds && !tab.note.is_draft() {
                tab.editor.mark_written();
            }
        }
        failed
    }

    pub fn shutdown(mut self) -> anyhow::Result<()> {
        self.remember_vault();
        for talk in self.talk.iter_mut().chain(&mut self.away) {
            talk.keep(self.session.root(), true);
        }
        for tab in &self.tabs {
            tab.watcher.abort();
            if let Some(running) = &tab.running {
                running.handle.stop();
            }
        }
        drop(self.terminal);
        self.session.shutdown()
    }

    pub fn set_registry(&mut self, registry: Option<Registry>) {
        self.registry = registry;
        self.remember_vault();
    }

    fn remember_vault(&self) {
        if let Some(registry) = &self.registry {
            registry.remember(self.session.root(), Some(&self.tab().path));
        }
    }

    /// Frontends use this to discard state tied to the previous vault.
    pub fn take_vault_changed(&mut self) -> bool {
        std::mem::take(&mut self.vault_changed)
    }

    /// Open an existing vault or initialize one in the supplied directory.
    pub fn open_vault(&mut self, root: &Path) {
        self.pump();
        self.overlay = Overlay::None;
        self.switch_vault(root);
    }

    fn switch_vault(&mut self, root: &Path) {
        if vaults::same(root, self.session.root()) {
            return self.message(format!("{} is already open", vaults::name(root)));
        }
        if let Some(index) = (0..self.tabs.len()).find(|index| self.is_unsaved(*index)) {
            self.show(index);
            return self.message("No write since last change. The vault is still open.");
        }
        if let Err(e) = self.session.flush_edits() {
            return self.message(format!(
                "Could not save edits: {e:#}. The vault is still open."
            ));
        }
        let opened = (|| -> anyhow::Result<Workspace> {
            let root = vaults::prepare(root)?;
            let session = Session::connect(&root, &self.options.actor)?;
            let known = self
                .registry
                .as_ref()
                .and_then(|registry| registry.find(&root));
            let left_at = known.and_then(|known| known.note);
            let note = vaults::first_note(&session, left_at.as_deref());
            Workspace::open(session, &note, self.options.clone())
        })();
        let mut next = match opened {
            Ok(next) => next,
            Err(e) => {
                return self.message(format!("Could not open {}: {e:#}", root.display()));
            }
        };
        match (self.at_untouched_starter(), &self.registry) {
            (true, Some(registry)) => registry.forget(self.session.root()),
            _ => self.remember_vault(),
        }
        next.fonts = std::mem::take(&mut self.fonts);
        next.fullscreen = self.fullscreen;
        next.fullscreen_request = self.fullscreen_request.take();
        next.registry = self.registry.take();
        next.paired = std::mem::replace(&mut self.paired, channel());
        next.device = self.device.take();
        // Invalidate pending auto-open requests on a manual vault switch.
        next.typed = self.typed.wrapping_add(1);
        next.remember_vault();
        next.vault_changed = true;
        let name = vaults::name(next.session.root());
        let left = std::mem::replace(self, next);
        match left.shutdown() {
            Ok(()) => self.message(format!("Vault: {name}")),
            Err(e) => self.message(format!(
                "Opened {name}, but closing the previous vault failed: {e:#}"
            )),
        }
    }

    /// Whether this vault is the folder that was made to begin in, the
    /// first time, and nothing has been written in it: it has the one note
    /// it opened with, and that note is as it began.
    fn at_untouched_starter(&self) -> bool {
        let Some(registry) = &self.registry else {
            return false;
        };
        if !vaults::same(self.session.root(), &registry.starter()) {
            return false;
        }
        let [tab] = &self.tabs[..] else {
            return false;
        };
        let notes = self
            .session
            .overview()
            .map_or(usize::MAX, |notes| notes.len());
        let began = (self.template_for(&tab.path, None))();
        notes <= 1 && tab.editor.text().trim() == began.trim()
    }

    /// Open the folder whose path was typed: one that is there, or a new
    /// one to be made.
    fn open_typed_vault(&mut self, typed: &str, new: bool) {
        let Some(root) = vaults::typed(typed) else {
            return self.message("A vault needs a folder");
        };
        if !new && !root.is_dir() {
            return self.message(format!("No folder {}", root.display()));
        }
        // The folder all of someone's files are in is where the path that
        // is typed starts from, not a folder of notes; nor is a whole disk.
        if !vaults::could_hold_notes(&root, vaults::home().as_deref()) {
            return self.message(format!(
                "{} is not a folder of notes: name one in it",
                root.display()
            ));
        }
        self.switch_vault(&root);
    }

    /// The vaults there are, the one that is open first; and the ways to
    /// have another.
    fn vault_items(&self) -> Vec<Item> {
        let here = self.session.root();
        let known = self.registry.as_ref().map_or(Vec::new(), Registry::list);
        let mut items = vec![
            Item::new(
                vaults::name(here),
                vaults::shown(here),
                Action::OpenVault(here.to_path_buf()),
            )
            .checked(true),
        ];
        for vault in known
            .iter()
            .filter(|vault| !vaults::same(&vault.path, here))
        {
            let place = vaults::shown(&vault.path);
            let detail = match vault.exists() {
                true => place,
                false => format!("missing   {place}"),
            };
            items.push(
                Item::new(vault.name(), detail, Action::OpenVault(vault.path.clone()))
                    .checked(false)
                    .button("forget", Action::ForgetVault(vault.path.clone())),
            );
        }
        items.push(Item::new("Browse\u{2026}", "", Action::BrowseVault));
        items.push(Item::new(
            "Open folder\u{2026}",
            "",
            Action::AskVault { new: false },
        ));
        items.push(Item::new(
            "New vault\u{2026}",
            "",
            Action::AskVault { new: true },
        ));
        // (A vault that is on another machine, to have here too.)
        items.push(Item::new(
            "Join by pairing code\u{2026}",
            "",
            Action::AskCode { folder: true },
        ));
        items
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
            Some(Request::Quit) => self.quit(),
            Some(Request::QuitAnyway) => Flow::Quit,
            // `:q` closes what Vim's closes, a window: the pane with the
            // keys where there are two, and otherwise the tab.
            Some(Request::Close) => match self.split {
                Some(_) => self.run(Command::ClosePane),
                None => self.run(Command::CloseTab),
            },
            Some(Request::CloseAnyway) => match self.split {
                Some(_) => self.run(Command::ClosePane),
                None => self.close_tab(true),
            },
            Some(Request::CloseTab) => self.run(Command::CloseTab),
            Some(Request::CloseTabAnyway) => self.close_tab(true),
            Some(Request::ClosePane) => self.run(Command::ClosePane),
            Some(Request::OnlyPane) => {
                match self.split {
                    Some(_) => self.only_pane(),
                    None => self.message("Already only one window"),
                }
                Flow::Continue
            }
            Some(Request::Split(path)) => {
                self.split_pane(path.as_deref());
                Flow::Continue
            }
            Some(Request::Pane(focus)) => {
                let right = self.split.as_ref().map(|split| split.right);
                match (focus, right) {
                    (Focus::Other, Some(_))
                    | (Focus::Left, Some(true))
                    | (Focus::Right, Some(false)) => self.focus_other(),
                    // (There is no pane that way: nothing happens, as in Vim.)
                    _ => {}
                }
                Flow::Continue
            }
            Some(Request::Save) => self.run(Command::Save),
            Some(Request::SaveAll) => {
                match self.holds {
                    true => drop(self.write_changed()),
                    false => self.save(),
                }
                Flow::Continue
            }
            Some(Request::Update) => {
                if !self.holds || self.is_unsaved(self.active) {
                    self.save();
                }
                Flow::Continue
            }
            Some(how @ (Request::WriteClose | Request::UpdateClose)) => {
                let active = self.active;
                let writes = match how {
                    Request::WriteClose => self.holds || self.tabs[active].note.is_draft(),
                    _ => self.is_unsaved(active),
                };
                match writes.then(|| self.write_tab(active)) {
                    Some(Err(e)) => {
                        self.message(format!("Could not write: {e}"));
                        Flow::Continue
                    }
                    _ => self.after_editor(Some(Request::Close)),
                }
            }
            Some(Request::WriteQuit) => match self.write_changed() {
                true => self.quit(),
                false => Flow::Continue,
            },
            Some(Request::Revert) => {
                self.revert(self.active);
                Flow::Continue
            }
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
                self.show_menu();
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
            Some(Request::Problem { forward }) => {
                self.go_to_problem(forward);
                Flow::Continue
            }
        }
    }

    fn run(&mut self, command: Command) -> Flow {
        // (A list that a command opens was not come to from the settings,
        // nor from the page of notes.)
        self.from_settings = false;
        self.from_page = false;
        match command {
            Command::Quit => return self.quit(),
            Command::CloseTab => return self.close_tab(false),
            Command::Save => self.save(),
            Command::NextTab => self.show((self.active + 1) % self.tabs.len()),
            Command::PrevTab => self.show((self.active + self.tabs.len() - 1) % self.tabs.len()),
            Command::SplitPane => self.split_pane(None),
            Command::OtherPane => self.focus_other(),
            Command::ClosePane => match (&self.split, self.tabs.len()) {
                (Some(_), _) => self.close_pane(),
                // The only pane goes with its tab, as the last window of a
                // tab page takes the page with it in Vim; but the last pane
                // of the last tab is not closed this way, there either.
                // (As Vim says it: a Vim key may have asked.)
                (None, 2..) => return self.close_tab(false),
                (None, _) => self.message("E444: Cannot close last window"),
            },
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
                    Some(here) => self.start_run(self.active, here, VecDeque::new(), false),
                    None => self.message("There is no code block here"),
                }
            }
            Command::RunAll => {
                let editor = &self.tab().editor;
                let text = editor.text();
                let lines: Vec<&str> = text.lines().collect();
                let settings = &self.settings;
                let runnable = |block: &run::Block| {
                    run::runner(&block.language, &settings.run, settings.kernels).is_some()
                };
                let mut queue: VecDeque<Anchor> = run::blocks(&lines)
                    .iter()
                    .filter(|block| runnable(block))
                    .filter_map(|block| {
                        editor.anchor(folio_editor::line_start(editor.rope(), block.open))
                    })
                    .collect();
                match queue.pop_front() {
                    Some(first) => self.start_run(self.active, first, queue, false),
                    None => self.message("There is no code here to run"),
                }
            }
            Command::StopRun => {
                let stopped = match self.tab_mut().running.as_mut() {
                    Some(running) => {
                        running.queue.clear();
                        running.handle.interrupt()
                    }
                    None => false,
                };
                self.message(if stopped {
                    "Stopped"
                } else {
                    "Nothing is running"
                });
            }
            Command::RestartKernel => self.restart_kernel(),
            Command::OpenOutput => self.open_output(),
            Command::IntoOutput => self.enter_output(),
            Command::ToggleBlockOutput => self.toggle_block_output(),
            Command::ClearOutput => self.clear_output(false),
            Command::ClearAllOutput => self.clear_output(true),
            Command::Problems => self.open_picker(PickerKind::Problems),
            Command::Trash => self.open_picker(PickerKind::Trash),
            Command::History => self.open_picker(PickerKind::History),
            Command::ExportPdf => self.export_pdf(),
            Command::Agent => self.open_agent(),
            Command::Terminal => self.open_terminal(),
            Command::UndoOthers => self.undo_others(),
            Command::TheirChanges => self.open_picker(PickerKind::Changed),
            Command::HideAgent => match self.talk.as_mut() {
                Some(talk) => {
                    talk.hidden = !talk.hidden;
                    talk.focused = !talk.hidden;
                    talk.version += 1;
                    let hidden = talk.hidden;
                    match hidden {
                        // It goes on with what it is doing, out of sight.
                        true => self.message("Agent hidden"),
                        false => self.leave_typing(),
                    }
                }
                None => self.message("No agent running"),
            },
            Command::ChooseAgent => {
                self.open_picker(PickerKind::Agents);
            }
            Command::ChooseModel => {
                let model = (self.talk.as_ref()).and_then(|talk| talk.setting("model"));
                match (model.map(|model| model.id.clone()), &self.talk) {
                    (Some(id), _) => self.choose_agent_value(&id),
                    (None, Some(talk)) if talk.status == Status::Starting => {
                        self.message("The agent is still starting")
                    }
                    (None, Some(_)) => self.message("This agent offers no models"),
                    (None, None) => self.message("No agent running"),
                }
            }
            Command::AgentOptions => match &self.talk {
                Some(talk) if !talk.settings.is_empty() => {
                    self.open_picker(PickerKind::AgentSettings)
                }
                Some(talk) if talk.status == Status::Starting => {
                    self.message("The agent is still starting")
                }
                Some(_) => self.message("This agent offers nothing to choose"),
                None => self.message("No agent running"),
            },
            Command::Vaults => self.open_picker(PickerKind::Vaults),
            Command::SyncStart => self.ask_relay(),
            Command::SyncStartNear => self.start_near(),
            Command::SyncJoin => self.ask_code(false),
            Command::SyncJoinFolder => self.ask_code(true),
            Command::SyncCode => self.open_picker(self.sync_list()),
            Command::SyncStop => self.ask_stop_sync(),
            Command::ToggleSmoothScroll => {
                self.settings.smooth_scroll = !self.settings.smooth_scroll;
                self.save_settings();
                self.message(if self.settings.smooth_scroll {
                    "Smooth scrolling on"
                } else {
                    "Smooth scrolling off"
                });
            }
            Command::StopAgent => match self.talk.take() {
                Some(mut talk) => {
                    if let Some(link) = &talk.link {
                        link.stop();
                    }
                    // (What was said is kept, to go on from another time.)
                    talk.keep(self.session.root(), true);
                    self.message(format!("Ended the session with {}", talk.spec));
                    self.show_another();
                }
                None => self.message("No agent running"),
            },
            Command::NewConversation => self.new_conversation(),
            Command::MoveNote => self.choose_folder(self.tab().path.clone()),
            Command::RenameNote => self.ask_rename(self.tab().path.clone()),
            Command::DeleteNote => self.ask_delete(self.tab().path.clone()),
            Command::ToggleChecking => {
                self.settings.checking = !self.settings.checking;
                self.save_settings();
                // What has changed meanwhile is looked over afresh.
                self.tabs.iter_mut().for_each(|tab| tab.asked = None);
                self.message(if self.settings.checking {
                    "Code checking on"
                } else {
                    "Code checking off"
                });
            }
            Command::ToggleAutocorrect => {
                self.settings.autocorrect = !self.settings.autocorrect;
                self.save_settings();
                if self.settings.autocorrect && !self.dictionary.load(Ordering::Acquire) {
                    self.read_dictionary();
                }
                self.message(if self.settings.autocorrect {
                    "Autocorrect on"
                } else {
                    "Autocorrect off"
                });
            }
            Command::ToggleAutosave => {
                self.settings.autosave = !self.settings.autosave;
                self.save_settings();
                let failed = self.apply_autosave();
                self.message(match (failed, self.settings.autosave) {
                    (Some(failed), _) => failed,
                    (None, true) => "Autosave on".to_owned(),
                    (None, false) => "Autosave off".to_owned(),
                });
            }
            Command::ToggleKeepOutput => {
                self.settings.keep_output = !self.settings.keep_output;
                self.save_settings();
                self.message(if self.settings.keep_output {
                    "Output is kept in the note"
                } else {
                    "Output is only shown"
                });
            }
            Command::ToggleRunOnOpen => {
                self.settings.run_on_open = !self.settings.run_on_open;
                self.save_settings();
                self.message(if self.settings.run_on_open {
                    "Run on open on"
                } else {
                    "Run on open off"
                });
            }
            Command::TogglePanel => {
                self.panel = match self.panel.take() {
                    Some(_) => None,
                    None => Some(self.fresh_panel()),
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
            Command::ToggleFetchPackages => {
                self.settings.fetch_packages = !self.settings.fetch_packages;
                self.save_settings();
                self.message(if self.settings.fetch_packages {
                    "Typst packages are fetched"
                } else {
                    "Typst packages are not fetched"
                });
            }
            Command::ToggleSuggestions => {
                self.settings.suggestions = !self.settings.suggestions;
                self.save_settings();
                self.message(if self.settings.suggestions {
                    "Suggestions on"
                } else {
                    "Suggestions off"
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
                    back: 0,
                    purpose: Purpose::Capture,
                });
            }
            Command::FindNote => self.open_picker(PickerKind::Notes),
            Command::ManageNotes => {
                self.page_left = None;
                self.open_picker(PickerKind::Manage);
            }
            Command::AllLabels => self.open_labels(None),
            Command::NewNote => {
                self.new_in = None;
                self.open_picker(PickerKind::Presets);
            }
            Command::Settings => {
                self.settings_query.clear();
                self.open_settings();
            }
            Command::ToggleFullscreen => self.toggle_fullscreen(),
            Command::SearchNotes => self.open_picker(PickerKind::Search),
            Command::Outline => self.open_picker(PickerKind::Outline),
            Command::Labels => {
                self.labelling = None;
                match self.tab().path.ends_with(".typ") {
                    true => self.message("A Typst note has no labels"),
                    false => self.open_picker(PickerKind::Labels),
                }
            }
            Command::Backlinks => self.open_picker(PickerKind::Backlinks),
            Command::AllCommands => self.open_picker(PickerKind::Commands),
        }
        Flow::Continue
    }

    fn message(&mut self, text: impl Into<String>) {
        self.tab_mut().editor.set_message(text);
    }

    // ---- tabs ----------------------------------------------------------

    fn open_or_draft(
        &self,
        path: &str,
        initial: impl FnOnce() -> String,
    ) -> anyhow::Result<(Note, bool)> {
        self.session.open_with(path, initial, self.holds)
    }

    fn new_tab(&self, note: Note) -> Tab {
        note.hold_edits(self.holds);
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
            unwritten: false,
            python: run::Session::default(),
            running: None,
            labels: Vec::new(),
            outline: Vec::new(),
            typst_math: false,
            derived_at: None,
            problems: Vec::new(),
            names: Names::default(),
            asked: None,
            checked: None,
            shown: Vec::new(),
            shown_version: 0,
            outputs: Vec::new(),
            outputs_at: None,
            others: Vec::new(),
            second: None,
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
        let path = match folders::note_path(path, "md") {
            Ok(path) => path.to_string(),
            Err(e) => {
                self.message(e.to_string());
                return false;
            }
        };
        match self.tabs.iter().position(|tab| tab.path == path) {
            Some(index) => self.show(index),
            None => match self.open_or_draft(&path, self.template_for(&path, preset)) {
                Ok((note, created)) => {
                    let draft = note.is_draft();
                    let mut tab = self.new_tab(note);
                    if created {
                        // A new note is for writing in: start below what the
                        // template put there.
                        tab.editor.start_typing_at_end();
                        tab.editor.set_message(match draft {
                            true => format!("\"{path}\" [New]"),
                            false => format!("Created {path}"),
                        });
                    }
                    self.add_tab(tab);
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
            Some(index) => self.show(index),
            None => match self.session.open_id(location.doc) {
                Ok(note) => {
                    let tab = self.new_tab(note);
                    self.add_tab(tab);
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
            self.show(number - 1);
        } else {
            self.message(format!("There is no tab {number}"));
        }
    }

    fn close_tab(&mut self, anyway: bool) -> Flow {
        if anyway {
            let _ = self.session.flush_edits();
        } else if !self.may_close(true, Some(self.active)) {
            return Flow::Continue;
        }
        if self.tabs.len() == 1 {
            return Flow::Quit;
        }
        self.drop_tab(self.active);
        Flow::Continue
    }

    /// Stop showing a note: its tab goes, and with it a pane that showed
    /// it, where there were two. There is another tab to show.
    fn drop_tab(&mut self, index: usize) {
        let beside = self.other_tab();
        let tab = self.tabs.remove(index);
        tab.watcher.abort();
        if let Some(running) = &tab.running {
            running.handle.stop();
        }
        self.session.close(tab.note);
        // Where a tab is, now that one has gone from among them.
        let now = |was: usize| if was > index { was - 1 } else { was };
        let shown = index == self.active;
        self.active = match beside {
            // The pane with the keys showed it, and the other something
            // else: that pane has gone with it, and the other has the keys.
            Some(beside) if shown && beside != index => now(beside),
            // The tab that was being shown still is; or, if that was the
            // one that went, the one that has taken its place.
            _ => now(self.active).min(self.tabs.len() - 1),
        };
        if shown || beside == Some(index) {
            self.only_pane();
        }
    }

    // ---- two panes -----------------------------------------------------

    /// Which tab the pane that has not got the keys shows, where the window
    /// is split in two.
    fn other_tab(&self) -> Option<usize> {
        let split = self.split.as_ref()?;
        (self.tabs.iter()).position(|tab| tab.note.id() == split.other)
    }

    /// Keep what is known of the panes true to the tabs there are, whatever
    /// has been done to them: a pane whose note has gone is closed, and a
    /// note has a second view exactly while both panes show it.
    fn mend_split(&mut self) {
        let beside = self.other_tab();
        if beside.is_none() {
            self.split = None;
        }
        let active = self.active;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let twice = index == active && beside == Some(index);
            if twice && tab.second.is_none() {
                tab.second = Some(Second {
                    aside: tab.editor.aside(),
                    scroll_top: tab.scroll_top,
                });
            } else if !twice {
                tab.second = None;
            }
        }
    }

    /// The pane with the keys is about to show another tab than the one it
    /// shows. If the other pane shows that one too, the place the other
    /// pane has in it is the tab's own from now on.
    fn leave_tab(&mut self) {
        if self.other_tab() != Some(self.active) {
            return;
        }
        let tab = &mut self.tabs[self.active];
        let Some(mut second) = tab.second.take() else {
            return;
        };
        tab.editor.settle();
        self.after_editor(None);
        let tab = &mut self.tabs[self.active];
        tab.editor.swap_view(&mut second.aside);
        tab.scroll_top = second.scroll_top;
    }

    /// Show another tab in the pane that has the keys.
    fn show(&mut self, index: usize) {
        if index == self.active {
            return;
        }
        self.leave_tab();
        self.active = index;
        // The other pane may be showing this note already, and keeps its
        // place in it: this pane starts from the same place.
        if self.other_tab() == Some(index) {
            let tab = &mut self.tabs[index];
            tab.editor.settle();
            self.after_editor(None);
            let tab = &mut self.tabs[index];
            tab.second = Some(Second {
                aside: tab.editor.aside(),
                scroll_top: tab.scroll_top,
            });
        }
    }

    /// Put a note that has just been opened in a tab of its own, after the
    /// one being shown, and show it in the pane that has the keys.
    fn add_tab(&mut self, tab: Tab) {
        self.leave_tab();
        self.active = (self.active + 1).min(self.tabs.len());
        self.tabs.insert(self.active, tab);
        self.opened(self.active);
    }

    /// Split the window in two, side by side. The note being shown is then
    /// in both panes, at the same place, and the keys are in the left-hand
    /// one, which is the new one, as in Vim. With a path, that note is
    /// shown there instead. There are no more than two panes: where there
    /// are two already, the one without the keys is closed first.
    fn split_pane(&mut self, path: Option<&str>) {
        self.only_pane();
        let tab = &mut self.tabs[self.active];
        tab.editor.settle();
        self.after_editor(None);
        let tab = &mut self.tabs[self.active];
        tab.second = Some(Second {
            aside: tab.editor.aside(),
            scroll_top: tab.scroll_top,
        });
        self.split = Some(Split {
            other: tab.note.id(),
            right: false,
        });
        if let Some(path) = path {
            self.remember_here();
            // (A note that cannot be had is no reason for a second pane.)
            if !self.open_note(path, None) {
                self.only_pane();
            }
        }
    }

    /// Give the keys to the other pane. The one they leave is left in
    /// Normal mode, as a window is in Vim.
    fn focus_other(&mut self) {
        let Some(beside) = self.other_tab() else {
            return;
        };
        self.tabs[self.active].editor.settle();
        self.after_editor(None);
        let tab = &mut self.tabs[self.active];
        if beside == self.active {
            // The one note from its other place.
            if let Some(second) = tab.second.as_mut() {
                tab.editor.swap_view(&mut second.aside);
                std::mem::swap(&mut tab.scroll_top, &mut second.scroll_top);
            }
        } else if let Some(split) = self.split.as_mut() {
            split.other = tab.note.id();
            self.active = beside;
        }
        if let Some(split) = self.split.as_mut() {
            split.right = !split.right;
        }
    }

    /// Close the pane that has the keys: the other has them then, and the
    /// room. The note the pane showed stays open in its tab.
    fn close_pane(&mut self) {
        self.focus_other();
        self.only_pane();
    }

    /// Close the pane that has not got the keys, if there is one.
    fn only_pane(&mut self) {
        self.split = None;
        for tab in &mut self.tabs {
            tab.second = None;
        }
    }

    /// Whether the window is split in two.
    pub fn is_split(&self) -> bool {
        self.split.is_some()
    }

    /// Give the keys to the other pane, as a click in it does.
    pub fn other_pane(&mut self) {
        self.pump();
        if matches!(self.overlay, Overlay::None) {
            self.focus_other();
            // The keys are for the note again.
            self.focus_agent(false);
            self.focus_terminal(false);
            self.refresh_completion();
            self.refresh_panel();
        }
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
                if self.open_note(path.as_str(), None)
                    && let Some(heading) = &link.heading
                {
                    self.go_to_heading(heading);
                }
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
                match note.doc().append_line(&self.options.actor, &line) {
                    Ok(update) => note.push_update(update),
                    Err(e) => {
                        self.session.close(note);
                        return self.message(format!("Could not capture: {e}"));
                    }
                }
                self.session.close(note);
            }
        }
        self.message(format!("Captured to {INBOX}"));
    }

    // ---- the side panel --------------------------------------------------

    /// A note has moved (or, with nowhere said, gone) under the side panel:
    /// what the panel lists is put right at once, and fetched again to be
    /// sure of. A row for a note that is not there is a way to make an
    /// empty one by pointing at it.
    fn panel_changed(&mut self, from: &str, to: Option<&str>) {
        let Some(panel) = self.panel.as_mut() else {
            return;
        };
        match to.and_then(|to| NotePath::parse(to).ok()) {
            Some(to) => {
                let moved = panel.notes.iter_mut();
                for note in moved.filter(|note| note.path.as_str() == from) {
                    note.path = to.clone();
                }
            }
            None => panel.notes.retain(|note| note.path.as_str() != from),
        }
        panel.fetched_at = None;
        panel.superseded = panel.fetching;
    }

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
        let root = self.session.root().to_path_buf();
        self.session
            .surroundings_in_background(doc, move |backlinks, notes| {
                let folders = folders::all(&root, notes.iter().map(|note| &note.path));
                let _ = results.send((doc, backlinks, notes, folders));
                waker();
            });
    }

    // ---- the Space menu --------------------------------------------------

    fn menu_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Menu(mut menu) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return Flow::Continue;
        };
        // Any key closes the menu; one of its own also runs something, or
        // goes into a group of them, from which Backspace comes back out.
        match press.key {
            Key::Char(digit @ '1'..='9') if !press.ctrl && menu.at_root() => {
                self.goto_tab(digit as usize - '0' as usize)
            }
            Key::Char(key) if !press.ctrl => return self.menu_pressed(menu, key),
            Key::Backspace if !menu.at_root() => {
                menu.back();
                self.overlay = Overlay::Menu(menu);
            }
            _ => {}
        }
        Flow::Continue
    }

    /// Do what a key of the menu does: something, or going into a group, or
    /// nothing but putting the menu away.
    fn menu_pressed(&mut self, mut menu: Menu, key: char) -> Flow {
        match menu.press(key) {
            Some(Pressed::Opened) => self.overlay = Overlay::Menu(menu),
            Some(Pressed::Does(Bound::Command(command))) => return self.run(command),
            Some(Pressed::Does(Bound::Custom(index))) => self.run_custom(index),
            None => {}
        }
        Flow::Continue
    }

    // ---- the input box ---------------------------------------------------

    fn input_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Input(input) = &mut self.overlay else {
            return Flow::Continue;
        };
        match (press.key, press.ctrl) {
            (Key::Esc, _) | (Key::Char('[' | 'c'), true) => self.leave_overlay(),
            (Key::Enter, _) => {
                let Overlay::Input(input) = std::mem::replace(&mut self.overlay, Overlay::None)
                else {
                    return Flow::Continue;
                };
                match input.purpose {
                    Purpose::Capture => self.capture(&input.text),
                    Purpose::NewNote { preset } => self.create_note(input.text.trim(), &preset),
                    Purpose::Rename { path } => {
                        self.rename_note(&path, input.text.trim());
                        self.back_to_page();
                    }
                    Purpose::NewFolder => self.create_folder(&input.text),
                    Purpose::RenameFolder { path } => {
                        self.rename_folder(&path, &input.text);
                        self.back_to_page();
                    }
                    Purpose::Vault { new } => self.open_typed_vault(&input.text, new),
                    Purpose::RenameLabel { label } => {
                        let to = crate::picker::label_name(&input.text);
                        self.relabel(&label, Some(&to));
                        // (Back at the list, on the label as it is now.)
                        let now = if to.is_empty() { label } else { to };
                        self.open_labels(Some(&now));
                    }
                    Purpose::Relay => self.start_sync(input),
                    Purpose::Code { .. } => self.take_code(input),
                    Purpose::JoinFolder { .. } => self.take_join_folder(input),
                    Purpose::Device => {
                        // (No name is the machine's own.)
                        let named = folio_sync::config::device_name(&input.text);
                        self.device = Some(named).filter(|name| !name.is_empty());
                        self.open_picker(PickerKind::Sync);
                        if let Overlay::Picker(picker) = &mut self.overlay {
                            let row = |item: &Item| item.action == Action::AskDevice;
                            picker.selected = picker.items.iter().position(row).unwrap_or(0);
                        }
                    }
                }
            }
            // A folder's path is carried on as far as the folders there are
            // allow.
            (Key::Tab, _)
                if matches!(
                    input.purpose,
                    Purpose::Vault { .. } | Purpose::JoinFolder { .. }
                ) =>
            {
                if let Some(more) = vaults::complete(&input.text) {
                    input.text = more;
                    input.back = 0;
                }
            }
            // Anything else is for the line that is typed in.
            _ => {
                field::key(&mut input.text, &mut input.back, press);
            }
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
            | PickerKind::Folders
            | PickerKind::Confirm => Vec::new(),
            PickerKind::Agents => self.agent_items(),
            PickerKind::Problems => self.problem_items(),
            PickerKind::Vaults => self.vault_items(),
            PickerKind::Pairing => self.pairing_items(),
            PickerKind::Sync => self.sync_items(),
            // (The values of one are listed by what chooses it.)
            PickerKind::AgentValues => Vec::new(),
            PickerKind::AgentSettings => {
                let settings = self.talk.iter().flat_map(|talk| &talk.settings);
                settings
                    .map(|setting| {
                        Item::new(
                            setting.name.clone(),
                            setting.value_name().to_owned(),
                            Action::AgentSetting(setting.id.clone()),
                        )
                    })
                    .collect()
            }
            PickerKind::Trash => match self.trash_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::VaultLabels => match self.vault_label_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::History => match self.history_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::Changed => match self.changed_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::Manage => match self.manage_items() {
                Ok(items) => items,
                Err(e) => return self.message(format!("{e:#}")),
            },
            PickerKind::Presets => self.preset_items(),
            PickerKind::DefaultPreset => {
                let usual = &self.settings.preset;
                let presets = presets::all(self.session.root()).into_iter();
                presets
                    .map(|preset| {
                        let on = preset.name == *usual;
                        let action = Action::SetPreset(preset.name.clone());
                        Item::new(preset.name, preset.about, action).checked(on)
                    })
                    .collect()
            }
            PickerKind::Fonts => self.font_items(),
            PickerKind::Trust => self.trust_items(),
            PickerKind::Commands => {
                // (What the vault asks to run is looked at again first, as
                // it is for the menu.)
                self.look_again();
                if self.trust_due {
                    return self.ask_trust();
                }
                // Those that come with folio, then the vault's own, each
                // with the key it has in the Space menu.
                let (menu, custom) = (self.menu(), self.custom_commands());
                let key = |does: Bound| match menu.key_of(does) {
                    Some(keys) => commands::spoken(keys),
                    None => String::new(),
                };
                let built_in = COMMANDS.iter().map(|info| {
                    let keys = match (key(Bound::Command(info.command)), info.keys) {
                        (space, "") => space,
                        (space, more) if space.is_empty() => more.to_owned(),
                        (space, more) => format!("{space}, {more}"),
                    };
                    Item::new(info.name, keys, Action::Run(info.command))
                });
                let own = custom.iter().enumerate().map(|(index, own)| {
                    Item::new(
                        own.name.clone(),
                        key(Bound::Custom(index)),
                        Action::Custom(index),
                    )
                });
                built_in.chain(own).collect()
            }
            PickerKind::Themes => {
                let current = &self.settings.theme;
                let names = theme::names(self.session.root()).into_iter();
                names
                    .map(|name| {
                        let about = match theme::preset(&name) {
                            Some(_) => "",
                            None => "this vault's",
                        };
                        Item::new(theme::label(&name), about, Action::SetTheme(name.clone()))
                            .checked(name == *current)
                    })
                    .collect()
            }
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
                self.refresh_derived(self.active);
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
        let mut picker = Picker::new(kind, source);
        if kind == PickerKind::Manage {
            picker.place = self.browsing.clone();
            self.from_page = true;
            // Come back to from something done there, it is as it was left:
            // what was typed, and the row that was chosen. If that row has
            // gone (the note was deleted, or is somewhere else now), what
            // was typed to find it has done its work, and the folder is
            // shown, at the row where it was.
            if let Some((query, at, index)) = self.page_left.take() {
                let searched = !query.is_empty();
                picker.query = query;
                picker.refilter();
                let same = |item: &Item| Some(&item.label) == at.as_ref();
                match picker.items.iter().position(same) {
                    Some(found) => picker.selected = found,
                    None => {
                        picker.query.clear();
                        picker.refilter();
                        let last = picker.items.len().saturating_sub(1);
                        picker.selected = if searched { 0 } else { index.min(last) };
                    }
                }
            }
        }
        if let (PickerKind::Labels, Some((path, _))) = (kind, &self.labelling) {
            picker.named = Some(format!("Labels on {path}"));
        }
        self.overlay = Overlay::Picker(picker);
    }

    /// Every label in the vault, those on the current note first and ticked,
    /// then the most used.
    fn label_items(&self) -> anyhow::Result<Vec<Item>> {
        let mine = match &self.labelling {
            Some((_, labels)) => labels.clone(),
            None => self.tab().editor.labels(),
        };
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
        // Those the vault keeps that no note has yet are there to give.
        for label in folio_core::labels::kept(self.session.root()) {
            if !counts
                .iter()
                .any(|(known, _)| known.to_lowercase() == label.to_lowercase())
            {
                counts.push((label, 0));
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
                let ticked = on_note(&label);
                Item::new(label.clone(), on_notes(count), Action::ToggleLabel(label))
                    .checked(ticked)
            })
            .collect())
    }

    fn picker_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Picker(picker) = &mut self.overlay else {
            return Flow::Continue;
        };
        // The page of all notes is a place to go round as well as a list:
        // Right goes into a folder, Left and Backspace back out of it.
        if picker.kind == PickerKind::Manage && picker.query.is_empty() && !press.ctrl {
            let folder = matches!(picker.selected_action(), Some(Action::Browse(_)));
            match press.key {
                Key::Left | Key::Backspace => return self.browse_up(),
                Key::Right if folder => return self.accept_picker(),
                _ => {}
            }
        }
        let Overlay::Picker(picker) = &mut self.overlay else {
            return Flow::Continue;
        };
        // A question is answered, not searched: `y` is its first answer and
        // `n` its last, and nothing else that is typed narrows the answers
        // down to the one that was not meant.
        if picker.kind == PickerKind::Confirm {
            match (press.key, press.ctrl) {
                (Key::Char('y' | 'Y'), false) => {
                    picker.selected = 0;
                    return self.accept_picker();
                }
                (Key::Char('n' | 'N'), false) => {
                    picker.selected = picker.items.len().saturating_sub(1);
                    return self.accept_picker();
                }
                (Key::Char('j'), false) => picker.move_selection(1),
                (Key::Char('k'), false) => picker.move_selection(-1),
                _ => {}
            }
            if matches!(press.key, Key::Char(_) | Key::Backspace)
                && !matches!(
                    (press.key, press.ctrl),
                    (Key::Char('[' | 'c' | 'n' | 'p'), true)
                )
            {
                return Flow::Continue;
            }
        }
        let mut changed = false;
        match (press.key, press.ctrl) {
            (Key::Esc, _) | (Key::Char('[' | 'c'), true) => self.leave_overlay(),
            (Key::Enter, _) => return self.accept_picker(),
            // (Delete takes a character of what is typed while there is one
            // after the cursor to take: at the end, it is for the row.)
            (Key::Delete, _) if picker.back > 0 && !picker.query.is_empty() => {
                changed = field::key(&mut picker.query, &mut picker.back, press) == Did::Changed;
            }
            (Key::Delete, _) if picker.kind == PickerKind::Vaults => {
                return self.press_button("forget");
            }
            // What is done to a row has the letter it has in the Space menu,
            // for the note being shown: `r`, `m`, `l`, `d`.
            (Key::Delete, _) | (Key::Char('d'), true) => return self.press_button("delete"),
            (Key::Char('r'), true) => return self.press_button("rename"),
            (Key::Char('m' | 't'), true) => return self.press_button("move"),
            (Key::Char('l'), true) => return self.press_button("labels"),
            (Key::Char('e'), true) => return self.press_button("edit"),
            // (And what is taken back has the letter it has everywhere.)
            (Key::Char('z'), true) => return self.press_button("undo"),
            (Key::Up, _) | (Key::Char('p' | 'k'), true) => picker.move_selection(-1),
            (Key::Tab, _) if press.shift => picker.move_selection(-1),
            (Key::Down | Key::Tab, _) | (Key::Char('n' | 'j'), true) => picker.move_selection(1),
            // Anything else is for the line that is typed in.
            _ => changed = field::key(&mut picker.query, &mut picker.back, press) == Did::Changed,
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
        let Overlay::Menu(menu) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return Flow::Continue;
        };
        let mut key = menu
            .entries
            .get(index)
            .map_or("", |entry| entry.key.as_str())
            .chars();
        // (An entry that is not one key, such as the digits for tabs, is
        // not something to click.)
        let flow = match (key.next(), key.next()) {
            (Some(key), None) => self.menu_pressed(menu, key),
            _ => Flow::Continue,
        };
        self.refresh_panel();
        flow
    }

    /// Put up the menu of quick actions, as Space does.
    pub fn open_menu(&mut self) {
        self.pump();
        self.completion = None;
        self.show_menu();
    }

    /// Show a tab, counting from nothing, as clicking it does.
    pub fn show_tab(&mut self, index: usize) {
        self.pump();
        if index < self.tabs.len() {
            // (From the page of settings, a tab is somewhere else to be.)
            if matches!(self.overlay, Overlay::Settings(_)) {
                self.overlay = Overlay::None;
            }
            self.show(index);
            self.refresh_completion();
            self.refresh_panel();
        }
    }

    /// Do what a command does, as its key or its menu entry would.
    pub fn run_command(&mut self, command: Command) -> Flow {
        self.pump();
        self.overlay = Overlay::None;
        let flow = self.run(command);
        self.raise_trust();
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
        // How the page of notes was, to come back to it as it was. (Going
        // to another folder is not coming back.)
        if picker.kind == PickerKind::Manage {
            let at = picker.items.get(picker.selected);
            let at = at.map(|item| item.label.clone());
            self.page_left = match action {
                Action::Browse(_) => None,
                _ => Some((picker.query.clone(), at, picker.selected)),
            };
        }
        match action {
            Action::Run(command) => return self.run(command),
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
                match self.toggle_label(&label) {
                    Ok(LabelChange::WrittenInline) => {
                        self.message(format!("#{label} is written in the text; remove it there"))
                    }
                    Ok(_) => {}
                    Err(e) => self.message(format!("{e:#}")),
                }
                // Labels are often set several at a time: stay open, showing
                // the note's labels as they now are, with the one that was
                // chosen still the one chosen wherever it now is in them.
                if let Ok(items) = self.label_items() {
                    picker.query.clear();
                    picker.replace_source(items);
                    let same = |item: &Item| item.label.eq_ignore_ascii_case(&label);
                    if let Some(at) = picker.items.iter().position(same) {
                        picker.selected = at;
                    }
                    self.overlay = Overlay::Picker(picker);
                }
            }
            Action::LabelNote { path } => {
                if path.ends_with(".typ") {
                    self.back_to_page();
                    return self.say("A Typst note has no labels".to_owned());
                }
                // The labels it has: as its text now is, if it is open
                // here, and otherwise as the vault last read it.
                let open = self.tabs.iter().find(|tab| tab.path == path);
                let labels = match open {
                    Some(tab) => tab.editor.labels(),
                    None => {
                        let notes = self.session.overview().unwrap_or_default();
                        let found = notes.into_iter().find(|note| note.path.as_str() == path);
                        found.map_or(Vec::new(), |note| note.labels)
                    }
                };
                self.labelling = Some((path, labels));
                self.open_picker(PickerKind::Labels);
            }
            Action::Back => self.back_to_page(),
            Action::OpenPicker(kind) => self.open_picker(kind),
            Action::NotesLabelled(label) => self.find_by_label(&label),
            Action::KeepLabel(label) => self.keep_label(&label),
            Action::RenameLabel(label) => {
                self.from_labels = true;
                self.overlay = Overlay::Input(InputBox {
                    title: format!("Rename #{label}"),
                    text: label.clone(),
                    back: 0,
                    purpose: Purpose::RenameLabel { label },
                });
            }
            // (A label no note has is only the vault's to forget: there
            // is nothing to ask about.)
            Action::DeleteLabel { label, notes: 0 } => {
                self.relabel(&label, None);
                self.open_labels(None);
            }
            Action::DeleteLabel { label, notes } => {
                self.from_labels = true;
                let ask = vec![
                    Item::new(
                        format!("Take #{label} off {}", counted(notes)),
                        "the notes are kept",
                        Action::ConfirmDeleteLabel(label),
                    ),
                    Item::new("Keep it", "", Action::Back),
                ];
                let mut confirm = Picker::new(PickerKind::Confirm, ask);
                confirm.selected = 1;
                self.overlay = Overlay::Picker(confirm);
            }
            Action::ConfirmDeleteLabel(label) => {
                self.relabel(&label, None);
                self.open_labels(None);
            }
            Action::BrowseVault => {
                // The dialog is the system's, and is waited for off to one
                // side: the window goes on working meanwhile.
                let (chosen, waker) = (self.browsed.0.clone(), self.options.waker.clone());
                std::thread::spawn(move || {
                    if let Some(folder) = vaults::browse()
                        && chosen.send(folder).is_ok()
                    {
                        waker();
                    }
                });
            }
            Action::AgentSetting(id) => self.choose_agent_value(&id),
            Action::SetAgentValue { id, value } => self.set_agent_value(id, value),
            Action::OpenVault(root) => {
                // One on the list whose folder has gone is not made again
                // by being chosen: it is still listed, to be forgotten.
                if !root.is_dir() {
                    self.open_picker(PickerKind::Vaults);
                    return self.say(format!("{} is not there any more", root.display()));
                }
                self.switch_vault(&root)
            }
            Action::ForgetVault(root) => {
                if let Some(registry) = &self.registry {
                    registry.forget(&root);
                }
                self.open_picker(PickerKind::Vaults);
                self.message(format!(
                    "Forgot {} (its folder is untouched)",
                    vaults::name(&root)
                ));
            }
            Action::AskVault { new } => {
                // Starting from the user's own folder, which is where most
                // folders of notes are.
                let stroke = std::path::MAIN_SEPARATOR;
                let from = vaults::home()
                    .map_or(String::new(), |home| format!("{}{stroke}", home.display()));
                let title = match new {
                    true => "New vault: its folder",
                    false => "Open folder as a vault",
                };
                self.overlay = Overlay::Input(InputBox {
                    title: title.to_owned(),
                    text: from,
                    back: 0,
                    purpose: Purpose::Vault { new },
                });
            }
            Action::NewNote { preset } => {
                // In the folder it was asked for in, if it was asked for
                // in one.
                let within = self.new_in.take().filter(|folder| !folder.is_empty());
                self.overlay = Overlay::Input(InputBox {
                    title: format!("New note ({preset})"),
                    text: within.map_or(String::new(), |folder| format!("{folder}/")),
                    back: 0,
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
                match picker.kind {
                    PickerKind::DefaultPreset => self.open_settings(),
                    _ => {
                        picker.replace_source(self.preset_items());
                        self.overlay = Overlay::Picker(picker);
                    }
                }
            }
            Action::RenameNote { path } => self.ask_rename(path),
            Action::DeleteNote { path } => self.ask_delete(path),
            Action::ConfirmDelete { path } => {
                self.delete_note(&path);
                self.back_to_page();
            }
            Action::SetFont(name) => {
                self.settings.font = name;
                self.save_settings();
                self.open_settings();
            }
            Action::Browse(folder) => {
                self.browsing = folder;
                self.open_picker(PickerKind::Manage);
            }
            Action::NewNoteHere => {
                self.new_in = Some(self.browsing.clone());
                self.open_picker(PickerKind::Presets);
            }
            Action::NewFolder => {
                let within = match self.browsing.as_str() {
                    "" => String::new(),
                    folder => format!("{folder}/"),
                };
                self.overlay = Overlay::Input(InputBox {
                    title: "New folder".to_owned(),
                    text: within,
                    back: 0,
                    purpose: Purpose::NewFolder,
                });
            }
            Action::RenameFolder { path } => {
                self.overlay = Overlay::Input(InputBox {
                    title: format!("Rename {path}/"),
                    text: path.clone(),
                    back: 0,
                    purpose: Purpose::RenameFolder { path },
                });
            }
            Action::DeleteFolder { path } => {
                let inside = match self.session.overview() {
                    Ok(notes) => (notes.iter())
                        .filter(|note| note.path.is_at_or_under(&path))
                        .count(),
                    Err(e) => return self.say(format!("{e:#}")),
                };
                let what = match inside {
                    0 => format!("Delete the folder {path}"),
                    1 => format!("Delete {path} and the note in it"),
                    count => format!("Delete {path} and the {count} notes in it"),
                };
                let kept = match inside {
                    0 => "there are no notes in it",
                    _ => "they are kept in the vault's trash",
                };
                let ask = vec![
                    Item::new(what, kept, Action::ConfirmDeleteFolder { path }),
                    Item::new("Keep it", "", Action::Back),
                ];
                let mut confirm = Picker::new(PickerKind::Confirm, ask);
                confirm.selected = 1;
                self.overlay = Overlay::Picker(confirm);
            }
            Action::ConfirmDeleteFolder { path } => {
                self.delete_folder(&path);
                self.back_to_page();
            }
            Action::MoveNote { path } => self.choose_folder(path),
            Action::MoveTo { path, folder } => {
                let to = folders::join(&folder, folders::name(&path));
                self.rename_note(&path, &to);
                self.back_to_page();
            }
            Action::AcceptWord(word) => self.keep_word(&word),
            Action::SetTheme(name) => {
                self.settings.theme = name;
                self.save_settings();
                self.open_settings();
            }
            Action::Custom(index) => self.run_custom(index),
            Action::SetAgent(name) => {
                let from_settings = self.from_settings;
                self.set_agent(name);
                match from_settings {
                    true => self.open_settings(),
                    false => self.open_agent(),
                }
            }
            Action::RestoreVersion { peer, counter } => self.restore_version(peer, counter),
            // What the vault asks to run is allowed, or left off; and the
            // settings come back, if that is where it was asked from.
            Action::Trust { allow, asked } => {
                let from_settings = self.from_settings;
                self.answer_trust(allow, &asked);
                if from_settings {
                    self.open_settings();
                }
            }
            // (A row of what it asks is there to be read.)
            Action::Read | Action::TrustHeading => self.overlay = Overlay::Picker(picker),
            Action::ShowChange { path } => self.show_change(&path),
            Action::UndoChange { path } => {
                // The list stays up, for the next of them, with the row
                // that has taken this one's place chosen.
                self.undo_change(&path);
                self.open_picker(PickerKind::Changed);
                if let Overlay::Picker(list) = &mut self.overlay {
                    list.query = picker.query.clone();
                    list.refilter();
                    list.selected = picker.selected.min(list.items.len().saturating_sub(1));
                }
            }
            Action::Restore(id) => match self.session.restore(id) {
                Ok(path) => {
                    self.remember_here();
                    self.open_note(&path, None);
                    self.message(format!("Brought back {path}"));
                }
                Err(e) => self.message(format!("Could not bring it back: {e:#}")),
            },
            Action::StartNear => self.start_near(),
            Action::AskRelay => self.ask_relay(),
            Action::AskCode { folder } => self.ask_code(folder),
            Action::AskDevice => {
                self.overlay = Overlay::Input(InputBox {
                    title: "This machine".to_owned(),
                    text: pair::device(self.device.as_deref()),
                    back: 0,
                    purpose: Purpose::Device,
                });
            }
            // Any row of the pairing code is the code: choosing one copies
            // all of it, and goes back to the settings if it was asked for
            // from there.
            Action::CopyCode => {
                let back = self.from_settings;
                self.copy_pairing_code();
                if back {
                    self.open_settings();
                }
            }
            Action::StopSync => self.ask_stop_sync(),
            Action::ConfirmStopSync => self.stop_sync(),
            Action::KeepSyncing => {
                if self.from_settings {
                    self.open_settings();
                }
            }
        }
        Flow::Continue
    }

    /// The notes that have been deleted, the last deleted first, each with
    /// how long ago that was.
    fn trash_items(&self) -> anyhow::Result<Vec<Item>> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        let listed = self.session.trash()?.into_iter().map(|note| {
            let when = note.deleted.map_or(String::new(), |at| ago(now - at));
            Item::new(note.path, when, Action::Restore(note.id))
        });
        Ok(listed.collect())
    }

    /// What the note being shown was before: a row for each stretch of
    /// work on it, the latest first, with who did it, when, and how much it
    /// changed. A stretch is what one writer did without stopping for long.
    fn history_items(&self) -> anyhow::Result<Vec<Item>> {
        /// How long a writer may stop and still be at the same work.
        const PAUSE: i64 = 5 * 60;
        /// How many of the latest versions are read, to say what changed.
        const READ: usize = 40;

        let doc = self.tab().note.doc();
        let mut versions: Vec<folio_core::ChangeInfo> = Vec::new();
        let mut earliest = i64::MAX;
        for change in doc.history()? {
            // (Newest first: a change goes with the one after it if the
            // same hand made both, not long apart.)
            let same = versions.last().is_some_and(|version| {
                version.actor == change.actor && earliest - change.timestamp <= PAUSE
            });
            earliest = change.timestamp;
            if !same {
                versions.push(change);
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        // What each version changed: the lines it has that the one before
        // had not, and the other way about.
        let text = |version: &folio_core::ChangeInfo| doc.text_at(version.peer, version.counter);
        let texts: Vec<String> = versions
            .iter()
            .take(READ + 1)
            .map(text)
            .collect::<Result<_, _>>()?;
        let changed = |at: usize| -> String {
            let Some(after) = texts.get(at) else {
                return String::new();
            };
            let before = texts.get(at + 1).map_or("", String::as_str);
            let only = |these: &str, those: &str| {
                let mut those: Vec<&str> = those.lines().collect();
                let mut count = 0;
                for line in these.lines() {
                    match those.iter().position(|other| *other == line) {
                        Some(found) => {
                            those.swap_remove(found);
                        }
                        None => count += 1,
                    }
                }
                count
            };
            match (only(after, before), only(before, after)) {
                (0, 0) => String::new(),
                (added, 0) => format!("+{added}"),
                (0, gone) => format!("\u{2212}{gone}"),
                (added, gone) => format!("+{added} \u{2212}{gone}"),
            }
        };
        let rows = versions.iter().enumerate().map(|(at, version)| {
            let who = version.actor.as_deref().unwrap_or("someone");
            let when = ago(now - version.timestamp);
            let action = Action::RestoreVersion {
                peer: version.peer,
                counter: version.counter,
            };
            Item::new(format!("{when}  {who}"), changed(at), action)
        });
        Ok(rows.collect())
    }

    /// Make the note what it was just after one of its changes. That is a
    /// change of one's own, made to the part that differs, which `u`
    /// undoes like any other.
    fn restore_version(&mut self, peer: u64, counter: i32) {
        let then = match self.tab().note.doc().text_at(peer, counter) {
            Ok(then) => then,
            Err(e) => return self.message(format!("{e:#}")),
        };
        let editor = &mut self.tab_mut().editor;
        let now: Vec<char> = editor.text().chars().collect();
        let then: Vec<char> = then.chars().collect();
        if now == then {
            return self.message("The note is as it was then");
        }
        let same = |pair: &(&char, &char)| pair.0 == pair.1;
        let front = now.iter().zip(&then).take_while(same).count();
        let room = now.len().min(then.len()) - front;
        let back = (now.iter().rev().zip(then.iter().rev()).take(room))
            .take_while(same)
            .count();
        let put: String = then[front..then.len() - back].iter().collect();
        editor.replace_range(front, now.len() - back, &put);
        self.after_editor(None);
        self.message("Restored");
    }

    /// Put the cursor on a heading of the note being shown, as a link that
    /// names one asks.
    fn go_to_heading(&mut self, heading: &str) {
        self.refresh_derived(self.active);
        // As it is written, or as an address would have it: `next-steps`.
        let plain = |text: &str| -> String {
            let kept = text.chars().filter(|c| c.is_alphanumeric());
            kept.flat_map(char::to_lowercase).collect()
        };
        let wanted = plain(heading);
        let found = (self.tab().outline.iter()).find(|known| plain(&known.text) == wanted);
        match found.map(|known| known.line) {
            Some(line) => {
                self.place_cursor(|editor| editor.jump_to(line, 0));
                self.scroll = Some(Scroll::Top);
            }
            None => self.message(format!("This note has no heading \"{heading}\"")),
        }
    }

    /// Say something on the status line, and carry on.
    fn say(&mut self, text: String) -> Flow {
        self.message(text);
        Flow::Continue
    }

    /// Back to the page of all notes, if that is where what was just done
    /// was asked for.
    fn back_to_page(&mut self) {
        if self.from_labels {
            self.open_labels(None);
        } else if self.from_page {
            self.open_picker(PickerKind::Manage);
        }
    }

    // ---- the labels of a vault -----------------------------------------------

    /// List every label in the vault; with the row of one of them chosen,
    /// if it is said which.
    fn open_labels(&mut self, chosen: Option<&str>) {
        self.from_labels = false;
        self.open_picker(PickerKind::VaultLabels);
        if let (Some(chosen), Overlay::Picker(picker)) = (chosen, &mut self.overlay)
            && picker.kind == PickerKind::VaultLabels
        {
            let row = |item: &Item| item.label.to_lowercase() == chosen.to_lowercase();
            picker.selected = picker.items.iter().position(row).unwrap_or(0);
        }
    }

    /// Keep a label in the vault that no note has yet, and show it in the
    /// list of labels.
    fn keep_label(&mut self, label: &str) {
        match folio_core::labels::keep(self.session.root(), label) {
            Ok(_) => {
                // (What is suggested after a `#` is out of date.)
                self.known.read = None;
                self.open_labels(Some(label));
            }
            Err(e) => self.message(format!("Could not keep #{label}: {e}")),
        }
    }

    /// Every label in the vault, by name, each with how many notes have it
    /// and what can be done to it: those that notes have, and those the
    /// vault keeps that none has yet. Labels that differ only in their
    /// capitals are one label, called as it is written first.
    fn vault_label_items(&self) -> anyhow::Result<Vec<Item>> {
        let notes = self.session.overview()?;
        let mut found: Vec<(String, usize)> = Vec::new();
        for label in notes.iter().flat_map(|note| &note.labels) {
            let known =
                (found.iter_mut()).find(|(known, _)| known.to_lowercase() == label.to_lowercase());
            match known {
                Some((_, count)) => *count += 1,
                None => found.push((label.clone(), 1)),
            }
        }
        for label in folio_core::labels::kept(self.session.root()) {
            let known = |(known, _): &(String, usize)| known.to_lowercase() == label.to_lowercase();
            if !found.iter().any(known) {
                found.push((label, 0));
            }
        }
        found.sort_by_key(|(label, _)| label.to_lowercase());
        let row = |(label, notes): (String, usize)| {
            let rename = Action::RenameLabel(label.clone());
            let delete = Action::DeleteLabel {
                label: label.clone(),
                notes,
            };
            Item::new(label.clone(), on_notes(notes), Action::NotesLabelled(label))
                .button("rename", rename)
                .button("delete", delete)
        };
        Ok(found.into_iter().map(row).collect())
    }

    /// Give a label another name in every note that has it; or, with no
    /// name to give it, take it off them all. Given the name of another
    /// label, the two are one from then on.
    fn relabel(&mut self, label: &str, to: Option<&str>) {
        match to {
            Some("") => return self.message("A label needs a name"),
            Some(to) if to == label => return,
            _ => {}
        }
        let notes = match self.session.overview() {
            Ok(notes) => notes,
            Err(e) => return self.message(format!("{e:#}")),
        };
        let has = |note: &&NoteSummary| {
            let labels = note.labels.iter();
            labels
                .map(|one| one.to_lowercase())
                .any(|one| one == label.to_lowercase())
        };
        let mut changed = 0;
        for note in notes.iter().filter(has) {
            let edits = |text: &str| folio_core::structure::relabel(text, label, to);
            match self.edit_note(note.id, edits) {
                Ok(true) => changed += 1,
                Ok(false) => {}
                Err(e) => {
                    return self.message(format!("Could not change {}: {e:#}", note.path));
                }
            }
        }
        self.pump();
        // (What the side panel lists of the notes is out of date.)
        if let Some(panel) = self.panel.as_mut() {
            panel.fetched_at = None;
            panel.superseded = panel.fetching;
        }
        // The vault's own keeping of the label goes the same way.
        let root = self.session.root();
        let kept = match to {
            Some(to) => folio_core::labels::rename(root, label, to),
            None => folio_core::labels::forget(root, label),
        };
        self.known.read = None;
        if let Err(e) = kept {
            return self.message(format!("Could not change the vault's labels: {e}"));
        }
        let notes = counted(changed);
        self.message(match (to, changed) {
            (Some(to), 0) => format!("#{label} is #{to}"),
            (Some(to), _) => format!("#{label} is #{to} in {notes}"),
            (None, 0) => format!("Deleted #{label}"),
            (None, _) => format!("Took #{label} off {notes}"),
        });
    }

    /// Make edits to a note, whether or not it is open here: each a range
    /// of characters and what to put there, in the order to make them in.
    /// A note that is open is changed through its editor, so that what is
    /// on screen stays true and the change can be undone there. Returns
    /// whether there was anything to change.
    fn edit_note(
        &mut self,
        id: DocId,
        edits: impl Fn(&str) -> Vec<(std::ops::Range<usize>, String)>,
    ) -> anyhow::Result<bool> {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.note.id() == id) {
            let edits = edits(&tab.editor.text());
            for (range, with) in &edits {
                tab.editor.replace_range(range.start, range.end, with);
            }
            for update in tab.editor.take_updates() {
                tab.note.push_update(update);
            }
            if tab.editor.take_needs_sync() {
                tab.note.request_sync();
            }
            return Ok(!edits.is_empty());
        }
        let note = self.session.open_id(id)?;
        let mut editor = Editor::new(note.doc(), &self.options.actor, self.options.keymap);
        let edits = edits(&editor.text());
        for (range, with) in &edits {
            editor.replace_range(range.start, range.end, with);
        }
        for update in editor.take_updates() {
            note.push_update(update);
        }
        self.session.close(note);
        Ok(!edits.is_empty())
    }

    /// Show the folder that the one being looked round is in.
    fn browse_up(&mut self) -> Flow {
        if !self.browsing.is_empty() {
            self.browsing = folders::parent(&self.browsing).to_owned();
            self.page_left = None;
            self.open_picker(PickerKind::Manage);
        }
        Flow::Continue
    }

    /// List the folders there are, for a note to be put in one.
    fn choose_folder(&mut self, path: String) {
        let notes = match self.session.overview() {
            Ok(notes) => notes,
            Err(e) => return self.message(format!("{e:#}")),
        };
        let all = folders::all(self.session.root(), notes.iter().map(|note| &note.path));
        let now = folders::parent(&path);
        let place = |folder: &str, label: String| {
            let about = if folder == now { "where it is now" } else { "" };
            let to = Action::MoveTo {
                path: path.clone(),
                folder: folder.to_owned(),
            };
            Item::new(label, about, to)
        };
        let top = place("", "The top of the vault".to_owned());
        let rest = all.iter().map(|folder| place(folder, format!("{folder}/")));
        let items = std::iter::once(top).chain(rest).collect();
        self.overlay = Overlay::Picker(Picker::new(PickerKind::Folders, items));
    }

    /// Make a folder, and show it.
    fn create_folder(&mut self, typed: &str) {
        let made = folders::clean(typed).and_then(|folder| {
            let made = folders::create(self.session.root(), &folder);
            made.map(|()| folder).map_err(|e| e.to_string())
        });
        match made {
            Ok(folder) => {
                self.message(format!("Made the folder {folder}"));
                self.browsing = folder;
                self.page_left = None;
                self.open_picker(PickerKind::Manage);
            }
            Err(why) => self.message(format!("Could not make that folder: {why}")),
        }
    }

    /// Show a folder of the side panel opened out, or closed up.
    pub fn toggle_folder(&mut self, folder: &str) {
        let folded = &mut self.settings.folded;
        match folded.iter().position(|closed| closed == folder) {
            Some(index) => {
                folded.remove(index);
            }
            None => folded.push(folder.to_owned()),
        }
        self.save_settings();
        if let Some(panel) = self.panel.as_mut() {
            panel.folded = self.settings.folded.clone();
        }
    }

    /// The folder being looked round: the folders and the notes in it,
    /// with what can be done to each, under ways to make more. Once
    /// something is typed, it is every note of the vault that is searched.
    fn manage_items(&self) -> anyhow::Result<Vec<Item>> {
        let mut notes = self.session.overview()?;
        notes.sort_by_key(|note| note.path.as_str().to_lowercase());
        let here = self.browsing.as_str();
        let all = folders::all(self.session.root(), notes.iter().map(|note| &note.path));
        let mut items = vec![
            Item::new("New note", "", Action::NewNoteHere).when(When::Browsing),
            Item::new("New folder", "", Action::NewFolder).when(When::Browsing),
        ];
        // What has been deleted is a place to look in too, from the top.
        let deleted = self.session.trash().map_or(0, |notes| notes.len());
        if here.is_empty() && deleted > 0 {
            let holds = match deleted {
                1 => "1 deleted note, to bring back".to_owned(),
                count => format!("{count} deleted notes, to bring back"),
            };
            let trash = Item::new(
                "Deleted notes",
                holds,
                Action::OpenPicker(PickerKind::Trash),
            );
            items.push(trash.when(When::Browsing));
        }
        if !here.is_empty() {
            let above = folders::parent(here);
            let named = match above {
                "" => "the top of the vault",
                above => above,
            };
            let up = Item::new(
                "..",
                format!("up to {named}"),
                Action::Browse(above.to_owned()),
            );
            items.push(up.when(When::Browsing));
        }
        for folder in folders::children(&all, here) {
            let inside = (notes.iter())
                .filter(|note| note.path.is_at_or_under(folder))
                .count();
            let holds = match inside {
                0 => "empty".to_owned(),
                1 => "1 note".to_owned(),
                count => format!("{count} notes"),
            };
            let path = folder.to_owned();
            let name = format!("{}/", folders::name(folder));
            items.push(
                Item::new(name, holds, Action::Browse(path.clone()))
                    .when(When::Browsing)
                    .button("rename", Action::RenameFolder { path: path.clone() })
                    .button("delete", Action::DeleteFolder { path }),
            );
        }
        let row = |note: &NoteSummary, name: &str, when: When| {
            let path = note.path.to_string();
            let labels: Vec<String> = note
                .labels
                .iter()
                .map(|label| format!("#{label}"))
                .collect();
            let open = Action::Open {
                path: path.clone(),
                at: None,
            };
            // What can be done to a note, in the order it is done in the
            // Space menu for the note being shown. (A Typst note has no
            // labels: a `#word` in it is code.)
            let item = Item::new(name, labels.join(" "), open)
                .when(when)
                .button("rename", Action::RenameNote { path: path.clone() })
                .button("move", Action::MoveNote { path: path.clone() });
            let item = match path.ends_with(".typ") {
                true => item,
                false => item.button("labels", Action::LabelNote { path: path.clone() }),
            };
            item.button("delete", Action::DeleteNote { path })
        };
        // Those in this folder, by their names; and all of them by their
        // paths, to be found from anywhere.
        for note in notes.iter().filter(|note| note.path.parent() == here) {
            items.push(row(note, note.path.file_name(), When::Browsing));
        }
        for note in &notes {
            items.push(row(note, note.path.as_str(), When::Searching));
        }
        Ok(items)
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

    // ---- the page of settings ------------------------------------------------

    /// Everything that can be switched and chosen, as it stands.
    fn settings_page(&self) -> SettingsPage {
        let settings = &self.settings;
        let root = self.session.root();
        let switch = |what, name, about, on| Row {
            what,
            name,
            about,
            control: Control::Switch(on),
        };
        let value = |what, name, about, now: String| Row {
            what,
            name,
            about,
            control: Control::Value(now),
        };
        let font = match settings.font.as_str() {
            "" => "Built in".to_owned(),
            font => font.to_owned(),
        };
        let numbers = Control::Choice {
            options: vec!["Off", "On", "Relative"],
            chosen: match settings.numbers {
                Numbers::Off => 0,
                Numbers::On => 1,
                Numbers::Relative => 2,
            },
        };
        let sections = vec![
            Section {
                title: "Appearance",
                rows: vec![
                    value(What::Theme, "Theme", "", theme::label(&settings.theme)),
                    value(What::Font, "Font", "The typeface of the note", font),
                    Row {
                        what: What::FontSize,
                        name: "Text size",
                        about: "",
                        control: Control::Number(settings.font_size),
                    },
                    Row {
                        what: What::Numbers,
                        name: "Line numbers",
                        about: "Relative counts from the cursor's line",
                        control: numbers,
                    },
                    switch(
                        What::Rendered,
                        "Rendered Markdown",
                        "Markup is hidden, except on the cursor's line",
                        settings.rendered,
                    ),
                    switch(
                        What::SmoothScroll,
                        "Smooth scrolling",
                        "",
                        settings.smooth_scroll,
                    ),
                ],
            },
            Section {
                title: "Window",
                rows: vec![
                    switch(What::FullScreen, "Full screen", "F11", self.fullscreen),
                    switch(
                        What::Panel,
                        "Side panel",
                        "Outline, labels, links and notes, beside the note",
                        settings.panel,
                    ),
                    switch(
                        What::Preview,
                        "Typst preview",
                        "Pages beside a .typ note",
                        settings.preview,
                    ),
                ],
            },
            Section {
                title: "Writing",
                rows: vec![
                    switch(What::Spelling, "Spell check", "", settings.spelling),
                    switch(
                        What::Autocorrect,
                        "Autocorrect",
                        "Only a slip that could be one word alone",
                        settings.autocorrect,
                    ),
                    switch(
                        What::Suggestions,
                        "Suggestions",
                        "Notes, labels, math and code, while typing",
                        settings.suggestions,
                    ),
                    switch(
                        What::Autosave,
                        "Autosave",
                        "Notes are written as they are typed; otherwise by :w",
                        settings.autosave,
                    ),
                    switch(
                        What::FetchPackages,
                        "Fetch Typst packages",
                        "From packages.typst.org, when a note imports one",
                        settings.fetch_packages,
                    ),
                    value(
                        What::Preset,
                        "New notes start from",
                        "",
                        settings.preset.clone(),
                    ),
                ],
            },
            Section {
                title: "Code",
                rows: vec![
                    switch(
                        What::Checking,
                        "Code checking",
                        "Mistakes are marked as code is written",
                        settings.checking,
                    ),
                    switch(
                        What::KeepOutput,
                        "Keep code output",
                        "Written into the note; otherwise only shown",
                        settings.keep_output,
                    ),
                    switch(
                        What::RunOnOpen,
                        "Run on open",
                        "Opening a note runs the code whose output is only shown",
                        settings.run_on_open,
                    ),
                    switch(
                        What::Kernels,
                        "Jupyter kernels",
                        "Code runs in a kernel for its language, where there is one",
                        settings.kernels,
                    ),
                    switch(
                        What::EmbedOutput,
                        "Output in the note",
                        "What code shows as HTML; otherwise a page in the browser",
                        settings.embed_output,
                    ),
                ],
            },
            Section {
                title: "Agent",
                rows: vec![value(What::Agent, "Agent", "", settings.agent.clone())],
            },
            Section {
                title: "Vault",
                rows: vec![
                    Row {
                        what: What::Vault,
                        name: "Vault",
                        about: "These settings are this vault's",
                        control: Control::Go(vaults::shown(root)),
                    },
                    Row {
                        what: What::Sync,
                        name: "Sync",
                        about: "With this vault's other machines: through a relay, or nearby",
                        control: Control::Go(sync_said(&self.sync)),
                    },
                    Row {
                        what: What::Trust,
                        name: "Trust",
                        about: "The programs this vault asks to run",
                        control: Control::Go(self.standing.said().to_owned()),
                    },
                ],
            },
        ];
        // What has been typed narrows them down: to the settings whose
        // names it finds, as it finds notes and commands by theirs, and to
        // those of a section it names, or that say it of themselves.
        let mut sections = sections;
        let query = self.settings_query.trim();
        if !query.is_empty() {
            let wanted = query.to_lowercase();
            for section in &mut sections {
                let named = section.title.to_lowercase().contains(&wanted);
                section.rows.retain(|row| {
                    named
                        || crate::picker::fuzzy(query, row.name).is_some()
                        || row.about.to_lowercase().contains(&wanted)
                });
            }
            sections.retain(|section| !section.rows.is_empty());
        }
        let mut page = SettingsPage {
            vault: vaults::name(root),
            query: self.settings_query.clone(),
            sections,
            selected: 0,
        };
        // The one that was chosen still is, if it is still listed.
        let chosen = page
            .rows()
            .position(|row| Some(row.what) == self.settings_at);
        page.selected = chosen.unwrap_or(0);
        page
    }

    /// Show the page of settings, at the row it was last left at.
    fn open_settings(&mut self) {
        self.from_settings = false;
        self.completion = None;
        self.overlay = Overlay::Settings(self.settings_page());
    }

    /// A key while the settings are up. They are a list like the others:
    /// what is typed narrows them down, Up and Down (or Tab, or Ctrl-N and
    /// Ctrl-P) go from one to the next, Enter does what the chosen one
    /// does, and Esc puts the list away. Left and Right change the one
    /// chosen where it stands: a switch off or on, a number down or up, a
    /// name to the one before or after.
    fn settings_key(&mut self, press: KeyPress) -> Flow {
        let Overlay::Settings(page) = &mut self.overlay else {
            return Flow::Continue;
        };
        let typed_before = self.settings_query.len();
        let mut typed = false;
        let change = match (press.key, press.ctrl) {
            (Key::Esc, _) | (Key::Char('[' | 'c'), true) => {
                self.overlay = Overlay::None;
                return Flow::Continue;
            }
            (Key::Up, _) | (Key::Char('p' | 'k'), true) => {
                page.move_selection(-1);
                None
            }
            (Key::Tab, _) if press.shift => {
                page.move_selection(-1);
                None
            }
            (Key::Down | Key::Tab, _) | (Key::Char('n' | 'j'), true) => {
                page.move_selection(1);
                None
            }
            (Key::Home, _) => {
                page.move_selection(isize::MIN / 2);
                None
            }
            (Key::End, _) => {
                page.move_selection(isize::MAX / 2);
                None
            }
            (Key::PageUp, _) => {
                page.move_section(false);
                None
            }
            (Key::PageDown, _) => {
                page.move_section(true);
                None
            }
            (Key::Left, _) => Some(Change::Step(-1)),
            (Key::Right, _) => Some(Change::Step(1)),
            (Key::Enter, _) => Some(Change::Press),
            (Key::Backspace, _) | (Key::Char('h'), true) => {
                self.settings_query.pop();
                typed = true;
                None
            }
            (Key::Char('u'), true) => {
                self.settings_query.clear();
                typed = true;
                None
            }
            (Key::Char('w'), true) => {
                let kept = folio_editor::before_last_word(&self.settings_query);
                self.settings_query.truncate(kept);
                typed = true;
                None
            }
            (Key::Char(c), false) if !press.alt => {
                self.settings_query.push(c);
                typed = true;
                None
            }
            _ => None,
        };
        // What is typed finds settings afresh, the first of them chosen.
        if typed {
            if self.settings_query.len() != typed_before {
                self.settings_at = None;
                self.overlay = Overlay::Settings(self.settings_page());
            }
            return Flow::Continue;
        }
        self.settings_at = page.row().map(|row| row.what);
        match (change, self.settings_at) {
            (Some(change), Some(what)) => self.change_setting(what, change),
            _ => Flow::Continue,
        }
    }

    /// A row of the page of settings was clicked: anywhere on it, or on a
    /// part of its control (one of a choice's options; the way back or on
    /// from a value; smaller or larger for a number).
    pub fn settings_click(&mut self, row: usize, part: Option<usize>) -> Flow {
        self.pump();
        let Overlay::Settings(page) = &mut self.overlay else {
            return Flow::Continue;
        };
        let Some(clicked) = page.rows().nth(row) else {
            return Flow::Continue;
        };
        let change = match (&clicked.control, part) {
            (Control::Choice { .. }, Some(part)) => Some(Change::Pick(part)),
            (Control::Value(_) | Control::Number(_), Some(0)) => Some(Change::Step(-1)),
            (Control::Value(_) | Control::Number(_), Some(_)) => Some(Change::Step(1)),
            (Control::Switch(_) | Control::Value(_) | Control::Go(_), _) => Some(Change::Press),
            _ => None,
        };
        let what = clicked.what;
        page.selected = row;
        self.settings_at = Some(what);
        match change {
            Some(change) => self.change_setting(what, change),
            None => Flow::Continue,
        }
    }

    /// The pointer is over a row of the page: that is the row chosen.
    pub fn settings_point(&mut self, row: usize) {
        if let Overlay::Settings(page) = &mut self.overlay
            && row < page.len()
        {
            page.selected = row;
            self.settings_at = page.row().map(|row| row.what);
        }
    }

    /// The wheel turned over the page: the row chosen moves.
    pub fn settings_scroll(&mut self, rows: isize) {
        if let Overlay::Settings(page) = &mut self.overlay {
            page.move_selection(rows);
            self.settings_at = page.row().map(|row| row.what);
        }
    }

    /// Whether the window is to be over the whole screen.
    pub fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Say whether the window is over the whole screen, as the window
    /// itself knows it.
    pub fn set_fullscreen(&mut self, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            self.remake_settings();
        }
    }

    /// Put the window over the whole screen, or back as it was, whatever
    /// is up at the time.
    pub fn toggle_fullscreen(&mut self) {
        let requested = !self.fullscreen;
        self.set_fullscreen(requested);
        self.fullscreen_request = Some(requested);
    }

    pub fn take_fullscreen_request(&mut self) -> Option<bool> {
        self.fullscreen_request.take()
    }

    /// The page of settings, if it is up, as the settings now are.
    fn remake_settings(&mut self) {
        if matches!(self.overlay, Overlay::Settings(_)) {
            self.overlay = Overlay::Settings(self.settings_page());
        }
    }

    /// Do what was asked of a row of the page of settings, and show the
    /// page as the settings then are.
    fn change_setting(&mut self, what: What, change: Change) -> Flow {
        // Which of several is `by` on from the one it is now, going round.
        fn stepped<T: PartialEq + Clone>(all: &[T], now: &T, by: i32) -> Option<T> {
            let count = all.len() as i32;
            if count == 0 {
                return None;
            }
            let at = all.iter().position(|one| one == now).unwrap_or(0) as i32;
            Some(all[(at + by).rem_euclid(count) as usize].clone())
        }
        let mut flow = Flow::Continue;
        match (what, change) {
            (What::Theme, Change::Step(by)) => {
                let names = theme::names(self.session.root());
                if let Some(name) = stepped(&names, &self.settings.theme, by) {
                    self.settings.theme = name;
                    self.save_settings();
                }
            }
            (What::Theme, _) => return self.list_for_setting(PickerKind::Themes),
            (What::Font, Change::Step(by)) => {
                let mut fonts = vec![String::new()];
                fonts.extend(self.fonts.iter().cloned());
                if let Some(font) = stepped(&fonts, &self.settings.font, by) {
                    self.settings.font = font;
                    self.save_settings();
                }
            }
            (What::Font, _) => return self.list_for_setting(PickerKind::Fonts),
            (What::FontSize, Change::Step(by)) => {
                let size = self.settings.font_size as i32 + by;
                self.settings.font_size = size.clamp(9, 40) as u32;
                self.save_settings();
            }
            (What::FontSize, _) => {}
            (What::Numbers, change) => {
                let all = [Numbers::Off, Numbers::On, Numbers::Relative];
                let next = match change {
                    Change::Press => stepped(&all, &self.settings.numbers, 1),
                    Change::Step(by) => {
                        let at = all.iter().position(|one| *one == self.settings.numbers);
                        let to = at.unwrap_or(0) as i32 + by;
                        all.get(to.clamp(0, 2) as usize).copied()
                    }
                    Change::Pick(at) => all.get(at).copied(),
                };
                if let Some(next) = next {
                    self.settings.numbers = next;
                    self.save_settings();
                }
            }
            (What::Preset, Change::Step(by)) => {
                let all: Vec<String> = (presets::all(self.session.root()).into_iter())
                    .map(|preset| preset.name)
                    .collect();
                if let Some(preset) = stepped(&all, &self.settings.preset, by) {
                    self.settings.preset = preset;
                    self.save_settings();
                }
            }
            (What::Preset, _) => return self.list_for_setting(PickerKind::DefaultPreset),
            // (Another agent is another conversation, and the list says
            // what each is doing: it is chosen there, not gone past on the
            // way.)
            (What::Agent, _) => return self.list_for_setting(PickerKind::Agents),
            (What::Vault, Change::Press) => return self.list_for_setting(PickerKind::Vaults),
            (What::Vault, _) => {}
            // How it stands is as fresh as the asking. A vault that is
            // synced has a code to show; one that is not has ways to be.
            (What::Sync, Change::Press) => {
                self.sync = self.session.sync_status();
                return self.list_for_setting(self.sync_list());
            }
            (What::Sync, _) => {}
            // What the vault asks to run is listed as it is now, to be
            // allowed or left off: the list it is asked about with.
            (What::Trust, Change::Press) => {
                self.look_again();
                match self.standing {
                    Standing::Nothing => self.message("This vault asks to run nothing"),
                    _ => {
                        self.ask_trust();
                        self.from_settings = true;
                        return Flow::Continue;
                    }
                }
            }
            (What::Trust, _) => {}
            (What::Kernels, change) => {
                let on = match change {
                    Change::Step(by) => by > 0,
                    Change::Press | Change::Pick(_) => !self.settings.kernels,
                };
                if on != self.settings.kernels {
                    self.settings.kernels = on;
                    self.save_settings();
                }
            }
            (What::EmbedOutput, change) => {
                let on = match change {
                    Change::Step(by) => by > 0,
                    Change::Press | Change::Pick(_) => !self.settings.embed_output,
                };
                if on != self.settings.embed_output {
                    self.settings.embed_output = on;
                    self.save_settings();
                    self.pages_changed();
                }
            }
            // A switch goes over when it is pressed. Left puts it off and
            // Right puts it on, whichever it was.
            (switch, change) => {
                let settings = &self.settings;
                let (on, command) = match switch {
                    What::FullScreen => (self.fullscreen, Command::ToggleFullscreen),
                    What::Rendered => (settings.rendered, Command::ToggleRendered),
                    What::SmoothScroll => (settings.smooth_scroll, Command::ToggleSmoothScroll),
                    What::Panel => (settings.panel, Command::TogglePanel),
                    What::Preview => (settings.preview, Command::TogglePreview),
                    What::Spelling => (settings.spelling, Command::ToggleSpelling),
                    What::Autocorrect => (settings.autocorrect, Command::ToggleAutocorrect),
                    What::Autosave => (settings.autosave, Command::ToggleAutosave),
                    What::Suggestions => (settings.suggestions, Command::ToggleSuggestions),
                    What::FetchPackages => (settings.fetch_packages, Command::ToggleFetchPackages),
                    What::Checking => (settings.checking, Command::ToggleChecking),
                    What::KeepOutput => (settings.keep_output, Command::ToggleKeepOutput),
                    _ => (settings.run_on_open, Command::ToggleRunOnOpen),
                };
                let goes = match change {
                    Change::Step(by) => on != (by > 0),
                    Change::Press | Change::Pick(_) => true,
                };
                if goes {
                    flow = self.run(command);
                }
            }
        }
        self.overlay = Overlay::Settings(self.settings_page());
        flow
    }

    // ---- other machines ------------------------------------------------------
    //
    // What `folio sync start`, `join` and `stop` do, done from here by what
    // the command line calls ([`pair`]). Writing a vault's settings is done
    // at once. Waiting for the relay is not: a thread off to one side does
    // that, and says how it went when it has ([`Workspace::pump_pairing`]).
    // Meanwhile the vault's daemon says how the vault stands, as it does
    // of any synced vault, and the row of the settings shows it.

    /// Which list there is for syncing: the pairing code, of a vault that
    /// is synced; and of one that is not, the ways to sync it.
    fn sync_list(&self) -> PickerKind {
        match self.session.pairing_code() {
            Some(_) => PickerKind::Pairing,
            None => PickerKind::Sync,
        }
    }

    /// The ways to sync a vault that is not synced, and what this machine
    /// would be called on the others.
    fn sync_items(&self) -> Vec<Item> {
        let device = pair::device(self.device.as_deref());
        vec![
            Item::new("Start nearby", "", Action::StartNear),
            Item::new("Start with a relay\u{2026}", "", Action::AskRelay),
            Item::new("Join\u{2026}", "", Action::AskCode { folder: false }),
            Item::new("This machine", device, Action::AskDevice),
        ]
    }

    /// The code that takes the vault to another machine, as rows of a
    /// list: four of its groups to a row, so that it can be read across
    /// and typed. Under it, which of the vault's machines are found on
    /// this network, while they are looked for; and the way to stop
    /// syncing.
    fn pairing_items(&self) -> Vec<Item> {
        let code = self.session.pairing_code().unwrap_or_default();
        let groups: Vec<&str> = code.split('-').filter(|group| !group.is_empty()).collect();
        let rows = groups.chunks(4);
        let mut items: Vec<Item> = rows
            .map(|row| Item::new(row.join("-"), "", Action::CopyCode))
            .collect();
        if self.sync.looking {
            let found = match self.sync.nearby.is_empty() {
                true => "nobody".to_owned(),
                false => self.sync.nearby.join(", "),
            };
            items.push(Item::new("Nearby", found, Action::Read));
        }
        items.push(Item::new(
            "Stop syncing",
            "on this machine",
            Action::StopSync,
        ));
        items
    }

    /// Put the pairing code where it can be pasted from, if this window
    /// has anywhere to put it.
    fn copy_pairing_code(&mut self) {
        let Some(code) = self.session.pairing_code() else {
            return;
        };
        let made = self.options.clipboard.as_ref();
        let clipboard = made.and_then(|make| make(self.session.root(), &self.tab().path));
        if let Some(mut clipboard) = clipboard {
            clipboard.set(&code);
            self.message("Pairing code copied");
        }
    }

    /// Whether the vault is synced already. If it is, that is said, and
    /// its pairing code is shown: where what can be done about it is.
    fn synced_already(&mut self) -> bool {
        let Ok(Some(config)) = folio_sync::Config::load(self.session.root()) else {
            return false;
        };
        self.open_picker(PickerKind::Pairing);
        let how = pair::through(&config.relay);
        self.message(format!("This vault already syncs {how}"));
        true
    }

    /// Start syncing the vault with its other machines whenever they are
    /// on the same network, with no relay, as `folio sync start` does when
    /// it is given none: its key is made and its settings written, and its
    /// pairing code is shown, to be copied.
    fn start_near(&mut self) {
        if self.synced_already() {
            return;
        }
        let root = self.session.root().to_path_buf();
        match pair::start(&root, "", self.device.as_deref()) {
            Ok(config) => {
                self.syncing_as(&config);
                self.pair_aside(root, Wait::Started(config));
                self.open_picker(PickerKind::Pairing);
            }
            Err(e) => self.message(sentence(&format!("{e:#}"))),
        }
    }

    /// Ask where the relay is, to start syncing the vault through it.
    fn ask_relay(&mut self) {
        if self.synced_already() {
            return;
        }
        self.overlay = Overlay::Input(InputBox {
            title: "Relay".to_owned(),
            text: String::new(),
            back: 0,
            purpose: Purpose::Relay,
        });
    }

    /// Ask for the pairing code of a vault to join: in the vault that is
    /// open, or in a folder, which is asked for once the code is given.
    fn ask_code(&mut self, folder: bool) {
        // (A vault is one vault: this one cannot be made another as well.)
        if !folder && self.synced_already() {
            return;
        }
        self.overlay = Overlay::Input(InputBox {
            title: "Pairing code".to_owned(),
            text: String::new(),
            back: 0,
            purpose: Purpose::Code { folder },
        });
    }

    /// Start syncing the vault through the relay whose address was typed,
    /// as `folio sync start` does: its key is made and its settings
    /// written, and its pairing code is shown, to be copied. Sending the
    /// vault is waited for off to one side.
    fn start_sync(&mut self, input: InputBox) {
        // (No address at all is not a relay's either: a vault is started
        // without one by asking for that, not by leaving this empty.)
        if input.text.trim().is_empty() {
            self.overlay = Overlay::Input(input);
            return self.message("That is not a relay's address: it is written host:port");
        }
        let root = self.session.root().to_path_buf();
        let config = match pair::start(&root, input.text.trim(), self.device.as_deref()) {
            Ok(config) => config,
            Err(e) => {
                let why = match e.downcast_ref::<Refused>() {
                    // (What was typed is not said back: it may be the
                    // pairing code, put in the wrong line.)
                    Some(Refused::Address(_)) => {
                        "That is not a relay's address: it is written host:port".to_owned()
                    }
                    _ => sentence(&format!("{e:#}")),
                };
                // The line stays, to be put right.
                self.overlay = Overlay::Input(input);
                return self.message(why);
            }
        };
        self.syncing_as(&config);
        self.pair_aside(root, Wait::Started(config));
        self.open_picker(PickerKind::Pairing);
    }

    /// A pairing code was typed, or pasted. One that was mistyped is
    /// refused here, in the words `folio sync join` has for it, before
    /// anything is asked or made.
    fn take_code(&mut self, input: InputBox) {
        if let Err(e) = folio_sync::code::decode(&input.text) {
            let why = sentence(&e.to_string());
            // The line stays, to be put right.
            self.overlay = Overlay::Input(input);
            return self.message(why);
        }
        match input.purpose {
            Purpose::Code { folder: true } => {
                // Starting from the user's own folder, as a vault's folder
                // is asked for anywhere.
                let stroke = std::path::MAIN_SEPARATOR;
                let from = vaults::home()
                    .map_or(String::new(), |home| format!("{}{stroke}", home.display()));
                self.overlay = Overlay::Input(InputBox {
                    title: "Join: its folder".to_owned(),
                    text: from,
                    back: 0,
                    purpose: Purpose::JoinFolder { code: input.text },
                });
            }
            _ => {
                let root = self.session.root().to_path_buf();
                self.join_sync(&input.text, &root);
            }
        }
    }

    /// The folder to join a vault in was typed: one that is there, or a
    /// new one to be made.
    fn take_join_folder(&mut self, input: InputBox) {
        let refused = match vaults::typed(&input.text) {
            None => Some("A vault needs a folder".to_owned()),
            Some(root) if !vaults::could_hold_notes(&root, vaults::home().as_deref()) => {
                Some(format!(
                    "{} is not a folder of notes: name one in it",
                    root.display()
                ))
            }
            Some(_) => None,
        };
        if let Some(why) = refused {
            // The line stays, and the code with it.
            self.overlay = Overlay::Input(input);
            return self.message(why);
        }
        let (Purpose::JoinFolder { code }, Some(root)) =
            (input.purpose, vaults::typed(&input.text))
        else {
            return;
        };
        self.join_sync(&code, &root);
    }

    /// Join the vault a pairing code is of, in a folder, as `folio sync
    /// join` does. In the vault that is open, what it has is merged with
    /// what the others have. Another folder is made a vault if it is not
    /// one, and is gone to when it has been fetched. Fetching is waited for
    /// off to one side.
    fn join_sync(&mut self, code: &str, root: &Path) {
        let here = vaults::same(root, self.session.root());
        let (root, config) = match pair::join(code, root, self.device.as_deref()) {
            Ok(joined) => joined,
            Err(e) => return self.message(sentence(&format!("{e:#}"))),
        };
        match here {
            true => {
                self.syncing_as(&config);
                if self.from_settings {
                    self.open_settings();
                }
            }
            // (Another folder was asked for from the list of vaults, which
            // is not gone back to.)
            false => self.from_settings = false,
        }
        self.message(format!("Joining {}\u{2026}", vaults::name(&root)));
        self.pair_aside(root, Wait::Joined { open: !here });
    }

    /// The vault has settings to sync by, which its daemon is about to be
    /// told of: it is as good as connecting, and is said to be.
    fn syncing_as(&mut self, config: &folio_sync::Config) {
        self.sync = SyncStatus {
            state: SyncState::Connecting,
            relay: config.relay.clone(),
            device: config.device.clone(),
            ..SyncStatus::off()
        };
        self.relay_lost = false;
        self.remake_settings();
    }

    /// Wait for the relay off to one side, for a vault that was started or
    /// joined: the window goes on working meanwhile, however long the
    /// network takes. How it went comes back to be said.
    fn pair_aside(&mut self, root: PathBuf, wait: Wait) {
        if vaults::same(&root, self.session.root()) {
            self.pairing += 1;
        }
        let (results, waker) = (self.paired.0.clone(), self.options.waker.clone());
        let (who, asked) = (self.options.actor.clone(), self.typed);
        std::thread::spawn(move || {
            let open = matches!(wait, Wait::Joined { open: true });
            let went = (|| -> anyhow::Result<String> {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()?;
                runtime.block_on(async {
                    match &wait {
                        Wait::Started(config) => {
                            pair::started(&root, config, &who, &mut |_| {}).await
                        }
                        Wait::Joined { .. } => pair::joined(&root, &who, &mut |_| {}).await,
                    }
                })
            })();
            let said = went.map_err(|e| format!("{e:#}"));
            let done = Paired {
                root,
                said,
                open,
                asked,
            };
            if results.send(done).is_ok() {
                waker();
            }
        });
    }

    /// Ask whether to stop syncing the vault on this machine.
    fn ask_stop_sync(&mut self) {
        // (Of a vault that is not synced there is nothing to ask.)
        if self.session.pairing_code().is_none() {
            return self.stop_sync();
        }
        let ask = vec![
            Item::new(
                "Stop syncing on this machine",
                "the notes stay",
                Action::ConfirmStopSync,
            ),
            Item::new("Keep syncing", "", Action::KeepSyncing),
        ];
        let mut confirm = Picker::new(PickerKind::Confirm, ask);
        confirm.selected = 1;
        self.overlay = Overlay::Picker(confirm);
    }

    /// Stop syncing the vault on this machine, as `folio sync stop` does:
    /// the relay and the key are forgotten here, and the notes stay.
    /// (Nothing in it waits on the relay: the settings are a file, and the
    /// vault's daemon is on this machine.)
    fn stop_sync(&mut self) {
        let root = self.session.root().to_path_buf();
        let who = self.options.actor.clone();
        let went = self.session.runtime().block_on(pair::stop(&root, &who));
        self.sync = self.session.sync_status();
        let back = self.from_settings;
        if back {
            self.open_settings();
        }
        self.message(match went {
            Ok(said) => said.to_owned(),
            Err(e) => sentence(&format!("{e:#}")),
        });
    }

    /// Put up a list of what a setting could be, with the page to come
    /// back to when one has been chosen, or none.
    fn list_for_setting(&mut self, kind: PickerKind) -> Flow {
        self.open_picker(kind);
        self.from_settings = matches!(self.overlay, Overlay::Picker(_));
        Flow::Continue
    }

    /// Have another agent be the one that is talked to. Another agent is
    /// another conversation: the one that was being talked to goes on with
    /// what it is doing, and the other's is shown as it stands.
    fn set_agent(&mut self, name: String) {
        self.show_agent(&name);
        self.settings.agent = name;
        // (Chosen here: it stands in for no other.)
        self.stands_in = false;
        self.save_settings();
    }

    /// The conversation that was shown is over: show one of those that
    /// are going on out of sight, if there is one, the one that is asking
    /// something before any other. Its agent is then the one talked to.
    fn show_another(&mut self) {
        let going = |talk: &Talk| talk.link.is_some();
        let asking = |talk: &Talk| going(talk) && talk.asking.is_some();
        let found = (self.away.iter().rposition(asking)).or(self.away.iter().rposition(going));
        let Some(at) = found else {
            return;
        };
        let name = self.away[at].spec.clone();
        self.set_agent(name);
        let keys = self.agent_keys();
        if let Some(talk) = self.talk.as_mut() {
            talk.hidden = false;
            talk.keys = keys;
        }
    }

    /// Show the colours of the theme that is chosen; or, while the list of
    /// themes is up, of the one that is being looked at there.
    fn show_theme(&mut self) {
        let looked_at = match &self.overlay {
            Overlay::Picker(picker) if picker.kind == PickerKind::Themes => {
                match picker.selected_action() {
                    Some(Action::SetTheme(name)) => Some(name.clone()),
                    _ => None,
                }
            }
            _ => None,
        };
        let wanted = looked_at.unwrap_or_else(|| self.settings.theme.clone());
        if self.theme_shown != wanted {
            self.colours = theme::load(self.session.root(), &wanted);
            self.theme_shown = wanted;
        }
    }

    /// The typefaces to choose from, the one in use marked.
    fn font_items(&self) -> Vec<Item> {
        let current = &self.settings.font;
        let own = Item::new("Built in", "JetBrains Mono", Action::SetFont(String::new()))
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
        // A note of that name that is there already is the one shown, and
        // not without a word: nothing new was made.
        let there = folders::note_path(name, "md")
            .ok()
            .filter(|path| self.note_id(path.as_str()).is_ok());
        self.remember_here();
        if self.open_note_from(name, None, Some(preset))
            && let Some(path) = there
        {
            self.message(format!("{path} was there already"));
        }
    }

    /// Move a note to another path. The vault writes again the links that
    /// this would break: those to the note, and those in it.
    fn rename_note(&mut self, from: &str, to: &str) {
        if to.is_empty() {
            return;
        }
        // A bare name means a note of the kind it was. (What cannot be a
        // note's path goes as typed, and the vault says why it cannot.)
        let kind = from.rsplit_once('.').map_or("md", |(_, kind)| kind);
        let to =
            folders::note_path(to, kind).map_or_else(|_| to.to_owned(), |path| path.to_string());
        if to == from {
            return;
        }
        if let Some(tab) = (self.tabs.iter()).find(|tab| tab.path == from && tab.note.is_draft()) {
            let said = match NotePath::parse(&to) {
                Ok(_) => {
                    tab.note.move_draft(&to);
                    format!("Moved {from} to {to}")
                }
                Err(e) => format!("Could not move {from}: {e}"),
            };
            self.pump();
            return self.message(said);
        }
        let moved = self
            .note_id(from)
            .and_then(|id| self.session.rename(id, &to));
        match moved {
            Ok(()) => {
                self.panel_changed(from, Some(&to));
                self.pump();
                self.message(format!("Moved {from} to {to}"));
            }
            Err(e) => self.message(format!("Could not move {from}: {e:#}")),
        }
    }

    /// Move a folder, with everything in it, to another path.
    fn rename_folder(&mut self, from: &str, to: &str) {
        let to = match folders::clean(to) {
            Ok(to) => to,
            Err(why) => return self.message(why),
        };
        if to == from {
            return;
        }
        if folders::is_under(&to, from) {
            return self.message("A folder cannot be moved into itself");
        }
        let count = match self.session.rename_folder(from, &to) {
            Ok(count) => count,
            Err(e) => return self.message(format!("Could not move {from}: {e:#}")),
        };
        // The page of all notes, and the side panel, follow it.
        if let Some(now) = folders::moved(&self.browsing, from, &to) {
            self.browsing = now;
        }
        for folder in &mut self.settings.folded {
            if let Some(now) = folders::moved(folder, from, &to) {
                *folder = now;
            }
        }
        self.save_settings();
        if let Some(panel) = self.panel.as_mut() {
            panel.folded = self.settings.folded.clone();
            panel.fetched_at = None;
            panel.superseded = panel.fetching;
        }
        self.pump();
        let notes = match count {
            1 => "1 note".to_owned(),
            count => format!("{count} notes"),
        };
        self.message(format!("Moved {from} to {to}, with {notes}"));
    }

    /// Delete a folder and the notes in it. Anything else that is in it is
    /// left where it is, and the folder with it.
    fn delete_folder(&mut self, folder: &str) {
        let notes = match self.session.overview() {
            Ok(notes) => notes,
            Err(e) => return self.message(format!("{e:#}")),
        };
        let inside: Vec<String> = (notes.iter())
            .filter(|note| note.path.is_at_or_under(folder))
            .map(|note| note.path.to_string())
            .collect();
        for path in &inside {
            self.delete_note(path);
        }
        let root = self.session.root().to_path_buf();
        let gone = folders::remove_empty(&root, folder);
        if folders::is_under(&self.browsing, folder) {
            self.browsing = folders::parent(folder).to_owned();
        }
        self.settings
            .folded
            .retain(|closed| !folders::is_under(closed, folder));
        self.save_settings();
        if let Some(panel) = self.panel.as_mut() {
            panel.folded = self.settings.folded.clone();
            panel.fetched_at = None;
            panel.superseded = panel.fetching;
        }
        let notes = match inside.len() {
            0 => String::new(),
            1 => " and the note in it, which is in the vault's trash".to_owned(),
            count => format!(" and the {count} notes in it, which are in the vault's trash"),
        };
        self.message(match gone {
            true => format!("Deleted {folder}{notes}"),
            false => {
                format!("Deleted the notes in {folder}")
            }
        });
    }

    /// Delete a note, and stop showing it.
    fn delete_note(&mut self, path: &str) {
        let draft = (self.tabs.iter()).any(|tab| tab.path == path && tab.note.is_draft());
        if !draft {
            let deleted = self.note_id(path).and_then(|id| self.session.delete(id));
            if let Err(e) = deleted {
                return self.message(format!("Could not delete {path}: {e:#}"));
            }
            self.panel_changed(path, None);
        }
        // A tab cannot go on showing a note that is gone; and there is
        // always a tab, so the last one turns to the inbox. The vault is
        // asked for that, not the tabs: the tab there is may be the inbox
        // itself, and then it is a new inbox that is wanted.
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            if self.tabs.len() == 1 {
                match self.open_or_draft(INBOX, self.template_for(INBOX, None)) {
                    Ok((note, created)) => {
                        let mut tab = self.new_tab(note);
                        if created {
                            tab.editor.start_typing_at_end();
                        }
                        self.tabs.push(tab);
                    }
                    Err(e) => {
                        return self.message(format!(
                            "Deleted {path}, but could not open another note: {e:#}"
                        ));
                    }
                }
            }
            self.drop_tab(index);
            self.completion = None;
        }
        self.message(match draft {
            true => format!("Deleted {path}"),
            false => format!("Deleted {path} (kept in deleted notes)"),
        });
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

/// How many notes have a label, in words: "no notes", "1 note".
fn on_notes(notes: usize) -> String {
    match notes {
        0 => "no notes".to_owned(),
        notes => counted(notes),
    }
}

/// A number of notes, in words: "1 note", "3 notes".
fn counted(notes: usize) -> String {
    match notes {
        1 => "1 note".to_owned(),
        notes => format!("{notes} notes"),
    }
}

/// How long ago something was, in words: "3 hours ago".
fn ago(seconds: i64) -> String {
    let count = |number: i64, unit: &str| match number {
        1 => format!("1 {unit} ago"),
        number => format!("{number} {unit}s ago"),
    };
    match seconds {
        ..60 => "just now".to_owned(),
        60..3600 => count(seconds / 60, "minute"),
        3600..86_400 => count(seconds / 3600, "hour"),
        _ => count(seconds / 86_400, "day"),
    }
}

/// Take what other writers have written into a note that is open here,
/// and keep a record of what it changed: to show, and to put back if it is
/// not wanted.
fn take_in(tab: &mut Tab, updates: &[Vec<u8>]) {
    let before = tab.editor.text();
    tab.editor.apply_remote(updates);
    let after = tab.editor.text();
    if before == after {
        return;
    }
    // The one stretch that covers everything that changed.
    let (was, is): (Vec<char>, Vec<char>) = (before.chars().collect(), after.chars().collect());
    let same_start = was.iter().zip(&is).take_while(|(a, b)| a == b).count();
    let rest = (was.len() - same_start).min(is.len() - same_start);
    let ends = was.iter().rev().zip(is.iter().rev());
    let same_end = ends.take_while(|(a, b)| a == b).count().min(rest);
    let (start, end) = (same_start, is.len() - same_end);
    let Some(anchor) = tab.editor.anchor(start) else {
        return;
    };
    // Whoever changed the note last is who this was.
    let latest = tab
        .note
        .history()
        .ok()
        .and_then(|changes| changes.into_iter().next());
    let who = latest.and_then(|change| change.actor);
    let who = who.unwrap_or_else(|| "another writer".to_owned());
    let lines = is[start..end].iter().filter(|c| **c == '\n').count() + 1;
    let changed = match lines {
        1 => "a line".to_owned(),
        lines => format!("{lines} lines"),
    };
    tab.editor.set_message(format!("{who} changed {changed}"));
    tab.others.push(Foreign {
        who,
        at: Instant::now(),
        start: anchor,
        end: (end < is.len()).then(|| tab.editor.anchor(end)).flatten(),
        was: was[same_start..was.len() - same_end].iter().collect(),
        is: is[start..end].iter().collect(),
    });
    if tab.others.len() > 50 {
        tab.others.remove(0);
    }
}

/// Mark what another writer changed in a note while it was not being
/// shown, as what is changed in a note that is open is marked: `was` is the
/// note as it was before they changed it. All of what they did is one
/// change, to be put back as one. Returns the line it starts on.
fn mark_theirs(tab: &mut Tab, who: String, was: &str) -> Option<usize> {
    let is = tab.editor.text();
    let (changed, old) = crate::theirs::stretch(was, &is)?;
    let anchor = tab.editor.anchor(changed.start)?;
    let now: Vec<char> = is.chars().collect();
    let end = (changed.end < now.len())
        .then(|| tab.editor.anchor(changed.end))
        .flatten();
    // (What was marked of it as it arrived is the same change, in pieces.)
    tab.others.clear();
    tab.others.push(Foreign {
        who,
        at: Instant::now(),
        start: anchor,
        end,
        was: old,
        is: now[changed.clone()].iter().collect(),
    });
    let rope = tab.editor.rope();
    Some(rope.char_to_line(changed.start.min(rope.len_chars())))
}

/// The lines of a note that other writers have lately changed and that are
/// still as they left them. What has been changed again since, or was
/// changed long ago, is forgotten.
fn marked(tab: &mut Tab) -> Vec<(usize, usize)> {
    let editor = &tab.editor;
    let rope = editor.rope();
    let length = rope.len_chars();
    let mut lines = Vec::new();
    tab.others.retain(|change| {
        let start = editor.resolve(&change.start);
        let end = match &change.end {
            Some(end) => editor.resolve(end),
            None => Some(length),
        };
        let place = start
            .zip(end)
            .filter(|(start, end)| start <= end && *end <= length);
        let still = place.filter(|(start, end)| rope.slice(*start..*end) == change.is);
        match still {
            Some((start, end)) if change.at.elapsed() < MARKED_FOR => {
                // A stretch that ends with a line's end marks that line, not
                // the one after.
                let last = end.saturating_sub(1).max(start);
                lines.push((
                    rope.char_to_line(start),
                    rope.char_to_line(last.min(length)),
                ));
                true
            }
            _ => false,
        }
    });
    lines
}

/// Where in the vault a file is, as a path with `/` between its parts, if
/// it is in the vault at all. The file need not exist yet.
fn vault_path(root: &Path, file: &Path) -> Option<String> {
    use std::path::Component;
    let file = std::path::absolute(file).ok()?;
    let (mut of_root, mut of_file) = (root.components(), file.components());
    // The same place may be spelled with other capitals, on Windows.
    let same = |a: Component, b: Component| match cfg!(windows) {
        true => {
            (a.as_os_str().to_string_lossy()).eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
        }
        false => a == b,
    };
    for part in of_root.by_ref() {
        if !same(part, of_file.next()?) {
            return None;
        }
    }
    let mut parts = Vec::new();
    for part in of_file {
        match part {
            Component::Normal(name) => parts.push(name.to_str()?.to_owned()),
            _ => return None,
        }
    }
    // New files may have missing parents. Resolve the nearest existing ancestor,
    // including the file itself, before allowing an agent to use this path.
    let existing = file.ancestors().find(|p| {
        !matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    })?;
    let inside = existing
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?);
    (inside && !parts.is_empty()).then(|| parts.join("/"))
}

/// A file's address, as agents are told of files.
fn file_uri(file: &Path) -> String {
    let path = file
        .to_string_lossy()
        .replace('\\', "/")
        .replace(' ', "%20");
    match path.starts_with('/') {
        true => format!("file://{path}"),
        false => format!("file:///{path}"),
    }
}

/// A name for the history of notes, from what an agent is called.
fn slug(name: &str) -> String {
    let kept = name.trim().chars().map(|c| match c {
        c if c.is_alphanumeric() => c.to_ascii_lowercase(),
        _ => '-',
    });
    let slug: String = kept.collect();
    match slug.trim_matches('-') {
        "" => "agent".to_owned(),
        slug => slug.to_owned(),
    }
}

/// The `folio` program, which serves the vault's tools to an agent: beside
/// this program, where it is installed with it.
fn folio_binary() -> Option<String> {
    let name = format!("folio{}", std::env::consts::EXE_SUFFIX);
    let here = std::env::current_exe().ok()?;
    let beside = here.parent()?;
    let places = [Some(beside), beside.parent()];
    let found = places.into_iter().flatten().map(|place| place.join(&name));
    let found = found.into_iter().find(|file| file.is_file())?;
    Some(found.to_string_lossy().into_owned())
}

fn search_item(hit: SearchHit, query: &str) -> Item {
    let path = hit.path.to_string();
    let label = format!("{path}:{}", hit.line + 1);
    // Where in the line what was searched for is, as the search itself
    // finds it: letter for letter, and capitals aside unless there is one
    // in what was searched for.
    let exact = query.chars().any(char::is_uppercase);
    let lowered = |text: &str| -> Vec<char> {
        match exact {
            true => text.chars().collect(),
            false => text.chars().flat_map(char::to_lowercase).collect(),
        }
    };
    let (line, wanted) = (lowered(&hit.context), lowered(query));
    let same_length = line.len() == hit.context.chars().count();
    let at = (same_length && !wanted.is_empty())
        .then(|| line.windows(wanted.len()).position(|here| here == wanted))
        .flatten();
    let found = at.map_or(0..0, |at| at..at + wanted.len());
    let open = Action::Open {
        path,
        at: Some((hit.line, hit.column)),
    };
    Item {
        found,
        ..Item::new(label, hit.context, open)
    }
}

/// A tab's label: the note's name without folder or extension.
fn tab_label(path: &str) -> String {
    NotePath::parse(path).map_or_else(|_| path.to_owned(), |parsed| parsed.stem().to_owned())
}

/// The longest a tab's label is: a name longer than this is cut short, so
/// that one note does not take the whole bar.
const TAB_CHARS: usize = 28;

/// What each tab is called: the note's name; and, where two notes that are
/// open have the same name, the folder each is in as well, to tell them
/// apart by.
fn tab_labels(paths: &[&str]) -> Vec<String> {
    let names: Vec<String> = paths.iter().map(|path| tab_label(path)).collect();
    let label = |(path, name): (&&str, &String)| {
        let shared = names.iter().filter(|other| *other == name).count() > 1;
        let named = match (shared, folders::parent(path)) {
            (true, folder) if !folder.is_empty() => format!("{folder}/{name}"),
            _ => name.clone(),
        };
        match named.chars().count() > TAB_CHARS {
            // (The end of it, which is the note's own name.)
            true => {
                let skipped = named.chars().count() + 1 - TAB_CHARS;
                let kept: String = named.chars().skip(skipped).collect();
                format!("\u{2026}{kept}")
            }
            false => named,
        }
    };
    paths.iter().zip(&names).map(label).collect()
}

/// How a vault stands with its relay, as a row of the settings says it.
fn sync_said(status: &SyncStatus) -> String {
    sentence(&status.said())
}

/// Something said as the command line says it, as it is said here: with a
/// capital to begin with.
fn sentence(said: &str) -> String {
    let mut letters = said.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use folio_core::Vault;

    use super::*;
    use crate::trust::Record;

    #[cfg(unix)]
    #[test]
    fn agent_file_paths_resolve_inside_the_vault() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let link = root.path().join("linked");
        std::os::unix::fs::symlink(other.path(), &link).unwrap();
        assert!(vault_path(root.path(), &link.join("new.txt")).is_none());
        let file = root.path().join("new/note.md");
        assert_eq!(
            vault_path(root.path(), &file).as_deref(),
            Some("new/note.md")
        );
    }

    #[test]
    fn an_allowance_follows_what_is_changed_here_and_nothing_else() {
        let (dir, config) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dir.path();
        Vault::init(root).unwrap();
        let file = root.join(".folio/settings.json");
        std::fs::write(&file, r#"{"keys": {"x": "find-note"}}"#).unwrap();
        std::fs::write(root.join("note.md"), "# Note\n").unwrap();
        let record = Record::in_folder(config.path());
        let options = Options {
            actor: "me".into(),
            keymap: Keymap::Modal,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: None,
            trust: Trust::Asked(Some(record.clone())),
        };
        let session = Session::connect(root, "me").unwrap();
        let mut ws = Workspace::open(session, "note.md", options).unwrap();
        let asked = ws.vault_asks.fingerprint();
        ws.overlay = Overlay::None;
        ws.answer_trust(true, &asked);
        assert_eq!(ws.standing, Standing::Allowed);

        // Nothing in folio changes what a vault asks to run, as yet. Were a
        // key given away here, by whoever is at the window, the vault would
        // be asking something else: and that is allowed, since it was they
        // who changed it.
        ws.settings.keys.insert("f".to_owned(), "quit".to_owned());
        ws.save_settings();
        let now = ws.vault_asks.fingerprint();
        assert_ne!(now, asked);
        assert_eq!(ws.standing, Standing::Allowed);
        assert_eq!(record.answer(root).allowed.as_deref(), Some(now.as_str()));
        assert_eq!(ws.settings.keys.get("f").map(String::as_str), Some("quit"));
        assert!(!ws.trust_due);

        // Not so what someone else changes in the file meanwhile, though a
        // key be given away here in the same breath.
        let theirs = std::fs::read_to_string(&file).unwrap();
        let theirs = theirs.replace("\"run\": {}", "\"run\": {\"python\": \"theirs\"}");
        assert!(theirs.contains("theirs"));
        std::fs::write(&file, theirs).unwrap();
        ws.settings.keys.insert("g".to_owned(), "quit".to_owned());
        ws.save_settings();
        assert_eq!(ws.standing, Standing::Unanswered);
        assert!(ws.settings.keys.is_empty() && ws.settings.run.is_empty());
        assert_eq!(record.answer(root).allowed.as_deref(), Some(now.as_str()));
        assert!(ws.trust_due);
        // What both changed is in the file, to be asked about.
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("theirs") && written.contains("\"g\": \"quit\""));
        ws.shutdown().unwrap();
    }
}
