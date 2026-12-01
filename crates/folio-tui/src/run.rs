//! The terminal as a frontend: input in, frames out. Everything in between
//! is the workspace.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use crossterm::event::{Event as Input, MouseButton, MouseEvent, MouseEventKind};
use folio_app::{Flow, Overlay, Workspace, attach};
use folio_editor::{Clipboard, parse_keys};
use folio_typst::Renderer;

use crate::{
    colour::Depth,
    keys::{self, Keyboard},
    paint::Painter,
    pictures::Graphics,
    screen::{Screen, Target},
    terminal,
};

/// What the loop is woken by.
pub enum Event {
    /// Something from the terminal: a key, the mouse, a paste, a new size.
    Input(Input),
    /// Something arrived for the workspace: an edit from another writer,
    /// search results, a picture that has been typeset.
    Wake,
    /// The program is to end: the terminal has gone, or the system says so.
    Quit,
}

/// What wakes the loop, and what the loop is woken through.
pub struct Wakes {
    pub events: Sender<Event>,
    pub woken: Receiver<Event>,
    /// Whether a wake is already on its way, so that a hundred things
    /// arriving at once are one wake and not a hundred.
    pending: Arc<AtomicBool>,
}

impl Wakes {
    pub fn new() -> Wakes {
        let (events, woken) = channel();
        Wakes {
            events,
            woken,
            pending: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Something that wakes the loop from another thread.
    pub fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let (events, pending) = (self.events.clone(), self.pending.clone());
        Arc::new(move || {
            if !pending.swap(true, Ordering::SeqCst) {
                let _ = events.send(Event::Wake);
            }
        })
    }
}

impl Default for Wakes {
    fn default() -> Self {
        Wakes::new()
    }
}

/// How the terminal is to be used.
pub struct Options {
    /// Keys to type as soon as the screen is up, in Vim notation.
    pub keys: String,
    /// How pictures are shown, if that was said; asked of the terminal if
    /// it was not.
    pub graphics: Option<Graphics>,
    /// How many colours there are, if that was said.
    pub depth: Option<Depth>,
    /// How many pixels a cell is, if that was said.
    pub cell: Option<(usize, usize)>,
}

/// The system clipboard, for the editor of a note to yank to and paste
/// from. A picture on it is pasted as a link to a copy saved in the vault.
/// (Where there is no clipboard to be had, as on a machine reached over a
/// network, the editor keeps what is yanked to itself.)
pub fn system_clipboard(root: &Path, note: &str) -> Option<Box<dyn Clipboard>> {
    struct System {
        clipboard: arboard::Clipboard,
        root: PathBuf,
        note: String,
    }
    impl Clipboard for System {
        fn get(&mut self) -> Option<String> {
            if let Ok(text) = self.clipboard.get_text()
                && !text.is_empty()
            {
                return Some(text);
            }
            let image = self.clipboard.get_image().ok()?;
            let (width, height) = (image.width as u32, image.height as u32);
            let saved = attach::save_pixels(&self.root, width, height, &image.bytes).ok()?;
            Some(attach::image_link(&self.note, &saved, ""))
        }
        fn set(&mut self, text: &str) {
            let _ = self.clipboard.set_text(text.to_owned());
        }
    }
    let clipboard = arboard::Clipboard::new().ok()?;
    Some(Box::new(System {
        clipboard,
        root: root.to_path_buf(),
        note: note.to_owned(),
    }))
}

/// A click on the note's text: when it was, where in the text and where on
/// the screen, and how many there have been in quick succession.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Click {
    when: Instant,
    pos: usize,
    cell: (usize, usize),
    count: u32,
}

impl Click {
    /// The click that a press is, coming after the last one. One soon
    /// after another on the same cell counts up: the second selects a
    /// word, the third a line. Such a click is on what the first of them
    /// was on: the first moves the cursor to its line, which is then shown
    /// as written, and what is under the pointer after that may not be
    /// what was pointed at.
    fn after(last: Option<Click>, pos: usize, cell: (usize, usize)) -> Click {
        let quick =
            |last: &Click| last.when.elapsed() < Duration::from_millis(450) && last.cell == cell;
        match last.filter(quick) {
            Some(last) if last.count < 3 => Click {
                when: Instant::now(),
                count: last.count + 1,
                ..last
            },
            _ => Click {
                when: Instant::now(),
                pos,
                cell,
                count: 1,
            },
        }
    }
}

struct App {
    workspace: Workspace,
    screen: Screen,
    painter: Painter,
    keyboard: Keyboard,
    wakes: Wakes,
    /// What the terminal said of the size of a cell, when it was asked.
    answers: terminal::Answers,
    options: Options,
    /// Where in the text the left button went down, while it is still
    /// down, and on which cell: moving the mouse from there selects.
    pressed: Option<(usize, (usize, usize))>,
    /// Whether the pointer has since gone to another cell: a press that
    /// has not moved is a click, and not the start of a selection.
    dragging: bool,
    /// The last click on the text.
    clicked: Option<Click>,
}

/// Show the workspace in the terminal and run until it is quit. The
/// terminal is given back as it was found, however this ends.
pub fn run(workspace: Workspace, wakes: Wakes, options: Options) -> anyhow::Result<Workspace> {
    terminal::mind_panics();
    terminal::take()?;
    let ran = run_taken(workspace, wakes, options);
    terminal::give_back();
    ran
}

fn run_taken(workspace: Workspace, wakes: Wakes, options: Options) -> anyhow::Result<Workspace> {
    // What the terminal can do is asked of it, unless everything that
    // would be asked has been said. (How keys are sent is asked too,
    // except on Windows, whose console hands them over itself.)
    let said = options.graphics.is_some() && options.cell.is_some() && cfg!(windows);
    let answers = match said {
        true => terminal::Answers::default(),
        false => terminal::ask(Duration::from_millis(800)),
    };
    let keyboard = terminal::keyboard(&answers);
    let depth = options
        .depth
        .unwrap_or_else(|| Depth::detect(|name| std::env::var(name).ok(), cfg!(windows)));
    let graphics = options.graphics.unwrap_or_else(|| answers.graphics());
    if graphics == Graphics::Kitty {
        terminal::keeps_pictures();
    }
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let (cols, rows) = (cols as usize, rows as usize);

    // Typesetting happens on a thread of its own, which wakes the loop
    // when a picture is ready to be shown.
    let wake = wakes.waker();
    let renderer = Renderer::new(Some(workspace.session().root()), move || wake());
    let mut screen = Screen::new(renderer, cols, rows, graphics, terminal::USUAL_CELL);
    screen.set_depth(depth);
    let mut app = App {
        screen,
        painter: Painter::new(depth),
        workspace,
        keyboard,
        answers,
        options,
        pressed: None,
        dragging: false,
        clicked: None,
        wakes,
    };
    app.measure(cols, rows);

    // The system says when the program is to end by another way than its
    // own keys: the terminal is given back first.
    watch_for_the_end(&app.workspace, app.wakes.events.clone());
    // Reading the terminal waits for as long as nothing is typed, so it
    // is done on a thread of its own.
    let events = app.wakes.events.clone();
    std::thread::spawn(move || {
        loop {
            let sent = match crossterm::event::read() {
                Ok(input) => events.send(Event::Input(input)),
                Err(_) => events.send(Event::Quit),
            };
            if sent.is_err() {
                break;
            }
        }
    });

    // Scripted keys take the same path as typed ones.
    let mut quit = false;
    for press in parse_keys(&std::mem::take(&mut app.options.keys)) {
        quit |= app.workspace.key(press) == Flow::Quit;
    }
    while !quit {
        app.refresh();
        app.draw()?;
        // Whatever has arrived by now is taken in before the next frame:
        // a paste of a thousand characters is drawn once.
        let Ok(first) = app.wakes.woken.recv() else {
            break;
        };
        quit = app.event(first);
        while let Ok(next) = app.wakes.woken.try_recv() {
            quit |= app.event(next);
        }
    }
    Ok(app.workspace)
}

/// The workspace can open a terminal in a pane of its window. Here there
/// is no window, and whoever asks for one is in a terminal already: a
/// shell that was started for one is ended, and the status line says so.
pub fn no_terminal_pane(workspace: &mut Workspace) {
    if workspace.close_terminal() {
        let editor = &mut workspace.tab_mut().editor;
        editor.set_message("This is a terminal already");
    }
}

/// Have the system's ways of ending a program end this one by its own
/// way out: a terminal that is closed, a system that is shutting down.
fn watch_for_the_end(workspace: &Workspace, events: Sender<Event>) {
    let runtime = workspace.session().runtime();
    #[cfg(unix)]
    runtime.spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let kinds = [
            SignalKind::terminate(),
            SignalKind::hangup(),
            SignalKind::interrupt(),
            SignalKind::quit(),
        ];
        let (told, mut any) = tokio::sync::mpsc::channel::<()>(1);
        for kind in kinds {
            let (Ok(mut said), told) = (signal(kind), told.clone()) else {
                continue;
            };
            tokio::spawn(async move {
                said.recv().await;
                let _ = told.send(()).await;
            });
        }
        drop(told);
        if any.recv().await.is_some() {
            let _ = events.send(Event::Quit);
        }
    });
    #[cfg(windows)]
    runtime.spawn(async move {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};
        let (Ok(mut broken), Ok(mut closed), Ok(mut logged_off), Ok(mut shut_down)) =
            (ctrl_break(), ctrl_close(), ctrl_logoff(), ctrl_shutdown())
        else {
            return;
        };
        tokio::select! {
            _ = broken.recv() => {}
            _ = closed.recv() => {}
            _ = logged_off.recv() => {}
            _ = shut_down.recv() => {}
        }
        let _ = events.send(Event::Quit);
    });
    #[cfg(not(any(unix, windows)))]
    runtime.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = events.send(Event::Quit);
        }
    });
}

impl App {
    /// Find out how many pixels a cell is, for pictures: as was said when
    /// the program was started; or as the system says; or as the terminal
    /// answered when it was asked; or, failing all of them, the usual.
    fn measure(&mut self, cols: usize, rows: usize) {
        let from_system = crossterm::terminal::window_size().ok().and_then(|size| {
            let cell = (
                size.width as usize / cols.max(1),
                size.height as usize / rows.max(1),
            );
            (cell.0 >= 2 && cell.1 >= 4).then_some(cell)
        });
        let cell = (self.options.cell)
            .or(from_system)
            .or(self.answers.cell_px(cols, rows))
            .unwrap_or(terminal::USUAL_CELL);
        self.screen.set_graphics(self.screen.graphics(), cell);
    }

    /// Take in one thing that woke the loop. Says whether to quit.
    fn event(&mut self, event: Event) -> bool {
        match event {
            Event::Quit => true,
            Event::Wake => {
                self.wakes.pending.store(false, Ordering::SeqCst);
                self.workspace.pump();
                false
            }
            Event::Input(input) => self.input(input) == Flow::Quit,
        }
    }

    fn input(&mut self, input: Input) -> Flow {
        match input {
            Input::Key(key) => match keys::press(&key, self.keyboard) {
                Some(press) => self.workspace.key(press),
                None => Flow::Continue,
            },
            // What is pasted arrives whole, and is put in as text: into
            // the line being typed, or the note.
            Input::Paste(text) => {
                self.workspace.text_input(&text);
                Flow::Continue
            }
            Input::Resize(cols, rows) => {
                let (cols, rows) = (cols as usize, rows as usize);
                self.screen.resize(cols, rows);
                self.measure(cols, rows);
                self.painter.forget();
                Flow::Continue
            }
            // What changed while the terminal was turned away from is
            // taken in when it is turned to again.
            Input::FocusGained => {
                self.workspace.pump();
                Flow::Continue
            }
            // A terminal that is no longer typed in holds no button down.
            Input::FocusLost => {
                self.pressed = None;
                Flow::Continue
            }
            Input::Mouse(mouse) => self.mouse(mouse),
        }
    }

    /// Bring what is around the workspace up to date with it, before a
    /// frame.
    fn refresh(&mut self) {
        no_terminal_pane(&mut self.workspace);
        // Another vault is being shown: what was kept for the last one is
        // let go, and pictures are made from the files of this one.
        if self.workspace.take_vault_changed() {
            let wake = self.wakes.waker();
            let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
            self.screen.new_vault(renderer);
            (self.pressed, self.clicked) = (None, None);
        }
        if let Some(scroll) = self.workspace.take_scroll() {
            self.screen.scroll(scroll);
        }
        // Typst packages are fetched, or not, as the settings now say.
        self.screen
            .set_fetching(self.workspace.settings().fetch_packages);
        // A PDF that was asked for is made by what typesets, off to one
        // side; the workspace is told when it is written.
        if let Some(export) = self.workspace.take_export() {
            self.screen.export(export);
        }
    }

    /// Lay out a frame and write what of it the terminal has not got.
    fn draw(&mut self) -> std::io::Result<()> {
        self.screen.layout(&mut self.workspace.view());
        let frame = self.painter.frame(&mut self.screen);
        let mut out = std::io::stdout().lock();
        out.write_all(frame.as_bytes())?;
        out.flush()
    }

    /// What is under the pointer, for a press of a button. A press in the
    /// pane that has not got the keys gives it them first: what is under
    /// the pointer is then found in that pane as it is in any that has
    /// them, and the press is a press on it.
    fn pressed_on(&mut self, x: usize, y: usize) -> Option<Target> {
        let under = |app: &App| {
            let rope = app.workspace.tab().editor.rope();
            app.screen.hit(x, y, rope)
        };
        let found = under(self);
        if found != Some(Target::OtherPane) {
            return found;
        }
        self.workspace.other_pane();
        self.screen.layout(&mut self.workspace.view());
        under(self).filter(|found| *found != Target::OtherPane)
    }

    fn mouse(&mut self, mouse: MouseEvent) -> Flow {
        let (x, y) = (mouse.column as usize, mouse.row as usize);
        let shift = mouse
            .modifiers
            .contains(crossterm::event::KeyModifiers::SHIFT);
        match mouse.kind {
            MouseEventKind::Up(MouseButton::Left) => self.pressed = None,
            // With the button down, the text from where it went down to
            // here is selected.
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((from, cell)) = self.pressed {
                    self.dragging |= cell != (x, y);
                    let rope = self.workspace.tab().editor.rope();
                    if let Some(to) = self.screen.hit_text(x, y, rope).filter(|_| self.dragging) {
                        self.workspace.drag(from, to);
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => return self.left_pressed(x, y, shift),
            // The other button: other spellings of a misspelled word, and
            // anywhere else the menu of everything there is to do.
            MouseEventKind::Down(MouseButton::Right) => {
                let hit = self.pressed_on(x, y);
                self.pressed = None;
                self.workspace.context_click(match hit {
                    Some(Target::Text(pos)) => Some(pos),
                    _ => None,
                });
            }
            // Three rows to a notch of the wheel.
            MouseEventKind::ScrollUp => self.wheel(x, -3),
            MouseEventKind::ScrollDown => self.wheel(x, 3),
            _ => {}
        }
        Flow::Continue
    }

    fn left_pressed(&mut self, x: usize, y: usize, shift: bool) -> Flow {
        let overlay_open = !matches!(self.workspace.overlay(), Overlay::None);
        let hit = self.pressed_on(x, y);
        // Clicks in quick succession on one place count up: the second
        // selects a word, the third a line.
        let mut click = None;
        self.pressed = None;
        if let (Some(Target::Text(pos)), false) = (&hit, overlay_open) {
            let this = Click::after(self.clicked, *pos, (x, y));
            self.clicked = Some(this);
            (self.pressed, self.dragging) = (Some((this.pos, (x, y))), false);
            click = Some(this);
        }
        // A click on something does that thing; a click away from a menu
        // or list that is up puts it away.
        if !overlay_open && hit.is_none() {
            return Flow::Continue;
        }
        let workspace = &mut self.workspace;
        match hit {
            Some(Target::Row(row)) => return workspace.picker_click(row, None),
            Some(Target::RowButton(row, button)) => {
                return workspace.picker_click(row, Some(button));
            }
            Some(Target::MenuEntry(entry)) => return workspace.menu_click(entry),
            Some(Target::Setting(row)) => return workspace.settings_click(row, None),
            Some(Target::SettingPart(row, part)) => {
                return workspace.settings_click(row, Some(part));
            }
            Some(Target::Inside | Target::OtherPane) => {}
            // (A list that is up has every click, so what is under it is
            // not found: this is a click away.)
            None => workspace.click(None),
            Some(Target::Text(pos)) => match click {
                // (The word, or the line, that the first of the clicks was
                // on.)
                Some(click) if click.count > 1 => workspace.click_again(click.pos, click.count),
                // With Shift, from the cursor to the click.
                _ if shift => workspace.drag(workspace.tab().editor.cursor(), pos),
                _ => workspace.click(Some(pos)),
            },
            Some(Target::Checkbox(pos)) => workspace.toggle_checkbox_at(pos),
            Some(Target::Heading(line)) => workspace.goto_line(line),
            Some(Target::Note(path)) => workspace.open_path(&path, None),
            Some(Target::Folder(folder)) => workspace.toggle_folder(&folder),
            Some(Target::Agent) => workspace.focus_agent(true),
            Some(Target::AgentChoice(choice)) => workspace.agent_choice(choice),
            Some(Target::Label(label)) => workspace.find_by_label(&label),
            Some(Target::Command(command)) => return workspace.run_command(command),
            Some(Target::Menu) => workspace.open_menu(),
            Some(Target::Tab(tab)) => workspace.show_tab(tab),
        }
        Flow::Continue
    }

    /// The wheel moves what the pointer is over: a list that is up, the
    /// side panel, the conversation, the note. (A list moves under the
    /// pointer and what is selected with it, so that the selection stays
    /// where it was on the screen.)
    fn wheel(&mut self, x: usize, rows: isize) {
        match self.workspace.overlay() {
            Overlay::Picker(_) => {
                self.screen.scroll_list(rows);
                self.workspace.picker_scroll(rows);
            }
            Overlay::Settings(_) => {
                self.screen.scroll_list(rows);
                self.workspace.settings_scroll(rows);
            }
            Overlay::Menu(_) | Overlay::Input(_) => {}
            Overlay::None if self.screen.over_side(x) => self.screen.scroll_side(rows),
            Overlay::None if self.screen.over_agent(x) => self.screen.scroll_agent(rows),
            // (The keys stay in the pane they are in.)
            Overlay::None if self.screen.over_other(x) => {
                self.screen.scroll_other(&mut self.workspace.view(), rows);
            }
            Overlay::None => self.screen.scroll_by(&mut self.workspace.view(), rows),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_on_one_cell_count_up_and_are_on_what_the_first_was_on() {
        let first = Click::after(None, 10, (20, 5));
        assert_eq!((first.pos, first.count), (10, 1));
        // The line has been shown as written since, so that another
        // character is under the pointer.
        let second = Click::after(Some(first), 14, (20, 5));
        assert_eq!((second.pos, second.count), (10, 2));
        let third = Click::after(Some(second), 14, (20, 5));
        assert_eq!((third.pos, third.count), (10, 3));
        // A fourth starts again, where it is.
        let fourth = Click::after(Some(third), 14, (20, 5));
        assert_eq!((fourth.pos, fourth.count), (14, 1));
        // Another cell is a click of its own, and so is one long after.
        let away = Click::after(Some(first), 30, (21, 5));
        assert_eq!((away.pos, away.count), (30, 1));
        let long_ago = Click {
            when: Instant::now() - Duration::from_secs(2),
            ..first
        };
        let late = Click::after(Some(long_ago), 12, (20, 5));
        assert_eq!((late.pos, late.count), (12, 1));
    }

    #[test]
    fn many_things_arriving_at_once_wake_the_loop_once() {
        let wakes = Wakes::new();
        let wake = wakes.waker();
        (0..5).for_each(|_| wake());
        assert!(matches!(wakes.woken.try_recv(), Ok(Event::Wake)));
        assert!(wakes.woken.try_recv().is_err());
    }
}
