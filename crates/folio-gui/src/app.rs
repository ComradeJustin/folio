//! The window: input in, frames out. Everything in between is the workspace.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context;
use folio_app::{Flow, Overlay, Workspace, attach};
use folio_editor::{Clipboard, Key, KeyPress, parse_keys};
use folio_typst::Renderer;
use glyphon::FontSystem;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key as WinitKey, ModifiersState, NamedKey},
    window::{CursorIcon, Fullscreen, Icon, ResizeDirection, Window, WindowId},
};

use crate::{
    gfx::{Gpu, Painter},
    icon,
    view::{Chrome, Frame, Target, Ui},
};

pub enum UserEvent {
    /// Something arrived for the workspace: an edit from another writer, or
    /// search results.
    Wake,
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
}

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
        let fits = (320.0..=16384.0).contains(&width) && (240.0..=16384.0).contains(&height);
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
    // Declared last so that it is dropped after the surface that draws to it.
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
    /// The last click on the text: when, where, and how many in a row.
    clicked: Option<(Instant, usize, u32)>,
    /// What the pointer was over when it last moved.
    hovered: Option<Target>,
    /// When the bar across the top was last clicked: twice in quick
    /// succession makes the window as large as it can be, or as it was.
    bar_clicked: Option<Instant>,
    /// The size the window is when it is not as large as it can be.
    kept: Kept,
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
        clicked: None,
        hovered: None,
        bar_clicked: None,
        kept,
        proxy: event_loop.create_proxy(),
        options,
        failure: None,
    };
    event_loop.run_app(&mut app)?;
    // (But not by a window that was only opened to check something.)
    if let Some(file) = &app.options.state
        && app.options.exit_after.is_none()
    {
        app.kept.write(file);
    }

    if app.options.dump_text {
        print!("{}", app.workspace.tab().editor.text());
    }
    app.workspace.shutdown();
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
    fn create_screen(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<Screen> {
        // On Windows the window draws its own bar and buttons, in its own
        // colours. Elsewhere the system's frame is what has been tried.
        let own_frame = cfg!(windows) && !self.options.system_frame;
        let attributes = Window::default_attributes()
            .with_title(title(&self.workspace))
            .with_inner_size(LogicalSize::new(self.kept.width, self.kept.height))
            .with_min_inner_size(LogicalSize::new(420.0, 300.0))
            .with_maximized(self.kept.maximized)
            .with_decorations(!own_frame)
            .with_window_icon(Icon::from_rgba(icon::rgba(32), 32, 32).ok())
            .with_active(!self.options.no_focus);
        #[cfg(windows)]
        let attributes = {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes
                // (A window without the system's frame still has its shadow.)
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
        Ok(Screen {
            ui,
            painter,
            surface,
            config,
            gpu,
            own_frame,
            cursor: CursorIcon::Default,
            formats: (format, plain),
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

    /// Another vault is being shown: what the window kept for the last one
    /// is let go, and pictures are made from the files of this one.
    fn enter_vault(&mut self) {
        let wake = waker(&self.proxy);
        let renderer = Renderer::new(Some(self.workspace.session().root()), move || wake());
        if let Some(screen) = &mut self.screen {
            screen.ui.new_vault(renderer);
        }
        (self.pressed, self.clicked, self.hovered) = (None, None, None);
    }

    fn refresh(&mut self) {
        let Some(screen) = &mut self.screen else {
            return;
        };
        if let Some(scroll) = self.workspace.take_scroll() {
            screen.ui.scroll(scroll);
        }
        let talking = (self.workspace.agent()).is_some_and(|talk| talk.focused && !talk.hidden);
        let typing = talking
            || self.workspace.tab().editor.wants_text()
            || matches!(
                self.workspace.overlay(),
                Overlay::Picker(_) | Overlay::Input(_)
            );
        screen.window.set_ime_allowed(typing);
        screen.window.set_title(&title(&self.workspace));
        // Over the whole screen, or not, as was last asked for.
        let whole = self.workspace.fullscreen();
        if whole != screen.window.fullscreen().is_some() {
            screen
                .window
                .set_fullscreen(whole.then_some(Fullscreen::Borderless(None)));
        }
        if screen.own_frame {
            screen.ui.set_chrome(Some(Chrome {
                maximized: screen.window.is_maximized(),
                fullscreen: whole,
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
            Frame::Close => event_loop.exit(),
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
            ..
        } = screen;

        // What is to be drawn is worked out first, since the theme says
        // which format it is drawn in.
        ui.layout(&mut self.fonts, &mut self.workspace.view());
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
            UserEvent::Wake => {
                self.workspace.pump();
                // (What arrived may have been a folder to open as a vault.)
                if self.workspace.take_vault_changed() {
                    self.enter_vault();
                }
                self.refresh();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::DroppedFile(file) => {
                self.input(event_loop, |workspace| {
                    workspace.drop_file(&file);
                    Flow::Continue
                });
            }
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
                for press in translate(&event, self.modifiers) {
                    self.input(event_loop, |workspace| workspace.key(press));
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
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
                    (None, Some(Target::Text(_))) => CursorIcon::Text,
                    (None, Some(Target::Inside | Target::Window(_)) | None) => CursorIcon::Default,
                    (None, Some(_)) => CursorIcon::Pointer,
                };
                // In the text there is nothing to show for it.
                let over =
                    over.filter(|target| !matches!(target, Target::Text(_) | Target::Checkbox(_)));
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
                let overlay_open = !matches!(self.workspace.overlay(), Overlay::None);
                let hit = self.screen.as_ref().and_then(|s| {
                    s.ui.hit(
                        self.mouse.0,
                        self.mouse.1,
                        self.workspace.tab().editor.rope(),
                    )
                });
                // The window's own buttons, and the bar it is moved by.
                if let Some(Target::Window(part)) = hit {
                    self.pressed = None;
                    self.hovered = None;
                    return self.frame_pressed(event_loop, part);
                }
                // Clicks in quick succession on one place count up: the
                // second selects a word, the third a line.
                let shift = self.modifiers.shift_key();
                let mut clicks = 1;
                self.pressed = None;
                if let (Some(Target::Text(pos)), false) = (&hit, overlay_open) {
                    let quick = |(when, at, _): &(Instant, usize, u32)| {
                        when.elapsed() < Duration::from_millis(450) && at.abs_diff(*pos) <= 1
                    };
                    clicks = match self.clicked.filter(quick) {
                        Some((_, _, count)) => count % 3 + 1,
                        None => 1,
                    };
                    self.clicked = Some((Instant::now(), *pos, clicks));
                    self.pressed = Some(*pos);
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
                            Some(Target::Inside | Target::Window(_)) => {}
                            // (A list that is up has every click, so what is
                            // under it is not found: this is a click away.)
                            None => workspace.click(None),
                            Some(Target::Text(pos)) => match clicks {
                                // With Shift, from the cursor to the click.
                                1 if shift => workspace.drag(workspace.tab().editor.cursor(), pos),
                                1 => workspace.click(Some(pos)),
                                again => workspace.click_again(pos, again),
                            },
                            Some(Target::Checkbox(pos)) => workspace.toggle_checkbox_at(pos),
                            Some(Target::Heading(line)) => workspace.goto_line(line),
                            Some(Target::Note(path)) => workspace.open_path(&path, None),
                            Some(Target::Folder(folder)) => workspace.toggle_folder(&folder),
                            Some(Target::Agent) => workspace.focus_agent(true),
                            Some(Target::AgentChoice(choice)) => workspace.agent_choice(choice),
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
                let hit = self.screen.as_ref().and_then(|s| {
                    let rope = self.workspace.tab().editor.rope();
                    s.ui.hit(self.mouse.0, self.mouse.1, rope)
                });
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
                let lines = exactly.round() as isize;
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
                    screen.ui.scroll_side(lines);
                } else if screen.ui.over_agent(self.mouse.0) {
                    screen.ui.scroll_agent(lines);
                } else if screen.ui.over_preview(self.mouse.0) {
                    screen.ui.scroll_preview(lines);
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

/// Turn a key event into editor key presses.
fn translate(event: &KeyEvent, modifiers: ModifiersState) -> Vec<KeyPress> {
    let (ctrl, alt, shift) = (
        modifiers.control_key(),
        modifiers.alt_key(),
        modifiers.shift_key(),
    );
    match &event.logical_key {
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
        WinitKey::Character(text) if ctrl && !alt => text
            .chars()
            .next()
            .map(|c| KeyPress {
                key: Key::Char(c),
                ctrl: true,
                alt: false,
                shift: false,
            })
            .into_iter()
            .collect(),
        WinitKey::Character(fallback) => {
            let text = event.text.as_ref().unwrap_or(fallback);
            text.chars()
                .filter(|c| !c.is_control())
                .map(|c| KeyPress::plain(Key::Char(c)))
                .collect()
        }
        _ => Vec::new(),
    }
}
