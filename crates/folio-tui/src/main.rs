//! `folio-tui`: folio in a terminal.
//!
//! `folio-tui` by itself opens the vault that was open last, at the note
//! it was left at; `folio-tui notes/` opens a folder as a vault, and
//! `folio-tui notes/today.md` a note in the vault it is in: the rules the
//! window goes by. If no daemon is running for the vault, this runs one
//! while it is open.
//!
//! `--dump out` lays out a single frame instead of taking the terminal
//! over, optionally after typing `--keys`, and writes it as `out.txt`,
//! `out.ansi` and `out.png`. By default it works on a copy of the note held
//! in memory, needing no vault and changing nothing. With `--live` it opens
//! the real vault session first, so tabs, lists and the menu can be drawn
//! too, and the keys are really typed into the vault.

use std::{
    io::IsTerminal,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, bail};
use clap::Parser;
use folio_app::{
    Command, Options, Session, Trust, Workspace,
    trust::Record,
    vaults::{self, Registry},
};
use folio_editor::Keymap;
use folio_tui::{
    colour::Depth,
    dump::{self, Dump},
    pictures::Graphics,
    run::{self, Wakes},
    terminal,
};

#[derive(Parser)]
#[command(name = "folio-tui", version, about = "folio in a terminal")]
struct Args {
    /// The note to open, or a folder to open as a vault. With neither, the
    /// vault this is started in, or the one that was open last.
    note: Option<PathBuf>,

    /// Vault directory. Defaults to the nearest vault enclosing the note.
    #[arg(long, value_name = "DIR")]
    vault: Option<PathBuf>,

    /// Name recorded in note history for edits made here.
    #[arg(long = "as", value_name = "NAME", default_value = "editor")]
    actor: String,

    /// Type directly, without Vim-style modes.
    #[arg(long)]
    plain: bool,

    /// How pictures are shown: kitty, sixel, blocks or none. The terminal
    /// is asked which it can do if this does not say.
    #[arg(long, value_name = "HOW")]
    graphics: Option<String>,

    /// How many colours the terminal has: true, 256 or 16. What the
    /// terminal says of itself is gone by if this does not say.
    #[arg(long, value_name = "HOW MANY")]
    colours: Option<String>,

    /// How many pixels a cell of the terminal is, for pictures. The
    /// terminal is asked if this does not say.
    #[arg(long, value_name = "WxH")]
    cell: Option<String>,

    /// Keys to type on startup, in Vim notation (`ihello<Esc>`).
    #[arg(
        long,
        value_name = "KEYS",
        default_value = "",
        allow_hyphen_values = true
    )]
    keys: String,

    /// Lay out one frame and write it to OUT.txt, OUT.ansi and OUT.png
    /// instead of taking the terminal over.
    #[arg(long, value_name = "OUT")]
    dump: Option<PathBuf>,

    /// With --dump: use the real vault instead of a copy of the note.
    #[arg(long, requires = "dump")]
    live: bool,

    /// With --dump: the size of the frame in cells.
    #[arg(long, value_name = "COLSxROWS", default_value = "100x30")]
    size: String,

    /// With --dump --live: go on taking in what arrives for this many
    /// milliseconds after the keys, before the frame is laid out.
    #[arg(long, hide = true, requires = "live")]
    settle_ms: Option<u64>,
}

/// Two numbers written with an `x` between them.
fn pair(written: &str) -> Option<(usize, usize)> {
    let (one, other) = written.split_once(['x', 'X'])?;
    Some((one.trim().parse().ok()?, other.trim().parse().ok()?))
}

fn main() {
    if let Err(error) = run() {
        // (However it went wrong, what is said is said on a terminal that
        // has been given back.)
        terminal::give_back();
        eprintln!("folio-tui: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let args = Args::parse();
    let keymap = match args.plain {
        true => Keymap::Plain,
        false => Keymap::Modal,
    };
    let graphics =
        match &args.graphics {
            Some(name) => Some(Graphics::named(name).with_context(|| {
                format!("--graphics is kitty, sixel, blocks or none, not {name}")
            })?),
            None => None,
        };
    let depth = match &args.colours {
        Some(name) => Some(
            Depth::named(name)
                .with_context(|| format!("--colours is true, 256 or 16, not {name}"))?,
        ),
        None => None,
    };
    let cell = match &args.cell {
        Some(size) => Some(
            pair(size)
                .filter(|(wide, tall)| (2..=64).contains(wide) && (4..=128).contains(tall))
                .context("--cell must look like 10x20")?,
        ),
        None => None,
    };

    if let Some(out) = &args.dump {
        init_logging(false);
        let (cols, rows) = pair(&args.size)
            .filter(|(cols, rows)| (1..=1000).contains(cols) && (1..=500).contains(rows))
            .context("--size must look like 100x30")?;
        return dump::dump(&Dump {
            out: out.clone(),
            note: args.note.clone(),
            vault: args.vault.clone(),
            actor: args.actor.clone(),
            keymap,
            keys: args.keys.clone(),
            live: args.live,
            settle: args.settle_ms.map(Duration::from_millis),
            cols,
            rows,
            // (With no terminal to ask: the best there is, at the usual
            // size of a cell, in every colour.)
            graphics: graphics.unwrap_or(Graphics::Kitty),
            cell: cell.unwrap_or(terminal::USUAL_CELL),
            depth: depth.unwrap_or(Depth::True),
        });
    }

    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        bail!("this is not a terminal (to look at a frame without one, see --dump)");
    }
    init_logging(true);
    let registry = Registry::user();
    // (Which vault and which note: by the rules the window goes by.)
    let place = vaults::place(
        args.note.as_deref(),
        args.vault.as_deref(),
        registry.as_ref(),
    )?;
    let wakes = Wakes::new();
    let options = Options {
        actor: args.actor.clone(),
        keymap,
        waker: wakes.waker(),
        clipboard: Some(Arc::new(run::system_clipboard)),
        own: vaults::config_dir(),
        trust: Trust::Asked(Record::user()),
    };
    let session = Session::connect(&place.vault, &args.actor)?;
    let note = place.note.unwrap_or_else(|| {
        // The note it was left at, the last time it was open.
        let known = registry.as_ref().and_then(|list| list.find(&place.vault));
        vaults::first_note(&session, known.and_then(|known| known.note).as_deref())
    });
    let mut workspace = Workspace::open(session, &note, options)?;
    workspace.set_registry(registry);
    if place.first_time {
        // Nowhere has been said to hold notes yet: ask.
        workspace.run_command(Command::Vaults);
    }
    let run = run::Options {
        keys: args.keys,
        graphics,
        depth,
        cell,
    };
    let workspace = run::run(workspace, wakes, run)?;
    workspace.shutdown();
    Ok(())
}

/// The most that is kept of what has been warned of: past this the file is
/// started again, so that it does not grow for ever.
const LOG_BYTES: u64 = 1 << 20;

/// Warnings and errors go to stderr while a frame is only being written
/// down; while the terminal is taken over there is nowhere on it for them,
/// and they are added to a file beside the list of vaults (`folio.log`),
/// to be looked at afterwards.
fn init_logging(taken: bool) {
    use tracing::Level;
    use tracing_subscriber::fmt::writer::BoxMakeWriter;

    let kept = taken.then(kept_log).flatten();
    let (writer, plain) = match (kept, taken) {
        (Some(file), _) => (BoxMakeWriter::new(Mutex::new(file)), true),
        // (Nowhere to keep them: better unsaid than drawn over the note.)
        (None, true) => (BoxMakeWriter::new(std::io::sink), true),
        (None, false) => (BoxMakeWriter::new(std::io::stderr), false),
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(Level::WARN)
        .with_writer(writer)
        .with_ansi(!plain)
        .try_init();
}

/// The file that warnings are added to while the terminal is taken over.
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
