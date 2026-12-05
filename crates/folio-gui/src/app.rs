//! Runs the window: sends input to the [`Workspace`] and draws its frames. All
//! other logic is in the workspace.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context;
use folio_app::{Flow, Overlay, Workspace, clipboard, terminal::Other};
use folio_editor::{Key, KeyPress, parse_keys};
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
    /// Workspace input from another source: an edit by another writer, or
    /// search results.
    Wake,
    #[cfg(target_os = "linux")]
    FileDrop,
    Quit,
}

pub struct Options {
    /// Keys to type when the window opens, in Vim notation.
    pub keys: String,
    /// Time after which the window closes, for automated checks.
    pub exit_after: Option<Duration>,
    /// True to print the text of the active note when the window closes, for
    /// automated checks.
    pub dump_text: bool,
    /// True to open the window without keyboard focus, so an automated run
    /// takes no keys that the user types elsewhere.
    pub no_focus: bool,
    /// True if the system draws the window frame: the title bar and buttons.
    pub system_frame: bool,
    /// File that stores the window size between starts, if any.
    pub state: Option<PathBuf>,
    /// Data folder for the system web view, if any. The web view shows pages of
    /// output.
    pub web_data: Option<PathBuf>,
}

/// Interval of the window loop while the GTK loop runs beside it, as
/// [`web::turn`] requires. Without it, nothing runs the GTK loop while the
/// window is idle, and a page does not move.
const TURN: Duration = Duration::from_millis(8);

/// The window size at exit, in pixels before the display scale, and whether the
/// window was maximized.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    width: f64,
    height: f64,
    maximized: bool,
}

impl Kept {
    /// Window size at the first start.
    const USUAL: Kept = Kept {
        width: 1040.0,
        height: 760.0,
        maximized: false,
    };

    const LEAST: (f64, f64) = (120.0, 80.0);

    /// Returns the size stored in `file`, if it exists and is a valid window
    /// size.
    fn read(file: &Path) -> Option<Kept> {
        let text = std::fs::read_to_string(file).ok()?;
        let mut parts = text.split_whitespace();
        let width: f64 = parts.next()?.parse().ok()?;
        let height: f64 = parts.next()?.parse().ok()?;
        let maximized = parts.next() == Some("maximized");
        let fits = (Self::LEAST.0..=16384.0).contains(&width)
            && (Self::LEAST.1..=16384.0).contains(&height);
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
    /// True if the window draws its own title bar and buttons, not the system.
    own_frame: bool,
    /// Current pointer shape.
    cursor: CursorIcon,
    /// Surface formats of the window: the usual format, and the plain format if
    /// any. A light theme uses the plain format.
    formats: (wgpu::TextureFormat, Option<wgpu::TextureFormat>),
    /// Pages of output in the note: web views, each a child of the window.
    pages: web::Views<web::System>,
    #[cfg(target_os = "linux")]
    file_drops: Option<guth_wayland_dnd::FileDnd>,
    // Declared last, so it drops after the surface that draws to it and after
    // its child views.
    window: Arc<Window>,
}

struct App {
    workspace: Workspace,
    fonts: FontSystem,
    screen: Option<Screen>,
    modifiers: ModifiersState,
    mouse: (f32, f32),
    /// Text position where the left button went down, while it stays down.
    /// Pointer motion from there selects text.
    pressed: Option<usize>,
    /// Window position where the button went down. `dragging` is true once the
    /// pointer moves farther than the slack.
    press_point: (f32, f32),
    dragging: bool,
    /// Text input position last sent to the input method.
    typing_at: Option<(i32, i32, u32)>,
    /// Wheel motion less than one list row, kept for the next turn.
    wheel_rest: f32,
    /// Last click on the text.
    clicked: Option<Click>,
    /// Item under the pointer at its last move.
    hovered: Option<Target>,
    /// Time of the last click on the title bar. A double click maximizes or
    /// restores the window.
    bar_clicked: Option<Instant>,
    /// Window size when the window is not maximized.
    kept: Kept,
    /// True if pages of output show in the note. False once a web view cannot
    /// be made.
    embedding: bool,
    /// True if the system gave the window the keys while a page of output has
    /// them. The keys go back to the page after the window handles the event.
    refocus: bool,
    proxy: EventLoopProxy<UserEvent>,
    options: Options,
    failure: Option<anyhow::Error>,
}

/// Returns a function that wakes the event loop from another thread.
pub fn waker(proxy: &EventLoopProxy<UserEvent>) -> Arc<dyn Fn() + Send + Sync> {
    let proxy = proxy.clone();
    Arc::new(move || {
        let _ = proxy.send_event(UserEvent::Wake);
    })
}

pub fn event_loop() -> anyhow::Result<EventLoop<UserEvent>> {
    Ok(EventLoop::<UserEvent>::with_user_event().build()?)
}

/// Shows the workspace in a window and runs until the window closes.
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

impl App {
    /// Returns the pointer distance, in window pixels, that still counts as the
    /// same position.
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
            .context("cannot create a drawing surface")?;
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
        // The format without sRGB conversion, if any: see `gfx::target_format`.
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
        // The typesetter runs on a separate thread, which wakes the window when
        // an image is ready.
        let wake = waker(&self.proxy);
        let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
        let mut ui = Ui::new(
            &mut self.fonts,
            renderer,
            config.width,
            config.height,
            window.scale_factor() as f32,
        );
        // Frames of a window come in sequence, so the view can animate.
        ui.set_animated(true);
        if own_frame {
            ui.set_chrome(Some(Chrome {
                maximized: window.is_maximized(),
                fullscreen: false,
            }));
        }
        // Web views show pages of output, and each is made when its page comes
        // into view.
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

    /// Sends input to the workspace and updates the window. Exits the loop if
    /// the workspace returns `Flow::Quit`.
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

    /// Resets the window state of the last vault and makes a renderer for the
    /// files of the new vault.
    fn enter_vault(&mut self) {
        let wake = waker(&self.proxy);
        let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
        if let Some(screen) = &mut self.screen {
            screen.ui.new_vault(renderer);
            screen.pages.clear();
        }
        (self.pressed, self.clicked, self.hovered) = (None, None, None);
    }

    /// Handles events from pages of output: height, key return, wheel at the
    /// scroll limit, and link opens.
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
                // The note scrolls in the pane of the page, and the keys stay
                // where they are.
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
                        true => "folio opened the page in the browser",
                        false => "folio cannot open the browser",
                    });
                }
            }
        }
    }

    /// Takes the keys back from a page of output that has them. Call it on any
    /// button press: the system already gave the keys to the window.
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
        // The source position of a Typst preview click is known: move the
        // cursor there and keep the pages still.
        if let Some((path, byte)) = screen.ui.take_written()
            && self.workspace.show_written(&path, byte)
        {
            let cursor = self.workspace.tab().editor.cursor();
            screen.ui.hold_preview(cursor);
        }
        if let Some(scroll) = self.workspace.take_scroll() {
            screen.ui.scroll(scroll);
        }
        // Apply the current `fetch_packages` setting for Typst packages.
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

    /// Returns the window edge or corner under the pointer, if the window draws
    /// its own frame. Returns `None` if it is maximized or full screen.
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
        // An edge is 5 pixels wide, and a corner extends 14 pixels along both
        // edges, times the scale.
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

    /// Sets the pointer shape to `cursor` if it differs.
    fn point_with(&mut self, cursor: CursorIcon) {
        if let Some(screen) = &mut self.screen
            && screen.cursor != cursor
        {
            screen.cursor = cursor;
            screen.window.set_cursor(cursor);
        }
    }

    /// Focuses the clicked pane before the hit test, and returns the target
    /// under the pointer.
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

    /// Handles a press on a window button or on the title bar.
    fn frame_pressed(&mut self, event_loop: &ActiveEventLoop, part: Frame) {
        let Some(screen) = &self.screen else {
            return;
        };
        let window = screen.window.clone();
        let larger = |workspace: &mut Workspace| match workspace.fullscreen() {
            // Leave full screen first.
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

        // Lay out first, because the theme selects the surface format.
        ui.layout(
            &mut self.fonts,
            &mut self.workspace.view_for_width(ui.picker_columns()),
        );
        // Place or hide each page of output: a web view is a separate window
        // above the drawn frame.
        if self.embedding {
            let tabs = self.workspace.tabs().iter();
            let open: Vec<String> = tabs.map(|tab| tab.path.clone()).collect();
            let (root, keys) = (self.workspace.session().root(), self.workspace.in_output());
            pages.arrange(ui.pages(), &open, root, &ui.page_look(), keys);
            // Without a web view, output text stays in the note and its page
            // opens in the browser, with one message.
            if let Some(why) = pages.refused() {
                tracing::warn!("no web view for pages of output: {why}");
                self.embedding = false;
                self.workspace.set_embedding(false);
                let editor = &mut self.workspace.tab_mut().editor;
                editor.set_message("There is no web view here. Output opens in the browser.");
                window.request_redraw();
            }
        }
        // Send the new terminal grid size to the shell, and redraw at that
        // size.
        if let Some((rows, columns)) = ui.terminal_grid()
            && self.workspace.resize_terminal(rows, columns)
        {
            window.request_redraw();
        }
        // The input method shows its candidates at the text input position.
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
        // An animated scroll needs the next frame too.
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
        // Scripted keys use the same path as typed keys.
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
                                self.workspace.tab_mut().editor.set_message(format!(
                                    "folio cannot accept the dropped file: {reason}"
                                ));
                                self.refresh();
                            }
                            _ => {}
                        }
                    }
                }
            }
            UserEvent::Wake => {
                self.workspace.pump();
                // The wake can carry a folder to open as a vault.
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
        // Each pass runs the GTK loop for GTK web views, and a timer repeats
        // the pass while a page exists.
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
                // A minimized window has size zero and needs no frame.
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
                    // Keep the size only when the window is neither maximized
                    // nor full screen.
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
                // The window state can change the title bar buttons.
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
            // A window without focus has no keys down.
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                self.pressed = None;
            }
            // The window also gets focus while a page of output has the keys:
            // see `about_to_wait`.
            WindowEvent::Focused(true) => self.refocus = true,
            // F11 toggles full screen.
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
            // Ignore synthetic events: they report keys that were down before
            // the window got focus.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                // A terminal with the keys gets all keys, and Ctrl-Shift-V or
                // Shift-Insert pastes, since Ctrl-V goes to the program.
                if self.workspace.in_terminal() {
                    let held = (
                        self.modifiers.control_key(),
                        self.modifiers.alt_key(),
                        self.modifiers.shift_key(),
                    );
                    if terminal_pastes(&event.logical_key, held) {
                        if let Some(text) = clipboard::text() {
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
                if self.workspace.in_field() && pastes(&event, self.modifiers) {
                    if let Some(text) = clipboard::text() {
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
            // Show input method composition text in place, and type it only
            // when it is committed.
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
                // With the button down, select the text from the press position
                // to the pointer.
                if let Some(from) = self.pressed {
                    // Treat a press within the slack as a click: the clicked
                    // line becomes the cursor line and shows as written.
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
                // Show the hover state, and redraw only when it changes.
                let edge = self.edge();
                let Some(screen) = &mut self.screen else {
                    return;
                };
                let rope = self.workspace.tab().editor.rope();
                let over = screen.ui.point(self.mouse.0, self.mouse.1, rope);
                // The pointer shape shows the action of a press here.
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
                // Text, checkboxes and other panes have no hover state.
                let over = over.filter(|target| {
                    !matches!(
                        target,
                        Target::Text(_) | Target::Checkbox(_) | Target::OtherPane
                    )
                });
                // Typst preview pages also have no hover state.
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
            // The pointer left the window, so nothing is under it.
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
                // A press on an edge of a window with its own frame starts a
                // resize.
                if let (Some(edge), Some(screen)) = (self.edge(), &self.screen) {
                    let _ = screen.window.drag_resize_window(edge);
                    return;
                }
                self.leave_page();
                let overlay_open = !matches!(self.workspace.overlay(), Overlay::None);
                let hit = self.pressed_on();
                // Handle the window buttons and the title bar that moves the
                // window.
                if let Some(Target::Window(part)) = hit {
                    self.pressed = None;
                    self.hovered = None;
                    return self.frame_pressed(event_loop, part);
                }
                // Fast clicks on one place count up: the second selects a word,
                // the third a line.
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
                // A click on a Typst preview page moves the cursor to its
                // source after the typesetter returns the position.
                if let (Some(Target::Page(page, x, y)), Some(screen)) = (&hit, &self.screen) {
                    screen.ui.find_written(*page, *x, *y);
                }
                // A click on an item does its action, and a click away from an
                // open menu or list closes it.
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
                            // The source position arrives later, so nothing
                            // happens here.
                            Some(Target::Page(..)) => {}
                            // An open list receives all clicks, so a click with
                            // no target is a click away.
                            None => workspace.click(None),
                            Some(Target::Text(pos)) => match click {
                                // Select the word or line of the first click.
                                Some(click) if click.count > 1 => {
                                    workspace.click_again(click.pos, click.count);
                                }
                                // With Shift, select from the cursor to the
                                // click.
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
                    // The item under the pointer can differ now.
                    self.hovered = None;
                }
            }
            // The right button shows other spellings of a misspelled word, else
            // the menu of all actions.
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
                // Amount in text lines: three per wheel notch, or 24 pixels per
                // line for fine input.
                let exactly = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -(y * 3.0),
                    MouseScrollDelta::PixelDelta(position) => -(position.y as f32 / 24.0),
                };
                // Lists move by whole rows, so keep the remainder of a slow
                // turn: a touchpad sends many small values.
                let listed = matches!(
                    self.workspace.overlay(),
                    Overlay::Picker(_) | Overlay::Settings(_)
                );
                // A terminal also moves by whole rows.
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
                // The wheel scrolls the item under the pointer, and a list
                // scroll keeps the selection at its window position.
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
                    // Scroll back through the terminal scrollback.
                    self.workspace.scroll_terminal(lines);
                } else if screen.ui.over_agent(self.mouse.0) {
                    screen.ui.scroll_agent(exactly);
                } else if screen.ui.over_preview(self.mouse.0) {
                    screen.ui.scroll_preview(exactly);
                } else if screen.ui.over_other(self.mouse.0) {
                    // The keys stay in their pane.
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

/// Returns the window title: the note path, the vault name and `folio`.
fn title(workspace: &Workspace) -> String {
    let vault = folio_app::vaults::name(workspace.session().root());
    format!("{} - {vault} - folio", workspace.tab().path)
}

/// A click on the note text: its time, text position, window position, and the
/// count of clicks in quick succession.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Click {
    when: Instant,
    pos: usize,
    point: (f32, f32),
    count: u32,
}

impl Click {
    /// Returns the click for a press after `last`. A press within 450 ms and
    /// `slack` of `last` counts up to 3 and keeps its text position.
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

/// Returns the whole rows in `turned` plus the stored remainder, and stores the
/// new remainder in `rest`. A zero turn or a change of direction clears the
/// remainder first.
fn whole_of(rest: &mut f32, turned: f32) -> isize {
    if turned == 0.0 || *rest * turned < 0.0 {
        *rest = 0.0;
    }
    *rest += turned;
    let whole = rest.trunc();
    *rest -= whole;
    whole as isize
}

/// Returns true if `to` is more than `slack` pixels from `from`.
fn far(from: (f32, f32), to: (f32, f32), slack: f32) -> bool {
    (to.0 - from.0).hypot(to.1 - from.1) > slack
}

/// Returns true if the key pastes: Ctrl-V or Shift-Insert.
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

/// Returns true if the key pastes into a terminal: Ctrl-Shift-V, Shift-Insert
/// or the Paste key. Ctrl-V goes to the program.
fn terminal_pastes(key: &WinitKey, (ctrl, alt, shift): (bool, bool, bool)) -> bool {
    match key {
        WinitKey::Named(NamedKey::Insert) => shift && !ctrl && !alt,
        WinitKey::Named(NamedKey::Paste) => true,
        WinitKey::Character(text) => ctrl && shift && !alt && text.eq_ignore_ascii_case("v"),
        _ => false,
    }
}

/// Returns the terminal key for a key that the editor does not name: a function
/// key or Insert.
fn terminal_other(key: &WinitKey) -> Option<Other> {
    let WinitKey::Named(named) = key else {
        return None;
    };
    // F11 belongs to the window everywhere, for full screen.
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

/// Returns the editor key presses for a key event.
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

/// Returns the letter on the key at `code` on an English keyboard.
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

/// Returns the command character for a key with Ctrl: lowercase ASCII, so Caps
/// Lock does not change Ctrl-W. If the layout has no Latin letter on the key,
/// returns the letter of that key on an English keyboard.
fn command_char(typed: Option<char>, code: Option<KeyCode>) -> Option<char> {
    match typed {
        Some(typed) if typed.is_ascii() => Some(typed.to_ascii_lowercase()),
        other => code.and_then(latin_of).or(other),
    }
}

/// Returns the key presses of a key from its logical key, text, key code and
/// modifier states.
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
        // A dead accent and Space type the accent: the key is Space, but its
        // text is not a space.
        WinitKey::Named(NamedKey::Space)
            if !ctrl && !alt && text.is_some_and(|text| !text.trim().is_empty()) =>
        {
            typed(text.unwrap_or_default(), false)
        }
        WinitKey::Named(NamedKey::Paste) => vec![KeyPress::ctrl('v')],
        WinitKey::Named(NamedKey::Insert) if shift && !ctrl && !alt => vec![KeyPress::ctrl('v')],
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
        // Ctrl with a letter is a command, but Ctrl with Alt is AltGr on
        // Windows and types text.
        WinitKey::Character(on_key) if ctrl && !alt => command_char(on_key.chars().next(), code)
            .map(|c| KeyPress {
                key: Key::Char(c),
                ctrl: true,
                alt: false,
                shift: false,
            })
            .into_iter()
            .collect(),
        // Alt with a key is a separate key press, not the character that the
        // key types.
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
        // The first click shows its line as written, so another character is
        // under the pointer, which also moves slightly.
        let second = Click::after(Some(first), 14, (101.0, 51.0), 4.0);
        assert_eq!((second.pos, second.count), (10, 2));
        let third = Click::after(Some(second), 14, (101.0, 50.0), 4.0);
        assert_eq!((third.pos, third.count), (10, 3));
        let fourth = Click::after(Some(third), 14, (101.0, 50.0), 4.0);
        assert_eq!((fourth.pos, fourth.count), (14, 1));
        let away = Click::after(Some(first), 30, (160.0, 50.0), 4.0);
        assert_eq!((away.pos, away.count), (30, 1));
        let long_ago = Click {
            when: Instant::now() - Duration::from_secs(2),
            ..first
        };
        let late = Click::after(Some(long_ago), 12, (100.0, 50.0), 4.0);
        assert_eq!((late.pos, late.count), (12, 1));
        assert!(!far((100.0, 50.0), (102.0, 52.0), 4.0));
        assert!(far((100.0, 50.0), (104.0, 53.0), 4.0));
    }

    #[test]
    fn a_small_window_is_restored_and_a_speck_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("window");
        let read = |written: &str| {
            std::fs::write(&file, written).unwrap();
            Kept::read(&file).map(|kept| (kept.width, kept.height, kept.maximized))
        };
        assert_eq!(read("210 150 normal\n"), Some((210.0, 150.0, false)));
        assert_eq!(read("120 80 maximized\n"), Some((120.0, 80.0, true)));
        assert_eq!(read("1 1 normal\n"), None);
        assert_eq!(read("400 40 normal\n"), None);
        assert_eq!(read("20000 600 normal\n"), None);
    }

    #[test]
    fn a_slow_turn_of_the_wheel_moves_a_list_too() {
        // A touchpad sends about a third of a row per event.
        let mut rest = 0.0;
        let moved: Vec<isize> = (0..6).map(|_| whole_of(&mut rest, 0.34)).collect();
        assert_eq!(moved, [0, 0, 1, 0, 0, 1]);
        assert_eq!(whole_of(&mut rest, 3.0), 3);
        assert_eq!(whole_of(&mut rest, -3.0), -3);
        let mut rest = 0.0;
        assert_eq!(whole_of(&mut rest, 0.6), 0);
        assert_eq!(whole_of(&mut rest, -0.5), 0);
        assert_eq!(whole_of(&mut rest, -0.9), -1);
        assert_eq!(whole_of(&mut rest, -0.3), 0);
        assert_eq!(whole_of(&mut rest, -0.3), -1);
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

        assert_eq!(presses(&character("w"), Some("w"), w, none), plain('w'));
        assert_eq!(presses(&character("W"), Some("W"), w, none), plain('W'));
        assert_eq!(
            presses(&character("w"), None, w, ctrl),
            [KeyPress::ctrl('w')]
        );
        assert_eq!(
            presses(&character("W"), None, w, ctrl),
            [KeyPress::ctrl('w')]
        );
        // The character is a non-Latin letter on the W key of another layout.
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
        assert_eq!(
            presses(&character("\u{446}"), Some("\u{446}"), w, none),
            plain('\u{446}')
        );
        assert_eq!(
            presses(&character("]"), None, None, ctrl),
            [KeyPress::ctrl(']')]
        );

        let with_alt = presses(&character("w"), Some("w"), w, alt);
        assert_eq!(with_alt.len(), 1);
        assert!(with_alt[0].alt && !with_alt[0].ctrl);
        assert_eq!(
            presses(&character("q"), Some("@"), None, alt_gr),
            plain('@')
        );

        let space = WinitKey::Named(NamedKey::Space);
        assert_eq!(presses(&space, Some("\u{b4}"), None, none), plain('\u{b4}'));
        assert_eq!(presses(&space, Some(" "), None, none), plain(' '));
        assert_eq!(presses(&space, None, None, none), plain(' '));
        assert_eq!(
            presses(&character("e"), Some("\u{e9}"), None, none),
            plain('\u{e9}')
        );
        assert!(presses(&WinitKey::Named(NamedKey::F5), None, None, none).is_empty());
        let enter = presses(&WinitKey::Named(NamedKey::Enter), Some("\r"), None, ctrl);
        assert_eq!((enter[0].key, enter[0].ctrl), (Key::Enter, true));
    }
}
