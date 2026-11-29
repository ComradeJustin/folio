use std::sync::{
    Arc,
    mpsc::{Receiver, Sender, channel},
};

use folio_core::{
    DocId, NotePath, SearchHit,
    links::{Resolver, default_path},
};
use folio_editor::{Clipboard, Editor, Key, KeyPress, Keymap, Request, Scroll, parse_keys};
use folio_ipc::Note;
use tokio::task::JoinHandle;

use crate::{
    commands::{COMMANDS, Command, Menu},
    picker::{Action, Item, Picker, PickerKind},
    session::Session,
};

/// Most search results a picker asks for.
const SEARCH_LIMIT: u32 = 200;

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

/// Search results on their way back from the daemon, tagged with the search
/// they answer.
type SearchResults = (u64, Vec<SearchHit>);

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
    pub overlay: &'a Overlay,
    pub connected: bool,
}

/// The application without a screen: open notes in tabs, and the menus and
/// navigation around them.
pub struct Workspace {
    session: Session,
    options: Options,
    tabs: Vec<Tab>,
    active: usize,
    overlay: Overlay,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// A change of view the editor asked for, until the frontend takes it.
    scroll: Option<Scroll>,
    search_results: (Sender<SearchResults>, Receiver<SearchResults>),
    search_generation: u64,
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
            back: Vec::new(),
            forward: Vec::new(),
            scroll: None,
            search_results: channel(),
            search_generation: 0,
        };
        let (note, _) = workspace.session.open(first_note)?;
        let tab = workspace.new_tab(note);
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

    /// Everything a frontend needs to draw a frame.
    pub fn view(&mut self) -> View<'_> {
        let tabs = self.tabs.iter().map(|tab| tab_label(&tab.path)).collect();
        let connected = self.session.is_connected();
        let tab = &mut self.tabs[self.active];
        View {
            tabs,
            active: self.active,
            path: &tab.path,
            editor: &mut tab.editor,
            scroll_top: &mut tab.scroll_top,
            overlay: &self.overlay,
            connected,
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
        match self.overlay {
            Overlay::Menu(_) => self.menu_key(press),
            Overlay::Picker(_) => self.picker_key(press),
            Overlay::None => {
                let request = self.tab_mut().editor.key(press);
                self.after_editor(request)
            }
        }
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
        match &mut self.overlay {
            Overlay::Picker(picker) => {
                picker
                    .query
                    .extend(text.chars().filter(|c| !c.is_control()));
                self.picker_changed();
            }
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

    /// Take in what has arrived since the last call: edits from other
    /// writers, for every open note, and search results.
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
            Command::FindNote => self.open_picker(PickerKind::Notes),
            Command::SearchNotes => self.open_picker(PickerKind::Search),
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
        let waker = self.options.waker.clone();
        let watcher = self.session.watch(&note, move || waker());
        Tab {
            path: note.path(),
            editor,
            scroll_top: 0,
            note,
            watcher,
            told_removed: false,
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
            None => match self.session.open(&path) {
                Ok((note, created)) => {
                    let mut tab = self.new_tab(note);
                    if created {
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
        let notes = match self.session.list() {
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

    // ---- pickers ---------------------------------------------------------

    fn open_picker(&mut self, kind: PickerKind) {
        let source = match kind {
            PickerKind::Search => Vec::new(),
            PickerKind::Commands => COMMANDS
                .iter()
                .map(|info| Item::new(info.name, info.keys, Action::Run(info.command)))
                .collect(),
            PickerKind::Notes => match self.session.list() {
                Ok(notes) => notes
                    .into_iter()
                    .map(|note| {
                        let path = note.path.to_string();
                        Item::new(path.clone(), "", Action::Open { path, at: None })
                    })
                    .collect(),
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
        let Overlay::Picker(picker) = std::mem::replace(&mut self.overlay, Overlay::None) else {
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
