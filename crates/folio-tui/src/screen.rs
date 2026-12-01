//! Turning the workspace into a frame of cells: which lines are on screen
//! and how each is shown (rendered Markdown, or source on the line being
//! edited), where the cursor, selection and search matches fall, the row
//! of tabs, the status line and the side panel, and the menu or list on
//! top. It is what `folio-gui` lays out in pixels, laid out in cells.

use std::{sync::Arc, time::Duration};

use folio_app::{Beside, Command, Numbers, Overlay, View, markdown::Typeset, theme::Colours};
use folio_editor::{Mode, Rope, Scroll, line_end, line_start};
use folio_typst::{Look, MathSyntax, Outcome, Picture, Piece, Renderer};

use crate::{
    colour::{Depth, Rgb},
    grid::{Grid, Style},
    palette::Theme,
    pictures::{self, Canvases, Graphics, Placement},
};

mod around;
mod over;
mod pane;

use pane::{Pane, Shared, Showing};

/// Longest line before wrapping, in characters. Prose reads badly wider.
const MAX_COLUMNS: usize = 88;

/// The least room there is for a pane, where there are two: on a screen
/// with less than twice this for its note, only the pane with the keys is
/// shown.
const NARROWEST_PANE: usize = 24;

/// Most rows of what code printed that are shown under a block when the
/// output is not kept in the note.
const SHOWN_ROWS: usize = 16;

/// Most rows a picker lists at once.
const PICKER_ROWS: usize = 12;

/// The size math is typeset at, in points. Only its ratio to the pixels it
/// is drawn with matters.
const MATH_PT: f32 = 11.0;

/// The size math is set at where a pixel is half a cell: as small as can
/// still be read.
const BLOCK_FONT_PX: f32 = 10.0;

/// Cells of the screen: `left` and `top` are in it, `right` and `bottom`
/// just past it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl Rect {
    pub fn new(left: usize, top: usize, right: usize, bottom: usize) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn holds(&self, x: usize, y: usize) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    fn meets(&self, [left, top, right, bottom]: [usize; 4]) -> bool {
        left < self.right && right > self.left && top < self.bottom && bottom > self.top
    }
}

/// What a click landed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A position in the note's text.
    Text(usize),
    /// The checkbox of the task on the line that holds this position.
    Checkbox(usize),
    /// The pane that has not got the keys, where there are two: a click
    /// there gives it them.
    OtherPane,
    /// A heading in the side panel, by its line.
    Heading(usize),
    /// A note in the side panel.
    Note(String),
    /// A folder in the side panel, to open out or close up.
    Folder(String),
    /// The panel of the conversation with an agent: a click there gives it
    /// the keys.
    Agent,
    /// One of the answers an agent offers, by its place among them.
    AgentChoice(usize),
    /// A label in the side panel.
    Label(String),
    /// A button that does what a command does.
    Command(Command),
    /// The button that opens the menu of quick actions.
    Menu,
    /// A tab, by its place.
    Tab(usize),
    /// A row of the list that is up.
    Row(usize),
    /// A button on a row of the list: the row, and which of its buttons.
    RowButton(usize, usize),
    /// An entry of the menu of quick actions.
    MenuEntry(usize),
    /// Somewhere on a list or menu that does nothing in itself; a click
    /// there is not a click away from it.
    Inside,
    /// A row of the list of settings.
    Setting(usize),
    /// A part of what changes a row of that list: the row, and which part.
    SettingPart(usize, usize),
}

/// What the terminal's cursor looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// On a character: Normal mode, and a selection.
    Block,
    /// Before a character: where what is typed goes.
    Bar,
    /// Under a character: what is typed takes its place.
    Underline,
}

/// Where the terminal's cursor is, and its shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub x: usize,
    pub y: usize,
    pub shape: Shape,
}

/// A frame of the workspace, laid out in cells.
pub struct Screen {
    theme: Theme,
    /// What the vault has said of the colours, which `theme` was made from.
    colours: Colours,
    cols: usize,
    rows: usize,
    /// How pictures are shown, and how many pixels a cell is for them:
    /// what the terminal says, or (with half blocks) one across and two
    /// down.
    graphics: Graphics,
    cell: (usize, usize),
    /// How many colours the terminal shows: what is behind a picture is
    /// made the colour the terminal will show beside it.
    depth: Depth,
    /// Typesets math and Typst, off to one side.
    renderer: Renderer,
    grid: Grid,
    cursor: Option<Cursor>,
    /// The pictures of the frame, for a terminal that is sent them apart
    /// from its cells; and those made, kept while they are shown.
    placements: Vec<Placement>,
    canvases: Canvases,
    /// Where pictures are not to show through: under a list, a menu, or
    /// what is being suggested.
    covers: Vec<Rect>,
    /// The note as the pane with the keys shows it: the only pane, unless
    /// the screen is split in two. While a frame is being laid out it is
    /// the pane being laid out, whichever that is.
    pane: Pane,
    /// The pane that has not got the keys, where the screen is split in
    /// two and has room for both.
    other: Option<Pane>,
    /// Whether the pane with the keys was the right-hand one when a frame
    /// was last laid out, if there were two.
    keys_right: Option<bool>,
    /// A change of view asked for by a command, applied at the next
    /// layout; and how many rows a command or the wheel has asked the view
    /// to move by.
    pending_scroll: Option<Scroll>,
    pending_rows: isize,
    numbers: Numbers,
    /// The language of the code running in the note, if any is.
    running: Option<String>,
    /// How many words the note has, for the note and revision counted.
    counted: Option<(String, u64, usize)>,
    // Where things are, as of the last layout.
    tab_rows: usize,
    side_width: usize,
    agent_left: usize,
    agent_width: usize,
    body_top: usize,
    body_rows: usize,
    /// How far down the side panel is scrolled, and how far back the
    /// conversation with an agent.
    side_scroll: usize,
    agent_scroll: usize,
    /// Which conversation was last laid out: another is shown from its
    /// end.
    agent_shown: Option<u64>,
    /// The first row shown of a list that is up, and of the settings.
    list_first: usize,
    page_first: usize,
    /// What can be clicked outside the note's text. Later ones are on top.
    targets: Vec<(Rect, Target)>,
    /// What can be clicked on the menu or list that is up, and the frame
    /// of it: a click inside the frame is not a click away.
    overlay_targets: Vec<(Rect, Target)>,
    overlay_frame: Option<Rect>,
}

impl Screen {
    pub fn new(
        renderer: Renderer,
        cols: usize,
        rows: usize,
        graphics: Graphics,
        cell: (usize, usize),
    ) -> Screen {
        let theme = Theme::dark();
        let blank = Style::new(theme.text, theme.background);
        let mut screen = Screen {
            theme,
            colours: Colours::default(),
            cols: 0,
            rows: 0,
            graphics,
            cell: (1, 2),
            depth: Depth::True,
            renderer,
            grid: Grid::new(0, 0, blank),
            cursor: None,
            placements: Vec::new(),
            canvases: Canvases::default(),
            covers: Vec::new(),
            pane: Pane::default(),
            other: None,
            keys_right: None,
            pending_scroll: None,
            pending_rows: 0,
            numbers: Numbers::Off,
            running: None,
            counted: None,
            tab_rows: 0,
            side_width: 0,
            agent_left: 0,
            agent_width: 0,
            body_top: 0,
            body_rows: 1,
            side_scroll: 0,
            agent_scroll: 0,
            agent_shown: None,
            list_first: 0,
            page_first: 0,
            targets: Vec::new(),
            overlay_targets: Vec::new(),
            overlay_frame: None,
        };
        screen.resize(cols, rows);
        screen.set_graphics(graphics, cell);
        screen
    }

    /// The terminal is another size.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols.max(1), rows.max(1));
    }

    /// Say how pictures are shown, and how many pixels a cell is.
    pub fn set_graphics(&mut self, graphics: Graphics, cell: (usize, usize)) {
        let cell = match graphics {
            // Half a cell is a pixel.
            Graphics::Blocks => (1, 2),
            _ => (cell.0.clamp(2, 64), cell.1.clamp(4, 128)),
        };
        if (self.graphics, self.cell) != (graphics, cell) {
            self.canvases.clear();
        }
        (self.graphics, self.cell) = (graphics, cell);
    }

    pub fn graphics(&self) -> Graphics {
        self.graphics
    }

    /// Say how many colours the terminal shows.
    pub fn set_depth(&mut self, depth: Depth) {
        if self.depth != depth {
            self.canvases.clear();
        }
        self.depth = depth;
    }

    /// How many pixels a cell is taken to be, across and down.
    pub fn cell(&self) -> (usize, usize) {
        self.cell
    }

    /// The frame laid out by the last call to [`Screen::layout`].
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn cursor(&self) -> Option<Cursor> {
        self.cursor
    }

    /// The pictures of the frame, where they are not cells of the grid:
    /// those a terminal is sent by the kitty protocol, or as sixels.
    pub fn placements(&self) -> &[Placement] {
        &self.placements
    }

    /// The pictures let go since this was last asked, by their numbers.
    pub fn take_dropped(&mut self) -> Vec<u32> {
        self.canvases.take_dropped()
    }

    /// Whether the colours are dark on light.
    pub fn is_light(&self) -> bool {
        let Rgb(red, green, blue) = self.theme.background;
        (red as u32 * 299 + green as u32 * 587 + blue as u32 * 114) / 1000 > 140
    }

    /// Ask for the view to move at the next layout.
    pub fn scroll(&mut self, scroll: Scroll) {
        match scroll {
            // By so many rows, as the wheel does it; and as with the
            // wheel, what is asked for twice before a frame is drawn is
            // gone twice as far.
            Scroll::Lines(delta) => self.pending_rows += delta,
            _ => self.pending_scroll = Some(scroll),
        }
    }

    /// Another vault is to be shown: what was kept for the last one is let
    /// go, and pictures are made by a renderer that looks for files in
    /// this one.
    pub fn new_vault(&mut self, renderer: Renderer) {
        self.renderer = renderer;
        self.pane = Pane::default();
        self.other = None;
        self.counted = None;
        self.canvases.clear();
        (self.side_scroll, self.agent_scroll, self.agent_shown) = (0, 0, None);
    }

    /// Say whether a Typst package that is not on the machine is fetched,
    /// as the settings have it.
    pub fn set_fetching(&self, on: bool) {
        self.renderer.set_fetching(on);
    }

    /// Have the PDF of a Typst note made, off to one side: the workspace
    /// that asked for it is told when the file is written, or why not.
    pub fn export(&self, export: folio_app::Export) {
        let (path, text, file) = (
            export.path.clone(),
            export.text.clone(),
            export.file.clone(),
        );
        self.renderer
            .export(&path, text, file, move |written| export.done(written));
    }

    /// Wait for everything asked of the renderer so far, for a frame that
    /// must be complete.
    pub fn wait_for_pictures(&self, limit: Duration) {
        self.renderer.wait_idle(limit);
    }

    /// Goes up each time the renderer has made something new to show.
    pub fn pictures_made(&self) -> u64 {
        self.renderer.generation()
    }

    /// Lay out a frame with every picture it calls for in place, waiting
    /// for them to be made. For frames drawn once.
    pub fn layout_complete(&mut self, view: &mut View<'_>) {
        let mut seen = None;
        // A picture arriving can call for another (one that is too wide is
        // asked for again, to fit), so go round until nothing new comes.
        for _ in 0..12 {
            self.layout(view);
            self.wait_for_pictures(Duration::from_secs(60));
            let made = self.pictures_made();
            if seen == Some(made) {
                break;
            }
            seen = Some(made);
        }
    }

    /// The colour of text, and what is behind it, where nothing says
    /// otherwise.
    fn plain(&self) -> Style {
        Style::new(self.theme.text, self.theme.background)
    }

    /// The size text is taken to be, in the pixels pictures are made in:
    /// math is set to sit in a line of it.
    fn font_px(&self) -> f32 {
        match self.graphics {
            Graphics::Blocks => BLOCK_FONT_PX,
            _ => (self.cell.0 as f32 / 0.6).min(self.cell.1 as f32 * 0.8),
        }
    }

    /// How far below the top of its cell the baseline of text is, in
    /// pixels: math in a line is set on it.
    fn text_base(&self) -> i64 {
        (self.cell.1 as f32 * 0.78).round() as i64
    }

    /// How typeset pieces should look to sit well in the text.
    fn look(&self) -> Look {
        let Rgb(red, green, blue) = self.theme.text;
        Look::new([red, green, blue], MATH_PT, self.font_px() / MATH_PT)
    }

    /// How wide the text of the pane being laid out is, in pixels.
    fn text_px(&self) -> f32 {
        (self.pane.text_width * self.cell.0) as f32
    }

    /// What to ask the renderer for, for a piece of the note being shown.
    fn piece(&self, typeset: &Typeset) -> Piece {
        let per_pt = self.look().pixels_per_pt();
        match typeset {
            Typeset::Math(source) => Piece::Math {
                source: source.clone(),
                syntax: self.pane.math,
                display: false,
            },
            Typeset::Display(source) => Piece::Math {
                source: source.clone(),
                syntax: self.pane.math,
                display: true,
            },
            Typeset::Typst(source) => Piece::Markup {
                source: source.clone(),
                // As wide as the column of text.
                width_pt: (self.text_px() / per_pt).floor().max(40.0) as u32,
                folder: self.pane.folder.clone(),
            },
            Typeset::Image(path) => {
                // No taller than most of the screen.
                let tallest = (self.body_rows * self.cell.1) as f32 * 0.8;
                Piece::Image {
                    path: path.clone(),
                    folder: self.pane.folder.clone(),
                    // One of its pixels to one of the screen's.
                    scale: (1000.0 / per_pt).round() as u32,
                    widest_pt: (self.text_px() / per_pt).floor().max(8.0) as u32,
                    tallest_pt: (tallest / per_pt).floor().max(8.0) as u32,
                }
            }
        }
    }

    /// The picture of a piece, if it has been made and can be shown.
    fn picture_of(&self, typeset: &Typeset) -> Option<Arc<Picture>> {
        match (self.graphics, typeset) {
            (Graphics::None, _) => return None,
            // With two pixels to a cell, math that sat in a line would
            // make the line five or six rows tall: it is left as written.
            (Graphics::Blocks, Typeset::Math(_)) => return None,
            _ => {}
        }
        let picture = match self.renderer.piece(&self.piece(typeset), &self.look())? {
            Outcome::Picture(picture) => picture,
            Outcome::Failed(_) | Outcome::Fetching(_) => return None,
        };
        // (Math made smaller to fit could not be read with half blocks:
        // there it is shown as written instead.)
        let math = matches!(typeset, Typeset::Math(_) | Typeset::Display(_));
        let wide = picture.width as f32 > self.text_px();
        match (math && wide, self.graphics) {
            (true, Graphics::Blocks) => None,
            _ => Some(self.fitted(typeset, picture)),
        }
    }

    /// A picture of math no wider than the text. One that is wider is
    /// asked for again, to fit: all of a long formula is shown, smaller,
    /// rather than as much of it as there is room for. (Until that has
    /// been made, the wide one is shown as far as it goes.)
    fn fitted(&self, typeset: &Typeset, picture: Arc<Picture>) -> Arc<Picture> {
        let math = matches!(typeset, Typeset::Math(_) | Typeset::Display(_));
        if !math || picture.width as f32 <= self.text_px() {
            return picture;
        }
        let within = Piece::Within {
            piece: Box::new(self.piece(typeset)),
            widest_pt: self.widest_pt(),
        };
        match self.renderer.piece(&within, &self.look()) {
            Some(Outcome::Picture(fitted)) => fitted,
            _ => picture,
        }
    }

    /// How wide a piece that is fitted to the text may be, in points: in
    /// steps, so that a terminal being made wider or narrower does not ask
    /// for every long formula again at each cell of the way.
    fn widest_pt(&self) -> u32 {
        let points = self.text_px() / self.look().pixels_per_pt();
        (((points - 1.0) / 8.0).floor() * 8.0).max(16.0) as u32
    }

    /// Lay out a frame. Scrolls just enough to keep the cursor on screen.
    pub fn layout(&mut self, view: &mut View<'_>) {
        // The colours it is to be shown in.
        if self.colours != *view.theme {
            self.colours = view.theme.clone();
            self.theme = Theme::of(&self.colours);
            self.canvases.clear();
        }
        self.grid = Grid::new(self.cols, self.rows, self.plain());
        self.cursor = None;
        self.placements.clear();
        self.covers.clear();
        self.targets.clear();

        // A row of tabs where there are tabs to choose between, and the
        // status line along the foot.
        self.tab_rows = usize::from(view.tabs.len() > 1 && self.rows > 3);
        let status_rows = 1;
        self.side_width = match view.panel {
            Some(_) if self.cols >= 40 => 30.min(self.cols * 2 / 5),
            _ => 0,
        };

        // The conversation with an agent has the right-hand side of the
        // screen, where there is room for it beside the note.
        let free = self.cols - self.side_width;
        self.agent_width = match view.agent {
            Some(_) if free >= 64 => (free * 2 / 5).clamp(34, 60),
            // A screen too narrow for both: while the conversation has the
            // keys, or is asking something, it has the room, so that what
            // is typed and what is asked can be seen. The note has it back
            // when the keys go back to the note.
            Some(talk) if talk.focused || talk.asking.is_some() => free,
            _ => 0,
        };
        self.agent_left = self.cols - self.agent_width;

        // Two panes share the note's room, where it is wide enough for
        // two. Where it is not, the pane with the keys has all of it, and
        // the other is out of sight until the keys go to it.
        let beside = free - self.agent_width;
        let two = view.other.is_some() && beside > 2 * NARROWEST_PANE;

        self.numbers = view.numbers;
        self.running = view.running.map(str::to_owned);
        self.body_top = self.tab_rows;
        self.body_rows = self.rows.saturating_sub(self.body_top + status_rows).max(1);

        let shared = Shared {
            rendered: view.rendered,
            spelling: view.spelling,
            covered: !matches!(view.overlay, Overlay::None),
            elsewhere: view.agent.is_some_and(|talk| talk.focused),
        };
        // Where text is being typed in the note, for whichever pane shows
        // that place: a word is not marked as misspelled while it is typed.
        let typing = (view.editor.mode() == Mode::Insert).then(|| view.editor.line_col());

        // The note's room: what the side panel and the conversation leave.
        let (from, to) = (self.side_width, self.cols - self.agent_width);
        // What is kept of each pane stays with its side of the screen when
        // the keys go from one to the other.
        let keys_right = (view.other.as_ref().filter(|_| two)).map(|other| other.left);
        if let (Some(was), Some(is), Some(other)) =
            (self.keys_right, keys_right, self.other.as_mut())
            && was != is
        {
            std::mem::swap(&mut self.pane, other);
        }
        self.keys_right = keys_right;
        match view.other.as_mut().filter(|_| two) {
            Some(other) => {
                // Halves, with a line between them.
                let middle = (from + to - 1) / 2;
                let (left, right) = ((from, middle), (middle + 1, to));
                let (mine, theirs) = match other.left {
                    true => (right, left),
                    false => (left, right),
                };
                // The pane without the keys has its turn first: for as
                // long as it takes, it is the pane being laid out.
                let mut pane = self.other.take().unwrap_or_default();
                (pane.left, pane.right) = theirs;
                std::mem::swap(&mut self.pane, &mut pane);
                let mut showing = Showing {
                    path: other.path,
                    typst_math: other.typst_math,
                    others: &other.others,
                    problems: other.problems,
                    outputs: other.outputs,
                    keys: false,
                    typing: None,
                };
                match &mut other.note {
                    Beside::Note(editor) => {
                        self.lay_pane(editor, other.scroll_top, showing, shared)
                    }
                    // The one note from its other place: the editor looks
                    // from there while this pane is laid out, and back.
                    Beside::Same(aside) => {
                        showing.typing = typing;
                        view.editor.swap_view(aside);
                        self.lay_pane(view.editor, other.scroll_top, showing, shared);
                        view.editor.swap_view(aside);
                    }
                }
                std::mem::swap(&mut self.pane, &mut pane);
                self.other = Some(pane);
                let line = Style::new(self.theme.panel_border, self.theme.background);
                for y in self.body_top..self.body_top + self.body_rows {
                    self.grid.set(middle, y, '\u{2502}', line);
                }
                (self.pane.left, self.pane.right) = mine;
            }
            None => {
                // One pane. If the other has just been closed, what was
                // kept of the one that is left is kept still: whichever
                // of them was at this place in this note.
                if let Some(other) = self.other.take() {
                    let here = |pane: &Pane| {
                        pane.lift_of == view.path && pane.top_line == *view.scroll_top
                    };
                    if !here(&self.pane) && here(&other) {
                        self.pane = other;
                    }
                }
                (self.pane.left, self.pane.right) = (from, to);
            }
        }
        let showing = Showing {
            path: view.path,
            typst_math: view.typst_math,
            others: &view.others,
            problems: view.problems,
            outputs: view.outputs,
            keys: true,
            typing: None,
        };
        self.lay_pane(view.editor, view.scroll_top, showing, shared);

        let editor = &*view.editor;
        let cursor_line = editor.line_col().0;
        let beside = view.other.as_ref().map(|other| other.tab);
        self.layout_tabs(&view.tabs, (view.active, beside));
        self.layout_side(
            view.panel,
            view.outline,
            view.labels,
            view.path,
            cursor_line,
        );
        self.layout_status(
            editor,
            view.path,
            view.problem,
            (view.connected, view.agent.is_some_and(|talk| talk.focused)),
        );
        self.layout_agent(view.agent);

        self.overlay_targets.clear();
        self.overlay_frame = None;
        // What is being suggested floats over the note; a menu or list is
        // over everything.
        let floats = matches!(view.overlay, Overlay::None) && editor.prompt().is_none();
        self.layout_completion(view.completion.filter(|_| floats));
        match view.overlay {
            Overlay::None => {}
            Overlay::Menu(menu) => self.layout_menu(menu),
            Overlay::Picker(picker) => self.layout_picker(picker),
            Overlay::Input(input) => self.layout_input(input),
            Overlay::Settings(page) => self.layout_settings(page),
        }

        // A picture that something is over is not shown at all: part of
        // one, cut by the corner of a list, would say little.
        let covers = std::mem::take(&mut self.covers);
        self.placements
            .retain(|placement| !covers.iter().any(|cover| cover.meets(placement.cells())));
        self.covers = covers;
        self.canvases.frame_done();
    }

    /// Put a picture on screen: over cells of the grid with half blocks,
    /// or kept to be sent to the terminal apart from them. `top` is the
    /// row of the screen its first row would be on, which may be off the
    /// top of it, and `clip` the rows it may be seen in.
    fn show_picture(&mut self, placement: Placement, top: isize, clip: (usize, usize)) {
        // The rows of it that are in sight.
        let first = (clip.0 as isize - top).max(0);
        let last = (clip.1 as isize - top).min(placement.canvas.rows as isize);
        if last <= first || placement.x + placement.canvas.cols > self.cols {
            return;
        }
        let placement = Placement {
            y: (top + first) as usize,
            rows: first as usize..last as usize,
            ..placement
        };
        match self.graphics {
            Graphics::Blocks => pictures::blocks(&mut self.grid, &placement),
            Graphics::Kitty | Graphics::Sixel => self.placements.push(placement),
            Graphics::None => {}
        }
    }

    // ---- what the pointer is over --------------------------------------

    /// What is at a cell of the screen. `rope` is the note's text.
    pub fn hit(&self, x: usize, y: usize, rope: &Rope) -> Option<Target> {
        let topmost = |targets: &[(Rect, Target)]| {
            let found = targets.iter().rev().find(|(rect, _)| rect.holds(x, y));
            found.map(|(_, target)| target.clone())
        };
        // A menu or list that is up is over everything else.
        // And has every click while it is up.
        if let Some(frame) = &self.overlay_frame {
            let inside = frame.holds(x, y).then_some(Target::Inside);
            return topmost(&self.overlay_targets).or(inside);
        }
        if let Some(target) = topmost(&self.targets) {
            return Some(target);
        }
        if x < self.side_width || y < self.body_top || y >= self.body_top + self.body_rows {
            return None;
        }
        // The pane that has not got the keys: a click there gives it them,
        // and what is under the pointer is found when it has them.
        if self.over_other(x) {
            return Some(Target::OtherPane);
        }
        if x < self.pane.left || x >= self.pane.right {
            return None;
        }
        let (line, column, checkbox) = self.pane.at(x, y, self.body_top)?;
        let line = line.min(rope.len_lines() - 1);
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        match checkbox {
            true => Some(Target::Checkbox(start)),
            false => Some(Target::Text(start.saturating_add(column).min(end))),
        }
    }

    /// The place in the note's text nearest a cell of the screen, for a
    /// selection being dragged: a cell outside the text counts as on its
    /// nearest edge.
    pub fn hit_text(&self, x: usize, y: usize, rope: &Rope) -> Option<usize> {
        let pane = &self.pane;
        let x = x.clamp(pane.body_left, pane.body_left + pane.text_width);
        let last_row = self.body_top + self.body_rows.saturating_sub(1);
        let y = y.clamp(self.body_top, last_row);
        let (line, column, _) = match pane.at(x, y, self.body_top) {
            Some(found) => found,
            // Below the last line: the end of what is shown.
            None => (pane.last_line()?, usize::MAX, false),
        };
        let line = line.min(rope.len_lines() - 1);
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        Some(start.saturating_add(column).min(end))
    }

    /// Whether a cell across the screen is over the side panel.
    pub fn over_side(&self, x: usize) -> bool {
        x < self.side_width
    }

    /// Scroll the side panel by rows.
    pub fn scroll_side(&mut self, rows: isize) {
        // Held within what there is at the next layout.
        self.side_scroll = self.side_scroll.saturating_add_signed(rows);
    }

    /// Whether a cell across the screen is over the conversation with an
    /// agent.
    pub fn over_agent(&self, x: usize) -> bool {
        self.agent_width > 0 && x >= self.agent_left
    }

    /// Scroll the conversation by rows: back to what was said earlier, or
    /// on to the latest.
    pub fn scroll_agent(&mut self, rows: isize) {
        self.agent_scroll = self.agent_scroll.saturating_add_signed(-rows);
    }

    /// Scroll a list that is up, or the settings, by rows.
    pub fn scroll_list(&mut self, rows: isize) {
        // (Both are held within what there is at the next layout.)
        self.list_first = self.list_first.saturating_add_signed(rows);
        self.page_first = self.page_first.saturating_add_signed(rows);
    }

    /// Whether a cell across the screen is over the pane that has not got
    /// the keys, where there are two panes.
    pub fn over_other(&self, x: usize) -> bool {
        let over = |pane: &Pane| x >= pane.left && x < pane.right;
        self.other.as_ref().is_some_and(over)
    }

    /// Scroll the note by so many rows, as the wheel does, taking the
    /// cursor along if it would leave the screen.
    pub fn scroll_by(&mut self, view: &mut View<'_>, rows: isize) {
        self.pane.wheel += rows;
        self.layout(view);
    }

    /// Scroll the pane that has not got the keys, as [`Screen::scroll_by`]
    /// scrolls the one that has: the wheel moves the pane it is over, and
    /// the keys stay where they are.
    pub fn scroll_other(&mut self, view: &mut View<'_>, rows: isize) {
        if let Some(other) = self.other.as_mut() {
            other.wheel += rows;
            self.layout(view);
        }
    }

    /// Where a line of the note is on screen in the pane with the keys,
    /// and how many rows of the screen it has: for what looks at a frame.
    pub fn rows_of_line(&self, line: usize) -> Option<(usize, usize)> {
        self.pane.rows_of_line(line, self.body_top, self.body_rows)
    }

    /// The cells the note's text is set in, in the pane with the keys:
    /// where it starts across the screen, and how many cells wide it is.
    pub fn text_columns(&self) -> (usize, usize) {
        (self.pane.body_left, self.pane.text_width)
    }

    /// The first line of the note in view in the pane with the keys.
    pub fn top_line(&self) -> usize {
        self.pane.top_line
    }
}

/// How many cells a stretch of text takes.
fn wide(text: &str) -> usize {
    crate::grid::columns_of(text)
}

/// A stretch of text cut to the cells there are for it, with a mark at its
/// end that it was cut.
fn cut(text: &str, room: usize) -> String {
    if wide(text) <= room {
        return text.to_owned();
    }
    let mut kept = String::new();
    let mut taken = 0;
    for c in text.chars() {
        let cells = crate::grid::columns(c);
        if taken + cells + 1 > room {
            break;
        }
        kept.push(c);
        taken += cells;
    }
    match room {
        0 => String::new(),
        _ => format!("{kept}\u{2026}"),
    }
}

/// The same, cut at its start: for the path of a note, whose end is what
/// tells it from another.
fn cut_start(text: &str, room: usize) -> String {
    if wide(text) <= room {
        return text.to_owned();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut taken = 0;
    for c in text.chars().rev() {
        let cells = crate::grid::columns(c);
        if taken + cells + 1 > room {
            break;
        }
        kept.push(c);
        taken += cells;
    }
    let kept: String = kept.into_iter().rev().collect();
    match room {
        0 => String::new(),
        _ => format!("\u{2026}{kept}"),
    }
}

/// Text broken into rows of no more than `width` cells: at a space where
/// there is one, and within a word where the word is longer than a row.
fn wrapped(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut taken = 0;
    for word in text.split_inclusive(' ') {
        let cells = wide(word.trim_end_matches(' '));
        if taken > 0 && taken + cells > width {
            rows.push(std::mem::take(&mut row).trim_end().to_owned());
            taken = 0;
        }
        for c in word.chars() {
            let cells = crate::grid::columns(c);
            if taken + cells > width && c != ' ' {
                rows.push(std::mem::take(&mut row));
                taken = 0;
            }
            row.push(c);
            taken += cells;
        }
    }
    rows.push(row.trim_end().to_owned());
    rows
}

/// How many lines a note has, as a reader would count them: the empty line
/// after a final line break is not one.
fn written_lines(rope: &Rope) -> usize {
    let (lines, chars) = (rope.len_lines(), rope.len_chars());
    let ends_broken = chars > 0 && rope.char(chars - 1) == '\n';
    if ends_broken { lines - 1 } else { lines }
}

/// Which way math is written in a note.
fn syntax(typst_math: bool) -> MathSyntax {
    match typst_math {
        true => MathSyntax::Typst,
        false => MathSyntax::Latex,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_and_broken_by_the_cells_it_takes() {
        assert_eq!(cut("short", 9), "short");
        assert_eq!(cut("a long name", 6), "a lon\u{2026}");
        // A wide character is two cells of the room there is.
        assert_eq!(
            cut("\u{4e2d}\u{6587}\u{5b57}\u{7b26}", 6),
            "\u{4e2d}\u{6587}\u{2026}"
        );
        assert_eq!(cut("anything", 0), "");
        assert_eq!(cut_start("work/2026/plan.md", 8), "\u{2026}plan.md");
        assert_eq!(cut_start("plan.md", 8), "plan.md");

        assert_eq!(wrapped("one two three", 7), ["one two", "three"]);
        assert_eq!(wrapped("abcdefghij kl", 4), ["abcd", "efgh", "ij", "kl"]);
        assert_eq!(wrapped("", 4), [""]);
        assert_eq!(
            wrapped("\u{4e2d}\u{6587}\u{5b57}\u{7b26} x", 4),
            ["\u{4e2d}\u{6587}", "\u{5b57}\u{7b26}", "x"]
        );
    }
}
