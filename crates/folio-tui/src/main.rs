//! Entry point of the `folio-tui` terminal editor. Parses the command line, and
//! opens the workspace or writes a frame dump.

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

#[derive(clap::Args)]
struct Launch {
    /// Opens this note or vault folder. The default is the current vault, or
    /// the last vault.
    note: Option<PathBuf>,
    /// Opens the vault at `DIR`.
    #[arg(long, global = true, value_name = "DIR")]
    vault: Option<PathBuf>,
    /// Edits without Vim modes.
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
    /// Sets the terminal image mode instead of detection: kitty, sixel, blocks
    /// or none.
    #[arg(long, global = true, value_name = "MODE")]
    graphics: Option<String>,
    #[arg(long, global = true, hide = true)]
    colours: Option<String>,
    #[arg(long, global = true, hide = true)]
    cell: Option<String>,
}

#[derive(clap::Args)]
struct FrameOptions {
    /// Renders the real vault session, where the scripted keys can edit its
    /// notes.
    #[arg(long)]
    live: bool,
    /// Sets the frame size in terminal cells. The default is 100x30.
    #[arg(long, default_value = "100x30")]
    size: String,
    #[arg(long, hide = true, requires = "live")]
    settle_ms: Option<u64>,
}

#[derive(clap::Subcommand)]
enum CommandLine {
    /// Writes one frame as text, ANSI and PNG files.
    #[command(after_help = "Use --keys <KEYS> to replay editor input before the capture.")]
    Dump {
        out: PathBuf,
        note: Option<PathBuf>,
        #[command(flatten)]
        options: FrameOptions,
    },
}

#[derive(Parser)]
#[command(
    name = "folio-tui",
    version,
    about = "folio-tui runs folio in a terminal"
)]
struct Args {
    #[command(flatten)]
    launch: Launch,
    #[command(subcommand)]
    command: Option<CommandLine>,
}

// Accept the previously documented capture flags, also with options before the
// output path.
#[derive(Parser)]
struct LegacyCapture {
    #[command(flatten)]
    launch: Launch,
    #[arg(long = "dump")]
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
                command: Some(CommandLine::Dump {
                    out: old.out,
                    note: None,
                    options: old.options,
                }),
            });
        }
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

fn pair(written: &str) -> Option<(usize, usize)> {
    let (one, other) = written.split_once(['x', 'X'])?;
    Some((one.trim().parse().ok()?, other.trim().parse().ok()?))
}

fn main() {
    if let Err(error) = run() {
        terminal::give_back();
        eprintln!("folio-tui: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let Args {
        launch: mut args,
        command,
    } = Args::read();
    let keymap = match args.plain {
        true => Keymap::Plain,
        false => Keymap::Modal,
    };
    let graphics = match &args.graphics {
        Some(name) => Some(Graphics::named(name).with_context(|| {
            format!("--graphics must be kitty, sixel, blocks or none, not {name}")
        })?),
        None => None,
    };
    let depth = match &args.colours {
        Some(name) => Some(
            Depth::named(name)
                .with_context(|| format!("--colours must be true, 256 or 16, not {name}"))?,
        ),
        None => None,
    };
    let cell = match &args.cell {
        Some(size) => Some(
            pair(size)
                .filter(|(wide, tall)| (2..=64).contains(wide) && (4..=128).contains(tall))
                .context("--cell must have the form 10x20")?,
        ),
        None => None,
    };

    if let Some(CommandLine::Dump { out, note, options }) = command {
        if note.is_some() && args.note.is_some() {
            bail!("give only one note to render");
        }
        args.note = note.or(args.note);
        init_logging(false);
        let (cols, rows) = pair(&options.size)
            .filter(|(cols, rows)| (1..=1000).contains(cols) && (1..=500).contains(rows))
            .context("--size must have the form 100x30")?;
        return dump::dump(&Dump {
            out,
            note: args.note.clone(),
            vault: args.vault.clone(),
            actor: args.actor.clone(),
            keymap,
            keys: args.keys.clone(),
            live: options.live,
            settle: options.settle_ms.map(Duration::from_millis),
            cols,
            rows,
            graphics: graphics.unwrap_or(Graphics::Kitty),
            cell: cell.unwrap_or(terminal::USUAL_CELL),
            depth: depth.unwrap_or(Depth::True),
        });
    }

    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        bail!("this is not a terminal (to look at a frame without one, see folio-tui dump --help)");
    }
    init_logging(true);
    let registry = Registry::user();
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
        clipboard: Some(Arc::new(folio_app::clipboard::for_note)),
        own: vaults::config_dir(),
        trust: Trust::Asked(Record::user()),
    };
    let session = Session::connect(&place.vault, &args.actor)?;
    let note = place.note.unwrap_or_else(|| {
        // Default note: the note that was open last in this vault.
        let known = registry.as_ref().and_then(|list| list.find(&place.vault));
        vaults::first_note(&session, known.and_then(|known| known.note).as_deref())
    });
    let mut workspace = Workspace::open(session, &note, options)?;
    workspace.set_registry(registry);
    if place.first_time {
        // On first run no vault folder is chosen, so open the vault list.
        workspace.run_command(Command::Vaults);
    }
    let run = run::Options {
        keys: args.keys,
        graphics,
        depth,
        cell,
    };
    let workspace = run::run(workspace, wakes, run)?;
    workspace.shutdown()
}

/// The log file is truncated on open when it exceeds this size, in bytes.
const LOG_BYTES: u64 = 1 << 20;

/// Sends warnings and errors to stderr for a dump, and to `folio.log` beside
/// the vault list otherwise.
fn init_logging(taken: bool) {
    use tracing::Level;
    use tracing_subscriber::fmt::writer::BoxMakeWriter;

    let kept = taken.then(kept_log).flatten();
    let (writer, plain) = match (kept, taken) {
        (Some(file), _) => (BoxMakeWriter::new(Mutex::new(file)), true),
        // With no log file, drop the messages: they must not draw over the
        // note.
        (None, true) => (BoxMakeWriter::new(std::io::sink), true),
        (None, false) => (BoxMakeWriter::new(std::io::stderr), false),
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(Level::WARN)
        .with_writer(writer)
        .with_ansi(!plain)
        .try_init();
}

/// Returns the log file that receives warnings while the terminal is in use.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str], exists: bool) -> Result<Args, clap::Error> {
        let args: Vec<_> = args.iter().map(std::ffi::OsString::from).collect();
        Args::from_args(&args, |_| exists)
    }

    #[test]
    fn a_note_named_as_the_subcommand_is_can_still_be_opened() {
        let opened = parsed(&["folio-tui", "dump"], true).unwrap();
        assert!(opened.command.is_none());
        assert_eq!(opened.launch.note, Some("dump".into()));
        assert!(parsed(&["folio-tui", "dump"], false).is_err());
        let captured = parsed(&["folio-tui", "dump", "out"], true).unwrap();
        assert!(captured.command.is_some());
        let old = parsed(&["folio-tui", "--dump", "out"], false).unwrap();
        assert!(old.command.is_some());
        assert!(
            parsed(&["folio-tui", "notes"], false)
                .unwrap()
                .command
                .is_none()
        );
    }
}
