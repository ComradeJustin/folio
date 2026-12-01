//! The window: input in, frames out. Everything in between is the workspace.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context;
use folio_app::{Flow, Overlay, Workspace, attach, terminal::Other};
use folio_editor::{Clipboard, Key, KeyPress, parse_keys};
use folio_typst::Renderer;
use glyphon::FontSystem;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key as WinitKey, KeyCode, ModifiersState, NamedKey, PhysicalKey},
    window::{CursorIcon, Fullscreen, Icon, ResizeDirection, Window, WindowId},
};

use crate::{
    gfx::{Gpu, Painter},
    icon,
    view::{Chrome, Frame, Target, Ui},
    web,
};

pub enum UserEvent {
    /// Something arrived for the workspace: an edit from another writer, or
    /// search results.
    Wake,
    #[cfg(target_os = "linux")]
    FileDrop,
    Quit,
}

pub struct Options {
    /// Keys to type as soon as the window is up, in Vim notation.
    pub keys: String,
    /// Close the window by itself after this long. For automated checks.
    pub exit_after: Option<Duration>,
    /// Print the active note's text when the window closes. For automated
    /// checks.
    pub dump_text: bool,
    /// Open the window without giving it keyboard focus, so that an
    /// automated run does not swallow what the user is typing elsewhere.
    pub no_focus: bool,
    /// Leave the window's frame (its title bar and buttons) to the system,
    /// rather than drawing them.
    pub system_frame: bool,
    /// Where the size of the window is kept from one time to the next, if
    /// it is kept anywhere.
    pub state: Option<PathBuf>,
    /// The folder the system's web view keeps what it keeps in, where
    /// there is one to give it: pages of output are shown by it.
    pub web_data: Option<PathBuf>,
}

/// How often the window's loop comes round by itself while GTK's has to be
/// turned beside it (see [`web::turn`]): nothing else would turn it while
/// the window is left alone, and a page would stand still.
const TURN: Duration = Duration::from_millis(8);

/// The size the window was left at: in pixels as programs count them,
/// before the display's scaling, and whether it was as large as could be.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    width: f64,
    height: f64,
    maximized: bool,
}

impl Kept {
    /// What a window is the first time.
    const USUAL: Kept = Kept {
        width: 1040.0,
        height: 760.0,
        maximized: false,
    };

    /// The size written in a file, if one is, and is a size a window
    /// could be.
    fn read(file: &Path) -> Option<Kept> {
        let text = std::fs::read_to_string(file).ok()?;
        let mut parts = text.split_whitespace();
        let width: f64 = parts.next()?.parse().ok()?;
        let height: f64 = parts.next()?.parse().ok()?;
        let maximized = parts.next() == Some("maximized");
        let fits = (1.0..=16384.0).contains(&width) && (1.0..=16384.0).contains(&height);
        fits.then_some(Kept {
            width,
            height,
            maximized,
        })
    }

    fn write(self, file: &Path) {
        let how = match self.maximized {
            true => "maximized",
            false => "normal",
        };
        if let Some(folder) = file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(
            file,
            format!("{:.0} {:.0} {how}\n", self.width, self.height),
        );
    }
}

struct Screen {
    ui: Ui,
    painter: Painter,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    /// Whether the bar across the top, with the window's buttons, is drawn
    /// here rather than by the system.
    own_frame: bool,
    /// What the pointer looks like at present.
    cursor: CursorIcon,
    /// The formats the window can be drawn in: its usual one, and its plain
    /// one if it has one, which a light theme is drawn in.
    formats: (wgpu::TextureFormat, Option<wgpu::TextureFormat>),
    /// The pages of output shown in the note: web views, each a child of
    /// the window.
    pages: web::Views<web::System>,
    #[cfg(target_os = "linux")]
    file_drops: Option<guth_wayland_dnd::FileDnd>,
    // Declared last so that it is dropped after the surface that draws to
    // it, and after the views that are its children.
    window: Arc<Window>,
}

struct App {
    workspace: Workspace,
    fonts: FontSystem,
    screen: Option<Screen>,
    modifiers: ModifiersState,
    mouse: (f32, f32),
    /// Where in the text the left button went down, while it is still down:
    /// moving the mouse from there selects.
    pressed: Option<usize>,
    /// Where in the window it went down, and whether the pointer has since
    /// gone far enough from there for that to be meant.
    press_point: (f32, f32),
    dragging: bool,
    /// Where an input method was last told the typing is.
    typing_at: Option<(i32, i32, u32)>,
    /// What the wheel has turned that was less than a row of a list.
    wheel_rest: f32,
    /// The last click on the text.
    clicked: Option<Click>,
    /// What the pointer was over when it last moved.
    hovered: Option<Target>,
    /// When the bar across the top was last clicked: twice in quick
    /// succession makes the window as large as it can be, or as it was.
    bar_clicked: Option<Instant>,
    /// The size the window is when it is not as large as it can be.
    kept: Kept,
    /// Whether pages of output are still shown in the note: not once it
    /// has been found that no web view can be made here.
    embedding: bool,
    /// The system has given the window the keys while a page of output
    /// has them here: they go on to the page, once whatever came with
    /// them (a click on the note, which takes them from it) is seen to.
    refocus: bool,
    proxy: EventLoopProxy<UserEvent>,
    options: Options,
    failure: Option<anyhow::Error>,
}

/// Something that wakes the event loop from another thread.
pub fn waker(proxy: &EventLoopProxy<UserEvent>) -> Arc<dyn Fn() + Send + Sync> {
    let proxy = proxy.clone();
    Arc::new(move || {
        let _ = proxy.send_event(UserEvent::Wake);
    })
}

pub fn event_loop() -> anyhow::Result<EventLoop<UserEvent>> {
    Ok(EventLoop::<UserEvent>::with_user_event().build()?)
}

/// Show the workspace in a window and run until it is closed.
pub fn run(
    event_loop: EventLoop<UserEvent>,
    workspace: Workspace,
    fonts: FontSystem,
    options: Options,
) -> anyhow::Result<()> {
    let kept = (options.state.as_deref())
        .and_then(Kept::read)
        .unwrap_or(Kept::USUAL);
    let mut app = App {
        workspace,
        fonts,
        screen: None,
        modifiers: ModifiersState::empty(),
        mouse: (-1.0, -1.0),
        pressed: None,
        press_point: (0.0, 0.0),
        dragging: false,
        typing_at: None,
        wheel_rest: 0.0,
        clicked: None,
        hovered: None,
        bar_clicked: None,
        kept,
        embedding: true,
        refocus: false,
        proxy: event_loop.create_proxy(),
        options,
        failure: None,
    };
    let event_result = event_loop.run_app(&mut app);
    if let Some(file) = &app.options.state
        && app.options.exit_after.is_none()
    {
        app.kept.write(file);
    }

    if app.options.dump_text {
        print!("{}", app.workspace.tab().editor.text());
    }
    app.workspace.shutdown()?;
    event_result?;
    app.failure.map_or(Ok(()), Err)
}

/// The system clipboard, for the editor of a note to yank to and paste from.
/// A picture on it is pasted as a link to a copy saved in the vault.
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

impl App {
    /// How far the pointer may stray, in the pixels of the window, and
    /// still be where it was.
    fn slack(&self) -> f32 {
        let scale = (self.screen.as_ref()).map_or(1.0, |screen| screen.window.scale_factor());
        4.0 * scale as f32
    }

    fn create_screen(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<Screen> {
        let own_frame = cfg!(windows) && !self.options.system_frame;
        let attributes = Window::default_attributes()
            .with_title(title(&self.workspace))
            .with_inner_size(LogicalSize::new(self.kept.width, self.kept.height))
            .with_maximized(self.kept.maximized)
            .with_decorations(!own_frame)
            .with_window_icon(Icon::from_rgba(icon::rgba(32), 32, 32).ok())
            .with_active(!self.options.no_focus);
        #[cfg(not(target_os = "linux"))]
        let attributes = attributes.with_min_inner_size(LogicalSize::new(420.0, 300.0));
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::wayland::{ActiveEventLoopExtWayland, WindowAttributesExtWayland};
            if event_loop.is_wayland() {
                attributes.with_name(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_NAME"))
            } else {
                attributes
            }
        };
        #[cfg(windows)]
        let attributes = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes
                .with_undecorated_shadow(own_frame)
                .with_taskbar_icon(Icon::from_rgba(icon::rgba(64), 64, 64).ok())
        };
        let window = Arc::new(event_loop.create_window(attributes)?);

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance
            .create_surface(window.clone())
            .context("could not create a drawing surface")?;
        let gpu = self
            .workspace
            .session()
            .runtime()
            .block_on(Gpu::new(instance, Some(&surface)))?;

        let capabilities = surface.get_capabilities(&gpu.adapter);
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| capabilities.formats.first().copied())
            .context("the surface supports no texture formats")?;
        // The same without the turning of light into colours, where there is
        // such a one: see `gfx::target_format`.
        let plain = capabilities
            .formats
            .iter()
            .copied()
            .find(|plain| !plain.is_srgb() && plain.add_srgb_suffix() == format);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: capabilities
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&gpu.device, &config);

        let painter = Painter::new(&gpu, format);
        // Typesetting happens on a thread of its own, which wakes the window
        // when a picture is ready to be shown.
        let wake = waker(&self.proxy);
        let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
        let mut ui = Ui::new(
            &mut self.fonts,
            renderer,
            config.width,
            config.height,
            window.scale_factor() as f32,
        );
        // A window's frames follow one another, so its view can glide.
        ui.set_animated(true);
        if own_frame {
            ui.set_chrome(Some(Chrome {
                maximized: window.is_maximized(),
                fullscreen: false,
            }));
        }
        // Pages of output are shown by web views made when one comes into
        // view; the workspace gives the pages only to a window that says
        // it shows them.
        let host = web::System::new(window.clone(), self.options.web_data.clone());
        let pages = web::Views::new(host, waker(&self.proxy));
        #[cfg(target_os = "linux")]
        let file_drops = {
            let proxy = self.proxy.clone();
            let drops = guth_wayland_dnd::FileDnd::attach(window.as_ref(), move || {
                let _ = proxy.send_event(UserEvent::FileDrop);
            });
            if let Some(drops) = &drops {
                drops.set_incoming_drop_policy(false, guth_wayland_dnd::DropAction::Copy);
            }
            drops
        };
        self.workspace.set_embedding(self.embedding);
        Ok(Screen {
            ui,
            painter,
            surface,
            config,
            gpu,
            own_frame,
            cursor: CursorIcon::Default,
            formats: (format, plain),
            pages,
            #[cfg(target_os = "linux")]
            file_drops,
            window,
        })
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.failure = Some(error);
        event_loop.exit();
    }

    /// Give the workspace some input, then bring the window up to date.
    fn input(&mut self, event_loop: &ActiveEventLoop, act: impl FnOnce(&mut Workspace) -> Flow) {
        if act(&mut self.workspace) == Flow::Quit {
            return event_loop.exit();
        }
        if self.workspace.take_vault_changed() {
            self.enter_vault();
        }
        self.refresh();
    }

    fn drop_files(
        &mut self,
        event_loop: &ActiveEventLoop,
        files: impl IntoIterator<Item = PathBuf>,
    ) {
        self.input(event_loop, |workspace| {
            for path in files {
                workspace.drop_file(&path);
            }
            Flow::Continue
        });
    }

    /// Another vault is being shown: what the window kept for the last one
    /// is let go, and pictures are made from the files of this one.
    fn enter_vault(&mut self) {
        let wake = waker(&self.proxy);
        let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
        if let Some(screen) = &mut self.screen {
            screen.ui.new_vault(renderer);
            screen.pages.clear();
        }
        (self.pressed, self.clicked, self.hovered) = (None, None, None);
    }

    /// Take in what has happened in the pages of output: one has said how
    /// tall it is, or given the keys back, or had the wheel turned over it
    /// where it has nowhere to scroll, or had a link followed in it.
    fn page_events(&mut self) {
        let Some(screen) = &mut self.screen else {
            return;
        };
        for effect in screen.pages.pump(Instant::now()) {
            match effect {
                web::Effect::Height { page, pane, tall } => {
                    screen.ui.set_page_height(&page, pane, tall);
                }
                web::Effect::Leave => self.workspace.leave_output(),
                // (The note moves in the pane the page is in, and the keys
                // stay where they are.)
                web::Effect::Wheel { keys, lines } => {
                    let view = &mut self.workspace.view();
                    match keys {
                        true => screen.ui.scroll_by(&mut self.fonts, view, lines),
                        false => screen.ui.scroll_other(&mut self.fonts, view, lines),
                    }
                }
                web::Effect::Opened(opened) => {
                    let editor = &mut self.workspace.tab_mut().editor;
                    editor.set_message(match opened {
                        true => "Opened in the browser",
                        false => "Could not open the browser",
                    });
                }
            }
        }
    }

    /// A press of a button anywhere in the window takes the keys back
    /// from a page of output that has them: the system has given them to
    /// the window already.
    fn leave_page(&mut self) {
        if self.workspace.in_output().is_some() {
            self.workspace.leave_output();
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        let Some(screen) = &mut self.screen else {
            return;
        };
        // Where a click on a page of a Typst note's preview was written,
        // now that it has been found: the cursor goes there, and the pages
        // stay as they were clicked.
        if let Some((path, byte)) = screen.ui.take_written()
            && self.workspace.show_written(&path, byte)
        {
            let cursor = self.workspace.tab().editor.cursor();
            screen.ui.hold_preview(cursor);
        }
        if let Some(scroll) = self.workspace.take_scroll() {
            screen.ui.scroll(scroll);
        }
        // Typst packages are fetched, or not, as the settings now say.
        let fetched = self.workspace.settings().fetch_packages;
        screen.ui.set_fetching(fetched);
        if let Some(export) = self.workspace.take_export() {
            screen.ui.export(export);
        }
        let typing = self.workspace.in_field() || self.workspace.tab().editor.wants_text();
        let typing = typing || self.workspace.in_terminal();
        screen.window.set_ime_allowed(typing);
        screen.window.set_title(&title(&self.workspace));
        if let Some(requested) = self.workspace.take_fullscreen_request() {
            screen
                .window
                .set_fullscreen(requested.then_some(Fullscreen::Borderless(None)));
        } else {
            self.workspace
                .set_fullscreen(screen.window.fullscreen().is_some());
        }
        if screen.own_frame {
            screen.ui.set_chrome(Some(Chrome {
                maximized: screen.window.is_maximized(),
                fullscreen: self.workspace.fullscreen(),
            }));
        }
        screen.window.request_redraw();
    }

    /// The edge or corner of the window the pointer is on, where the
    /// window draws its own frame and so has to be resized by it.
    fn edge(&self) -> Option<ResizeDirection> {
        let screen = self.screen.as_ref().filter(|screen| screen.own_frame)?;
        if screen.window.is_maximized() || screen.window.fullscreen().is_some() {
            return None;
        }
        let scale = screen.window.scale_factor() as f32;
        let (wide, tall) = (screen.config.width as f32, screen.config.height as f32);
        let (x, y) = self.mouse;
        if x < 0.0 || y < 0.0 {
            return None;
        }
        // An edge is thin; a corner reaches some way along both its edges.
        let (near, far) = (5.0 * scale, 14.0 * scale);
        let (left, right, top, bottom) = (x < near, x >= wide - near, y < near, y >= tall - near);
        let (lefts, rights) = (x < far, x >= wide - far);
        let (tops, bottoms) = (y < far, y >= tall - far);
        Some(match () {
            () if (top && lefts) || (left && tops) => ResizeDirection::NorthWest,
            () if (top && rights) || (right && tops) => ResizeDirection::NorthEast,
            () if (bottom && lefts) || (left && bottoms) => ResizeDirection::SouthWest,
            () if (bottom && rights) || (right && bottoms) => ResizeDirection::SouthEast,
            () if left => ResizeDirection::West,
            () if right => ResizeDirection::East,
            () if top => ResizeDirection::North,
            () if bottom => ResizeDirection::South,
            () => return None,
        })
    }

    /// Show the pointer as what it would do where it is.
    fn point_with(&mut self, cursor: CursorIcon) {
        if let Some(screen) = &mut self.screen
            && screen.cursor != cursor
        {
            screen.cursor = cursor;
            screen.window.set_cursor(cursor);
        }
    }

    /// Focus the clicked pane before hit-testing its contents.
    fn pressed_on(&mut self) -> Option<Target> {
        let under = |app: &App| {
            let rope = app.workspace.tab().editor.rope();
            let screen = app.screen.as_ref()?;
            screen.ui.hit(app.mouse.0, app.mouse.1, rope)
        };
        let found = under(self);
        if found != Some(Target::OtherPane) {
            return found;
        }
        self.workspace.other_pane();
        if let Some(screen) = &mut self.screen {
            let view = &mut self.workspace.view();
            screen.ui.layout(&mut self.fonts, view);
        }
        self.refresh();
        under(self).filter(|found| *found != Target::OtherPane)
    }

    /// One of the window's own buttons, or the bar they are on, was
    /// pressed.
    fn frame_pressed(&mut self, event_loop: &ActiveEventLoop, part: Frame) {
        let Some(screen) = &self.screen else {
            return;
        };
        let window = screen.window.clone();
        let larger = |workspace: &mut Workspace| match workspace.fullscreen() {
            // Out of the whole screen first.
            true => workspace.toggle_fullscreen(),
            false => window.set_maximized(!window.is_maximized()),
        };
        match part {
            Frame::Close => self.input(event_loop, Workspace::request_quit),
            Frame::Minimize => window.set_minimized(true),
            Frame::Maximize => {
                larger(&mut self.workspace);
                self.refresh();
            }
            Frame::Drag => {
                let again = (self.bar_clicked)
                    .is_some_and(|when| when.elapsed() < Duration::from_millis(450));
                self.bar_clicked = match again {
                    true => None,
                    false => Some(Instant::now()),
                };
                if again {
                    larger(&mut self.workspace);
                    self.refresh();
                } else if !self.workspace.fullscreen() {
                    let _ = window.drag_window();
                }
            }
        }
    }

    fn redraw(&mut self) -> anyhow::Result<()> {
        let Some(screen) = &mut self.screen else {
            return Ok(());
        };
        let Screen {
            ui,
            painter,
            surface,
            config,
            gpu,
            window,
            formats,
            pages,
            ..
        } = screen;

        // What is to be drawn is worked out first, since the theme says
        // which format it is drawn in.
        ui.layout(
            &mut self.fonts,
            &mut self.workspace.view_for_width(ui.picker_columns()),
        );
        // Each page of output is put where room was made for it, or out
        // of sight: a web view is not drawn here, but is a window of its
        // own over what is.
        if self.embedding {
            let tabs = self.workspace.tabs().iter();
            let open: Vec<String> = tabs.map(|tab| tab.path.clone()).collect();
            let (root, keys) = (self.workspace.session().root(), self.workspace.in_output());
            pages.arrange(ui.pages(), &open, root, &ui.page_look(), keys);
            // Where no web view can be made, output is as it was before
            // there were any: its text in the note, and its page in the
            // browser. That is said once.
            if let Some(why) = pages.refused() {
                tracing::warn!("no web view for pages of output: {why}");
                self.embedding = false;
                self.workspace.set_embedding(false);
                let editor = &mut self.workspace.tab_mut().editor;
                editor.set_message("No web view here: output opens in the browser");
                window.request_redraw();
            }
        }
        // A terminal is as many rows and columns as there is room for: told
        // when that changes, and then drawn again at the size it now is.
        if let Some((rows, columns)) = ui.terminal_grid()
            && self.workspace.resize_terminal(rows, columns)
        {
            window.request_redraw();
        }
        // An input method puts what it offers where the typing is.
        if let Some((x, y, tall)) = ui.typing_at() {
            let at = (x.round() as i32, y.round() as i32, tall.round() as u32);
            if self.typing_at != Some(at) {
                self.typing_at = Some(at);
                let place = PhysicalPosition::new(at.0, at.1);
                window.set_ime_cursor_area(place, PhysicalSize::new(1, at.2));
            }
        }
        let wanted = crate::gfx::target_format(ui.is_light(), formats.0, formats.1);
        if wanted != config.format {
            config.format = wanted;
            surface.configure(&gpu.device, config);
            *painter = Painter::new(gpu, wanted);
        }

        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Suboptimal(_) => {
                surface.configure(&gpu.device, config);
                window.request_redraw();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                *surface = gpu.instance.create_surface(window.clone())?;
                surface.configure(&gpu.device, config);
                window.request_redraw();
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                anyhow::bail!("the graphics driver rejected the frame")
            }
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        painter.paint(
            gpu,
            &mut self.fonts,
            &view,
            (config.width, config.height),
            &ui.scene(),
        )?;
        gpu.queue.present(frame);
        // A view on its way somewhere wants the next frame too.
        if ui.is_gliding() {
            window.request_redraw();
        }
        Ok(())
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.screen.is_some() {
            return;
        }
        match self.create_screen(event_loop) {
            Ok(screen) => self.screen = Some(screen),
            Err(e) => return self.fail(event_loop, e),
        }
        // Scripted keys take the same path as typed ones.
        let keys = std::mem::take(&mut self.options.keys);
        for press in parse_keys(&keys) {
            self.input(event_loop, |workspace| workspace.key(press));
        }
        self.refresh();
        if let Some(delay) = self.options.exit_after {
            let proxy = self.proxy.clone();
            self.workspace.session().runtime().spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = proxy.send_event(UserEvent::Quit);
            });
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Quit => event_loop.exit(),
            #[cfg(target_os = "linux")]
            UserEvent::FileDrop => {
                use guth_wayland_dnd::DndEvent;
                if let Some(drops) = self.screen.as_ref().and_then(|s| s.file_drops.as_ref()) {
                    for event in drops.poll() {
                        match event {
                            DndEvent::Dropped { paths, .. } => self.drop_files(event_loop, paths),
                            DndEvent::DropFailed { reason }
                            | DndEvent::WorkerUnavailable { reason } => {
                                self.workspace
                                    .tab_mut()
                                    .editor
                                    .set_message(format!("File drop failed: {reason}"));
                                self.refresh();
                            }
                            _ => {}
                        }
                    }
                }
            }
            UserEvent::Wake => {
                self.workspace.pump();
                // (What arrived may have been a folder to open as a vault.)
                if self.workspace.take_vault_changed() {
                    self.enter_vault();
                }
                self.page_events();
                self.refresh();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if std::mem::take(&mut self.refocus)
            && self.workspace.in_output().is_some()
            && let Some(screen) = &mut self.screen
        {
            screen.pages.refocus();
        }
        // Where the web view is GTK's, GTK's loop is turned each time
        // this one is; and this one comes round by itself while there is
        // a page for it to be turned for.
        let turning = web::turn() && (self.screen.as_ref()).is_some_and(|s| !s.pages.is_empty());
        event_loop.set_control_flow(match turning {
            true => ControlFlow::wait_duration(TURN),
            false => ControlFlow::Wait,
        });
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => self.input(event_loop, Workspace::request_quit),
            WindowEvent::DroppedFile(file) => self.drop_files(event_loop, [file]),
            WindowEvent::Resized(size) => {
                // (A window put away has no size, and nothing to draw.)
                if size.width == 0 || size.height == 0 {
                    return;
                }
                if let Some(screen) = &mut self.screen {
                    screen.config.width = size.width;
                    screen.config.height = size.height;
                    screen.surface.configure(&screen.gpu.device, &screen.config);
                    let scale = screen.window.scale_factor();
                    screen
                        .ui
                        .resize(screen.config.width, screen.config.height, scale as f32);
                    // The size it is when it is neither as large as it can
                    // be nor over the whole screen is the size to keep.
                    let (maximized, whole) = (
                        screen.window.is_maximized(),
                        screen.window.fullscreen().is_some(),
                    );
                    if !whole {
                        self.kept.maximized = maximized;
                    }
                    if !maximized && !whole {
                        let logical = size.to_logical::<f64>(scale);
                        (self.kept.width, self.kept.height) = (logical.width, logical.height);
                    }
                }
                // (How the window is may have changed the bar's buttons.)
                self.refresh();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(screen) = &mut self.screen {
                    screen.ui.resize(
                        screen.config.width,
                        screen.config.height,
                        scale_factor as f32,
                    );
                    screen.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.redraw() {
                    self.fail(event_loop, e);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            // A window that is no longer typed in holds no keys down.
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                self.pressed = None;
            }
            // (Come back to, while a page of output has the keys: see
            // `about_to_wait`.)
            WindowEvent::Focused(true) => self.refocus = true,
            // F11 puts the window over the whole screen, and back.
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key: WinitKey::Named(NamedKey::F11),
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                is_synthetic: false,
                ..
            } => {
                self.input(event_loop, |workspace| {
                    workspace.toggle_fullscreen();
                    Flow::Continue
                });
            }
            // Synthetic events report keys that were already down when the
            // window gained focus; they are not something the user typed here.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                // A terminal that has the keys has every one of them: Ctrl-V
                // is the program's there, and what pastes is Ctrl-Shift-V or
                // Shift-Insert; and it has keys the editor has no name for.
                if self.workspace.in_terminal() {
                    let held = (
                        self.modifiers.control_key(),
                        self.modifiers.alt_key(),
                        self.modifiers.shift_key(),
                    );
                    if terminal_pastes(&event.logical_key, held) {
                        if let Some(text) = copied_text() {
                            self.input(event_loop, |workspace| {
                                workspace.terminal_paste(&text);
                                Flow::Continue
                            });
                        }
                        return;
                    }
                    if let Some(key) = terminal_other(&event.logical_key) {
                        self.input(event_loop, |workspace| {
                            workspace.terminal_key(key, held);
                            Flow::Continue
                        });
                        return;
                    }
                }
                // Ctrl-V and Shift-Insert put what has been copied into a
                // line of the window's own that is being typed in. (In the
                // note they are the editor's keys, and pasting is `p`.)
                if self.workspace.in_field() && pastes(&event, self.modifiers) {
                    if let Some(text) = copied_text() {
                        self.input(event_loop, |workspace| {
                            workspace.text_input(&text);
                            Flow::Continue
                        });
                    }
                    return;
                }
                for press in translate(&event, self.modifiers) {
                    self.input(event_loop, |workspace| workspace.key(press));
                }
            }
            // What an input method is composing is shown where it will
            // go, and is not typed until it is done with.
            WindowEvent::Ime(Ime::Preedit(text, _)) => {
                if let Some(screen) = &mut self.screen {
                    screen.ui.set_preedit(&text);
                    screen.window.request_redraw();
                }
            }
            WindowEvent::Ime(Ime::Disabled) => {
                if let Some(screen) = &mut self.screen {
                    screen.ui.set_preedit("");
                    screen.window.request_redraw();
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if let Some(screen) = &mut self.screen {
                    screen.ui.set_preedit("");
                }
                self.input(event_loop, |workspace| {
                    workspace.text_input(&text);
                    Flow::Continue
                });
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = (position.x as f32, position.y as f32);
                // With the button down, the text from where it went down to
                // here is selected.
                if let Some(from) = self.pressed {
                    // A press that has hardly moved is a click, and not the
                    // start of a selection: no hand is that steady, and the
                    // line that was clicked on may have changed under the
                    // pointer, being now the cursor's and shown as written.
                    if !self.dragging {
                        if !far(self.press_point, self.mouse, self.slack()) {
                            return;
                        }
                        self.dragging = true;
                    }
                    let to = self.screen.as_ref().and_then(|s| {
                        let rope = self.workspace.tab().editor.rope();
                        s.ui.hit_text(self.mouse.0, self.mouse.1, rope)
                    });
                    if let Some(to) = to {
                        self.input(event_loop, |workspace| {
                            workspace.drag(from, to);
                            Flow::Continue
                        });
                    }
                    return;
                }
                // What the pointer is over is shown as such: drawn again
                // only when that changes.
                let edge = self.edge();
                let Some(screen) = &mut self.screen else {
                    return;
                };
                let rope = self.workspace.tab().editor.rope();
                let over = screen.ui.point(self.mouse.0, self.mouse.1, rope);
                // The pointer says what a press here would do.
                let cursor = match (edge, &over) {
                    (Some(ResizeDirection::West | ResizeDirection::East), _) => {
                        CursorIcon::EwResize
                    }
                    (Some(ResizeDirection::North | ResizeDirection::South), _) => {
                        CursorIcon::NsResize
                    }
                    (Some(ResizeDirection::NorthWest | ResizeDirection::SouthEast), _) => {
                        CursorIcon::NwseResize
                    }
                    (Some(ResizeDirection::NorthEast | ResizeDirection::SouthWest), _) => {
                        CursorIcon::NeswResize
                    }
                    (None, Some(Target::Text(_) | Target::OtherPane | Target::Terminal)) => {
                        CursorIcon::Text
                    }
                    (None, Some(Target::Inside | Target::Window(_)) | None) => CursorIcon::Default,
                    (None, Some(_)) => CursorIcon::Pointer,
                };
                // In the text there is nothing to show for it.
                let over = over.filter(|target| {
                    !matches!(
                        target,
                        Target::Text(_) | Target::Checkbox(_) | Target::OtherPane
                    )
                });
                // (Nor on a page of a Typst note's preview.)
                let over = over.filter(|target| !matches!(target, Target::Page(..)));
                if over != self.hovered {
                    match over {
                        Some(Target::Row(row) | Target::RowButton(row, _)) => {
                            self.workspace.picker_point(row);
                        }
                        Some(Target::Setting(row) | Target::SettingPart(row, _)) => {
                            self.workspace.settings_point(row);
                        }
                        _ => {}
                    }
                    self.hovered = over;
                    screen.window.request_redraw();
                }
                self.point_with(cursor);
            }
            // The pointer has gone: it is over nothing here.
            WindowEvent::CursorLeft { .. } => {
                self.mouse = (-1.0, -1.0);
                if let Some(screen) = &mut self.screen {
                    let rope = self.workspace.tab().editor.rope();
                    screen.ui.point(-1.0, -1.0, rope);
                    if self.hovered.take().is_some() {
                        screen.window.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.pressed = None,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                // On an edge of a window that draws its own frame, a press
                // is the start of resizing it.
                if let (Some(edge), Some(screen)) = (self.edge(), &self.screen) {
                    let _ = screen.window.drag_resize_window(edge);
                    return;
                }
                self.leave_page();
                let overlay_open = !matches!(self.workspace.overlay(), Overlay::None);
                let hit = self.pressed_on();
                // The window's own buttons, and the bar it is moved by.
                if let Some(Target::Window(part)) = hit {
                    self.pressed = None;
                    self.hovered = None;
                    return self.frame_pressed(event_loop, part);
                }
                // Clicks in quick succession on one place count up: the
                // second selects a word, the third a line.
                let shift = self.modifiers.shift_key();
                let mut click = None;
                self.pressed = None;
                if let (Some(Target::Text(pos)), false) = (&hit, overlay_open) {
                    let this = Click::after(self.clicked, *pos, self.mouse, self.slack());
                    self.clicked = Some(this);
                    self.pressed = Some(this.pos);
                    (self.press_point, self.dragging) = (self.mouse, false);
                    click = Some(this);
                }
                // A click on a page of a Typst note's preview goes to where
                // what is there was written. Where that is has to be asked
                // of what typeset it; the cursor is put there when the
                // answer has come.
                if let (Some(Target::Page(page, x, y)), Some(screen)) = (&hit, &self.screen) {
                    screen.ui.find_written(*page, *x, *y);
                }
                // A click on something does that thing; a click away from a
                // menu or list that is up puts it away.
                if overlay_open || hit.is_some() {
                    self.input(event_loop, |workspace| {
                        match hit {
                            Some(Target::Row(row)) => return workspace.picker_click(row, None),
                            Some(Target::RowButton(row, button)) => {
                                return workspace.picker_click(row, Some(button));
                            }
                            Some(Target::MenuEntry(entry)) => return workspace.menu_click(entry),
                            Some(Target::Setting(row)) => {
                                return workspace.settings_click(row, None);
                            }
                            Some(Target::SettingPart(row, part)) => {
                                return workspace.settings_click(row, Some(part));
                            }
                            Some(Target::Inside | Target::Window(_) | Target::OtherPane) => {}
                            // (Asked after above; nothing is done till then.)
                            Some(Target::Page(..)) => {}
                            // (A list that is up has every click, so what is
                            // under it is not found: this is a click away.)
                            None => workspace.click(None),
                            Some(Target::Text(pos)) => match click {
                                // (The word, or the line, that the first of
                                // the clicks was on.)
                                Some(click) if click.count > 1 => {
                                    workspace.click_again(click.pos, click.count);
                                }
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
                            Some(Target::Terminal) => workspace.focus_terminal(true),
                            Some(Target::Label(label)) => workspace.find_by_label(&label),
                            Some(Target::Command(command)) => {
                                return workspace.run_command(command);
                            }
                            Some(Target::Menu) => workspace.open_menu(),
                            Some(Target::Tab(tab)) => workspace.show_tab(tab),
                        }
                        Flow::Continue
                    });
                    // What is under the pointer may be something else now.
                    self.hovered = None;
                }
            }
            // The other button: other spellings of a misspelled word, and
            // anywhere else the menu of everything there is to do.
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.leave_page();
                let hit = self.pressed_on();
                self.pressed = None;
                self.input(event_loop, |workspace| {
                    workspace.context_click(match hit {
                        Some(Target::Text(pos)) => Some(pos),
                        _ => None,
                    });
                    Flow::Continue
                });
                self.hovered = None;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // In lines of text: three to a notch of a wheel, and as
                // far as it says for something finer.
                let exactly = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -(y * 3.0),
                    MouseScrollDelta::PixelDelta(position) => -(position.y as f32 / 24.0),
                };
                // A list moves by whole rows. What a slow turn leaves over
                // is kept for the next, so that a slow turn moves it too:
                // a touchpad says a little at a time, and each little
                // rounded to nothing was nothing at all.
                let listed = matches!(
                    self.workspace.overlay(),
                    Overlay::Picker(_) | Overlay::Settings(_)
                );
                // (So does a terminal, which is rows and nothing between.)
                let (x, y) = self.mouse;
                let on_rows = match self.workspace.overlay() {
                    Overlay::None => {
                        (self.screen.as_ref()).is_some_and(|screen| screen.ui.over_terminal(x, y))
                    }
                    _ => listed,
                };
                let lines = whole_of(&mut self.wheel_rest, if on_rows { exactly } else { 0.0 });
                let Some(screen) = &mut self.screen else {
                    return;
                };
                // The wheel moves what the pointer is over: a list that is
                // up, the side panel, the pages of a Typst note, the note.
                // (A list moves under the pointer and what is selected with
                // it, so that the selection stays where it was in the window.)
                if matches!(self.workspace.overlay(), Overlay::Picker(_)) {
                    screen.ui.scroll_list(lines);
                    self.workspace.picker_scroll(lines);
                } else if matches!(self.workspace.overlay(), Overlay::Settings(_)) {
                    screen.ui.scroll_list(lines);
                    self.workspace.settings_scroll(lines);
                } else if !matches!(self.workspace.overlay(), Overlay::None) {
                    return;
                } else if screen.ui.over_side(self.mouse.0) {
                    screen.ui.scroll_side(exactly);
                } else if on_rows {
                    // Back through what has gone off the top of it.
                    self.workspace.scroll_terminal(lines);
                } else if screen.ui.over_agent(self.mouse.0) {
                    screen.ui.scroll_agent(exactly);
                } else if screen.ui.over_preview(self.mouse.0) {
                    screen.ui.scroll_preview(exactly);
                } else if screen.ui.over_other(self.mouse.0) {
                    // (The keys stay in the pane they are in.)
                    let view = &mut self.workspace.view();
                    screen.ui.scroll_other(&mut self.fonts, view, exactly);
                } else {
                    screen
                        .ui
                        .scroll_by(&mut self.fonts, &mut self.workspace.view(), exactly);
                }
                screen.window.request_redraw();
            }
            _ => {}
        }
    }
}

/// What the window is called: the note, and the vault it is in.
fn title(workspace: &Workspace) -> String {
    let vault = folio_app::vaults::name(workspace.session().root());
    format!("{} - {vault} - folio", workspace.tab().path)
}

/// A click on the note's text: when it was, where in the text and where in
/// the window, and how many there have been in quick succession.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Click {
    when: Instant,
    pos: usize,
    point: (f32, f32),
    count: u32,
}

impl Click {
    /// The click that a press is, coming after the last one. One soon after
    /// another in the same place counts up: the second selects a word, the
    /// third a line.
    ///
    /// "The same place" is the same place in the window, and such a click
    /// is on what the first of them was on. The first click moves the
    /// cursor to its line, which is then shown as written, and what is
    /// under the pointer after that may not be what was pointed at.
    fn after(last: Option<Click>, pos: usize, point: (f32, f32), slack: f32) -> Click {
        let quick = |last: &Click| {
            last.when.elapsed() < Duration::from_millis(450) && !far(last.point, point, slack)
        };
        match last.filter(quick) {
            Some(last) if last.count < 3 => Click {
                when: Instant::now(),
                count: last.count + 1,
                ..last
            },
            _ => Click {
                when: Instant::now(),
                pos,
                point,
                count: 1,
            },
        }
    }
}

/// The whole rows in what the wheel has turned, with what was left over
/// from before; what is left over now is kept. (Turned by nothing, there is
/// nothing left over: the wheel is being turned over something else. And
/// turned the other way, it starts from nothing: what was left over was
/// on the way to a row that is no longer wanted.)
fn whole_of(rest: &mut f32, turned: f32) -> isize {
    if turned == 0.0 || *rest * turned < 0.0 {
        *rest = 0.0;
    }
    *rest += turned;
    let whole = rest.trunc();
    *rest -= whole;
    whole as isize
}

/// Whether one place in the window is more than a little way from another.
fn far(from: (f32, f32), to: (f32, f32), slack: f32) -> bool {
    (to.0 - from.0).hypot(to.1 - from.1) > slack
}

/// Whether a key is one that pastes: Ctrl-V, or Shift-Insert.
fn pastes(event: &KeyEvent, modifiers: ModifiersState) -> bool {
    let (ctrl, alt, shift) = (
        modifiers.control_key(),
        modifiers.alt_key(),
        modifiers.shift_key(),
    );
    match &event.logical_key {
        WinitKey::Named(NamedKey::Insert) => shift && !ctrl && !alt,
        WinitKey::Named(NamedKey::Paste) => true,
        WinitKey::Character(text) => ctrl && !alt && text.eq_ignore_ascii_case("v"),
        _ => false,
    }
}

/// Whether a key is one that pastes into a terminal: Ctrl-Shift-V, or
/// Shift-Insert. (Ctrl-V by itself is for the program in it.)
fn terminal_pastes(key: &WinitKey, (ctrl, alt, shift): (bool, bool, bool)) -> bool {
    match key {
        WinitKey::Named(NamedKey::Insert) => shift && !ctrl && !alt,
        WinitKey::Named(NamedKey::Paste) => true,
        WinitKey::Character(text) => ctrl && shift && !alt && text.eq_ignore_ascii_case("v"),
        _ => false,
    }
}

/// The key of a terminal that a key is, if it is one the editor has no
/// name for: a function key, or Insert.
fn terminal_other(key: &WinitKey) -> Option<Other> {
    let WinitKey::Named(named) = key else {
        return None;
    };
    // (F11 is the window's own, there as anywhere: it puts the window over
    // the whole screen.)
    let functions = [
        (NamedKey::F1, 1),
        (NamedKey::F2, 2),
        (NamedKey::F3, 3),
        (NamedKey::F4, 4),
        (NamedKey::F5, 5),
        (NamedKey::F6, 6),
        (NamedKey::F7, 7),
        (NamedKey::F8, 8),
        (NamedKey::F9, 9),
        (NamedKey::F10, 10),
        (NamedKey::F12, 12),
    ];
    if *named == NamedKey::Insert {
        return Some(Other::Insert);
    }
    let function = functions.iter().find(|(key, _)| key == named)?;
    Some(Other::Function(function.1))
}

/// The text that has been copied, if what has been copied is text.
fn copied_text() -> Option<String> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    (!text.is_empty()).then_some(text)
}

/// Turn a key event into editor key presses.
fn translate(event: &KeyEvent, modifiers: ModifiersState) -> Vec<KeyPress> {
    let held = (
        modifiers.control_key(),
        modifiers.alt_key(),
        modifiers.shift_key(),
    );
    let code = match event.physical_key {
        PhysicalKey::Code(code) => Some(code),
        PhysicalKey::Unidentified(_) => None,
    };
    presses(&event.logical_key, event.text.as_deref(), code, held)
}

/// The letter that is on a key of a keyboard for English.
fn latin_of(code: KeyCode) -> Option<char> {
    use KeyCode::*;
    let keys = [
        (KeyA, 'a'),
        (KeyB, 'b'),
        (KeyC, 'c'),
        (KeyD, 'd'),
        (KeyE, 'e'),
        (KeyF, 'f'),
        (KeyG, 'g'),
        (KeyH, 'h'),
        (KeyI, 'i'),
        (KeyJ, 'j'),
        (KeyK, 'k'),
        (KeyL, 'l'),
        (KeyM, 'm'),
        (KeyN, 'n'),
        (KeyO, 'o'),
        (KeyP, 'p'),
        (KeyQ, 'q'),
        (KeyR, 'r'),
        (KeyS, 's'),
        (KeyT, 't'),
        (KeyU, 'u'),
        (KeyV, 'v'),
        (KeyW, 'w'),
        (KeyX, 'x'),
        (KeyY, 'y'),
        (KeyZ, 'z'),
        (BracketLeft, '['),
        (BracketRight, ']'),
    ];
    keys.iter()
        .find(|(key, _)| *key == code)
        .map(|(_, letter)| *letter)
}

/// The character that Ctrl makes a command of. A capital is the same
/// command as its small letter: Caps Lock is no reason for Ctrl-W to stop
/// working. And where the layout has no Latin letter on the key, it is the
/// key that is meant: the letter that is on it on a keyboard for English.
fn command_char(typed: Option<char>, code: Option<KeyCode>) -> Option<char> {
    match typed {
        Some(typed) if typed.is_ascii() => Some(typed.to_ascii_lowercase()),
        other => code.and_then(latin_of).or(other),
    }
}

/// The key presses that a key is: what it is on this layout, the text it
/// types if it types any, which key of the keyboard it is, and whether
/// Ctrl, Alt and Shift are held.
fn presses(
    logical: &WinitKey,
    text: Option<&str>,
    code: Option<KeyCode>,
    (ctrl, alt, shift): (bool, bool, bool),
) -> Vec<KeyPress> {
    let typed = |text: &str, alt: bool| -> Vec<KeyPress> {
        let printed = text.chars().filter(|c| !c.is_control());
        let press = |c| KeyPress {
            key: Key::Char(c),
            ctrl: false,
            alt,
            shift: false,
        };
        printed.map(press).collect()
    };
    match logical {
        // An accent that waits for a letter, and then Space, is the accent
        // by itself: the key is Space, and what it types is not a space.
        WinitKey::Named(NamedKey::Space)
            if !ctrl && !alt && text.is_some_and(|text| !text.trim().is_empty()) =>
        {
            typed(text.unwrap_or_default(), false)
        }
        WinitKey::Named(named) => {
            let key = match named {
                NamedKey::Enter => Key::Enter,
                NamedKey::Escape => Key::Esc,
                NamedKey::Backspace => Key::Backspace,
                NamedKey::Delete => Key::Delete,
                NamedKey::Tab => Key::Tab,
                NamedKey::ArrowLeft => Key::Left,
                NamedKey::ArrowRight => Key::Right,
                NamedKey::ArrowUp => Key::Up,
                NamedKey::ArrowDown => Key::Down,
                NamedKey::Home => Key::Home,
                NamedKey::End => Key::End,
                NamedKey::PageUp => Key::PageUp,
                NamedKey::PageDown => Key::PageDown,
                NamedKey::Space => Key::Char(' '),
                _ => return Vec::new(),
            };
            vec![KeyPress {
                key,
                ctrl,
                alt,
                shift,
            }]
        }
        // Ctrl with a letter is a command. (Ctrl and Alt together is how
        // AltGr arrives on Windows, and that produces ordinary text.)
        WinitKey::Character(on_key) if ctrl && !alt => command_char(on_key.chars().next(), code)
            .map(|c| KeyPress {
                key: Key::Char(c),
                ctrl: true,
                alt: false,
                shift: false,
            })
            .into_iter()
            .collect(),
        // Alt with a key is a key of its own, and not the character that
        // the key types without it.
        WinitKey::Character(on_key) => typed(text.unwrap_or(on_key), alt && !ctrl),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_in_one_place_count_up_and_are_on_what_the_first_was_on() {
        let first = Click::after(None, 10, (100.0, 50.0), 4.0);
        assert_eq!((first.pos, first.count), (10, 1));
        // The line has been shown as written since, so that another
        // character is under the pointer; which has moved a hair, too.
        let second = Click::after(Some(first), 14, (101.0, 51.0), 4.0);
        assert_eq!((second.pos, second.count), (10, 2));
        let third = Click::after(Some(second), 14, (101.0, 50.0), 4.0);
        assert_eq!((third.pos, third.count), (10, 3));
        // A fourth starts again, where it is.
        let fourth = Click::after(Some(third), 14, (101.0, 50.0), 4.0);
        assert_eq!((fourth.pos, fourth.count), (14, 1));
        // Somewhere else is a click of its own, and so is one long after.
        let away = Click::after(Some(first), 30, (160.0, 50.0), 4.0);
        assert_eq!((away.pos, away.count), (30, 1));
        let long_ago = Click {
            when: Instant::now() - Duration::from_secs(2),
            ..first
        };
        let late = Click::after(Some(long_ago), 12, (100.0, 50.0), 4.0);
        assert_eq!((late.pos, late.count), (12, 1));
        // A press that has hardly moved has not moved.
        assert!(!far((100.0, 50.0), (102.0, 52.0), 4.0));
        assert!(far((100.0, 50.0), (104.0, 53.0), 4.0));
    }

    #[test]
    fn a_slow_turn_of_the_wheel_moves_a_list_too() {
        // A touchpad says a third of a row at a time.
        let mut rest = 0.0;
        let moved: Vec<isize> = (0..6).map(|_| whole_of(&mut rest, 0.34)).collect();
        assert_eq!(moved, [0, 0, 1, 0, 0, 1]);
        // A notch of a wheel is three rows at once, either way.
        assert_eq!(whole_of(&mut rest, 3.0), 3);
        assert_eq!(whole_of(&mut rest, -3.0), -3);
        // Back the other way starts from nothing.
        let mut rest = 0.0;
        assert_eq!(whole_of(&mut rest, 0.6), 0);
        assert_eq!(whole_of(&mut rest, -0.5), 0);
        assert_eq!(whole_of(&mut rest, -0.9), -1);
        assert_eq!(whole_of(&mut rest, -0.3), 0);
        assert_eq!(whole_of(&mut rest, -0.3), -1);
        // Over something that is not a list, nothing is kept.
        assert_eq!(whole_of(&mut rest, 0.0), 0);
        assert_eq!(rest, 0.0);
    }

    #[test]
    fn keys_are_what_they_mean_whatever_the_keyboard_is_set_to() {
        let character = |c: &str| WinitKey::Character(c.into());
        let plain = |c| vec![KeyPress::plain(Key::Char(c))];
        let none = (false, false, false);
        let (ctrl, alt, alt_gr) = (
            (true, false, false),
            (false, true, false),
            (true, true, false),
        );
        let w = Some(KeyCode::KeyW);

        // A letter is the letter, and with Shift or Caps Lock its capital.
        assert_eq!(presses(&character("w"), Some("w"), w, none), plain('w'));
        assert_eq!(presses(&character("W"), Some("W"), w, none), plain('W'));
        // Ctrl with it is one command, whichever of them it is.
        assert_eq!(
            presses(&character("w"), None, w, ctrl),
            [KeyPress::ctrl('w')]
        );
        assert_eq!(
            presses(&character("W"), None, w, ctrl),
            [KeyPress::ctrl('w')]
        );
        // And on a layout with no Latin letter there, it is the key.
        assert_eq!(
            presses(&character("\u{446}"), None, w, ctrl),
            [KeyPress::ctrl('w')]
        );
        assert_eq!(
            presses(
                &character("\u{445}"),
                None,
                Some(KeyCode::BracketLeft),
                ctrl
            ),
            [KeyPress::ctrl('[')]
        );
        // (Typed without Ctrl, it is the letter of that layout.)
        assert_eq!(
            presses(&character("\u{446}"), Some("\u{446}"), w, none),
            plain('\u{446}')
        );
        // Ctrl with something that is not a letter is as it was.
        assert_eq!(
            presses(&character("]"), None, None, ctrl),
            [KeyPress::ctrl(']')]
        );

        // Alt with a letter is not the letter typed.
        let with_alt = presses(&character("w"), Some("w"), w, alt);
        assert_eq!(with_alt.len(), 1);
        assert!(with_alt[0].alt && !with_alt[0].ctrl);
        // AltGr, which is Ctrl and Alt together, types what it types.
        assert_eq!(
            presses(&character("q"), Some("@"), None, alt_gr),
            plain('@')
        );

        // An accent and then Space is the accent, and Space is a space.
        let space = WinitKey::Named(NamedKey::Space);
        assert_eq!(presses(&space, Some("\u{b4}"), None, none), plain('\u{b4}'));
        assert_eq!(presses(&space, Some(" "), None, none), plain(' '));
        assert_eq!(presses(&space, None, None, none), plain(' '));
        // An accent and then a letter is the letter with it.
        assert_eq!(
            presses(&character("e"), Some("\u{e9}"), None, none),
            plain('\u{e9}')
        );
        // A key that is not one of the editor's is nothing.
        assert!(presses(&WinitKey::Named(NamedKey::F5), None, None, none).is_empty());
        let enter = presses(&WinitKey::Named(NamedKey::Enter), Some("\r"), None, ctrl);
        assert_eq!((enter[0].key, enter[0].ctrl), (Key::Enter, true));
    }
}
