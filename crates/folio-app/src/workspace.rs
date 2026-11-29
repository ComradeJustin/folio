use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use folio_core::{
    Backlink, DocId, NotePath, NoteSummary, SearchHit,
    links::{Resolver, default_path},
    structure::{Heading, front_matter_value, headings},
};
use folio_editor::{
    Clipboard, Editor, Key, KeyPress, Keymap, LabelChange, Request, Scroll, parse_keys,
};
use folio_ipc::Note;
use tokio::task::JoinHandle;

use crate::{
    commands::{COMMANDS, Command, Menu},
    picker::{Action, Item, Picker, PickerKind},
    session::Session,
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

/// Makes a clipboard handle; `None` if the system has none to offer.
pub type ClipboardFactory = Box<dyn Fn() -> Option<Box<dyn Clipboard>>>;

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
    pub title: &'static str,
    pub text: String,
    purpose: Purpose,
}

enum Purpose {
    Capture,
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
    /// Labels and headings read from the text, and the revision of the text
    /// they were read from.
    labels: Vec<String>,
    outline: Vec<Heading>,
    typst_math: bool,
    derived_at: Option<u64>,
}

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
    rendered: bool,
    preview: bool,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// A change of view the editor asked for, until the frontend takes it.
    scroll: Option<Scroll>,
    search_results: (Sender<SearchResults>, Receiver<SearchResults>),
    search_generation: u64,
    surroundings: (Sender<Surroundings>, Receiver<Surroundings>),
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
            rendered: true,
            preview: true,
            back: Vec::new(),
            forward: Vec::new(),
            scroll: None,
            search_results: channel(),
            search_generation: 0,
            surroundings: channel(),
        };
        let template = workspace.template_for(first_note);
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
            rendered: self.rendered,
            typst_math: tab.typst_math,
            preview: self.preview,
            connected,
        }
    }

    /// Read the active note's labels and headings again if its text changed.
    fn refresh_derived(&mut self) {
        let tab = &mut self.tabs[self.active];
        let revision = tab.editor.revision();
        if tab.derived_at != Some(revision) {
            let text = tab.editor.text();
            tab.labels = tab.editor.labels();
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
            Overlay::None => {
                let request = self.tab_mut().editor.key(press);
                self.after_editor(request)
            }
        };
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
            Command::TogglePanel => {
                self.panel = match self.panel.take() {
                    Some(_) => None,
                    None => Some(Panel::default()),
                };
            }
            Command::ToggleRendered => {
                self.rendered = !self.rendered;
                let now = if self.rendered {
                    "Showing Markdown rendered"
                } else {
                    "Showing Markdown source"
                };
                self.message(now);
            }
            Command::TogglePreview => {
                self.preview = !self.preview;
                let now = if self.preview {
                    "Typst preview on"
                } else {
                    "Typst preview off"
                };
                self.message(now);
            }
            Command::DailyNote => self.daily_note(),
            Command::Capture => {
                self.overlay = Overlay::Input(InputBox {
                    title: "Capture to inbox",
                    text: String::new(),
                    purpose: Purpose::Capture,
                });
            }
            Command::FindNote => self.open_picker(PickerKind::Notes),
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
        if let Some(clipboard) = self.options.clipboard.as_ref().and_then(|make| make()) {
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
            labels: Vec::new(),
            outline: Vec::new(),
            typst_math: false,
            derived_at: None,
        }
    }

    /// What a new note at `path` starts with: the vault's template for its
    /// kind if there is one, and otherwise a heading with its name.
    ///
    /// Templates are ordinary notes, `templates/note.md` and
    /// `templates/daily.md`, in which `{{title}}`, `{{date}}` and `{{time}}`
    /// are filled in.
    fn template_for(&self, path: &str) -> impl FnOnce() -> String + use<> {
        let root: PathBuf = self.session.root().to_path_buf();
        let parsed = NotePath::parse(path).ok();
        let title = parsed
            .as_ref()
            .map_or_else(|| path.to_owned(), |p| p.stem().to_owned());
        let kind = if parsed.as_ref().is_some_and(|p| p.parent() == "daily") {
            "daily"
        } else {
            "note"
        };
        let typst = path.ends_with(".typ");
        move || {
            let now = chrono::Local::now();
            match std::fs::read_to_string(root.join("templates").join(format!("{kind}.md"))) {
                Ok(template) => template
                    .replace("{{title}}", &title)
                    .replace("{{date}}", &now.format("%Y-%m-%d").to_string())
                    .replace("{{time}}", &now.format("%H:%M").to_string()),
                Err(_) if typst => format!("= {title}\n\n"),
                Err(_) => format!("# {title}\n\n"),
            }
        }
    }

    /// Show a note, in its existing tab or a new one, optionally at a line
    /// and column. Returns false (with a message) if it could not be opened.
    fn open_note(&mut self, path: &str, at: Option<(usize, usize)>) -> bool {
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
            None => match self.session.open(&path, self.template_for(&path)) {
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
            PickerKind::Search => Vec::new(),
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
        let Overlay::Picker(mut picker) = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
            return Flow::Continue;
        };
        let Some(action) = picker.selected_action().cloned() else {
            return Flow::Continue;
        };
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
        }
        Flow::Continue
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
