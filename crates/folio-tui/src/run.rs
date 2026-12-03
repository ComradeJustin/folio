//! Runs the terminal frontend: reads input and writes frames. The workspace
//! handles everything between input and frames. Main types: [`Event`],
//! [`Wakes`] and [`Options`].

use std::{
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use crossterm::event::{Event as Input, MouseButton, MouseEvent, MouseEventKind};
use folio_app::{Flow, Overlay, Workspace};
use folio_editor::parse_keys;
use folio_typst::Renderer;

use crate::{
    colour::Depth,
    keys::{self, Keyboard},
    paint::Painter,
    pictures::Graphics,
    screen::{Screen, Target},
    terminal,
};

/// An event that wakes the main loop.
pub enum Event {
    /// Terminal input: a key, a mouse event, a paste or a resize.
    Input(Input),
    /// Workspace update: an edit from another writer, search results or a
    /// typeset picture.
    Wake,
    /// Request to end the program: the terminal is gone or the system sends a
    /// stop signal.
    Quit,
}

/// The sender of loop events and the receiver of the loop.
pub struct Wakes {
    pub events: Sender<Event>,
    pub woken: Receiver<Event>,
    /// True if a wake is queued: simultaneous updates send one wake only.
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

    /// Returns a closure that wakes the loop from another thread.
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

/// Options for the terminal frontend.
pub struct Options {
    /// Keys to type when the screen opens, in Vim notation.
    pub keys: String,
    /// Picture method that the user sets. `None` means a terminal query.
    pub graphics: Option<Graphics>,
    /// Colour depth that the user sets, if any.
    pub depth: Option<Depth>,
    /// Cell size in pixels that the user sets, if any.
    pub cell: Option<(usize, usize)>,
}

/// A click on note text: time, text position, screen cell and count of quick
/// successive clicks.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Click {
    when: Instant,
    pos: usize,
    cell: (usize, usize),
    count: u32,
}

impl Click {
    /// Returns the click for a press after `last`. A press within 450 ms on the
    /// same cell counts up to three and keeps the first position.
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
    /// Terminal replies to the startup query, with the cell size.
    answers: terminal::Answers,
    options: Options,
    /// Text position and cell of the held left-button press, the start of a
    /// drag selection.
    pressed: Option<(usize, (usize, usize))>,
    /// True if the pointer left the press cell: a press without a move is a
    /// click.
    dragging: bool,
    /// The last click on the text.
    clicked: Option<Click>,
}

/// Shows the workspace in the terminal and runs until the user quits. Restores
/// the terminal state on every exit path.
pub fn run(workspace: Workspace, wakes: Wakes, options: Options) -> anyhow::Result<Workspace> {
    terminal::mind_panics();
    if let Err(error) = terminal::take() {
        workspace.shutdown()?;
        return Err(error.into());
    }
    let ran = run_taken(workspace, wakes, options);
    terminal::give_back();
    ran
}

fn run_taken(workspace: Workspace, wakes: Wakes, options: Options) -> anyhow::Result<Workspace> {
    // Skip the terminal query only on Windows with graphics and cell size set:
    // the console handles key encoding.
    let said = options.graphics.is_some() && options.cell.is_some() && cfg!(windows);
    let answers = match said {
        true => terminal::Answers::default(),
        // Wait up to two seconds for a remote terminal: a late reply is read as
        // keys.
        false => terminal::ask(Duration::from_secs(2)),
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

    // The renderer typesets on a separate thread and wakes the loop when a
    // picture is ready.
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

    // A system stop signal sends `Event::Quit`, so the loop restores the
    // terminal before exit.
    let events = app.wakes.events.clone();
    terminal::when_told_to_end(app.workspace.session().runtime(), move || {
        let _ = events.send(Event::Quit);
    });
    // The Crossterm read blocks, so it runs on a separate thread and leaves the
    // event loop free to draw.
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

    let mut quit = false;
    for press in parse_keys(&std::mem::take(&mut app.options.keys)) {
        quit |= app.workspace.key(press) == Flow::Quit;
    }
    while !quit {
        app.refresh();
        if let Err(error) = app.draw() {
            app.workspace.shutdown()?;
            return Err(error.into());
        }
        // Drain queued events so a paste needs only one redraw.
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

pub fn no_terminal_pane(workspace: &mut Workspace) {
    if workspace.close_terminal() {
        let editor = &mut workspace.tab_mut().editor;
        editor.set_message("This is a terminal already");
    }
}

impl App {
    /// Sets the cell size in pixels from the options, else the system, else the
    /// terminal reply, else the default.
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

    /// Handles one loop event and returns true to quit.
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
            // A paste arrives whole and goes in as text, to the command line or
            // the note.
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
            // Apply updates that arrived without focus when the terminal
            // regains focus.
            Input::FocusGained => {
                self.workspace.pump();
                Flow::Continue
            }
            // A terminal without focus holds no button down.
            Input::FocusLost => {
                self.pressed = None;
                Flow::Continue
            }
            Input::Mouse(mouse) => self.mouse(mouse),
        }
    }

    /// Updates the screen state to match the workspace before a frame.
    fn refresh(&mut self) {
        no_terminal_pane(&mut self.workspace);
        // On a vault change, drop the old vault's pictures and render from the
        // new vault's files.
        if self.workspace.take_vault_changed() {
            let wake = self.wakes.waker();
            let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
            self.screen.new_vault(renderer);
            (self.pressed, self.clicked) = (None, None);
        }
        if let Some(scroll) = self.workspace.take_scroll() {
            self.screen.scroll(scroll);
        }
        self.screen
            .set_fetching(self.workspace.settings().fetch_packages);
        if let Some(export) = self.workspace.take_export() {
            self.screen.export(export);
        }
    }

    /// Lays out a frame and writes only the parts that the terminal does not
    /// show.
    fn draw(&mut self) -> std::io::Result<()> {
        self.screen
            .layout(&mut self.workspace.view_for_width(self.screen.picker_columns()));
        let frame = self.painter.frame(&mut self.screen);
        let mut out = std::io::stdout().lock();
        out.write_all(frame.as_bytes())?;
        out.flush()
    }

    /// Returns the target at `x`, `y`. Focuses the clicked pane before the hit
    /// test.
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
        self.screen
            .layout(&mut self.workspace.view_for_width(self.screen.picker_columns()));
        under(self).filter(|found| *found != Target::OtherPane)
    }

    fn mouse(&mut self, mouse: MouseEvent) -> Flow {
        let (x, y) = (mouse.column as usize, mouse.row as usize);
        let shift = mouse
            .modifiers
            .contains(crossterm::event::KeyModifiers::SHIFT);
        match mouse.kind {
            MouseEventKind::Up(MouseButton::Left) => self.pressed = None,
            // A drag selects only after the pointer leaves the press cell.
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
            // The right button opens spelling suggestions on a misspelled word,
            // else the command menu.
            MouseEventKind::Down(MouseButton::Right) => {
                let hit = self.pressed_on(x, y);
                self.pressed = None;
                self.workspace.context_click(match hit {
                    Some(Target::Text(pos)) => Some(pos),
                    _ => None,
                });
            }
            // One wheel notch scrolls three rows.
            MouseEventKind::ScrollUp => self.wheel(x, -3),
            MouseEventKind::ScrollDown => self.wheel(x, 3),
            _ => {}
        }
        Flow::Continue
    }

    fn left_pressed(&mut self, x: usize, y: usize, shift: bool) -> Flow {
        let overlay_open = !matches!(self.workspace.overlay(), Overlay::None);
        let hit = self.pressed_on(x, y);
        // Quick successive clicks on one place count up: two select a word,
        // three a line.
        let mut click = None;
        self.pressed = None;
        if let (Some(Target::Text(pos)), false) = (&hit, overlay_open) {
            let this = Click::after(self.clicked, *pos, (x, y));
            self.clicked = Some(this);
            (self.pressed, self.dragging) = (Some((this.pos, (x, y))), false);
            click = Some(this);
        }
        // A click on a target acts on it, and a click outside an open list or
        // menu closes it.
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
            // An open list takes every click, so `None` here means a click
            // outside it.
            None => workspace.click(None),
            Some(Target::Text(pos)) => match click {
                // Select the word or line under the first click of the series.
                Some(click) if click.count > 1 => workspace.click_again(click.pos, click.count),
                // Shift-click selects from the cursor to the click.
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

    /// Scrolls the element under the pointer: an open list, the side panel, the
    /// conversation or the note. A list moves its selection too, to keep it at
    /// the same screen position.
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
            // Scroll the other pane without focus: keys stay in the current
            // pane.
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
        // The first click shows the line as written, so the pointer is over
        // another character.
        let second = Click::after(Some(first), 14, (20, 5));
        assert_eq!((second.pos, second.count), (10, 2));
        let third = Click::after(Some(second), 14, (20, 5));
        assert_eq!((third.pos, third.count), (10, 3));
        let fourth = Click::after(Some(third), 14, (20, 5));
        assert_eq!((fourth.pos, fourth.count), (14, 1));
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
