#![cfg_attr(windows, windows_subsystem = "windows")]

//! GPU editor window.

mod app;
mod console;
mod gfx;
mod icon;
mod scene;
mod view;
mod web;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use clap::Parser;
use folio_app::{
    Command, Options, Overlay, Session, Trust, View, Workspace, locate,
    trust::Record,
    vaults::{self, Registry},
};
use folio_core::NoteDoc;
use folio_editor::{Editor, Keymap};
use folio_typst::Renderer;
use glyphon::FontSystem;

#[derive(clap::Args)]
struct Launch {
    /// Note or vault folder. Defaults to the current or last vault.
    note: Option<PathBuf>,
    /// Open this vault.
    #[arg(long, global = true, value_name = "DIR")]
    vault: Option<PathBuf>,
    /// Type without Vim modes.
    #[arg(long, global = true)]
    plain: bool,
    #[arg(long = "as", global = true, hide = true, default_value = "editor")]
    actor: String,
    #[arg(
        long,
        global = true,
        hide = true,
        default_value = "",
        allow_hyphen_values = true
    )]
    keys: String,
    /// Use the operating system title bar.
    #[arg(long, global = true)]
    system_frame: bool,
    #[arg(long, global = true, hide = true)]
    exit_after_ms: Option<u64>,
    #[arg(long, global = true, hide = true)]
    dump_text: bool,
    #[arg(long, global = true, hide = true)]
    no_focus: bool,
}

#[derive(clap::Args)]
struct FrameOptions {
    /// Render the real vault session. Scripted keys can edit its notes.
    #[arg(long)]
    live: bool,
    /// Frame dimensions in pixels.
    #[arg(long, default_value = "1040x760")]
    size: String,
    #[arg(long, hide = true, requires = "live")]
    settle_ms: Option<u64>,
    /// Display scale.
    #[arg(long, default_value_t = 1.0)]
    scale: f32,
    #[arg(long, default_value = "", hide = true)]
    preedit: String,
}

#[derive(clap::Subcommand)]
enum CommandLine {
    /// Render a frame to a PNG.
    #[command(after_help = "Use --keys <KEYS> to replay editor input before capture.")]
    Screenshot {
        out: PathBuf,
        note: Option<PathBuf>,
        #[command(flatten)]
        options: FrameOptions,
    },
}

#[derive(Parser)]
#[command(name = "folio-gui", version, about = "The folio editor window")]
struct Args {
    #[command(flatten)]
    launch: Launch,
    #[command(subcommand)]
    command: Option<CommandLine>,
}

// Accept previously documented capture flags, including options before the output path.
#[derive(Parser)]
struct LegacyCapture {
    #[command(flatten)]
    launch: Launch,
    #[arg(long = "screenshot")]
    out: PathBuf,
    #[command(flatten)]
    options: FrameOptions,
}

#[derive(Parser)]
struct LaunchOnly {
    #[command(flatten)]
    launch: Launch,
}

impl Args {
    fn read() -> Self {
        let args: Vec<_> = std::env::args_os().collect();
        Self::from_args(&args, |path| path.exists()).unwrap_or_else(|err| err.exit())
    }

    fn from_args(
        args: &[std::ffi::OsString],
        exists: impl Fn(&std::path::Path) -> bool,
    ) -> Result<Self, clap::Error> {
        let err = match Self::try_parse_from(args) {
            Ok(args) => return Ok(args),
            Err(err) => err,
        };
        if let Ok(old) = LegacyCapture::try_parse_from(args) {
            return Ok(Self {
                launch: old.launch,
                command: Some(CommandLine::Screenshot {
                    out: old.out,
                    note: None,
                    options: old.options,
                }),
            });
        }
        // A bare subcommand name that is also a note or folder there opens it.
        if let Ok(only) = LaunchOnly::try_parse_from(args)
            && only.launch.note.as_deref().is_some_and(exists)
        {
            return Ok(Self {
                launch: only.launch,
                command: None,
            });
        }
        Err(err)
    }
}

fn main() {
    console::attach();
    console::keep_account(vaults::config_dir().map(|folder| folder.join("crash.log")));
    if let Err(error) = run() {
        console::report(&format!("{error:#}"));
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    init_logging();
    let Args {
        launch: mut args,
        command,
    } = Args::read();
    let keymap = if args.plain {
        Keymap::Plain
    } else {
        Keymap::Modal
    };

    if let Some(CommandLine::Screenshot { out, note, options }) = command {
        if note.is_some() && args.note.is_some() {
            bail!("specify one note to render");
        }
        args.note = note.or(args.note);
        return screenshot(&args, &options, keymap, &out);
    }

    let registry = Registry::user();
    let place = vaults::place(
        args.note.as_deref(),
        args.vault.as_deref(),
        registry.as_ref(),
    )?;
    let event_loop = app::event_loop()?;
    let options = Options {
        actor: args.actor.clone(),
        keymap,
        waker: app::waker(&event_loop.create_proxy()),
        clipboard: Some(Arc::new(folio_app::clipboard::for_note)),
        own: vaults::config_dir(),
        trust: Trust::Asked(Record::user()),
    };
    let fonts = load_fonts();
    let session = Session::connect(&place.vault, &args.actor)?;
    let note = place.note.unwrap_or_else(|| {
        let known = registry.as_ref().and_then(|list| list.find(&place.vault));
        vaults::first_note(&session, known.and_then(|known| known.note).as_deref())
    });
    let mut workspace = Workspace::open(session, &note, options)?;
    workspace.set_fonts(font_names(&fonts));
    workspace.set_registry(registry);
    if place.first_time {
        workspace.run_command(Command::Vaults);
    }
    let state = vaults::config_dir().map(|folder| folder.join("window"));
    let window = app::Options {
        keys: args.keys,
        exit_after: args.exit_after_ms.map(Duration::from_millis),
        dump_text: args.dump_text,
        no_focus: args.no_focus,
        system_frame: args.system_frame,
        state,
        web_data: vaults::config_dir().map(|folder| folder.join("web")),
    };
    app::run(event_loop, workspace, fonts, window)
}

/// Warnings and errors go to stderr; or, where nothing that is printed is
/// read (the window started from a shortcut, say), to a file beside the
/// list of vaults, so that they can be looked at afterwards. The graphics
/// stack reports every quirk of the installed drivers as a warning, so only
/// its errors are shown.
fn init_logging() {
    use tracing::Level;
    use tracing_subscriber::{
        filter::Targets, fmt::writer::BoxMakeWriter, layer::SubscriberExt, util::SubscriberInitExt,
    };

    let filter = Targets::new()
        .with_default(Level::WARN)
        .with_target("wgpu_hal", Level::ERROR)
        .with_target("wgpu_core", Level::ERROR);
    let kept = (!console::heard()).then(kept_log).flatten();
    let plain = kept.is_some();
    let writer = match kept {
        Some(file) => BoxMakeWriter::new(std::sync::Mutex::new(file)),
        None => BoxMakeWriter::new(std::io::stderr),
    };
    let said = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(!plain);
    tracing_subscriber::registry()
        .with(said)
        .with(filter)
        .init();
}

/// Truncate the log on open when it exceeds this size.
const LOG_BYTES: u64 = 1 << 20;

/// The file that warnings are added to where there is no terminal.
fn kept_log() -> Option<std::fs::File> {
    let folder = vaults::config_dir()?;
    std::fs::create_dir_all(&folder).ok()?;
    let file = folder.join("folio.log");
    let full = std::fs::metadata(&file).is_ok_and(|kept| kept.len() > LOG_BYTES);
    let mut how = std::fs::OpenOptions::new();
    match full {
        true => how.write(true).truncate(true),
        false => how.append(true),
    };
    how.create(true).open(file).ok()
}

/// The typefaces a note can be shown in: those installed whose characters
/// are all one width, which is what the layout of a note counts on.
fn font_names(fonts: &FontSystem) -> Vec<String> {
    let faces = fonts.db().faces().filter(|face| face.monospaced);
    let mut names: Vec<String> = faces
        .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
        .filter(|name| name != view::FONT_FAMILY)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// System fonts for whatever the bundled face lacks, plus the bundled face
/// in upright and italic.
fn load_fonts() -> FontSystem {
    let mut fonts = FontSystem::new();
    for face in betamax_fonts::ALL {
        fonts.db_mut().load_font_data(face.to_vec());
    }
    fonts
}

fn screenshot(
    args: &Launch,
    frame: &FrameOptions,
    keymap: Keymap,
    file: &Path,
) -> anyhow::Result<()> {
    let (width, height) = frame
        .size
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        .filter(|(w, h)| (64..=8192).contains(w) && (64..=8192).contains(h))
        .context("--size must look like 1040x760")?;

    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let gpu = runtime.block_on(gfx::Gpu::new(instance, None))?;
    let mut fonts = load_fonts();
    // (Drawn in the format that suits the theme, once that is known.)
    let painter = |ui: &view::Ui| {
        let (usual, plain) = gfx::OFFSCREEN_FORMATS;
        gfx::Painter::new(&gpu, gfx::target_format(ui.is_light(), usual, Some(plain)))
    };
    // A frame is drawn as the window would draw it: with its own bar across
    // the top, where the window has one.
    let chrome = (cfg!(windows) && !args.system_frame).then(view::Chrome::default);

    if frame.live {
        // The real thing, minus the window.
        let (root, path) = locate(args.note.as_deref(), args.vault.as_deref())?;
        let renderer = Renderer::new(Some(&root), || {});
        let mut ui = view::Ui::new(&mut fonts, renderer, width, height, frame.scale);
        ui.set_preedit(&frame.preedit);
        ui.set_chrome(chrome);
        // Use persistent trust records and a vault registry only with an explicit config directory.
        let told = vaults::config_override().is_some();
        let options = Options {
            actor: args.actor.clone(),
            keymap,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: None,
            trust: Trust::Asked(told.then(Record::user).flatten()),
        };
        let mut workspace = Workspace::open(Session::connect(&root, &args.actor)?, &path, options)?;
        workspace.set_fonts(font_names(&fonts));
        if told {
            workspace.set_registry(Registry::user());
        }
        // (A terminal that the keys open is the size its pane will be, as
        // one opened in a window is.)
        if frame.settle_ms.is_some() {
            ui.layout(
                &mut fonts,
                &mut workspace.view_for_width(ui.picker_columns()),
            );
            if let Some((rows, columns)) = ui.terminal_grid() {
                workspace.resize_terminal(rows, columns);
            }
        }
        workspace.feed(&args.keys);
        // (Typst packages are fetched as the settings say, and a PDF the
        // keys asked for is made as the window would make it.)
        ui.set_fetching(workspace.settings().fetch_packages);
        if let Some(export) = workspace.take_export() {
            ui.export(export);
        }
        // Wait for asynchronous results before capturing the frame.
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            workspace.pump();
            // (Looking at the note is what has its code looked over.)
            let no_dictionary =
                workspace.settings().spelling && workspace.view().spelling.is_none();
            let waiting = matches!(workspace.overlay(), Overlay::Picker(picker) if picker.loading)
                || workspace.panel().is_some_and(|panel| panel.is_loading())
                || workspace.is_running()
                || workspace.is_exporting()
                || workspace.is_checking()
                || workspace.agent().is_some_and(|talk| {
                    use folio_app::talk::Status;
                    let busy = matches!(talk.status, Status::Starting | Status::Working);
                    busy && talk.asking.is_none()
                })
                || no_dictionary;
            if !waiting || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // And what is still on its way in a terminal, for as long as asked.
        let settled = Instant::now() + Duration::from_millis(frame.settle_ms.unwrap_or(0));
        while Instant::now() < settled {
            workspace.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(scroll) = workspace.take_scroll() {
            ui.scroll(scroll);
        }
        ui.layout_complete(
            &mut fonts,
            &mut workspace.view_for_width(ui.picker_columns()),
        );
        let mut painter = painter(&ui);
        let drawn = gfx::render_to_png(
            &gpu,
            &mut painter,
            &mut fonts,
            (width, height),
            &ui.scene(),
            file,
        );
        workspace.shutdown()?;
        drawn?;
    } else {
        static NO_OVERLAY: Overlay = Overlay::None;
        let (text, path) = match &args.note {
            Some(note) => (
                std::fs::read_to_string(note).unwrap_or_default(),
                note.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            None => (String::new(), "untitled.md".to_owned()),
        };
        let mut editor = Editor::new(
            Arc::new(NoteDoc::with_text(&text, "file")),
            &args.actor,
            keymap,
        );
        editor.feed(&args.keys);
        // Files a Typst note refers to are looked for beside it.
        let folder = args.note.as_deref().and_then(Path::parent);
        let renderer = Renderer::new(folder.filter(|folder| folder.is_dir()), || {});
        let mut ui = view::Ui::new(&mut fonts, renderer, width, height, frame.scale);
        ui.set_preedit(&frame.preedit);
        ui.set_chrome(chrome);
        let typst_math = folio_core::structure::front_matter_value(&editor.text(), "math")
            .is_some_and(|value| value.eq_ignore_ascii_case("typst"));
        let labels = editor.labels();
        let outline = folio_core::structure::headings(&editor.text(), path.ends_with(".typ"));
        let mut scroll_top = 0;
        let colours = folio_app::theme::Colours::default();
        let mut view = View {
            tabs: vec![path.clone()],
            active: 0,
            path: &path,
            editor: &mut editor,
            scroll_top: &mut scroll_top,
            labels: &labels,
            outline: &outline,
            overlay: &NO_OVERLAY,
            panel: None,
            rendered: true,
            typst_math,
            preview: true,
            numbers: folio_app::Numbers::Off,
            running: None,
            spelling: None,
            completion: None,
            agent: None,
            terminal: None,
            theme: &colours,
            others: Vec::new(),
            problems: &[],
            problem: None,
            outputs: &[],
            outputs_version: 0,
            in_output: false,
            font: "",
            font_size: 15.0,
            connected: true,
            unsaved: false,
            smooth: false,
            other: None,
        };
        ui.layout_complete(&mut fonts, &mut view);
        let mut painter = painter(&ui);
        gfx::render_to_png(
            &gpu,
            &mut painter,
            &mut fonts,
            (width, height),
            &ui.scene(),
            file,
        )?;
    }
    println!("wrote {}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str], exists: bool) -> Result<Args, clap::Error> {
        let args: Vec<_> = args.iter().map(std::ffi::OsString::from).collect();
        Args::from_args(&args, |_| exists)
    }

    #[test]
    fn a_note_named_as_the_subcommand_is_can_still_be_opened() {
        let opened = parsed(&["folio-gui", "screenshot"], true).unwrap();
        assert!(opened.command.is_none());
        assert_eq!(opened.launch.note, Some("screenshot".into()));
        assert!(parsed(&["folio-gui", "screenshot"], false).is_err());
        let captured = parsed(&["folio-gui", "screenshot", "out"], true).unwrap();
        assert!(captured.command.is_some());
        let old = parsed(&["folio-gui", "--screenshot", "out"], false).unwrap();
        assert!(old.command.is_some());
        assert!(
            parsed(&["folio-gui", "notes"], false)
                .unwrap()
                .command
                .is_none()
        );
    }
}
