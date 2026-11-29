//! The window: input in, frames out.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use folio_editor::{Clipboard, Editor, Key, KeyPress, Keymap, Request, parse_keys};
use folio_ipc::Note;
use glyphon::FontSystem;
use tokio::task::JoinHandle;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::{Key as WinitKey, ModifiersState, NamedKey},
    window::{Window, WindowId},
};

use crate::{
    gfx::{Gpu, Painter},
    session::Session,
    view::{Status, Ui},
};

pub enum UserEvent {
    /// Another writer changed the open note.
    Remote,
    Quit,
}

pub struct Options {
    pub actor: String,
    pub keymap: Keymap,
    /// Keys to type as soon as the window is up, in Vim notation.
    pub keys: String,
    /// Close the window by itself after this long. For automated checks.
    pub exit_after: Option<Duration>,
    /// Print the note's text when the window closes. For automated checks.
    pub dump_text: bool,
    /// Open the window without giving it keyboard focus, so that an
    /// automated run does not swallow what the user is typing elsewhere.
    pub no_focus: bool,
}

struct Screen {
    ui: Ui,
    painter: Painter,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    // Declared last so that it is dropped after the surface that draws to it.
    window: Arc<Window>,
}

struct App {
    session: Session,
    note: Note,
    path: String,
    watcher: JoinHandle<()>,
    editor: Editor,
    fonts: FontSystem,
    screen: Option<Screen>,
    modifiers: ModifiersState,
    mouse: (f32, f32),
    proxy: EventLoopProxy<UserEvent>,
    options: Options,
    failure: Option<anyhow::Error>,
}

/// Open the window on `path` and run until it is closed.
pub fn run(
    session: Session,
    path: String,
    fonts: FontSystem,
    options: Options,
) -> anyhow::Result<()> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();

    let note = session.open(&path)?;
    let watcher = watch(&session, &note, &proxy);
    let editor = new_editor(&note, &options);

    let mut app = App {
        session,
        note,
        path,
        watcher,
        editor,
        fonts,
        screen: None,
        modifiers: ModifiersState::empty(),
        mouse: (0.0, 0.0),
        proxy,
        options,
        failure: None,
    };
    event_loop.run_app(&mut app)?;

    app.watcher.abort();
    if app.options.dump_text {
        print!("{}", app.editor.text());
    }
    app.session.shutdown();
    app.failure.map_or(Ok(()), Err)
}

fn watch(session: &Session, note: &Note, proxy: &EventLoopProxy<UserEvent>) -> JoinHandle<()> {
    let proxy = proxy.clone();
    session.watch(note, move || {
        let _ = proxy.send_event(UserEvent::Remote);
    })
}

fn new_editor(note: &Note, options: &Options) -> Editor {
    let mut editor = Editor::new(note.doc(), &options.actor, options.keymap);
    if let Ok(clipboard) = arboard::Clipboard::new() {
        editor.set_clipboard(Box::new(SystemClipboard(clipboard)));
    }
    editor
}

struct SystemClipboard(arboard::Clipboard);

impl Clipboard for SystemClipboard {
    fn get(&mut self) -> Option<String> {
        self.0.get_text().ok()
    }

    fn set(&mut self, text: &str) {
        let _ = self.0.set_text(text.to_owned());
    }
}

impl App {
    fn create_screen(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<Screen> {
        let attributes = Window::default_attributes()
            .with_title(title(&self.path))
            .with_inner_size(LogicalSize::new(1040.0, 760.0))
            .with_active(!self.options.no_focus);
        let window = Arc::new(event_loop.create_window(attributes)?);

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance
            .create_surface(window.clone())
            .context("could not create a drawing surface")?;
        let gpu = self
            .session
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
        let ui = Ui::new(
            &mut self.fonts,
            config.width,
            config.height,
            window.scale_factor() as f32,
        );
        Ok(Screen {
            ui,
            painter,
            surface,
            config,
            gpu,
            window,
        })
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.failure = Some(error);
        event_loop.exit();
    }

    fn status(&self) -> (String, bool) {
        (self.path.clone(), self.session.is_connected())
    }

    /// Merge whatever other writers have sent since we last looked. Done
    /// before every local action so that it acts on the latest text.
    fn apply_remote(&mut self) {
        let updates = self.note.take_remote_updates();
        if updates.is_empty() {
            return;
        }
        self.editor.apply_remote(&updates);
        if self.note.is_removed() {
            self.editor.set_message("This note was deleted");
        }
        let path = self.note.path();
        if path != self.path {
            self.path = path;
            if let Some(screen) = &self.screen {
                screen.window.set_title(&title(&self.path));
            }
        }
    }

    /// Send out what the editor produced and act on what it asked for.
    fn after_input(&mut self, event_loop: &ActiveEventLoop, request: Option<Request>) {
        for update in self.editor.take_updates() {
            self.note.push_update(update);
        }
        if self.editor.take_needs_sync() {
            self.note.request_sync();
        }
        match request {
            Some(Request::Quit) => event_loop.exit(),
            Some(Request::Save) => match self.session.flush() {
                Ok(()) => self.editor.set_message("Written to disk"),
                Err(e) => self.editor.set_message(format!("Could not write: {e}")),
            },
            Some(Request::Open(path)) => self.open(&path),
            None => {}
        }
        if let Some(screen) = &self.screen {
            screen.window.set_ime_allowed(self.editor.wants_text());
            screen.window.request_redraw();
        }
    }

    /// Switch the window to another note.
    fn open(&mut self, path: &str) {
        match self.session.open(path) {
            Ok(note) => {
                self.watcher.abort();
                self.watcher = watch(&self.session, &note, &self.proxy);
                self.editor = new_editor(&note, &self.options);
                self.path = note.path();
                self.note = note;
                if let Some(screen) = &self.screen {
                    screen.window.set_title(&title(&self.path));
                }
            }
            Err(e) => self.editor.set_message(format!("{e:#}")),
        }
    }

    fn redraw(&mut self) -> anyhow::Result<()> {
        let (path, connected) = self.status();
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
        } = screen;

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

        ui.layout(
            &mut self.fonts,
            &mut self.editor,
            &Status {
                path: &path,
                connected,
            },
        );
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
        Ok(())
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.screen.is_some() {
            return;
        }
        match self.create_screen(event_loop) {
            Ok(screen) => {
                screen.window.set_ime_allowed(self.editor.wants_text());
                screen.window.request_redraw();
                self.screen = Some(screen);
            }
            Err(e) => return self.fail(event_loop, e),
        }
        // Scripted keys take the same path as typed ones.
        let keys = std::mem::take(&mut self.options.keys);
        self.apply_remote();
        for press in parse_keys(&keys) {
            let request = self.editor.key(press);
            self.after_input(event_loop, request);
        }
        if let Some(delay) = self.options.exit_after {
            let proxy = self.proxy.clone();
            self.session.runtime().spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = proxy.send_event(UserEvent::Quit);
            });
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Quit => event_loop.exit(),
            UserEvent::Remote => {
                self.apply_remote();
                self.after_input(event_loop, None);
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
            WindowEvent::Resized(size) => {
                if let Some(screen) = &mut self.screen {
                    screen.config.width = size.width.max(1);
                    screen.config.height = size.height.max(1);
                    screen.surface.configure(&screen.gpu.device, &screen.config);
                    let scale = screen.window.scale_factor() as f32;
                    screen
                        .ui
                        .resize(screen.config.width, screen.config.height, scale);
                    screen.window.request_redraw();
                }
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
            // Synthetic events report keys that were already down when the
            // window gained focus; they are not something the user typed here.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                self.apply_remote();
                for press in translate(&event, self.modifiers) {
                    let request = self.editor.key(press);
                    self.after_input(event_loop, request);
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.apply_remote();
                self.editor.insert_text(&text);
                self.after_input(event_loop, None);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = (position.x as f32, position.y as f32)
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.apply_remote();
                let hit = self
                    .screen
                    .as_ref()
                    .and_then(|s| s.ui.hit(self.mouse.0, self.mouse.1, self.editor.rope()));
                if let Some(pos) = hit {
                    self.editor.set_cursor(pos);
                    self.after_input(event_loop, None);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -(y * 3.0).round() as isize,
                    MouseScrollDelta::PixelDelta(position) => -(position.y / 24.0).round() as isize,
                };
                let (path, connected) = self.status();
                if let Some(screen) = &mut self.screen {
                    let status = Status {
                        path: &path,
                        connected,
                    };
                    screen
                        .ui
                        .scroll_lines(&mut self.fonts, &mut self.editor, lines, &status);
                    screen.window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

fn title(path: &str) -> String {
    format!("{path} - folio")
}

/// Turn a key event into editor key presses.
fn translate(event: &KeyEvent, modifiers: ModifiersState) -> Vec<KeyPress> {
    let (ctrl, alt) = (modifiers.control_key(), modifiers.alt_key());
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
            vec![KeyPress { key, ctrl, alt }]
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
