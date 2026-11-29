//! `folio-gui`: the window.
//!
//! `folio-gui notes/today.md` opens a note for editing. If no daemon is
//! running for the note's vault, the window runs one while it is open.
//!
//! `--screenshot out.png` draws a single frame off-screen instead of opening a
//! window, optionally after typing `--keys`. It needs no vault and no daemon,
//! which makes it useful for checking rendering.

mod app;
mod gfx;
mod scene;
mod session;
mod view;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use clap::Parser;
use folio_core::NoteDoc;
use folio_editor::{Editor, Keymap};
use glyphon::FontSystem;

#[derive(Parser)]
#[command(name = "folio-gui", version, about = "The folio editor window")]
struct Args {
    /// The note to open. Defaults to inbox.md in the current vault.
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
}

fn main() -> anyhow::Result<()> {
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

    let (root, path) = session::locate(args.note.as_deref(), args.vault.as_deref())?;
    let session = session::Session::connect(&root, &args.actor)?;
    let options = app::Options {
        actor: args.actor,
        keymap,
        keys: args.keys,
        exit_after: args.exit_after_ms.map(Duration::from_millis),
        dump_text: args.dump_text,
        no_focus: args.no_focus,
    };
    app::run(session, path, load_fonts(), options)
}

/// Warnings and errors go to stderr. The graphics stack reports every quirk
/// of the installed drivers as a warning, so only its errors are shown.
fn init_logging() {
    use tracing::Level;
    use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};

    let filter = Targets::new()
        .with_default(Level::WARN)
        .with_target("wgpu_hal", Level::ERROR)
        .with_target("wgpu_core", Level::ERROR);
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(filter)
        .init();
}

/// System fonts for whatever the bundled face lacks, plus the bundled face.
fn load_fonts() -> FontSystem {
    let mut fonts = FontSystem::new();
    fonts
        .db_mut()
        .load_font_data(epaint_default_fonts::HACK_REGULAR.to_vec());
    fonts
}

fn screenshot(args: &Args, keymap: Keymap, file: &std::path::Path) -> anyhow::Result<()> {
    let (width, height) = args
        .size
        .split_once('x')
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        .filter(|(w, h)| (64..=8192).contains(w) && (64..=8192).contains(h))
        .context("--size must look like 1040x760")?;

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

    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let gpu = runtime.block_on(gfx::Gpu::new(instance, None))?;

    let mut fonts = load_fonts();
    let mut ui = view::Ui::new(&mut fonts, width, height, args.scale);
    ui.layout(
        &mut fonts,
        &mut editor,
        &view::Status {
            path: &path,
            connected: true,
        },
    );
    let mut painter = gfx::Painter::new(&gpu, gfx::OFFSCREEN_FORMAT);
    gfx::render_to_png(
        &gpu,
        &mut painter,
        &mut fonts,
        (width, height),
        &ui.scene(),
        file,
    )?;
    println!("wrote {}", file.display());
    Ok(())
}
