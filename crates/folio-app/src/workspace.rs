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
    /// Writer name recorded in the note history for edits in this workspace.
    pub actor: String,
    pub keymap: Keymap,
    /// Callback from other threads on new data, such as a remote edit or search
    /// results. [`Workspace::pump`] must run after each call.
    pub waker: Arc<dyn Fn() + Send + Sync>,
    pub clipboard: Option<ClipboardFactory>,
    /// User configuration directory for preferences shared across vaults.
    pub own: Option<PathBuf>,
    pub trust: Trust,
}

/// Factory for a note-scoped clipboard that saves pasted images relative to the
/// note.
pub type ClipboardFactory = Arc<dyn Fn(&Path, &str) -> Option<Box<dyn Clipboard>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

/// An overlay over the editor that receives all keys while it is open.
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
    /// Distance of the cursor from the end of the text, in characters.
    pub back: usize,
    purpose: Purpose,
}

impl InputBox {
    /// Returns the cursor position in the text, in bytes.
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
        /// True if the newly joined vault opens when pairing finishes.
        open: bool,
    },
}

struct Paired {
    root: PathBuf,
    said: Result<String, String>,
    /// True if the joined folder opens on success.
    open: bool,
    /// Number of keys typed in the window at the time of the request.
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
    /// Recent changes from other writers, the latest last.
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
    /// Tab shown in the inactive pane. It can equal the active tab.
    other: DocId,
    /// True if the right pane has focus.
    right: bool,
}

/// Remote edit kept for the highlight and for undo.
struct Foreign {
    who: String,
    at: Instant,
    /// Start of the text from the writer, and start of the text after it. `end`
    /// is `None` if the text runs to the end of the note.
    start: Anchor,
    end: Option<Anchor>,
    was: String,
    is: String,
}

const MARKED_FOR: Duration = Duration::from_secs(300);

/// Output of a code block, kept in the workspace and not in the note.
struct Shown {
    /// Position of the first line of the block.
    anchor: Anchor,
    text: String,
    /// Pictures that the block made, as vault paths.
    pictures: Vec<String>,
    /// Vault path of the HTML page from the block output, if there is one.
    page: Option<String>,
}

/// Returns the line of `anchor`, as a rewrite of the first fence can move the
/// anchor in the block.
fn line_of(editor: &Editor, anchor: &Anchor) -> Option<usize> {
    let rope = editor.rope();
    let at = editor.resolve(anchor)?;
    Some(rope.char_to_line(at.min(rope.len_chars())))
}

/// Transient code output positioned beneath a source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Line under which the output shows: the last line of the block.
    pub after: usize,
    pub text: String,
    /// Pictures that the block made, each as a link in the form that the note
    /// uses.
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

/// Automatic spelling correction that Backspace can still undo.
struct Corrected {
    doc: DocId,
    start: usize,
    typed: String,
    meant: String,
    /// Cursor position after the correction, just past the text typed after the
    /// word.
    cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub items: Vec<Suggestion>,
    pub selected: usize,
    /// Line of the input, and column where the text that the suggestions
    /// replace starts.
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
    /// Run ID that distinguishes this result from the result of an earlier run.
    id: u64,
    /// Anchor of the first line of the block, valid after the line moves.
    anchor: Anchor,
    language: String,
    handle: run::Handle,
    /// Blocks to run after this block, when the user runs a whole note.
    queue: VecDeque<Anchor>,
    /// True if the block ran because the user opened the note. The note text
    /// does not change.
    opening: bool,
    /// Output of the block so far, how much of it shows, and if it shows. A
    /// block that runs only as a build step for later blocks shows no output.
    printed: run::Printed,
    seen: u64,
    silent: bool,
}

type RunResult = (DocId, u64, run::Outcome);

/// Vault context of the current note for the side panel. The [`View`] holds the
/// outline and the labels of the note.
#[derive(Default)]
pub struct Panel {
    pub backlinks: Vec<Backlink>,
    pub notes: Vec<NoteSummary>,
    /// All folders of the vault, and the folders that show as closed.
    pub folders: Vec<String>,
    pub folded: Vec<String>,
    fetched_for: Option<DocId>,
    fetched_at: Option<Instant>,
    fetching: bool,
    /// True if the vault changed the notes after the fetch request. The
    /// workspace discards the out-of-date result.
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

/// Visible editors and their UI, borrowed for one frame.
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
    /// True if the front matter sets `math: typst`, which selects Typst math
    /// over LaTeX.
    pub typst_math: bool,
    pub preview: bool,
    pub numbers: Numbers,
    pub running: Option<&'a str>,
    pub spelling: Option<&'a Speller>,
    pub completion: Option<&'a Completion>,
    pub agent: Option<&'a Talk>,
    pub terminal: Option<&'a Terminal>,
    pub theme: &'a Colours,
    /// First and last line of each range that other writers changed recently.
    pub others: Vec<(usize, usize)>,
    /// Errors in the code of the note, if code checks are on, and the error at
    /// the cursor. A permission request from a hidden agent comes first.
    pub problems: &'a [Problem],
    pub problem: Option<&'a str>,
    /// Code output shown under the code and not in the note, with a version
    /// that changes on each output change.
    pub outputs: &'a [Output],
    pub outputs_version: u64,
    pub in_output: bool,
    /// Typeface of the note, empty for the built-in typeface, and the text
    /// size.
    pub font: &'a str,
    pub font_size: f32,
    pub connected: bool,
    pub unsaved: bool,
    pub smooth: bool,
    /// The other pane, if the window has two panes. All other fields describe
    /// the focused pane.
    pub other: Option<OtherPane<'a>>,
}

/// The unfocused pane, as a frontend draws it.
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

/// Content of the unfocused pane.
pub enum Beside<'a> {
    /// Another note, with its own editor.
    Note(&'a mut Editor),
    /// The note of the focused pane, at a different position. Layout uses
    /// [`Editor::swap_view`] to move the one editor to that view and back.
    Same(&'a mut Aside),
}

/// Search results from the daemon, tagged with the ID of the search.
type SearchResults = (u64, Vec<SearchHit>);

/// Side panel data from the daemon, tagged with the note of the request.
type Surroundings = (DocId, Vec<Backlink>, Vec<NoteSummary>, Vec<String>);

/// The application without a screen: open notes in tabs, the menus and the
/// navigation.
pub struct Workspace {
    session: Session,
    options: Options,
    tabs: Vec<Tab>,
    active: usize,
    split: Option<Split>,
    overlay: Overlay,
    panel: Option<Panel>,
    settings: Settings,
    /// Vault settings as last read from or written to the vault file. Later
    /// changes in the file come from another writer and are kept.
    saved: Settings,
    /// User settings as last read or written, the base for the changes to save.
    saved_own: Settings,
    /// What the vault requests to run, as last read, and the state of that
    /// request. Unless the request is in force, `settings` holds none of it.
    vault_asks: Asks,
    standing: Standing,
    /// An answer that is not stored, because no record exists or the write
    /// failed.
    unkept: Option<Answer>,
    /// Fingerprint of the last question to the user in this window, to show
    /// each question once. `trust_due` is true if a question waits for no open
    /// overlay.
    asked_about: Option<String>,
    trust_due: bool,
    picker_columns: usize,
    /// True if the agent in these settings replaces an inactive vault agent.
    /// The vault file keeps its own agent.
    stands_in: bool,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// View change that the editor requested, until the frontend takes it.
    scroll: Option<Scroll>,
    search_results: (Sender<SearchResults>, Receiver<SearchResults>),
    search_generation: u64,
    surroundings: (Sender<Surroundings>, Receiver<Surroundings>),
    runs: (Sender<RunResult>, Receiver<RunResult>),
    next_run: u64,
    /// Spelling dictionary with the vault words, once loaded. `dictionary`
    /// becomes true when a background thread loads the dictionary.
    speller: Option<Speller>,
    dictionary: Arc<AtomicBool>,
    completion: Option<Completion>,
    /// Position where the user last dismissed the suggestions. They stay hidden
    /// until the user types something else.
    dismissed: Option<(usize, usize)>,
    known: Known,
    fonts: Vec<String>,
    checker: Option<Checker>,
    /// Last automatic spelling correction, while Backspace can still undo it.
    corrected: Option<Corrected>,
    /// Folder that the notes page shows, and true if the note action came from
    /// that page.
    browsing: String,
    from_page: bool,
    /// True if the label action came from the list of all labels. The workspace
    /// returns to that list when the action ends.
    from_labels: bool,
    /// State of that page when the user left it: the query, and the text and
    /// position of the selected row.
    page_left: Option<(String, Option<String>, usize)>,
    /// Note whose labels the user sets from that page, and its labels. `None`
    /// for the note on screen.
    labelling: Option<(String, Vec<String>)>,
    /// Folder for a new note that waits for a name.
    new_in: Option<String>,
    /// Time of the next attempt to find the vault daemon, while it is
    /// unreachable.
    retry: Option<Instant>,
    /// Visible conversation with the agent that the settings select, once the
    /// user starts one.
    talk: Option<Talk>,
    /// Conversations with other chosen agents. Each keeps its session and
    /// continues its work while hidden.
    away: Vec<Talk>,
    /// Permission request from a hidden agent, kept for display to the user.
    asks: Option<String>,
    /// Time when this window opened the vault, in seconds since the Unix epoch.
    /// Only changes from other writers after this time are marked.
    began: i64,
    /// Open terminal while its shell runs, and the rows and columns that the
    /// frontend last reported.
    terminal: Option<Terminal>,
    terminal_size: (u16, u16),
    colours: Colours,
    customs: (Sender<Finished>, Receiver<Finished>),
    registry: Option<Registry>,
    /// True if the user opened another vault after the last frontend request.
    vault_changed: bool,
    /// True if the user reached the open list from the settings page. The list
    /// returns to that page on close.
    from_settings: bool,
    /// Setting last selected in the settings list, and the search text typed
    /// there.
    settings_at: Option<What>,
    settings_query: String,
    fullscreen: bool,
    fullscreen_request: Option<bool>,
    /// Theme whose colours show: the chosen theme, or the theme under preview
    /// in the theme list.
    theme_shown: String,
    browsed: (Sender<PathBuf>, Receiver<PathBuf>),
    /// Queued PDF request for a Typst note, until the frontend takes it.
    /// `exported` carries results back, and `exporting` counts results due.
    export: Option<Export>,
    exported: (Sender<Exported>, Receiver<Exported>),
    exporting: usize,
    /// Opener for an output page: the system browser, unless a replacement is
    /// set.
    opener: Opener,
    /// True if the frontend shows output pages in the note, as it reported.
    /// `page_runs` maps page paths to runs, `in_output` names the focused page.
    embeds: bool,
    page_runs: std::collections::HashMap<String, u64>,
    in_output: Option<(DocId, String)>,
    output_held: bool,
    /// Last received sync status of the vault, and true if the relay is
    /// unreachable. A message reports each loss and return of the relay once.
    sync: SyncStatus,
    relay_lost: bool,
    /// Channel for sync requests that wait on the relay in the background, and
    /// their results. `pairing` counts the requests for this vault due.
    paired: (Sender<Paired>, Receiver<Paired>),
    pairing: usize,
    /// Device name for other devices, for a vault started or joined here.
    /// `None` uses the name of the device.
    device: Option<String>,
    /// Count of input events: keys, and text that arrives whole. A finished
    /// join does not move the user if the user typed after the request.
    typed: u64,
    close_refused: Option<(u64, bool)>,
    holds: bool,
}

/// A Typst PDF export requested from the frontend renderer.
pub struct Export {
    pub path: String,
    pub text: String,
    /// Output file, next to the note, with the name of the note.
    pub file: PathBuf,
    /// File path as shown to the user, relative to the vault root.
    name: String,
    results: Sender<Exported>,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl Export {
    /// Sends the write result, or the failure reason, to the workspace from any
    /// thread.
    pub fn done(self, written: Result<(), String>) {
        if self.results.send((self.name, written)).is_ok() {
            (self.waker)();
        }
    }
}

type Exported = (String, Result<(), String>);

/// Function that shows a page from its file. Returns true if it shows the page.
pub type Opener = Arc<dyn Fn(&Path) -> bool>;

/// A vault command after it ran: the target note, the output action, the input
/// range and the result.
struct Finished {
    doc: DocId,
    command: Custom,
    given: Option<(Anchor, Option<Anchor>)>,
    /// True if the command input ended at the end of a line.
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
        // User settings are shared by all vaults, and the first run copies them
        // from this vault.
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
        // Vault run requests apply only after approval, which `look_again`
        // settles before any run.
        workspace.look_again();
        workspace.colours = theme::load(workspace.session.root(), &workspace.settings.theme);
        workspace.theme_shown = workspace.settings.theme.clone();
        if workspace.settings.panel {
            workspace.panel = Some(workspace.fresh_panel());
        }
        if workspace.settings.spelling || workspace.settings.autocorrect {
            workspace.read_dictionary();
        }
        // Only the host window removes the shown pictures of the last session.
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

    /// Returns the folder on disk that contains the note at `path`, where its
    /// code runs.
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

    /// Returns the view for a picker label width, in character cells.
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
        // A vault run request found while a list or the settings are open shows
        // when they close.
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
        // The two panes show two tabs, or one tab at two positions.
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
        // Prefer the problem under the cursor among the problems on the cursor
        // line.
        let (line, column) = tab.editor.line_col();
        let problem = problems
            .iter()
            .filter(|problem| problem.line == line)
            .min_by_key(|problem| !(problem.columns.start..=problem.columns.end).contains(&column))
            .map(|problem| problem.message.as_str());
        // A permission request from an agent takes precedence over a problem.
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

    /// Recomputes the labels and headings of a tab if its text changed.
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
        // Outputs follow the current text, and the output of a removed block is
        // dropped.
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
            // Without embedded pages, a link names the page, because nothing
            // else shows that it exists.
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
            // With embedded pages, each output carries its page, and a page
            // linked under an output shows there.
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

    /// Returns focus to the note if the focused page is gone or another note is
    /// active.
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

    /// Sets whether the frontend shows output pages in the note.
    /// [`Output::page`] is set, and a page can take focus, only when this is
    /// true.
    pub fn set_embedding(&mut self, embeds: bool) {
        if std::mem::replace(&mut self.embeds, embeds) != embeds {
            self.pages_changed();
        }
    }

    /// Recomputes the output of each tab after the embed setting changes.
    /// Removes focus from a page that no longer shows.
    fn pages_changed(&mut self) {
        for tab in &mut self.tabs {
            tab.outputs_at = None;
            tab.shown_version += 1;
        }
        if !(self.embeds && self.settings.embed_output) {
            self.leave_output();
        }
    }

    /// Returns the vault path of the focused output page, if any.
    pub fn in_output(&self) -> Option<&str> {
        self.in_output.as_ref().map(|(_, page)| page.as_str())
    }

    /// Returns focus from an output page to the note, as Ctrl-\ Ctrl-N or a
    /// click does.
    pub fn leave_output(&mut self) {
        (self.in_output, self.output_held) = (None, false);
    }

    /// Moves focus to the HTML page of the block at the cursor, if pages show
    /// in the note.
    fn enter_output(&mut self) {
        self.refresh_derived(self.active);
        let tab = &self.tabs[self.active];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let Some(block) = run::block_at(&lines, tab.editor.line_col().0) else {
            return self.message("There is no code block here");
        };
        if !(self.embeds && self.settings.embed_output) {
            return self.message("folio does not show output in the note here");
        }
        // The page is under the block, or under the output text of the block in
        // the note.
        let under = [Some(block.close), block.output.map(|(_, last)| last)];
        let outputs = tab.outputs.iter();
        let page = outputs
            .filter(|output| under.contains(&Some(output.after)))
            .find_map(|output| output.page.as_ref());
        let Some((page, _)) = page else {
            return self.message("This block has no page");
        };
        let taken = (tab.note.id(), page.clone());
        // Return the note to Normal mode, and remove agent and terminal focus.
        self.leave_typing();
        self.focus_agent(false);
        (self.in_output, self.output_held) = (Some(taken), false);
    }

    /// Requests a code check of a visible tab if its text changed since the
    /// last request.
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
        // Only code blocks and math can have problems.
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

    /// Returns the queued view change from the editor, such as `zz` or Ctrl-E,
    /// once.
    pub fn take_scroll(&mut self) -> Option<Scroll> {
        self.scroll.take()
    }

    /// Queues a PDF export of the active Typst note, written next to the note.
    /// The frontend typesets, so the request waits until the frontend takes it.
    fn export_pdf(&mut self) {
        let tab = self.tab();
        let Some(stem) = tab.path.strip_suffix(".typ") else {
            return self.message("folio can export only a Typst note");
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
        // A request that the frontend never took is not counted again.
        if self.export.replace(export).is_none() {
            self.exporting += 1;
        }
        self.message(format!("folio writes {name}\u{2026}"));
    }

    /// Returns the last PDF request once, for the frontend to make.
    pub fn take_export(&mut self) -> Option<Export> {
        self.export.take()
    }

    /// Returns true if a requested PDF is not yet written.
    pub fn is_exporting(&self) -> bool {
        self.exporting > 0
    }

    // ---- input ---------------------------------------------------------

    pub fn key(&mut self, press: KeyPress) -> Flow {
        // Count the key before `pump`, so a key never goes into a vault that
        // the user left.
        self.typed = self.typed.wrapping_add(1);
        // Act on the latest text, not on what it was before others edited.
        self.pump();
        if matches!(self.overlay, Overlay::None) && self.talking() {
            return self.agent_key(press);
        }
        // A focused terminal receives every key.
        if matches!(self.overlay, Overlay::None)
            && self.in_terminal()
            && let Some(terminal) = self.terminal.as_mut()
        {
            terminal.key(press);
            return Flow::Continue;
        }
        // A focused output page owns every key, but Ctrl-\ Ctrl-N returns focus
        // to the note.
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
        // A key can reload the vault settings and find a new run request.
        self.raise_trust();
        self.refresh_completion();
        self.refresh_panel();
        flow
    }

    /// Types keys in Vim notation, and stops at the first key that quits.
    pub fn feed(&mut self, notation: &str) -> Flow {
        for press in parse_keys(notation) {
            if self.key(press) == Flow::Quit {
                return Flow::Quit;
            }
        }
        Flow::Continue
    }

    /// Returns true if input goes to a window field, such as a picker query or
    /// agent prompt, not the note.
    pub fn in_field(&self) -> bool {
        match &self.overlay {
            Overlay::None => self.talking(),
            Overlay::Picker(picker) => picker.kind != PickerKind::Confirm,
            Overlay::Input(_) | Overlay::Settings(_) => true,
            Overlay::Menu(_) => false,
        }
    }

    /// Inserts text that arrives whole: committed input-method text, or a
    /// paste.
    pub fn text_input(&mut self, text: &str) {
        self.typed = self.typed.wrapping_add(1);
        self.pump();
        // A focused terminal receives the text unchanged.
        if matches!(self.overlay, Overlay::None)
            && self.in_terminal()
            && let Some(terminal) = self.terminal.as_mut()
        {
            return terminal.text_input(text);
        }
        // A window field receives the text as one line at the cursor.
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
            // A confirmation picker accepts no text.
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

    /// Handles a click at a text position, or elsewhere if `pos` is `None`.
    /// Closes an open overlay, else moves the cursor to the position.
    pub fn click(&mut self, pos: Option<usize>) {
        self.pump();
        if !matches!(self.overlay, Overlay::None) {
            self.leave_overlay();
        } else if let Some(pos) = pos {
            self.tab_mut().editor.set_cursor(pos);
            // Focus returns to the note.
            self.focus_agent(false);
            self.focus_terminal(false);
            self.leave_output();
            // The suggestions belong to the old position.
            self.refresh_completion();
        }
    }

    /// Closes the open overlay. A list opened from the settings page returns to
    /// that page.
    fn leave_overlay(&mut self) {
        // A step of a label action from the label list, such as rename or
        // removal, returns to that list.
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
            // The only confirmation from the settings page is the question to
            // stop sync.
            matches!(
                kind,
                Themes | Fonts | Agents | DefaultPreset | Vaults | Pairing | Sync | Trust | Confirm
            )
        };
        let back = self.from_settings
            && matches!(&self.overlay, Overlay::Picker(picker) if of_settings(picker.kind));
        // A step of an action from the notes page returns to that page in its
        // old state.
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

    /// Opens an input box for the new path of the note at `path`.
    fn ask_rename(&mut self, path: String) {
        self.overlay = Overlay::Input(InputBox {
            title: format!("Rename {path}"),
            text: path.clone(),
            back: 0,
            purpose: Purpose::Rename { path },
        });
    }

    /// Opens a confirmation picker for the deletion of the note at `path`.
    fn ask_delete(&mut self, path: String) {
        let ask = vec![
            Item::new(
                format!("Delete {path}"),
                "the vault keeps it in its trash",
                Action::ConfirmDelete { path },
            ),
            Item::new("Keep it", "", Action::Back),
        ];
        let mut confirm = Picker::new(PickerKind::Confirm, ask);
        confirm.selected = 1;
        self.overlay = Overlay::Picker(confirm);
    }

    /// Adds or removes a label on the active note or the note in `labelling`,
    /// which need not be open.
    fn toggle_label(&mut self, label: &str) -> anyhow::Result<LabelChange> {
        let path = self.labelling.as_ref().map(|(path, _)| path.clone());
        let open = match &path {
            None => Some(self.active),
            Some(path) => self.tabs.iter().position(|tab| tab.path == *path),
        };
        let (change, labels) = match (open, &path) {
            // Use the editor of an open note, to keep the screen correct and
            // the change undoable.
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

    /// Selects the text between `from` and `to` after a mouse drag.
    pub fn drag(&mut self, from: usize, to: usize) {
        self.pump();
        if matches!(self.overlay, Overlay::None) {
            self.tab_mut().editor.select(from, to);
            self.refresh_completion();
        }
    }

    /// Selects the word at `pos` on a second click, and the line on a third.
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

    /// Moves the cursor to `line` of the current note, as a heading choice
    /// does.
    pub fn goto_line(&mut self, line: usize) {
        self.pump();
        self.overlay = Overlay::None;
        self.remember_here();
        self.place_cursor(|editor| editor.jump_to(line, 0));
        self.scroll = Some(Scroll::Top);
        self.refresh_completion();
    }

    /// Moves the cursor to `byte` in the note at `path`, for a click on the
    /// Typst preview. Returns false if another note is active or an overlay is
    /// open.
    pub fn show_written(&mut self, path: &str, byte: usize) -> bool {
        self.pump();
        if !matches!(self.overlay, Overlay::None) || self.tab().path != path {
            return false;
        }
        let rope = self.tab().editor.rope();
        let pos = rope.byte_to_char(byte.min(rope.len_bytes()));
        // Record a jump location, as for any other jump.
        self.remember_here();
        self.place_cursor(|editor| editor.set_cursor(pos));
        // Focus returns to the note.
        self.focus_agent(false);
        self.refresh_completion();
        true
    }

    /// Opens the note at `path`, as a picker choice does.
    pub fn open_path(&mut self, path: &str, at: Option<(usize, usize)>) {
        self.pump();
        self.overlay = Overlay::None;
        // Another writer can move or delete a listed note, so show a message
        // and create no note.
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

    /// Toggles the checkbox on the line at `pos`, as a click does. The cursor
    /// stays at its old position.
    pub fn toggle_checkbox_at(&mut self, pos: usize) {
        self.pump();
        let cursor = self.tab().editor.cursor();
        self.tab_mut().editor.set_cursor(pos);
        self.run(Command::ToggleCheckbox);
        self.tab_mut().editor.set_cursor(cursor);
    }

    /// Returns the visible tabs: the focused tab, and the tab of the other pane
    /// if it differs.
    fn in_view(&self) -> impl Iterator<Item = &Tab> {
        let beside = self.other_tab().filter(|index| *index != self.active);
        [Some(self.active), beside]
            .into_iter()
            .flatten()
            .map(|index| &self.tabs[index])
    }

    /// Returns true if a code check of a visible note is not yet complete.
    pub fn is_checking(&self) -> bool {
        let waiting = |tab: &Tab| tab.asked.is_some() && tab.checked != tab.asked;
        self.settings.checking && self.in_view().any(waiting)
    }

    /// Returns true if code runs in a visible note.
    pub fn is_running(&self) -> bool {
        self.in_view().any(|tab| tab.running.is_some())
    }

    /// Runs the code block at `anchor` in the note of a tab, followed by the
    /// blocks in `queue`. `opening` is true if the note open starts the run.
    fn start_run(&mut self, index: usize, anchor: Anchor, queue: VecDeque<Anchor>, opening: bool) {
        if self.tabs[index].running.is_some() {
            return self.message("The previous run is not complete");
        }
        // The vault runner for a language applies only while the vault requests
        // are still approved.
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
                "" => "This block has no language".to_owned(),
                language => format!("Nothing here runs {language}"),
            });
        };
        // The first line identifies the block again when the run ends.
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

    /// Shows the output so far of each active run under its block, as transient
    /// output. The note receives output only at the end of a run.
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
                // The new output replaces the output and pictures of the last
                // run.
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

    /// Runs the blocks with transient output when a tab opens a note, if
    /// `run_on_open` is set. Also runs the other Python blocks of the note.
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

    /// Writes the output of a finished run under its block, and starts the next
    /// block of a whole-note run.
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
            // Kept pictures go to the vault assets, and transient pictures go
            // to the shown folder.
            let folder = match keep {
                true => attach::ASSETS.to_owned(),
                false => run::shown_folder(),
            };
            // A run from the note open writes nothing into the note.
            let quiet = keep && running.opening;
            let mut pictures = Vec::new();
            for (extension, bytes) in outcome.pictures.iter().filter(|_| !quiet) {
                match attach::save_in(&root, &folder, "run", extension, bytes) {
                    Ok(saved) => pictures.push(saved),
                    Err(e) => tracing::warn!("could not save a picture a run made: {e}"),
                }
            }
            // HTML output is saved as a page next to the pictures, for a
            // browser.
            let page = outcome.page.as_ref().filter(|_| !quiet).and_then(|page| {
                let saved = attach::save_in(&root, &folder, "run", "html", page.as_bytes());
                saved
                    .inspect_err(|e| tracing::warn!("could not save a page a run made: {e}"))
                    .ok()
            });
            // Record the run per page, counted from one, so the frontend
            // reloads a page that a run makes again.
            if let Some(page) = &page {
                self.page_runs.insert(page.clone(), id + 1);
                tab.shown_version += 1;
            }
            // Range of the written output under the block, or the block end if
            // the note has none.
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
                // Show the output, and remove the written output from the note.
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
            (true, false) => format!("folio ran {language} in {took}"),
            (true, true) => format!("folio ran {language} in {took}. The code printed nothing."),
            (false, _) => format!("{language} did not finish correctly ({took})"),
        });
        // A block that failed stops a run of the whole note.
        if outcome.ok
            && let Some(next) = running.queue.pop_front()
        {
            let opening = running.opening;
            self.start_run(index, next, std::mem::take(&mut running.queue), opening);
        }
    }

    /// Stops the kernels and sessions of the note code. Removes all
    /// definitions, and the next block starts in a new session.
    fn restart_kernel(&mut self) {
        let tab = &mut self.tabs[self.active];
        // Stop an active block, because its session ends.
        let running = tab.running.as_mut().is_some_and(|running| {
            running.queue.clear();
            running.handle.stop()
        });
        let started = running || tab.python.is_started();
        // The old session stops when it is released: now, or when its block
        // stops.
        tab.python = run::Session::default();
        self.message(match started {
            true => "Restarted",
            false => "There is nothing to restart",
        });
    }

    /// Opens the saved HTML page of the block at the cursor in the system
    /// browser.
    fn open_output(&mut self) {
        let tab = &self.tabs[self.active];
        let text = tab.editor.text();
        let lines: Vec<&str> = text.lines().collect();
        let Some(block) = run::block_at(&lines, tab.editor.line_col().0) else {
            return self.message("There is no code block here");
        };
        // The page is shown under the block, or linked under it in the note.
        let shown = (tab.shown.iter())
            .find(|shown| line_of(&tab.editor, &shown.anchor) == Some(block.open))
            .and_then(|shown| shown.page.clone());
        let page = shown.or_else(|| {
            let written = run::written_page(&lines, &block)?;
            attach::resolve(&tab.path, &written)
        });
        // Open only a page, because the system runs a program that a foreign
        // note links.
        let page = page.filter(|page| run::is_page(page));
        let file = page.map(|page| self.session.root().join(page));
        let Some(file) = file.filter(|file| file.is_file()) else {
            return self.message("This block has no page to open");
        };
        let opened = (self.opener)(&file);
        self.message(match opened {
            true => "folio opened the page in the browser",
            false => "folio cannot open the browser",
        });
    }

    /// Sets the opener for output pages, for a frontend with its own viewer and
    /// for tests. Tests must not open a browser.
    pub fn set_opener(&mut self, opener: Opener) {
        self.opener = opener;
    }

    /// Removes code output under the block at the cursor, or under all blocks
    /// if `all` is true. Written output goes as an undo step.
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
        // Work from the end of the note back, to keep the positions of the
        // later removals valid.
        let mut written = Vec::new();
        let mut cleared = 0;
        for block in blocks.iter().rev() {
            let before = tab.shown.len();
            tab.shown
                .retain(|shown| line_of(&tab.editor, &shown.anchor) != Some(block.open));
            // Include the empty line between the block and its output, which
            // only separates them.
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
            (false, _) => "folio cleared the output of this block".to_owned(),
            (true, 1) => "folio cleared the output of 1 block".to_owned(),
            (true, blocks) => format!("folio cleared the output of {blocks} blocks"),
        });
    }

    /// Toggles whether the note keeps the output of the block at the cursor.
    /// The last output moves out of the note or into it.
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
        // Transient output of this block, if any.
        let had = tab
            .shown
            .iter()
            .position(|shown| line_of(&tab.editor, &shown.anchor) == Some(block.open))
            .map(|index| tab.shown.remove(index));
        // Edit from the end of the note back, to keep the positions of the
        // later edits valid.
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
            true => "folio keeps the output of this block",
            false => "folio only shows the output of this block",
        });
    }

    /// Loads the spelling dictionary on a background thread, because the load
    /// is slow.
    fn read_dictionary(&self) {
        let (ready, waker) = (self.dictionary.clone(), self.options.waker.clone());
        std::thread::spawn(move || {
            spell::warm_up();
            ready.store(true, Ordering::Release);
            waker();
        });
    }

    /// Returns the speller if spell check or autocorrect is on and the
    /// dictionary is loaded.
    fn speller(&mut self) -> Option<&mut Speller> {
        if !self.settings.spelling && !self.settings.autocorrect {
            return None;
        }
        if self.speller.is_none() && self.dictionary.load(Ordering::Acquire) {
            self.speller = Some(Speller::open(self.session.root()));
        }
        self.speller.as_mut()
    }

    /// Shows the reason that spell check is unavailable.
    fn no_speller(&mut self) {
        self.message(if self.settings.spelling {
            "The dictionary is not loaded yet"
        } else {
            "Spell check is off"
        });
    }

    /// Returns the misspelled word at the cursor, with its start and end in
    /// characters.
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

    /// Opens a picker of spellings for the word at the cursor, for `z=`.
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
        // Also offer to accept the word, for a word that the dictionary does
        // not contain.
        items.push(Item::new(
            format!("Keep \"{word}\" as a word"),
            "folio does not mark it again in this vault",
            Action::AcceptWord(word),
        ));
        self.overlay = Overlay::Picker(Picker::new(PickerKind::Spelling, items));
    }

    /// Accepts the word at the cursor as correct in this vault, for `zg`.
    fn accept_word(&mut self) {
        if self.speller().is_none() {
            return self.no_speller();
        }
        match self.misspelling_here() {
            Some((_, _, word)) => self.keep_word(&word),
            None => self.message("Nothing here is misspelled"),
        }
    }

    /// Adds `word` to the spelling dictionary of this vault.
    fn keep_word(&mut self, word: &str) {
        let saved = self.speller.as_mut().map(|speller| speller.accept(word));
        self.message(match saved {
            Some(Err(e)) => format!("folio cannot keep \"{word}\": {e}"),
            _ => format!("\"{word}\" is a word in this vault now"),
        });
    }

    /// Replaces a misspelled word that `press` ends, if the correction is
    /// unambiguous.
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
        // The word ends just before the typed key, or at the end of the line
        // above after Enter.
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

    /// Restores the typed word on Backspace directly after an autocorrection.
    /// Other keys keep the correction.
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
        self.message(format!("folio left the text as \"{typed}\""));
        Some(Flow::Continue)
    }

    /// Handles a secondary click: spelling suggestions on a misspelled word,
    /// else the quick-action menu.
    pub fn context_click(&mut self, pos: Option<usize>) {
        self.pump();
        if !matches!(self.overlay, Overlay::None) {
            self.overlay = Overlay::None;
            return;
        }
        self.completion = None;
        // Keep a selection under the pointer, because the menu has actions for
        // it.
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

    /// Returns picker items for the problems in the note code.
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

    /// Moves to the next problem, or the previous one, for `]d` and `[d`.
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
            None => self.message("folio found no problems"),
        }
    }

    /// Moves to the next misspelled word, or the previous one, for `]s` and
    /// `[s`.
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

    /// Handles a key while suggestions show, and returns `None` for a key that
    /// goes to the editor.
    fn completion_key(&mut self, press: KeyPress) -> Option<Flow> {
        // Suggestions apply to the cursor position of the offer, and a cursor
        // move discards them.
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
                // Hide the suggestions until new input, and pass the key to the
                // editor.
                self.dismissed = Some((completion.line, completion.start));
                self.completion = None;
                return None;
            }
            _ => return None,
        }
        Some(Flow::Continue)
    }

    /// Recomputes the suggestions after input.
    fn refresh_completion(&mut self) {
        let before = self.completion.take();
        if !self.settings.suggestions || !matches!(self.overlay, Overlay::None) {
            return;
        }
        let tab = &self.tabs[self.active];
        let editor = &tab.editor;
        let typing = editor.keymap() == Keymap::Plain || editor.mode() == Mode::Insert;
        if !typing || editor.prompt().is_some() {
            // Outside insert mode, the dismissal is cleared.
            self.dismissed = None;
            return;
        }
        let rope = editor.rope();
        let (line, column) = editor.line_col();
        let start = folio_editor::line_start(rope, line);
        let written: String = rope.slice(start..start + column).to_string();
        // The context of the line selects the suggestion kind: Typst, code in a
        // language, math or prose.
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
                // A label in the note header has no `#`.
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
                // Collect the names already in the note code of the same
                // language.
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
        // Keep the selection if the suggestions do not change.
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

    /// Reads the notes and labels of the vault, unless the last read is less
    /// than 5 seconds old.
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
        // Also add the labels that the vault keeps and that no note uses.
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

    /// Finds or starts a vault daemon if the old daemon is gone. Input in the
    /// gap is kept and reaches the vault through the new daemon.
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
        // Retry after 400 ms, and wake the workspace without a key press.
        let pause = Duration::from_millis(400);
        self.retry = Some(Instant::now() + pause);
        let waker = self.options.waker.clone();
        self.session.runtime().spawn(async move {
            tokio::time::sleep(pause + Duration::from_millis(50)).await;
            waker();
        });
    }

    // ---- the additions of a vault ---------------------------------------------

    /// Returns the vault commands: from its settings, followed by its plugins.
    /// Returns none unless the vault requests are in force.
    fn custom_commands(&self) -> Vec<Custom> {
        if !self.standing.in_force() {
            return Vec::new();
        }
        let asks = &self.vault_asks;
        asks.commands.iter().chain(&asks.plugins).cloned().collect()
    }

    // ---- permission for the programs of a vault -------------------------------

    /// Returns the approval state of the vault run requests.
    pub fn standing(&self) -> Standing {
        self.standing
    }

    /// Returns the vault run requests as last read.
    pub fn vault_asks(&self) -> &Asks {
        &self.vault_asks
    }

    /// Returns the approval state of `asks` from the answers of the user.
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

    /// Reads the vault run requests again: the settings as last read, and the
    /// current plugins. Requests apply only if approved.
    fn look_again(&mut self) {
        let plugins = extend::plugins(self.session.root());
        self.take_asks(Asks::of(&self.saved, plugins));
    }

    /// Makes `asks` the vault requests, and applies or withholds them in the
    /// settings.
    fn take_asks(&mut self, asks: Asks) {
        let was = self.standing.in_force();
        self.standing = self.standing_of(&asks);
        let before = std::mem::replace(&mut self.vault_asks, asks);
        let ran = std::mem::take(&mut self.settings.run);
        // Restore the vault agent if another agent only replaced it.
        if std::mem::take(&mut self.stands_in) {
            self.settings.agent = self.saved.agent.clone();
        }
        match self.standing.in_force() {
            true => trust::grant(&mut self.settings, &self.saved),
            false => self.stands_in = trust::withhold(&mut self.settings),
        }
        // The runner changed, so release the checker, each note session and any
        // block from a vault runner.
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
        // Also stop each vault agent that is no longer in the agent list.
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

    /// Opens the trust question if one is due and no overlay is open.
    fn raise_trust(&mut self) {
        if self.trust_due && matches!(self.overlay, Overlay::None) {
            self.ask_trust();
        }
    }

    /// Lists the vault run requests for the user to allow or refuse.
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

    /// Stores the answer of the user for the requests with fingerprint `asked`.
    /// A newer set of requests stays unanswered.
    fn answer_trust(&mut self, allow: bool, asked: &str) {
        self.keep_answer(allow, asked);
        self.look_again();
        match (allow, self.standing) {
            (true, Standing::Allowed) => self.message("Allowed"),
            (false, Standing::Refused) => self.message("Left off"),
            _ => {}
        }
    }

    /// Stores an answer for the fingerprint `asked` in the user record, if one
    /// exists. Without a record, the answer holds while the vault is open.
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

    /// Returns the Space menu of this vault, with its commands and key changes.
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

    /// Opens the Space menu after a new read of the vault requests. A new
    /// request opens the trust question first, as the menu depends on it.
    fn show_menu(&mut self) {
        self.look_again();
        match self.trust_due {
            true => self.ask_trust(),
            false => self.overlay = Overlay::Menu(self.menu()),
        }
    }

    /// Runs a vault command on the active note in the background. The output
    /// applies when the command finishes.
    fn run_custom(&mut self, index: usize) {
        // Use the current, approved vault commands, not the commands of the old
        // list.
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
        // Input of the command: the selection or the cursor line, the whole
        // note, or nothing.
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

    /// Applies the output of a vault command as the command specifies.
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
                editor.set_message(format!("{name}: folio put the output at the cursor"));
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
                    None => editor
                        .set_message(format!("{name}: the text to replace is no longer there")),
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
                editor.set_message(format!(
                    "{name}: folio added the output to the end of the note"
                ));
            }
            _ => {
                // Show the first output line on the status line, as far as it
                // fits.
                let said = printed.lines().find(|line| !line.trim().is_empty());
                editor.set_message(match said {
                    Some(said) => format!("{name}: {}", said.trim()),
                    None => format!("{name}: done"),
                });
            }
        }
        self.settle(index);
    }

    /// Sends the updates of a tab for text that the user did not type.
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

    /// Returns the visible agent conversation, if one exists.
    pub fn agent(&self) -> Option<&Talk> {
        self.talk.as_ref()
    }

    /// Returns all conversations: the visible one first, followed by the hidden
    /// ones.
    pub fn agents(&self) -> impl Iterator<Item = &Talk> {
        self.talk.iter().chain(&self.away)
    }

    /// Makes the conversation with agent `name` the visible one. The old
    /// visible conversation continues while hidden.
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

    /// Returns the one-word status of agent `name` for the agent list, empty if
    /// it is stopped.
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

    /// Returns the agent list items with their status, and a mark on the chosen
    /// agent.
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

    /// Returns the permission request of a hidden agent, because no panel shows
    /// it.
    fn who_asks(&self) -> Option<String> {
        let hidden = self.talk.iter().filter(|talk| talk.hidden);
        hidden.chain(&self.away).find_map(|talk| {
            let asking = talk.asking.as_ref()?;
            Some(format!("{} asks: {}", talk.spec, asking.title))
        })
    }

    /// Returns true if keys go to the agent, not to the note.
    fn talking(&self) -> bool {
        (self.talk.as_ref()).is_some_and(|talk| talk.focused && !talk.hidden)
    }

    /// Moves focus to the agent panel or back to the note, as a click does.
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

    /// Returns the editor to Normal mode when focus moves away from the note.
    fn leave_typing(&mut self) {
        self.completion = None;
        // Remove terminal focus, because the requester receives focus next.
        self.focus_terminal(false);
        let editor = &self.tab().editor;
        if editor.keymap() == Keymap::Modal && editor.mode() != Mode::Normal {
            let request = self.tab_mut().editor.key(KeyPress::plain(Key::Esc));
            self.after_editor(request);
        }
    }

    /// Returns the Space menu keys for the agent panel, as text for the panel.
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

    /// Answers the agent permission request with choice `choice`, as a click
    /// does.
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

    /// Lists the values of the agent setting `id`, with the current value
    /// marked and selected.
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

    /// Sets the agent setting `id` to `value`, now and on each later start of
    /// the agent.
    fn set_agent_value(&mut self, id: String, value: String) {
        let Some(talk) = self.talk.as_ref() else {
            return self.message("There is no agent session");
        };
        if !(talk.link.as_ref()).is_some_and(|link| link.set(&id, &value)) {
            return self.message("There is no agent session");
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

    /// Reverts the last change from another writer in the active note, if the
    /// text is unchanged. The revert is a local edit that `u` undoes.
    fn undo_others(&mut self) {
        let tab = &mut self.tabs[self.active];
        let Some(change) = tab.others.pop() else {
            return self.message("There is no change from another writer to undo");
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
            return self.message(format!("The text that {who} changed is different now"));
        };
        editor.replace_range(start, end, &change.was);
        self.after_editor(None);
        self.message(format!("folio restored the text that {who} changed"));
    }

    /// Returns the last change from another writer since this window opened the
    /// vault, if intact. The note need not be open.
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

    /// Returns the notes that other writers changed since this window opened
    /// the vault, latest first. New notes are included.
    fn changed_items(&self) -> anyhow::Result<Vec<Item>> {
        // Flush first: a note file older than the window start is unchanged.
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
            // Allow 2 seconds for clock and file system skew.
            let lately = written(&path).is_some_and(|at| at + 2 >= self.began);
            if !open && !lately {
                continue;
            }
            // Skip a note that is unreadable now.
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
                // Undo a new note by a deletion, which asks for confirmation as
                // usual.
                None => Item::new(path.clone(), format!("{}  {when}  new", theirs.who), open)
                    .button("delete", Action::DeleteNote { path }),
            }
        };
        Ok(found.into_iter().map(row).collect())
    }

    /// Opens a note that another writer changed, marks the change and moves the
    /// cursor to it. `Space a u` reverts the change.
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
        // A note from another writer is all new, with nothing to mark.
        let Some((who, before)) = before else {
            return;
        };
        let line = mark_theirs(&mut self.tabs[self.active], who, &before);
        if let Some(line) = line {
            self.place_cursor(|editor| editor.jump_to(line, 0));
        }
    }

    /// Reverts the last change from another writer in the note at `path`, open
    /// or not. The revert is a local change in the note history.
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
            Ok(None) => {
                return self.message(format!(
                    "{path} changed after the last change from another writer"
                ));
            }
            Err(e) => return self.message(format!("{e:#}")),
        };
        let edits = |text: &str| crate::theirs::back_to(&before, text);
        match self.edit_note(id, edits) {
            Ok(_) => self.message(format!(
                "folio restored the text that {who} changed in {path}"
            )),
            Err(e) => self.message(format!("folio cannot change {path}: {e:#}")),
        }
    }

    /// Shows the agent conversation, and starts the agent if it is not active.
    fn open_agent(&mut self) {
        self.leave_typing();
        // Start a vault agent only while the requests are approved, and ask
        // about new requests first.
        self.look_again();
        if self.trust_due {
            return self.ask_trust();
        }
        // The chosen agent is the agent of the visible conversation.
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
            return self.message(format!("There is no agent with the name {wanted}"));
        };
        // Give the agent the vault tools, so its writes go through the vault
        // under its name.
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
        // Continue the stored conversation, and request the old agent session
        // to resume it.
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

    /// Stores the current agent conversation and starts a new one with the same
    /// agent.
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
            return self.message(format!("folio cannot store the conversation: {e}"));
        }
        self.open_agent();
    }

    /// Handles a key while the agent panel has focus.
    fn agent_key(&mut self, press: KeyPress) -> Flow {
        let Some(talk) = self.talk.as_mut() else {
            return Flow::Continue;
        };
        talk.version += 1;
        // A permission request from the agent takes precedence over all other
        // keys.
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
            // Other keys go to the input line.
            _ => {
                field::key(&mut talk.input, &mut talk.back, press);
            }
        }
        Flow::Continue
    }

    /// Sends the typed input to the agent, with the active note as the referent
    /// of "this".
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

    /// Processes new events from all agents: the visible one and the hidden
    /// ones.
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
        // Refresh the agent list, and the changes list when an agent finishes,
        // as it can edit notes.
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

    /// Processes new events from one agent. The caller removes `talk` from its
    /// slot, so the vault can answer its requests.
    fn pump_talk(&mut self, mut talk: Talk) -> Talk {
        // A stopped agent has no new events.
        let events = talk.link.as_ref().map_or(Vec::new(), Agent::take);
        let mut asked = Vec::new();
        for event in events {
            // Apply the earlier choices for this agent before any user input
            // reaches it.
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
        // Store the conversation since the last save, for later sessions.
        talk.keep(self.session.root(), false);
        // The vault answers the requests of the agent to the vault.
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

    /// Writes a vault file for `agent`. A note change goes through the vault as
    /// an agent edit that merges with input and enters the history.
    fn write_for_agent(&mut self, agent: &str, path: &str, content: &str) -> anyhow::Result<()> {
        let root = self.session.root().to_path_buf();
        let inside = vault_path(&root, Path::new(path)).ok_or_else(|| {
            anyhow::anyhow!("{path} is not in the vault, and folio writes only in the vault")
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
            // Import the change to an open note through a copy, as a remote
            // edit that keeps the cursor.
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
        // Create a new note empty, so the whole text is an agent edit in its
        // history.
        let (note, _) = self.session.open(&inside, String::new)?;
        let update = note.doc().set_text(agent, content)?;
        note.push_update(update);
        self.session.close(note);
        self.session.flush()
    }

    /// Returns the current settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Merges local changes with the current settings file. Keeps unapproved
    /// vault commands until the user approves their fingerprint.
    fn save_settings(&mut self) {
        let mut ours = self.settings.clone();
        if !self.standing.in_force() {
            trust::grant(&mut ours, &self.saved);
        }
        if self.stands_in {
            ours.agent = self.saved.agent.clone();
        }
        // A request from these settings is in force if approved, or if the user
        // made it here.
        let plugins = self.vault_asks.plugins.clone();
        let here = Asks::of(&ours, plugins.clone());
        let held = self.standing.in_force();
        match ours.save_over(self.session.root(), &self.saved) {
            Ok(now) => {
                // A change by the user here counts as an approval.
                let written = Asks::of(&now, plugins);
                if held && written == here && written != self.vault_asks {
                    self.keep_answer(true, &written.fingerprint());
                }
                // User settings keep their values here, whatever the file now
                // contains.
                let mut settings = match self.options.own {
                    Some(_) => now.clone().with_own_of(&self.settings),
                    None => now.clone(),
                };
                // Vault requests keep their current state until the next
                // `look_again`.
                trust::grant(&mut settings, &self.settings);
                self.settings = settings;
                self.saved = now;
                self.look_again();
            }
            Err(e) => tracing::warn!("could not save settings: {e}"),
        }
        // Also save the user settings, which every vault reads.
        if let Some(folder) = &self.options.own {
            match self.settings.save_own(folder, Some(&self.saved_own)) {
                Ok(replaced) => {
                    self.saved_own = self.settings.clone();
                    if replaced {
                        self.message(
                            "folio cannot read your settings.json. folio keeps the file as settings.unreadable.json.",
                        );
                    }
                }
                Err(e) => tracing::warn!("could not keep your own settings: {e}"),
            }
        }
    }

    /// Handles a dropped file: links a picture at the cursor, copied in if
    /// outside the vault, or opens a note.
    pub fn drop_file(&mut self, file: &Path) {
        self.pump();
        self.overlay = Overlay::None;
        self.from_page = false;
        let root = self.session.root().to_path_buf();
        // Open a folder as a vault only after confirmation, because folio adds
        // its own files to it.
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
                Err(e) => self.message(format!("folio cannot import {}: {e}", file.display())),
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
            None => self.message("You can drop only pictures and the notes of this vault"),
        }
    }

    /// Inserts `text` on the cursor line if it is empty, else on a new line
    /// below it.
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

    /// Returns the open terminal, visible or hidden.
    pub fn terminal(&self) -> Option<&Terminal> {
        self.terminal.as_ref()
    }

    /// Returns true if keys go to the terminal shell, not to the note.
    pub fn in_terminal(&self) -> bool {
        (self.terminal.as_ref()).is_some_and(Terminal::focused)
    }

    /// Closes the terminal and stops its shell, for a frontend without a
    /// terminal pane. Returns true if a terminal was open.
    pub fn close_terminal(&mut self) -> bool {
        self.terminal.take().is_some()
    }

    /// Moves focus to the terminal or back to the note, as a click does.
    pub fn focus_terminal(&mut self, focused: bool) {
        if !(self.terminal.as_ref()).is_some_and(|terminal| terminal.focused() != focused) {
            return;
        }
        if focused {
            // Return the note to Normal mode, as for agent focus, and remove
            // agent focus.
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

    /// Opens a focused terminal in the vault folder if none is open. Otherwise
    /// hides a focused terminal, or focuses an unfocused one.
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

    /// Sets the terminal size in rows and columns from the frontend layout,
    /// also for later terminals. Returns true if the open terminal changed.
    pub fn resize_terminal(&mut self, rows: u16, columns: u16) -> bool {
        self.terminal_size = (rows.max(1), columns.max(1));
        let terminal = self.terminal.as_mut();
        terminal.is_some_and(|terminal| terminal.resize(rows, columns))
    }

    /// Scrolls the terminal output by `rows`, upward for a negative value, as
    /// the wheel does.
    pub fn scroll_terminal(&mut self, rows: isize) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.scroll(rows);
        }
    }

    /// Pastes `text` into the focused terminal as typed input.
    pub fn terminal_paste(&mut self, text: &str) {
        self.pump();
        if let Some(terminal) = self.terminal.as_mut().filter(|terminal| terminal.focused()) {
            terminal.paste(text);
        }
    }

    /// Sends a terminal-only key, such as a function key or Insert, with the
    /// state of Ctrl, Alt and Shift.
    pub fn terminal_key(&mut self, key: terminal::Other, held: (bool, bool, bool)) {
        self.pump();
        if let Some(terminal) = self.terminal.as_mut().filter(|terminal| terminal.focused()) {
            terminal.other_key(key, held);
        }
    }

    /// Reads the new shell output. Closes the terminal when its shell ends, and
    /// returns focus to the note.
    fn pump_terminal(&mut self) {
        let ended = self.terminal.as_mut().is_some_and(Terminal::take);
        if let Some(terminal) = self.terminal.take_if(|_| ended)
            && let Some(said) = terminal.parting()
        {
            self.message(said);
        }
    }

    /// Processes new input from other threads: remote edits for open notes,
    /// search results and side panel data.
    pub fn pump(&mut self) {
        // A folder from the system dialog opens as a vault.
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
                // A moved note pastes pictures relative to its new path.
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
            // Partial code does not parse, so keep the old names until it does.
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
            // New check results can change the suggestions.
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
                Ok(()) => format!("folio wrote {file}"),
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
            (SyncState::Connected, _) if near && !near_was => {
                self.relay_lost = false;
                if !quiet {
                    let who = self.sync.nearby.join(", ");
                    self.message(format!("Sync: in sync with {who} nearby"));
                }
            }
            (SyncState::Connected, lost) if !near && has_relay && (lost || near_was) => {
                self.relay_lost = false;
                self.message("Sync: folio connected to the relay again");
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
            false => ". Close again to close without a save.",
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
            (None, Some(e)) => format!("folio cannot save the edits: {e:#}{way}"),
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
            Ok(()) => "folio wrote the changes to disk".to_owned(),
            Err(e) => format!("folio cannot write the note: {e}"),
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
                self.message(format!("folio cannot write the note: {e}"));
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
        // Drop the old tab, not close it: a close ends the note watch of this
        // window.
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
                    failed.get_or_insert(format!("folio cannot write {path}: {e}"));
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

    /// Returns true once after a vault switch, for a frontend to discard old
    /// vault state.
    pub fn take_vault_changed(&mut self) -> bool {
        std::mem::take(&mut self.vault_changed)
    }

    /// Opens the vault in `root`, or initializes a new vault there.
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
                "folio cannot save the edits: {e:#}. The vault is still open."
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
                return self.message(format!("folio cannot open {}: {e:#}", root.display()));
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
        // A manual vault switch invalidates each auto-open request that is not
        // complete.
        next.typed = self.typed.wrapping_add(1);
        next.remember_vault();
        next.vault_changed = true;
        let name = vaults::name(next.session.root());
        let left = std::mem::replace(self, next);
        match left.shutdown() {
            Ok(()) => self.message(format!("Vault: {name}")),
            Err(e) => self.message(format!(
                "folio opened {name}, but it cannot close the previous vault: {e:#}"
            )),
        }
    }

    /// Returns true if this vault is the first-run starter folder and its one
    /// note is unchanged.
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

    /// Opens the folder at the typed path, or creates it if `new` is true.
    fn open_typed_vault(&mut self, typed: &str, new: bool) {
        let Some(root) = vaults::typed(typed) else {
            return self.message("A vault must have a folder");
        };
        if !new && !root.is_dir() {
            return self.message(format!("There is no folder {}", root.display()));
        }
        // Refuse the home folder and a whole disk, because they are not folders
        // of notes.
        if !vaults::could_hold_notes(&root, vaults::home().as_deref()) {
            return self.message(format!(
                "{} is not a folder of notes. Give the name of a folder in it.",
                root.display()
            ));
        }
        self.switch_vault(&root);
    }

    /// Returns the known vaults, the open one first, and the actions for other
    /// vaults.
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
        // A vault on another device, to sync to this device.
        items.push(Item::new(
            "Join by pairing code\u{2026}",
            "",
            Action::AskCode { folder: true },
        ));
        items
    }

    // ---- after the editor handles a key -----------------------------------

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
            // `:q` closes a window as in Vim: the focused pane if there are
            // two, else the tab.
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
                    // No pane in that direction: no-op, as in Vim.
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
                        self.message(format!("folio cannot write the note: {e}"));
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
        // A list that a command opens does not come from the settings or the
        // notes page.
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
                // A lone pane closes with its tab, as in Vim, but the last tab
                // gives E444.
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
                    "No run is active"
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
                        // The hidden agent continues its work.
                        true => self.message("The agent panel is hidden"),
                        false => self.leave_typing(),
                    }
                }
                None => self.message("There is no agent session"),
            },
            Command::ChooseAgent => {
                self.open_picker(PickerKind::Agents);
            }
            Command::ChooseModel => {
                let model = (self.talk.as_ref()).and_then(|talk| talk.setting("model"));
                match (model.map(|model| model.id.clone()), &self.talk) {
                    (Some(id), _) => self.choose_agent_value(&id),
                    (None, Some(talk)) if talk.status == Status::Starting => {
                        self.message("The agent is not ready")
                    }
                    (None, Some(_)) => self.message("This agent offers no models"),
                    (None, None) => self.message("There is no agent session"),
                }
            }
            Command::AgentOptions => match &self.talk {
                Some(talk) if !talk.settings.is_empty() => {
                    self.open_picker(PickerKind::AgentSettings)
                }
                Some(talk) if talk.status == Status::Starting => {
                    self.message("The agent is not ready")
                }
                Some(_) => self.message("This agent offers nothing to choose"),
                None => self.message("There is no agent session"),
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
                    "Smooth scrolling is on"
                } else {
                    "Smooth scrolling is off"
                });
            }
            Command::StopAgent => match self.talk.take() {
                Some(mut talk) => {
                    if let Some(link) = &talk.link {
                        link.stop();
                    }
                    // Keep the conversation, to continue it later.
                    talk.keep(self.session.root(), true);
                    self.message(format!("folio stopped the session with {}", talk.spec));
                    self.show_another();
                }
                None => self.message("There is no agent session"),
            },
            Command::NewConversation => self.new_conversation(),
            Command::MoveNote => self.choose_folder(self.tab().path.clone()),
            Command::RenameNote => self.ask_rename(self.tab().path.clone()),
            Command::DeleteNote => self.ask_delete(self.tab().path.clone()),
            Command::ToggleChecking => {
                self.settings.checking = !self.settings.checking;
                self.save_settings();
                // Request new checks for all tabs, because text changed while
                // checks were off.
                self.tabs.iter_mut().for_each(|tab| tab.asked = None);
                self.message(if self.settings.checking {
                    "Code checking is on"
                } else {
                    "Code checking is off"
                });
            }
            Command::ToggleAutocorrect => {
                self.settings.autocorrect = !self.settings.autocorrect;
                self.save_settings();
                if self.settings.autocorrect && !self.dictionary.load(Ordering::Acquire) {
                    self.read_dictionary();
                }
                self.message(if self.settings.autocorrect {
                    "Autocorrect is on"
                } else {
                    "Autocorrect is off"
                });
            }
            Command::ToggleAutosave => {
                self.settings.autosave = !self.settings.autosave;
                self.save_settings();
                let failed = self.apply_autosave();
                self.message(match (failed, self.settings.autosave) {
                    (Some(failed), _) => failed,
                    (None, true) => "Autosave is on".to_owned(),
                    (None, false) => "Autosave is off".to_owned(),
                });
            }
            Command::ToggleKeepOutput => {
                self.settings.keep_output = !self.settings.keep_output;
                self.save_settings();
                self.message(if self.settings.keep_output {
                    "folio keeps output in the note"
                } else {
                    "folio only shows output"
                });
            }
            Command::ToggleRunOnOpen => {
                self.settings.run_on_open = !self.settings.run_on_open;
                self.save_settings();
                self.message(if self.settings.run_on_open {
                    "Run on open is on"
                } else {
                    "Run on open is off"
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
                    "folio shows rendered Markdown"
                } else {
                    "folio shows the Markdown source"
                });
            }
            Command::TogglePreview => {
                self.settings.preview = !self.settings.preview;
                self.save_settings();
                self.message(if self.settings.preview {
                    "Typst preview is on"
                } else {
                    "Typst preview is off"
                });
            }
            Command::ToggleFetchPackages => {
                self.settings.fetch_packages = !self.settings.fetch_packages;
                self.save_settings();
                self.message(if self.settings.fetch_packages {
                    "folio fetches Typst packages"
                } else {
                    "folio does not fetch Typst packages"
                });
            }
            Command::ToggleSuggestions => {
                self.settings.suggestions = !self.settings.suggestions;
                self.save_settings();
                self.message(if self.settings.suggestions {
                    "Suggestions are on"
                } else {
                    "Suggestions are off"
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
                    "Spell check is on"
                } else {
                    "Spell check is off"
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
        // Start below the front matter, which shows as labels and not as text
        // to edit.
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

    /// Returns the initial text for a new note at `path`: the given preset,
    /// else the daily or usual one. A Typst note starts with a heading.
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

    /// Shows the note at `path` in its tab or a new tab, at `at` if given.
    /// Returns false, with a message, if the note does not open.
    fn open_note(&mut self, path: &str, at: Option<(usize, usize)>) -> bool {
        self.open_note_from(path, at, None)
    }

    /// Same as [`Self::open_note`], but a new note starts from `preset`, not
    /// the usual preset.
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
                        tab.editor.start_typing_at_end();
                        tab.editor.set_message(match draft {
                            true => format!("\"{path}\" [New]"),
                            false => format!("folio created {path}"),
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

    /// Shows an open or known note by its ID, at a text position.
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
                    self.message("That note does not exist");
                    return false;
                }
            },
        }
        self.place_cursor(|editor| editor.set_cursor(location.pos));
        true
    }

    /// Moves the cursor of the active editor for navigation, and records no
    /// jump.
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

    /// Closes the tab at `index`, and the pane that shows it if the window is
    /// split. Requires another tab.
    fn drop_tab(&mut self, index: usize) {
        let beside = self.other_tab();
        let tab = self.tabs.remove(index);
        tab.watcher.abort();
        if let Some(running) = &tab.running {
            running.handle.stop();
        }
        self.session.close(tab.note);
        // Index of a tab after the removal of the tab at `index`.
        let now = |was: usize| if was > index { was - 1 } else { was };
        let shown = index == self.active;
        self.active = match beside {
            // If the focused pane showed the tab and the other pane did not,
            // the other pane takes focus.
            Some(beside) if shown && beside != index => now(beside),
            // The active tab stays active, or its successor takes its place.
            _ => now(self.active).min(self.tabs.len() - 1),
        };
        if shown || beside == Some(index) {
            self.only_pane();
        }
    }

    // ---- two panes -----------------------------------------------------

    /// Returns the index of the tab in the unfocused pane, if the window is
    /// split.
    fn other_tab(&self) -> Option<usize> {
        let split = self.split.as_ref()?;
        (self.tabs.iter()).position(|tab| tab.note.id() == split.other)
    }

    /// Keeps the pane state in sync with the tabs after any tab change. Keeps a
    /// second view of a note only while both panes show it.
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

    /// Prepares the focused pane for a different tab. If the other pane shows
    /// this tab, its view becomes the tab view.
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

    /// Shows the tab at `index` in the focused pane.
    fn show(&mut self, index: usize) {
        if index == self.active {
            return;
        }
        self.leave_tab();
        self.active = index;
        // The other pane can already show this note, and this pane starts at
        // the same position.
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

    /// Inserts a newly opened tab after the active tab and shows it in the
    /// focused pane.
    fn add_tab(&mut self, tab: Tab) {
        self.leave_tab();
        self.active = (self.active + 1).min(self.tabs.len());
        self.tabs.insert(self.active, tab);
        self.opened(self.active);
    }

    /// Splits the window side by side, and shows `path` or the current note in
    /// the new, focused left pane. An unfocused pane closes first.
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
            // A note that does not open does not keep the second pane.
            if !self.open_note(path, None) {
                self.only_pane();
            }
        }
    }

    /// Moves focus to the other pane, and leaves the old pane in Normal mode,
    /// as in Vim.
    fn focus_other(&mut self) {
        let Some(beside) = self.other_tab() else {
            return;
        };
        self.tabs[self.active].editor.settle();
        self.after_editor(None);
        let tab = &mut self.tabs[self.active];
        if beside == self.active {
            // Swap to the other view of the same note.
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

    /// Closes the focused pane, and the other pane takes focus and the full
    /// width. The note stays open in its tab.
    fn close_pane(&mut self) {
        self.focus_other();
        self.only_pane();
    }

    /// Closes the unfocused pane, if there is one.
    fn only_pane(&mut self) {
        self.split = None;
        for tab in &mut self.tabs {
            tab.second = None;
        }
    }

    /// Returns true if the window is split in two.
    pub fn is_split(&self) -> bool {
        self.split.is_some()
    }

    /// Moves focus to the other pane, as a click in it does.
    pub fn other_pane(&mut self) {
        self.pump();
        if matches!(self.overlay, Overlay::None) {
            self.focus_other();
            // Focus returns to the note.
            self.focus_agent(false);
            self.focus_terminal(false);
            self.refresh_completion();
            self.refresh_panel();
        }
    }

    // ---- navigation ------------------------------------------------------

    fn here(&self) -> Location {
        let tab = self.tab();
        Location {
            doc: tab.note.id(),
            pos: tab.editor.cursor(),
        }
    }

    /// Records a location in the back history and clears the forward history,
    /// as a browser does. The back history holds at most 200 locations.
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
        self.message("There is no earlier position");
    }

    fn go_forward(&mut self) {
        let here = self.here();
        match self.forward.pop() {
            Some(location) => {
                if self.open_location(location) {
                    self.back.push(here);
                }
            }
            None => self.message("There is no later position"),
        }
    }

    /// Opens the note that the link under the cursor targets, and creates it if
    /// it does not exist.
    fn follow_link(&mut self) {
        let Some(link) = self.tab().editor.link_under_cursor() else {
            return self.message("There is no link under the cursor");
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
            None => self.message(format!("folio cannot follow a link to {}", link.target)),
        }
    }

    /// Opens the note for today, `daily/YYYY-MM-DD.md`, and creates it on the
    /// first visit of the day.
    fn daily_note(&mut self) {
        let today = chrono::Local::now().format("%Y-%m-%d");
        self.remember_here();
        self.open_note(&format!("daily/{today}.md"), None);
    }

    /// Appends `thought` to the inbox as a list item, and the current note
    /// stays active.
    fn capture(&mut self, thought: &str) {
        let thought = thought.trim();
        if thought.is_empty() {
            return;
        }
        let line = format!("- {thought}");
        match self.tabs.iter().position(|tab| tab.path == INBOX) {
            // Use the editor of the open inbox, to keep the screen correct and
            // the capture undoable.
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
                    Err(e) => return self.message(format!("folio cannot capture the text: {e:#}")),
                };
                match note.doc().append_line(&self.options.actor, &line) {
                    Ok(update) => note.push_update(update),
                    Err(e) => {
                        self.session.close(note);
                        return self.message(format!("folio cannot capture the text: {e}"));
                    }
                }
                self.session.close(note);
            }
        }
        self.message(format!("folio captured the text to {INBOX}"));
    }

    // ---- the side panel --------------------------------------------------

    /// Updates the panel list immediately when a note moves, or is gone if `to`
    /// is `None`. Also requests a new fetch to confirm the list.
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

    /// Requests new panel data from the daemon if the open panel holds stale
    /// data or data of another note.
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
            // Show no backlinks rather than the backlinks of another note.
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
        // Any key closes the menu, a menu key runs a command or opens a group,
        // and Backspace exits the group.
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

    /// Applies a menu key: runs a command, opens a group, or closes the menu.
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
                        // Return to the list, on the label with its new name.
                        let now = if to.is_empty() { label } else { to };
                        self.open_labels(Some(&now));
                    }
                    Purpose::Relay => self.start_sync(input),
                    Purpose::Code { .. } => self.take_code(input),
                    Purpose::JoinFolder { .. } => self.take_join_folder(input),
                    Purpose::Device => {
                        // An empty name selects the device name.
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
            // Tab completes the folder path as far as the folders on disk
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
            // Other keys go to the input line.
            _ => {
                field::key(&mut input.text, &mut input.back, press);
            }
        }
        Flow::Continue
    }

    // ---- pickers ---------------------------------------------------------

    fn open_picker(&mut self, kind: PickerKind) {
        let source = match kind {
            // These pickers get their items from the caller.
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
            // The values of a setting come from the code that chooses the
            // setting.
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
                // Read the vault requests again first, as for the menu.
                self.look_again();
                if self.trust_due {
                    return self.ask_trust();
                }
                // List built-in commands, followed by vault commands, each with
                // its Space menu key.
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
                Ok(links) if links.is_empty() => {
                    return self.message("No other note has a link to this note");
                }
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
            // Restore the query and row on return, else show the folder at the
            // old row index without the query.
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

    /// Returns all vault labels: those of the current note first and checked,
    /// followed by the most used.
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
        // The daemon can lag behind the latest input here.
        for label in &mine {
            if !counts
                .iter()
                .any(|(known, _)| known.to_lowercase() == label.to_lowercase())
            {
                counts.push((label.clone(), 1));
            }
        }
        // Also list the labels that the vault keeps and that no note has.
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
        // The notes page is also a folder browser: Right enters a folder, Left
        // and Backspace exit it.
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
        // A question takes `y` for its first answer and `n` for its last, and
        // typed text does not filter it.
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
            // Delete removes a query character after the cursor, and at the end
            // it applies to the row.
            (Key::Delete, _) if picker.back > 0 && !picker.query.is_empty() => {
                changed = field::key(&mut picker.query, &mut picker.back, press) == Did::Changed;
            }
            (Key::Delete, _) if picker.kind == PickerKind::Vaults => {
                return self.press_button("forget");
            }
            // Row actions use their Space menu letters for the current note:
            // `r`, `m`, `l`, `d`.
            (Key::Delete, _) | (Key::Char('d'), true) => return self.press_button("delete"),
            (Key::Char('r'), true) => return self.press_button("rename"),
            (Key::Char('m' | 't'), true) => return self.press_button("move"),
            (Key::Char('l'), true) => return self.press_button("labels"),
            (Key::Char('e'), true) => return self.press_button("edit"),
            // Undo uses its usual letter.
            (Key::Char('z'), true) => return self.press_button("undo"),
            (Key::Up, _) | (Key::Char('p' | 'k'), true) => picker.move_selection(-1),
            (Key::Tab, _) if press.shift => picker.move_selection(-1),
            (Key::Down | Key::Tab, _) | (Key::Char('n' | 'j'), true) => picker.move_selection(1),
            // Other keys go to the input line.
            _ => changed = field::key(&mut picker.query, &mut picker.back, press) == Did::Changed,
        }
        if changed {
            self.picker_changed();
        }
        Flow::Continue
    }

    /// Filters the picker again after a query change, or sends a new search to
    /// the daemon.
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

    /// Presses the button `label` on the selected row, if the row has one.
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

    /// Handles a click on picker row `row`: chooses the row, or presses its
    /// button `button`.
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

    /// Selects the picker row under the pointer.
    pub fn picker_point(&mut self, row: usize) {
        if let Overlay::Picker(picker) = &mut self.overlay
            && row < picker.items.len()
        {
            picker.selected = row;
        }
    }

    /// Moves the picker selection by `rows` for a wheel turn.
    pub fn picker_scroll(&mut self, rows: isize) {
        if let Overlay::Picker(picker) = &mut self.overlay {
            let last = picker.items.len().saturating_sub(1) as isize;
            picker.selected = (picker.selected as isize + rows).clamp(0, last) as usize;
        }
    }

    /// Handles a click on entry `index` of the quick-action menu.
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
        // An entry with more than one key, such as the tab digits, ignores
        // clicks.
        let flow = match (key.next(), key.next()) {
            (Some(key), None) => self.menu_pressed(menu, key),
            _ => Flow::Continue,
        };
        self.refresh_panel();
        flow
    }

    /// Opens the quick-action menu, as Space does.
    pub fn open_menu(&mut self) {
        self.pump();
        self.completion = None;
        self.show_menu();
    }

    /// Shows the tab at zero-based `index`, as a click on it does.
    pub fn show_tab(&mut self, index: usize) {
        self.pump();
        if index < self.tabs.len() {
            // A tab click leaves the settings page.
            if matches!(self.overlay, Overlay::Settings(_)) {
                self.overlay = Overlay::None;
            }
            self.show(index);
            self.refresh_completion();
            self.refresh_panel();
        }
    }

    /// Runs `command`, as its key or menu entry does.
    pub fn run_command(&mut self, command: Command) -> Flow {
        self.pump();
        self.overlay = Overlay::None;
        let flow = self.run(command);
        self.raise_trust();
        self.refresh_completion();
        self.refresh_panel();
        flow
    }

    /// Lists the notes with `label`, as a click on the label does.
    pub fn find_by_label(&mut self, label: &str) {
        self.pump();
        self.open_picker(PickerKind::Notes);
        if let Overlay::Picker(picker) = &mut self.overlay {
            picker.query = format!("#{label}");
            picker.refilter();
        }
    }

    /// Sets the typefaces that the frontend can render, for the settings to
    /// offer.
    pub fn set_fonts(&mut self, fonts: Vec<String>) {
        self.fonts = fonts;
    }

    /// Applies a picker choice from `picker`. Some choices open `picker` again.
    fn act(&mut self, action: Action, mut picker: Picker) -> Flow {
        // Store the notes page state to restore it, except for a move to
        // another folder.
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
                    // Carry the search into the note: matches show, and `n`
                    // moves to the next.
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
                        self.message(format!("#{label} is in the text. Remove it there."))
                    }
                    Ok(_) => {}
                    Err(e) => self.message(format!("{e:#}")),
                }
                // Stay open, because the user often sets several labels, and
                // keep the chosen label selected.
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
                // Labels from the editor text if the note is open, else from
                // the last vault read.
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
            // A label without notes is removed with no confirmation.
            Action::DeleteLabel { label, notes: 0 } => {
                self.relabel(&label, None);
                self.open_labels(None);
            }
            Action::DeleteLabel { label, notes } => {
                self.from_labels = true;
                let ask = vec![
                    Item::new(
                        format!("Remove #{label} from {}", counted(notes)),
                        "the notes stay",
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
                // Run the system dialog on a background thread, so the window
                // stays responsive.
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
                // A listed vault with no folder is not created again, and stays
                // listed for removal.
                if !root.is_dir() {
                    self.open_picker(PickerKind::Vaults);
                    return self.say(format!("{} does not exist", root.display()));
                }
                self.switch_vault(&root)
            }
            Action::ForgetVault(root) => {
                if let Some(registry) = &self.registry {
                    registry.forget(&root);
                }
                self.open_picker(PickerKind::Vaults);
                self.message(format!(
                    "folio removed {} from the list of vaults (its folder is unchanged)",
                    vaults::name(&root)
                ));
            }
            Action::AskVault { new } => {
                // Start at the home folder, which holds most note folders.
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
                // Prefill the folder of the request, if there is one.
                let within = self.new_in.take().filter(|folder| !folder.is_empty());
                self.overlay = Overlay::Input(InputBox {
                    title: format!("New note ({preset})"),
                    text: within.map_or(String::new(), |folder| format!("{folder}/")),
                    back: 0,
                    purpose: Purpose::NewNote { preset },
                });
            }
            Action::EditPreset(name) => {
                // A built-in preset becomes a vault preset when the user opens
                // it for edit.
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
                    _ => "the vault keeps them in its trash",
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
            // Apply the trust answer, and return to the settings if the
            // question came from there.
            Action::Trust { allow, asked } => {
                let from_settings = self.from_settings;
                self.answer_trust(allow, &asked);
                if from_settings {
                    self.open_settings();
                }
            }
            // Rows of requests are only for display.
            Action::Read | Action::TrustHeading => self.overlay = Overlay::Picker(picker),
            Action::ShowChange { path } => self.show_change(&path),
            Action::UndoChange { path } => {
                // The list stays open for the next change, and the next row
                // takes the selection.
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
                    self.message(format!("folio restored {path}"));
                }
                Err(e) => self.message(format!("folio cannot restore it: {e:#}")),
            },
            Action::StartNear => self.start_near(),
            Action::AskRelay => self.ask_relay(),
            Action::AskCode { folder } => self.ask_code(folder),
            Action::AskDevice => {
                self.overlay = Overlay::Input(InputBox {
                    title: "This device".to_owned(),
                    text: pair::device(self.device.as_deref()),
                    back: 0,
                    purpose: Purpose::Device,
                });
            }
            // Any row of the pairing code copies the whole code, and returns to
            // the settings if opened there.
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

    /// Returns the deleted notes, the latest first, each with its age.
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

    /// Returns the history of the active note: one row per writer session, the
    /// latest first. A session has no pause longer than `PAUSE`.
    fn history_items(&self) -> anyhow::Result<Vec<Item>> {
        /// Maximum pause within one writer session, in seconds.
        const PAUSE: i64 = 5 * 60;
        /// Number of latest versions read to compute the changes.
        const READ: usize = 40;

        let doc = self.tab().note.doc();
        let mut versions: Vec<folio_core::ChangeInfo> = Vec::new();
        let mut earliest = i64::MAX;
        for change in doc.history()? {
            // History is newest first, and a change joins the next one if one
            // writer made both within `PAUSE`.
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
        // Changes of each version: the lines added and the lines removed
        // relative to the version before.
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

    /// Restores the note text to the version after change `counter` of `peer`.
    /// The restore is a local edit of the difference, which `u` undoes.
    fn restore_version(&mut self, peer: u64, counter: i32) {
        let then = match self.tab().note.doc().text_at(peer, counter) {
            Ok(then) => then,
            Err(e) => return self.message(format!("{e:#}")),
        };
        let editor = &mut self.tab_mut().editor;
        let now: Vec<char> = editor.text().chars().collect();
        let then: Vec<char> = then.chars().collect();
        if now == then {
            return self.message("The note is the same as it was then");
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

    /// Moves the cursor to `heading` in the active note, for a heading link.
    fn go_to_heading(&mut self, heading: &str) {
        self.refresh_derived(self.active);
        // Compare headings as written or in address form, such as `next-steps`.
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

    /// Shows `text` on the status line and returns `Flow::Continue`.
    fn say(&mut self, text: String) -> Flow {
        self.message(text);
        Flow::Continue
    }

    /// Reopens the label list or the notes page if the finished action came
    /// from there.
    fn back_to_page(&mut self) {
        if self.from_labels {
            self.open_labels(None);
        } else if self.from_page {
            self.open_picker(PickerKind::Manage);
        }
    }

    // ---- the labels of a vault -----------------------------------------------

    /// Lists all vault labels, with the row of `chosen` selected if given.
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

    /// Stores a label without notes in the vault, and shows it in the label
    /// list.
    fn keep_label(&mut self, label: &str) {
        match folio_core::labels::keep(self.session.root(), label) {
            Ok(_) => {
                // The label suggestions after `#` are out of date.
                self.known.read = None;
                self.open_labels(Some(label));
            }
            Err(e) => self.message(format!("folio cannot keep #{label}: {e}")),
        }
    }

    /// Returns all vault labels by name, with note counts and actions. Labels
    /// that differ only in case merge under the first spelling.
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

    /// Renames `label` in every note that has it, or removes it if `to` is
    /// `None`. A rename to another label name merges the two.
    fn relabel(&mut self, label: &str, to: Option<&str>) {
        match to {
            Some("") => return self.message("A label must have a name"),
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
                    return self.message(format!("folio cannot change {}: {e:#}", note.path));
                }
            }
        }
        self.pump();
        // The note data of the side panel is out of date.
        if let Some(panel) = self.panel.as_mut() {
            panel.fetched_at = None;
            panel.superseded = panel.fetching;
        }
        // Apply the same change to the labels that the vault stores.
        let root = self.session.root();
        let kept = match to {
            Some(to) => folio_core::labels::rename(root, label, to),
            None => folio_core::labels::forget(root, label),
        };
        self.known.read = None;
        if let Err(e) = kept {
            return self.message(format!("folio cannot change the labels of the vault: {e}"));
        }
        let notes = counted(changed);
        self.message(match (to, changed) {
            (Some(to), 0) => format!("#{label} is #{to}"),
            (Some(to), _) => format!("#{label} is #{to} in {notes}"),
            (None, 0) => format!("folio deleted #{label}"),
            (None, _) => format!("folio removed #{label} from {notes}"),
        });
    }

    /// Applies character-range edits to a note, open or not, in the order
    /// given. Returns true if there was a change.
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

    /// Shows the parent of the current folder on the notes page.
    fn browse_up(&mut self) -> Flow {
        if !self.browsing.is_empty() {
            self.browsing = folders::parent(&self.browsing).to_owned();
            self.page_left = None;
            self.open_picker(PickerKind::Manage);
        }
        Flow::Continue
    }

    /// Lists the vault folders as targets for the note at `path`.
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

    /// Creates the folder at the typed path and shows it.
    fn create_folder(&mut self, typed: &str) {
        let made = folders::clean(typed).and_then(|folder| {
            let made = folders::create(self.session.root(), &folder);
            made.map(|()| folder).map_err(|e| e.to_string())
        });
        match made {
            Ok(folder) => {
                self.message(format!("folio made the folder {folder}"));
                self.browsing = folder;
                self.page_left = None;
                self.open_picker(PickerKind::Manage);
            }
            Err(why) => self.message(format!("folio cannot make that folder: {why}")),
        }
    }

    /// Opens or closes a folder in the side panel.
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

    /// Returns the folders and notes of the current folder with their actions.
    /// A query searches all notes of the vault.
    fn manage_items(&self) -> anyhow::Result<Vec<Item>> {
        let mut notes = self.session.overview()?;
        notes.sort_by_key(|note| note.path.as_str().to_lowercase());
        let here = self.browsing.as_str();
        let all = folders::all(self.session.root(), notes.iter().map(|note| &note.path));
        let mut items = vec![
            Item::new("New note", "", Action::NewNoteHere).when(When::Browsing),
            Item::new("New folder", "", Action::NewFolder).when(When::Browsing),
        ];
        // The top folder also lists the deleted notes.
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
            // Note actions follow the Space menu order, and a Typst note has no
            // label action.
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
        // List notes in this folder by name, and all notes by path for search.
        for note in notes.iter().filter(|note| note.path.parent() == here) {
            items.push(row(note, note.path.file_name(), When::Browsing));
        }
        for note in &notes {
            items.push(row(note, note.path.as_str(), When::Searching));
        }
        Ok(items)
    }

    /// Returns the presets for a new note, with the usual one marked.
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

    /// Returns the settings page with the current value of each setting.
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
                        "folio hides markup, except on the cursor's line",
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
                        "Only a typing error that has one possible correction",
                        settings.autocorrect,
                    ),
                    switch(
                        What::Suggestions,
                        "Suggestions",
                        "Notes, labels, math and code, while you type",
                        settings.suggestions,
                    ),
                    switch(
                        What::Autosave,
                        "Autosave",
                        "folio writes notes while you type. If this is off, :w writes them.",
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
                        "folio marks mistakes while you write code",
                        settings.checking,
                    ),
                    switch(
                        What::KeepOutput,
                        "Keep code output",
                        "folio writes the output of code into the note. If this is off, folio only shows it.",
                        settings.keep_output,
                    ),
                    switch(
                        What::RunOnOpen,
                        "Run on open",
                        "When a note opens, folio runs the code blocks that do not keep their output",
                        settings.run_on_open,
                    ),
                    switch(
                        What::Kernels,
                        "Jupyter kernels",
                        "Code runs in a kernel for its language, if there is one",
                        settings.kernels,
                    ),
                    switch(
                        What::EmbedOutput,
                        "Output in the note",
                        "folio shows the HTML output of code in the note. If this is off, the output is a page in the browser.",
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
                        about: "folio syncs this vault with its other devices, through a relay or on the same network",
                        control: Control::Go(sync_said(&self.sync)),
                    },
                    Row {
                        what: What::Trust,
                        name: "Trust",
                        about: "The programs that this vault asks to run",
                        control: Control::Go(self.standing.said().to_owned()),
                    },
                ],
            },
        ];
        // A query keeps the settings whose names match, and all settings of a
        // section whose title matches.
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
        // Keep the old selection if the setting is still listed.
        let chosen = page
            .rows()
            .position(|row| Some(row.what) == self.settings_at);
        page.selected = chosen.unwrap_or(0);
        page
    }

    /// Opens the settings page at the last selected row.
    fn open_settings(&mut self) {
        self.from_settings = false;
        self.completion = None;
        self.overlay = Overlay::Settings(self.settings_page());
    }

    /// Handles a key on the settings page, with the keys of other lists. Left
    /// and Right change the selected switch, number or named value.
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
        // A new query starts a new search with the first setting selected.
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

    /// Handles a click on settings row `row`, or on part `part` of its control.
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

    /// Selects the settings row under the pointer.
    pub fn settings_point(&mut self, row: usize) {
        if let Overlay::Settings(page) = &mut self.overlay
            && row < page.len()
        {
            page.selected = row;
            self.settings_at = page.row().map(|row| row.what);
        }
    }

    /// Moves the settings selection by `rows` for a wheel turn.
    pub fn settings_scroll(&mut self, rows: isize) {
        if let Overlay::Settings(page) = &mut self.overlay {
            page.move_selection(rows);
            self.settings_at = page.row().map(|row| row.what);
        }
    }

    /// Returns true if the window must cover the whole screen.
    pub fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Sets the full-screen state that the window reports.
    pub fn set_fullscreen(&mut self, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            self.remake_settings();
        }
    }

    /// Toggles full screen, also while an overlay is open.
    pub fn toggle_fullscreen(&mut self) {
        let requested = !self.fullscreen;
        self.set_fullscreen(requested);
        self.fullscreen_request = Some(requested);
    }

    pub fn take_fullscreen_request(&mut self) -> Option<bool> {
        self.fullscreen_request.take()
    }

    /// Rebuilds the open settings page from the current settings.
    fn remake_settings(&mut self) {
        if matches!(self.overlay, Overlay::Settings(_)) {
            self.overlay = Overlay::Settings(self.settings_page());
        }
    }

    /// Applies `change` to the settings row `what`, and rebuilds the page.
    fn change_setting(&mut self, what: What, change: Change) -> Flow {
        // Return the value `by` steps from the current value, with wraparound.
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
            // Left and Right do not step the agent: each agent is a
            // conversation, chosen from the agent list.
            (What::Agent, _) => return self.list_for_setting(PickerKind::Agents),
            (What::Vault, Change::Press) => return self.list_for_setting(PickerKind::Vaults),
            (What::Vault, _) => {}
            // Read the sync status on request: a synced vault shows its code,
            // else the sync options show.
            (What::Sync, Change::Press) => {
                self.sync = self.session.sync_status();
                return self.list_for_setting(self.sync_list());
            }
            (What::Sync, _) => {}
            // List the current vault requests for approval, in the list of the
            // trust question.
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
            // Press toggles a switch, Left turns it off and Right turns it on.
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

    // ---- other devices -------------------------------------------------------
    //
    // What `folio sync start`, `join` and `stop` do, done from here by the
    // command line ([`pair`]). Folio writes the settings of a vault
    // immediately. It does not wait for the relay. Another thread does that,
    // and tells how it went when it finishes ([`Workspace::pump_pairing`]). In
    // the meantime the daemon of the vault tells the state of the vault, as it
    // does for any synced vault. The row of the settings shows that state.

    /// Returns the sync picker: the pairing code for a synced vault, else the
    /// sync options.
    fn sync_list(&self) -> PickerKind {
        match self.session.pairing_code() {
            Some(_) => PickerKind::Pairing,
            None => PickerKind::Sync,
        }
    }

    /// Returns the sync options for an unsynced vault, and the device name for
    /// other devices.
    fn sync_items(&self) -> Vec<Item> {
        let device = pair::device(self.device.as_deref());
        vec![
            Item::new("Start nearby", "", Action::StartNear),
            Item::new("Start with a relay\u{2026}", "", Action::AskRelay),
            Item::new("Join\u{2026}", "", Action::AskCode { folder: false }),
            Item::new("This device", device, Action::AskDevice),
        ]
    }

    /// Returns the pairing code as picker rows of four groups each, for
    /// legibility. A row to stop sync follows the code.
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
            "on this device",
            Action::StopSync,
        ));
        items
    }

    /// Copies the pairing code to the clipboard, if the window has one.
    fn copy_pairing_code(&mut self) {
        let Some(code) = self.session.pairing_code() else {
            return;
        };
        let made = self.options.clipboard.as_ref();
        let clipboard = made.and_then(|make| make(self.session.root(), &self.tab().path));
        if let Some(mut clipboard) = clipboard {
            clipboard.set(&code);
            self.message("folio copied the pairing code");
        }
    }

    /// Returns true if the vault already syncs. Also shows a message and the
    /// pairing code picker.
    fn synced_already(&mut self) -> bool {
        let Ok(Some(config)) = folio_sync::Config::load(self.session.root()) else {
            return false;
        };
        self.open_picker(PickerKind::Pairing);
        let how = pair::through(&config.relay);
        self.message(format!("This vault already syncs {how}"));
        true
    }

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

    /// Opens an input box for the relay address, to start sync through it.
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

    /// Opens an input box for the pairing code of a vault to join. If `folder`
    /// is true, a folder input follows the code.
    fn ask_code(&mut self, folder: bool) {
        // A synced vault cannot join another vault.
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

    /// Starts sync through the typed relay, as `folio sync start` does, and
    /// shows the pairing code. The upload runs in the background.
    fn start_sync(&mut self, input: InputBox) {
        if input.text.trim().is_empty() {
            self.overlay = Overlay::Input(input);
            return self.message("That is not the address of a relay. Write it as host:port.");
        }
        let root = self.session.root().to_path_buf();
        let config = match pair::start(&root, input.text.trim(), self.device.as_deref()) {
            Ok(config) => config,
            Err(e) => {
                let why = match e.downcast_ref::<Refused>() {
                    // Do not repeat the input, as it can be the pairing code.
                    Some(Refused::Address(_)) => {
                        "That is not the address of a relay. Write it as host:port.".to_owned()
                    }
                    _ => sentence(&format!("{e:#}")),
                };
                // The input box stays for a correction.
                self.overlay = Overlay::Input(input);
                return self.message(why);
            }
        };
        self.syncing_as(&config);
        self.pair_aside(root, Wait::Started(config));
        self.open_picker(PickerKind::Pairing);
    }

    /// Handles a typed or pasted pairing code. Rejects an invalid code with the
    /// `folio sync join` message, before any other step.
    fn take_code(&mut self, input: InputBox) {
        if let Err(e) = folio_sync::code::decode(&input.text) {
            let why = sentence(&e.to_string());
            // The input box stays for a correction.
            self.overlay = Overlay::Input(input);
            return self.message(why);
        }
        match input.purpose {
            Purpose::Code { folder: true } => {
                // Start at the home folder, as for any vault folder input.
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

    /// Handles the typed folder for a join: a folder that exists, or a new one
    /// to create.
    fn take_join_folder(&mut self, input: InputBox) {
        let refused = match vaults::typed(&input.text) {
            None => Some("A vault must have a folder".to_owned()),
            Some(root) if !vaults::could_hold_notes(&root, vaults::home().as_deref()) => {
                Some(format!(
                    "{} is not a folder of notes. Give the name of a folder in it.",
                    root.display()
                ))
            }
            Some(_) => None,
        };
        if let Some(why) = refused {
            // The input box stays, with the code.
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

    /// Joins the vault of `code` in `root`, as `folio sync join` does. The open
    /// vault merges, and another folder opens after the fetch.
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
            // A join into another folder does not return to the vault list.
            false => self.from_settings = false,
        }
        self.message(format!("Joining {}\u{2026}", vaults::name(&root)));
        self.pair_aside(root, Wait::Joined { open: !here });
    }

    /// Sets the sync status to `SyncState::Connecting` with `config`, before
    /// the daemon receives the settings.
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

    /// Waits for the relay on a background thread after a start or join, and
    /// reports the result. The window stays responsive.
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

    /// Asks for confirmation to stop sync of the vault on this device.
    fn ask_stop_sync(&mut self) {
        // An unsynced vault needs no confirmation.
        if self.session.pairing_code().is_none() {
            return self.stop_sync();
        }
        let ask = vec![
            Item::new(
                "Stop syncing on this device",
                "the notes stay",
                Action::ConfirmStopSync,
            ),
            Item::new("Keep syncing", "", Action::KeepSyncing),
        ];
        let mut confirm = Picker::new(PickerKind::Confirm, ask);
        confirm.selected = 1;
        self.overlay = Overlay::Picker(confirm);
    }

    /// Stops sync on this device, as `folio sync stop` does, and keeps the
    /// notes. No step waits on the relay.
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

    /// Opens the value picker `kind` for a setting, with a return to the
    /// settings page after a choice.
    fn list_for_setting(&mut self, kind: PickerKind) -> Flow {
        self.open_picker(kind);
        self.from_settings = matches!(self.overlay, Overlay::Picker(_));
        Flow::Continue
    }

    /// Makes agent `name` the chosen agent, and shows its conversation. The old
    /// agent continues its work.
    fn set_agent(&mut self, name: String) {
        self.show_agent(&name);
        self.settings.agent = name;
        // A choice here replaces no vault agent.
        self.stands_in = false;
        self.save_settings();
    }

    /// Shows a hidden active conversation after the visible one ends, one with
    /// a permission request first. Its agent becomes the chosen agent.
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

    /// Applies the colours of the chosen theme, or of the selected theme while
    /// the theme list is open.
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

    /// Returns the typeface choices, with the current one marked.
    fn font_items(&self) -> Vec<Item> {
        let current = &self.settings.font;
        let own = Item::new("Built in", "JetBrains Mono", Action::SetFont(String::new()))
            .checked(current.is_empty());
        let others = self.fonts.iter().map(|name| {
            Item::new(name.clone(), "", Action::SetFont(name.clone())).checked(name == current)
        });
        std::iter::once(own).chain(others).collect()
    }

    /// Creates the note `name` from `preset` and shows it.
    fn create_note(&mut self, name: &str, preset: &str) {
        if name.is_empty() {
            return self.message("A note must have a name");
        }
        // If a note of that name exists, it opens with a message that no new
        // note exists.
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

    /// Moves a note to `to`. The vault rewrites the links to the note and in
    /// it.
    fn rename_note(&mut self, from: &str, to: &str) {
        if to.is_empty() {
            return;
        }
        // A bare name keeps the old note kind, and the vault reports the error
        // for an invalid path.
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
                    format!("folio moved {from} to {to}")
                }
                Err(e) => format!("folio cannot move {from}: {e}"),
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
                self.message(format!("folio moved {from} to {to}"));
            }
            Err(e) => self.message(format!("folio cannot move {from}: {e:#}")),
        }
    }

    /// Moves a folder and all of its content to `to`.
    fn rename_folder(&mut self, from: &str, to: &str) {
        let to = match folders::clean(to) {
            Ok(to) => to,
            Err(why) => return self.message(why),
        };
        if to == from {
            return;
        }
        if folders::is_under(&to, from) {
            return self.message("You cannot move a folder into itself");
        }
        let count = match self.session.rename_folder(from, &to) {
            Ok(count) => count,
            Err(e) => return self.message(format!("folio cannot move {from}: {e:#}")),
        };
        // The notes page and the side panel follow the moved folder.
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
        self.message(format!("folio moved {from} to {to}, with {notes}"));
    }

    /// Deletes a folder and its notes. Other files stay, and the folder stays
    /// with them.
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
            true => format!("folio deleted {folder}{notes}"),
            false => {
                format!("folio deleted the notes in {folder}")
            }
        });
    }

    /// Deletes the note at `path` and closes its tab.
    fn delete_note(&mut self, path: &str) {
        let draft = (self.tabs.iter()).any(|tab| tab.path == path && tab.note.is_draft());
        if !draft {
            let deleted = self.note_id(path).and_then(|id| self.session.delete(id));
            if let Err(e) = deleted {
                return self.message(format!("folio cannot delete {path}: {e:#}"));
            }
            self.panel_changed(path, None);
        }
        // The last tab opens an inbox from the vault, because the deleted note
        // can be the inbox.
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
                            "folio deleted {path}, but it cannot open another note: {e:#}"
                        ));
                    }
                }
            }
            self.drop_tab(index);
            self.completion = None;
        }
        self.message(match draft {
            true => format!("folio deleted {path}"),
            false => format!("folio deleted {path} (it is in the deleted notes)"),
        });
    }

    /// Returns the ID of the note at `path`. Fails if no note is at `path`.
    fn note_id(&self, path: &str) -> anyhow::Result<DocId> {
        let notes = self.session.overview()?;
        let found = notes.into_iter().find(|note| note.path.as_str() == path);
        found
            .map(|note| note.id)
            .ok_or_else(|| anyhow::anyhow!("there is no note at {path}"))
    }
}

/// Returns the note count of a label in words, such as "no notes" or "1 note".
fn on_notes(notes: usize) -> String {
    match notes {
        0 => "no notes".to_owned(),
        notes => counted(notes),
    }
}

/// Returns a note count in words, such as "1 note" or "3 notes".
fn counted(notes: usize) -> String {
    match notes {
        1 => "1 note".to_owned(),
        notes => format!("{notes} notes"),
    }
}

/// Returns the age `seconds` in words, such as "3 hours ago".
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

/// Applies remote updates to an open tab, and records the change for display
/// and undo.
fn take_in(tab: &mut Tab, updates: &[Vec<u8>]) {
    let before = tab.editor.text();
    tab.editor.apply_remote(updates);
    let after = tab.editor.text();
    if before == after {
        return;
    }
    // Find the one range that covers all changes.
    let (was, is): (Vec<char>, Vec<char>) = (before.chars().collect(), after.chars().collect());
    let same_start = was.iter().zip(&is).take_while(|(a, b)| a == b).count();
    let rest = (was.len() - same_start).min(is.len() - same_start);
    let ends = was.iter().rev().zip(is.iter().rev());
    let same_end = ends.take_while(|(a, b)| a == b).count().min(rest);
    let (start, end) = (same_start, is.len() - same_end);
    let Some(anchor) = tab.editor.anchor(start) else {
        return;
    };
    // The writer of the latest change is the writer of this update.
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

/// Marks the change from another writer since `was` as one undo unit, as for a
/// live remote edit. Returns the first line of the change.
fn mark_theirs(tab: &mut Tab, who: String, was: &str) -> Option<usize> {
    let is = tab.editor.text();
    let (changed, old) = crate::theirs::stretch(was, &is)?;
    let anchor = tab.editor.anchor(changed.start)?;
    let now: Vec<char> = is.chars().collect();
    let end = (changed.end < now.len())
        .then(|| tab.editor.anchor(changed.end))
        .flatten();
    // Replace the marks from the live updates, because they are parts of the
    // same change.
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

/// Returns the line ranges that other writers changed recently and that are
/// unchanged since. Removes older or overwritten changes.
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
                // A range that ends at a line end marks that line, not the
                // next.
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

/// Returns the vault-relative path of `file` with `/` separators, if it is in
/// the vault. The file need not exist.
fn vault_path(root: &Path, file: &Path) -> Option<String> {
    use std::path::Component;
    let file = std::path::absolute(file).ok()?;
    let (mut of_root, mut of_file) = (root.components(), file.components());
    // On Windows, paths compare without case.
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
    // A new file can have no parent folders, so resolve the nearest ancestor
    // that exists before agent use.
    let existing = file.ancestors().find(|p| {
        !matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    })?;
    let inside = existing
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?);
    (inside && !parts.is_empty()).then(|| parts.join("/"))
}

/// Returns the `file://` URI of `file`, in the form that agents receive.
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

/// Returns the writer name in the note history for an agent, from its name.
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

/// Returns the path of the `folio` program, which serves vault tools to an
/// agent. Looks next to this program and one folder above.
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
    // Find the match as the search does: literal, and case-insensitive unless
    // the query has a capital.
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

/// Returns the tab label: the note name without folder or extension.
fn tab_label(path: &str) -> String {
    NotePath::parse(path).map_or_else(|_| path.to_owned(), |parsed| parsed.stem().to_owned())
}

/// Maximum length of a tab label, in characters. Longer names are cut, so one
/// note does not fill the tab bar.
const TAB_CHARS: usize = 28;

/// Returns the label of each tab: the note name, with the folder if two open
/// notes share the name.
fn tab_labels(paths: &[&str]) -> Vec<String> {
    let names: Vec<String> = paths.iter().map(|path| tab_label(path)).collect();
    let label = |(path, name): (&&str, &String)| {
        let shared = names.iter().filter(|other| *other == name).count() > 1;
        let named = match (shared, folders::parent(path)) {
            (true, folder) if !folder.is_empty() => format!("{folder}/{name}"),
            _ => name.clone(),
        };
        match named.chars().count() > TAB_CHARS {
            // Keep the end, which is the note name.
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

/// Returns the sync status of a vault as text for the settings row.
fn sync_said(status: &SyncStatus) -> String {
    sentence(&status.said())
}

/// Returns command-line text with a capital first letter.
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

        ws.settings.keys.insert("f".to_owned(), "quit".to_owned());
        ws.save_settings();
        let now = ws.vault_asks.fingerprint();
        assert_ne!(now, asked);
        assert_eq!(ws.standing, Standing::Allowed);
        assert_eq!(record.answer(root).allowed.as_deref(), Some(now.as_str()));
        assert_eq!(ws.settings.keys.get("f").map(String::as_str), Some("quit"));
        assert!(!ws.trust_due);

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
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("theirs") && written.contains("\"g\": \"quit\""));
        ws.shutdown().unwrap();
    }
}
