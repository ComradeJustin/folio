//! Lays out the editor frame in terminal cells. [`Screen`] holds a frame of the
//! workspace as a grid, with pictures and the cursor.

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

/// Maximum wrapped line width in cells.
const MAX_COLUMNS: usize = 88;

/// Minimum width of the inactive pane, in cells, below which it is hidden.
const NARROWEST_PANE: usize = 24;

/// Font size of typeset math, in points. Only its ratio to the pixel size
/// matters.
const MATH_PT: f32 = 11.0;

/// Math font size in pixels for half blocks, where a pixel is half a cell: the
/// smallest readable size.
const BLOCK_FONT_PX: f32 = 10.0;

/// A rectangle of screen cells, with `right` and `bottom` exclusive.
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Text(usize),
    /// Checkbox of the task on the line that contains this position.
    Checkbox(usize),
    OtherPane,
    /// Side panel heading, by line.
    Heading(usize),
    Note(String),
    Folder(String),
    Agent,
    AgentChoice(usize),
    Label(String),
    Command(Command),
    Menu,
    Tab(usize),
    Row(usize),
    /// Button on a list row: the row index and the button index.
    RowButton(usize, usize),
    MenuEntry(usize),
    /// Inactive area of a list or menu: a click there does not close it.
    Inside,
    Setting(usize),
    /// Part of the control of a settings row: the row and the part index.
    SettingPart(usize, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Block on a character, for Normal mode and a selection.
    Block,
    /// Bar before a character, at the insert position.
    Bar,
    /// Underline under a character, which typed text replaces.
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub x: usize,
    pub y: usize,
    pub shape: Shape,
}

/// A frame of the workspace, laid out in cells.
pub struct Screen {
    theme: Theme,
    /// Vault colour settings, the source of `theme`.
    colours: Colours,
    cols: usize,
    rows: usize,
    /// Graphics protocol and cell dimensions in pixels.
    graphics: Graphics,
    cell: (usize, usize),
    /// Terminal colour depth, which sets picture backgrounds to the colour that
    /// the terminal shows.
    depth: Depth,
    renderer: Renderer,
    grid: Grid,
    cursor: Option<Cursor>,
    /// Frame pictures for a terminal that draws them apart from cells, and the
    /// canvas cache.
    placements: Vec<Placement>,
    canvases: Canvases,
    /// Areas where pictures stay hidden: under a list, a menu or the completion
    /// list.
    covers: Vec<Rect>,
    /// Pane in the current layout, reset to the active pane after the layout.
    pane: Pane,
    other: Option<Pane>,
    keys_right: Option<bool>,
    /// View change from a command, applied at the next layout, and rows of
    /// scroll from a command or the wheel.
    pending_scroll: Option<Scroll>,
    pending_rows: isize,
    numbers: Numbers,
    running: Option<String>,
    /// Word count of the note, with the note path and revision that it is for.
    counted: Option<(String, u64, usize)>,
    tab_rows: usize,
    side_width: usize,
    agent_left: usize,
    agent_width: usize,
    body_top: usize,
    body_rows: usize,
    side_scroll: usize,
    agent_scroll: usize,
    /// Id of the last conversation laid out. A different conversation shows
    /// from its end.
    agent_shown: Option<u64>,
    list_first: usize,
    page_first: usize,
    /// Click targets outside the note text. Later entries are on top.
    targets: Vec<(Rect, Target)>,
    /// Overlay click targets and bounds. A click outside the bounds closes the
    /// overlay.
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

    pub fn resize(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols.max(1), rows.max(1));
    }

    pub fn set_graphics(&mut self, graphics: Graphics, cell: (usize, usize)) {
        let cell = match graphics {
            // In block mode, a pixel is half a cell.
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

    pub fn set_depth(&mut self, depth: Depth) {
        if self.depth != depth {
            self.canvases.clear();
        }
        self.depth = depth;
    }

    /// Returns the assumed cell size in pixels, across and down.
    pub fn cell(&self) -> (usize, usize) {
        self.cell
    }

    /// Returns the frame from the last call to [`Screen::layout`].
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn cursor(&self) -> Option<Cursor> {
        self.cursor
    }

    /// Returns the frame pictures that are not grid cells: kitty or sixel
    /// pictures.
    pub fn placements(&self) -> &[Placement] {
        &self.placements
    }

    /// Returns and clears the ids of pictures released since the last call.
    pub fn take_dropped(&mut self) -> Vec<u32> {
        self.canvases.take_dropped()
    }

    pub fn is_light(&self) -> bool {
        let Rgb(red, green, blue) = self.theme.background;
        (red as u32 * 299 + green as u32 * 587 + blue as u32 * 114) / 1000 > 140
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        match scroll {
            // Line scrolls accumulate until the next frame, as wheel notches
            // do.
            Scroll::Lines(delta) => self.pending_rows += delta,
            _ => self.pending_scroll = Some(scroll),
        }
    }

    /// Resets vault-relative caches and the renderer after a vault change.
    pub fn new_vault(&mut self, renderer: Renderer) {
        self.renderer = renderer;
        self.pane = Pane::default();
        self.other = None;
        self.counted = None;
        self.canvases.clear();
        (self.side_scroll, self.agent_scroll, self.agent_shown) = (0, 0, None);
    }

    /// Sets whether the renderer fetches Typst packages that are not on the
    /// device.
    pub fn set_fetching(&self, on: bool) {
        self.renderer.set_fetching(on);
    }

    /// Starts the PDF export and notifies the workspace when it finishes.
    pub fn export(&self, export: folio_app::Export) {
        let (path, text, file) = (
            export.path.clone(),
            export.text.clone(),
            export.file.clone(),
        );
        self.renderer
            .export(&path, text, file, move |written| export.done(written));
    }

    /// Blocks until the renderer finishes all queued work, or until `limit`
    /// passes.
    pub fn wait_for_pictures(&self, limit: Duration) {
        self.renderer.wait_idle(limit);
    }

    /// Returns a counter that increases each time the renderer makes a new
    /// picture.
    pub fn pictures_made(&self) -> u64 {
        self.renderer.generation()
    }

    /// Lays out a frame for a single draw, and waits until all its pictures are
    /// in place.
    pub fn layout_complete(&mut self, view: &mut View<'_>) {
        let mut seen = None;
        // A new picture can request another, such as a refit of a wide one, so
        // repeat until no new picture arrives.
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

    /// Returns the default text and background style.
    fn plain(&self) -> Style {
        Style::new(self.theme.text, self.theme.background)
    }

    /// Returns the text size in picture pixels, which sets the inline math
    /// size.
    fn font_px(&self) -> f32 {
        match self.graphics {
            Graphics::Blocks => BLOCK_FONT_PX,
            _ => (self.cell.0 as f32 / 0.6).min(self.cell.1 as f32 * 0.8),
        }
    }

    /// Returns the baseline offset below the top of a cell, in pixels, for
    /// inline math.
    fn text_base(&self) -> i64 {
        (self.cell.1 as f32 * 0.78).round() as i64
    }

    /// Returns the look that makes typeset pieces match the text.
    fn look(&self) -> Look {
        let Rgb(red, green, blue) = self.theme.text;
        Look::new([red, green, blue], MATH_PT, self.font_px() / MATH_PT)
    }

    /// Returns the text width of the current pane, in pixels.
    fn text_px(&self) -> f32 {
        (self.pane.text_width * self.cell.0) as f32
    }

    /// Returns the renderer request for a typeset piece of the note.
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
                // Typst blocks use the width of the text column.
                width_pt: (self.text_px() / per_pt).floor().max(40.0) as u32,
                folder: self.pane.folder.clone(),
            },
            Typeset::Image(path) => {
                // An image is at most 80 percent of the body height.
                let tallest = (self.body_rows * self.cell.1) as f32 * 0.8;
                Piece::Image {
                    path: path.clone(),
                    folder: self.pane.folder.clone(),
                    // Scale to one image pixel per screen pixel.
                    scale: (1000.0 / per_pt).round() as u32,
                    widest_pt: (self.text_px() / per_pt).floor().max(8.0) as u32,
                    tallest_pt: (tallest / per_pt).floor().max(8.0) as u32,
                }
            }
        }
    }

    /// Returns the picture of a piece, if it is ready and the graphics mode can
    /// show it.
    fn picture_of(&self, typeset: &Typeset) -> Option<Arc<Picture>> {
        match (self.graphics, typeset) {
            (Graphics::None, _) => return None,
            // Half blocks make a line with inline math five or six rows tall,
            // so the math shows as written.
            (Graphics::Blocks, Typeset::Math(_)) => return None,
            _ => {}
        }
        let picture = match self.renderer.piece(&self.piece(typeset), &self.look())? {
            Outcome::Picture(picture) => picture,
            Outcome::Failed(_) | Outcome::Fetching(_) => return None,
        };
        // Shrunk math is unreadable with half blocks, so wide math shows as
        // written there.
        let math = matches!(typeset, Typeset::Math(_) | Typeset::Display(_));
        let wide = picture.width as f32 > self.text_px();
        match (math && wide, self.graphics) {
            (true, Graphics::Blocks) => None,
            _ => Some(self.fitted(typeset, picture)),
        }
    }

    /// Returns a picture of math no wider than the text, and requests a smaller
    /// version of a wide one. The wide picture shows, clipped, until the
    /// smaller one is ready.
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

    /// Returns the maximum width of a fitted piece in points, rounded to steps
    /// of 8 to limit refits on resize.
    fn widest_pt(&self) -> u32 {
        let points = self.text_px() / self.look().pixels_per_pt();
        (((points - 1.0) / 8.0).floor() * 8.0).max(16.0) as u32
    }

    /// Lays out a frame. Scrolls only as far as necessary to keep the cursor on
    /// screen.
    pub fn layout(&mut self, view: &mut View<'_>) {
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

        // A tab row only when there are two or more tabs, and a status line at
        // the bottom.
        self.tab_rows = usize::from(view.tabs.len() > 1 && self.rows > 3);
        let status_rows = 1;
        self.side_width = match view.panel {
            Some(_) if self.cols >= 40 => 30.min(self.cols * 2 / 5),
            _ => 0,
        };

        // The agent conversation takes the right side when there is room beside
        // the note.
        let free = self.cols - self.side_width;
        self.agent_width = match view.agent {
            Some(_) if free >= 64 => (free * 2 / 5).clamp(34, 60),
            // On a narrow screen, the conversation takes all the room while it
            // has focus or asks a question.
            Some(talk) if talk.focused || talk.asking.is_some() => free,
            _ => 0,
        };
        self.agent_left = self.cols - self.agent_width;

        // Keep the hidden split open when only the active pane fits.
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
        // Skip spelling marks on the word under edit in Insert mode.
        let typing = (view.editor.mode() == Mode::Insert).then(|| view.editor.line_col());

        // The note area is the space that the side panel and the conversation
        // leave.
        let (from, to) = (self.side_width, self.cols - self.agent_width);
        // Swap the pane state when focus changes sides, so each state stays
        // with its side of the screen.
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
                // Split the area into halves, with a divider column between
                // them.
                let middle = (from + to - 1) / 2;
                let (left, right) = ((from, middle), (middle + 1, to));
                let (mine, theirs) = match other.left {
                    true => (right, left),
                    false => (left, right),
                };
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
                    // For the same note in both panes, swap in the other view
                    // for this layout and swap it back.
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
                // Preserve the scroll state of the pane that remains.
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
            view.unsaved,
        );
        self.layout_agent(view.agent);

        self.overlay_targets.clear();
        self.overlay_frame = None;
        // Show completions only without an overlay: a menu or list covers
        // everything.
        let floats = matches!(view.overlay, Overlay::None) && editor.prompt().is_none();
        self.layout_completion(view.completion.filter(|_| floats));
        match view.overlay {
            Overlay::None => {}
            Overlay::Menu(menu) => self.layout_menu(menu),
            Overlay::Picker(picker) => self.layout_picker(picker),
            Overlay::Input(input) => self.layout_input(input),
            Overlay::Settings(page) => self.layout_settings(page),
        }

        // Hide a covered picture entirely: a part cut by a list corner is of
        // little use.
        let covers = std::mem::take(&mut self.covers);
        self.placements
            .retain(|placement| !covers.iter().any(|cover| cover.meets(placement.cells())));
        self.covers = covers;
        self.canvases.frame_done();
    }

    /// Places a picture as half blocks in the grid, or as a placement for the
    /// terminal. `top` is the screen row of its first row, and `clip` is the
    /// visible row range.
    fn show_picture(&mut self, placement: Placement, top: isize, clip: (usize, usize)) {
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

    // ---- the item under the pointer ------------------------------------

    /// Returns the target at a screen cell. `rope` is the text of the note.
    pub fn hit(&self, x: usize, y: usize, rope: &Rope) -> Option<Target> {
        let topmost = |targets: &[(Rect, Target)]| {
            let found = targets.iter().rev().find(|(rect, _)| rect.holds(x, y));
            found.map(|(_, target)| target.clone())
        };
        // An open menu or list is on top and takes every click.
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
        // Return `OtherPane`: the caller focuses that pane and runs the hit
        // test again.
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

    /// Returns the text position nearest a screen cell, for a drag selection. A
    /// cell outside the text counts as its nearest edge.
    pub fn hit_text(&self, x: usize, y: usize, rope: &Rope) -> Option<usize> {
        let pane = &self.pane;
        let x = x.clamp(pane.body_left, pane.body_left + pane.text_width);
        let last_row = self.body_top + self.body_rows.saturating_sub(1);
        let y = y.clamp(self.body_top, last_row);
        let (line, column, _) = match pane.at(x, y, self.body_top) {
            Some(found) => found,
            // A cell below the last line maps to the end of the shown text.
            None => (pane.last_line()?, usize::MAX, false),
        };
        let line = line.min(rope.len_lines() - 1);
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        Some(start.saturating_add(column).min(end))
    }

    /// Returns true if column `x` is over the side panel.
    pub fn over_side(&self, x: usize) -> bool {
        x < self.side_width
    }

    /// Scrolls the side panel by `rows`.
    pub fn scroll_side(&mut self, rows: isize) {
        // The next layout clamps the scroll to the content.
        self.side_scroll = self.side_scroll.saturating_add_signed(rows);
    }

    /// Returns true if column `x` is over the agent conversation.
    pub fn over_agent(&self, x: usize) -> bool {
        self.agent_width > 0 && x >= self.agent_left
    }

    /// Scrolls the conversation by `rows`: negative toward earlier entries,
    /// positive toward the latest.
    pub fn scroll_agent(&mut self, rows: isize) {
        self.agent_scroll = self.agent_scroll.saturating_add_signed(-rows);
    }

    /// Scrolls an open list, or the settings, by `rows`.
    pub fn scroll_list(&mut self, rows: isize) {
        // The next layout clamps both offsets to the content.
        self.list_first = self.list_first.saturating_add_signed(rows);
        self.page_first = self.page_first.saturating_add_signed(rows);
    }

    /// Returns true if column `x` is over the pane without focus, in a split.
    pub fn over_other(&self, x: usize) -> bool {
        let over = |pane: &Pane| x >= pane.left && x < pane.right;
        self.other.as_ref().is_some_and(over)
    }

    /// Scrolls the note by `rows`, as the wheel does. Moves the cursor with the
    /// note if the cursor leaves the screen.
    pub fn scroll_by(&mut self, view: &mut View<'_>, rows: isize) {
        self.pane.wheel += rows;
        self.layout(view);
    }

    /// Scrolls the pane without focus, as [`Screen::scroll_by`] does for the
    /// focused pane. Focus does not move.
    pub fn scroll_other(&mut self, view: &mut View<'_>, rows: isize) {
        if let Some(other) = self.other.as_mut() {
            other.wheel += rows;
            self.layout(view);
        }
    }

    /// Returns the first screen row and the row count of `line` in the focused
    /// pane, for frame inspection.
    pub fn rows_of_line(&self, line: usize) -> Option<(usize, usize)> {
        self.pane.rows_of_line(line, self.body_top, self.body_rows)
    }

    /// Returns the first column and the width, in cells, of the note text in
    /// the focused pane.
    pub fn text_columns(&self) -> (usize, usize) {
        (self.pane.body_left, self.pane.text_width)
    }

    /// Returns the first visible line of the note in the focused pane.
    pub fn top_line(&self) -> usize {
        self.pane.top_line
    }
}

/// Returns the width of `text` in cells.
fn wide(text: &str) -> usize {
    crate::grid::columns_of(text)
}

/// Returns `text` cut to `room` cells, with an ellipsis at the cut.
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

/// Returns `text` cut at its start to `room` cells, for note paths, whose ends
/// differ most.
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

/// Breaks `text` into rows of at most `width` cells, at spaces, and inside
/// words longer than a row.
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

/// Returns the line count of `rope`, without the empty line after a final
/// newline.
fn written_lines(rope: &Rope) -> usize {
    let (lines, chars) = (rope.len_lines(), rope.len_chars());
    let ends_broken = chars > 0 && rope.char(chars - 1) == '\n';
    if ends_broken { lines - 1 } else { lines }
}

/// Returns the math syntax of a note.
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
        // A wide character takes two cells.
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
