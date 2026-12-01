// A window, not a program of the terminal: started from a shortcut or by
// name, it brings no console up with it. (Started from a terminal, what it
// has to say is still said there: see `console`.)
#![cfg_attr(windows, windows_subsystem = "windows")]

//! `folio-gui`: the window.
//!
//! `folio-gui` by itself opens the vault that was open last, at the note
//! it was left at; `folio-gui notes/` opens a folder as a vault, and
//! `folio-gui notes/today.md` a note in the vault it is in. If no daemon is
//! running for the vault, the window runs one while it is open.
//!
//! `--screenshot out.png` draws a single frame off-screen instead of opening a
//! window, optionally after typing `--keys`. By default it works on a copy of
//! the note held in memory, needing no vault and changing nothing. With
//! `--live` it opens the real vault session first, so tabs, pickers and the
//! menu can be drawn too, and the keys are really typed into the vault.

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

use anyhow::Context;
use clap::Parser;
use folio_app::{
    Command, Options, Overlay, Session, View, Workspace, locate,
    vaults::{self, Registry},
};
use folio_core::{NoteDoc, Vault};
use folio_editor::{Editor, Keymap};
use folio_typst::Renderer;
use glyphon::FontSystem;

#[derive(Parser)]
#[command(name = "folio-gui", version, about = "The folio editor window")]
struct Args {
    /// The note to open, or a folder to open as a vault. With neither, the
    /// vault this is started in, or the one that was open last.
    note: Option<PathBuf>,

    /// Vault directory. Defaults to the nearest vault enclosing the note.
    #[arg(long, value_name = "DIR")]
    vault: Option<PathBuf>,

    /// Name recorded in note history for edits made in this window.
    #[arg(long = "as", value_name = "NAME", default_value = "editor")]
    actor: String,

    /// Type directly, without Vim-style modes.
    #[arg(long)]
    plain: bool,

    /// Draw one frame to this PNG file instead of opening a window.
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,

    /// With --screenshot: use the real vault instead of a copy of the note.
    #[arg(long, requires = "screenshot")]
    live: bool,

    /// Keys to type on startup, in Vim notation (`ihello<Esc>`).
    #[arg(
        long,
        value_name = "KEYS",
        default_value = "",
        allow_hyphen_values = true
    )]
    keys: String,

    /// Size of a screenshot in pixels.
    #[arg(long, value_name = "WxH", default_value = "1040x760")]
    size: String,

    /// Display scale of a screenshot.
    #[arg(long, default_value_t = 1.0)]
    scale: f32,

    /// Close the window by itself after this many milliseconds.
    #[arg(long, hide = true)]
    exit_after_ms: Option<u64>,

    /// Print the note's text when the window closes.
    #[arg(long, hide = true)]
    dump_text: bool,

    /// Open the window without giving it keyboard focus.
    #[arg(long, hide = true)]
    no_focus: bool,

    /// Leave the window's title bar and buttons to the system.
    #[arg(long)]
    system_frame: bool,

    /// With --screenshot: what an input method is in the middle of composing.
    #[arg(long, hide = true, default_value = "", requires = "screenshot")]
    preedit: String,

    /// With --screenshot --live: go on taking in what arrives for this many
    /// milliseconds after the keys, before the frame is drawn. A shell in a
    /// terminal has printed nothing the moment it is started.
    #[arg(long, hide = true, requires = "live")]
    settle_ms: Option<u64>,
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
    let args = Args::parse();
    let keymap = if args.plain {
        Keymap::Plain
    } else {
        Keymap::Modal
    };

    if let Some(file) = &args.screenshot {
        return screenshot(&args, keymap, file);
    }

    let registry = Registry::user();
    let place = place(&args, registry.as_ref())?;
    let event_loop = app::event_loop()?;
    let options = Options {
        actor: args.actor.clone(),
        keymap,
        waker: app::waker(&event_loop.create_proxy()),
        clipboard: Some(Arc::new(app::system_clipboard)),
        own: vaults::config_dir(),
    };
    let fonts = load_fonts();
    let session = Session::connect(&place.vault, &args.actor)?;
    let note = place.note.unwrap_or_else(|| {
        // The note it was left at, the last time it was open.
        let known = registry.as_ref().and_then(|list| list.find(&place.vault));
        vaults::first_note(&session, known.and_then(|known| known.note).as_deref())
    });
    let mut workspace = Workspace::open(session, &note, options)?;
    workspace.set_fonts(font_names(&fonts));
    workspace.set_registry(registry);
    if place.first_time {
        // Nowhere has been said to hold notes yet: ask.
        workspace.run_command(Command::Vaults);
    }
    // The size the window is left at is kept for the next time.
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

/// Where to open: the vault, the note in it if one was asked for, and
/// whether this is the first time, with nowhere yet said to hold notes.
struct Place {
    vault: PathBuf,
    note: Option<String>,
    first_time: bool,
}

/// Work out what to open from what was asked for.
fn place(args: &Args, registry: Option<&Registry>) -> anyhow::Result<Place> {
    let vault = |vault: PathBuf| Place {
        vault,
        note: None,
        first_time: false,
    };
    match (&args.note, &args.vault) {
        // A folder is a vault to open, and is made one if it is not.
        (Some(folder), None) if folder.is_dir() => Ok(vault(vaults::prepare(folder)?)),
        (None, Some(folder)) => Ok(vault(vaults::prepare(folder)?)),
        // Nothing was said. The vault this was started in, if it was
        // started in one; or the one that was open last; or, the first
        // time, somewhere to begin, and the list of vaults to choose from.
        (None, None) => {
            let here = std::env::current_dir().ok();
            if let Some(root) = here.and_then(|here| Vault::find_root(&here)) {
                return Ok(vault(root));
            }
            if let Some(known) = registry.and_then(Registry::latest) {
                return Ok(vault(known.path));
            }
            let starter = registry
                .context("there is nowhere to keep notes: say which folder with --vault")?
                .starter();
            Ok(Place {
                first_time: true,
                ..vault(vaults::prepare(&starter)?)
            })
        }
        _ => {
            let (root, path) = locate(args.note.as_deref(), args.vault.as_deref())?;
            Ok(Place {
                note: Some(path),
                ..vault(root)
            })
        }
    }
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

/// The most that is kept of what has been warned of: past this the file is
/// started again, so that it does not grow for ever.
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

fn screenshot(args: &Args, keymap: Keymap, file: &Path) -> anyhow::Result<()> {
    let (width, height) = args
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

    if args.live {
        // The real thing, minus the window.
        let (root, path) = locate(args.note.as_deref(), args.vault.as_deref())?;
        let renderer = Renderer::new(Some(&root), || {});
        let mut ui = view::Ui::new(&mut fonts, renderer, width, height, args.scale);
        ui.set_preedit(&args.preedit);
        ui.set_chrome(chrome);
        let options = Options {
            actor: args.actor.clone(),
            keymap,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: None,
        };
        let mut workspace = Workspace::open(Session::connect(&root, &args.actor)?, &path, options)?;
        workspace.set_fonts(font_names(&fonts));
        // (A frame drawn once keeps a list of vaults only where it has been
        // told where to keep one, and never touches the user's own.)
        if std::env::var_os("FOLIO_CONFIG_DIR").is_some() {
            workspace.set_registry(Registry::user());
        }
        // (A terminal that the keys open is the size its pane will be, as
        // one opened in a window is.)
        if args.settle_ms.is_some() {
            ui.layout(&mut fonts, &mut workspace.view());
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
        // Let a search that the keys started, what the side panel asked the
        // vault for, or code that was set running, come back.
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
        let settled = Instant::now() + Duration::from_millis(args.settle_ms.unwrap_or(0));
        while Instant::now() < settled {
            workspace.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(scroll) = workspace.take_scroll() {
            ui.scroll(scroll);
        }
        ui.layout_complete(&mut fonts, &mut workspace.view());
        let mut painter = painter(&ui);
        let drawn = gfx::render_to_png(
            &gpu,
            &mut painter,
            &mut fonts,
            (width, height),
            &ui.scene(),
            file,
        );
        workspace.shutdown();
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
        let mut ui = view::Ui::new(&mut fonts, renderer, width, height, args.scale);
        ui.set_preedit(&args.preedit);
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
