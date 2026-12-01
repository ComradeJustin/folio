//! `folio`: open the window, run a vault's daemon, and talk to it from the
//! command line.
//!
//! By itself `folio` is the window: it starts `folio-gui`, which opens the
//! vault that was open last. With a command it is a client of the vault.
//! `folio tui` is the same program in the terminal it is typed in: it runs
//! `folio-tui`, by the rules the window goes by.
//!
//! Every editing command is an ordinary client: it holds a replica, applies
//! its change, and lets the daemon merge it with whatever else is going on.
//! That makes the CLI a convenient way for scripts and agents to edit notes
//! without stepping on an open editor.
//!
//! `folio mcp` serves the same vault to agents that speak the Model Context
//! Protocol.

mod mcp;
mod sync;

use std::{
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use folio_core::Vault;
use folio_daemon::{Daemon, Options};
use folio_ipc::{Client, Event, Note};

#[derive(Parser)]
#[command(
    name = "folio",
    version,
    about = "Keyboard-first notes with conflict-free editing"
)]
struct Cli {
    /// Vault directory. Defaults to the nearest enclosing vault.
    #[arg(long, global = true, value_name = "DIR")]
    vault: Option<PathBuf>,

    /// Name recorded in note history for edits made by this command. If it
    /// is not given, edits are recorded as made by `cli`; or, for `mcp`, by
    /// whatever the agent that connects calls itself.
    #[arg(long = "as", global = true, value_name = "NAME")]
    actor: Option<String>,

    /// More logging (daemon only).
    #[arg(short, long, global = true)]
    verbose: bool,

    /// What to do. With nothing said, the window is opened.
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the window: at a note, on a folder as a vault, or (with neither)
    /// where it was left. `folio` by itself does the same.
    Open { path: Option<PathBuf> },
    /// folio in this terminal instead of a window: at a note, on a folder
    /// as a vault, or (with neither) where it was left.
    Tui {
        path: Option<PathBuf>,
        /// How pictures are shown: kitty, sixel, blocks or none. The
        /// terminal is asked which it can do if this does not say.
        #[arg(long, value_name = "HOW")]
        graphics: Option<String>,
    },
    /// Turn a directory into a vault.
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Run the vault's daemon in the foreground until Ctrl-C.
    Daemon,
    /// Stand by until whoever started this goes (its standard input
    /// closes), then end a program and everything that program started. A
    /// window keeps one of these for an agent, so that the agent's programs
    /// do not outlive a window that was killed.
    #[command(hide = true)]
    Guard {
        /// The program to end, by its number.
        pid: u32,
    },
    /// Serve the vault to an agent over the Model Context Protocol, on
    /// standard input and output. Runs the vault's daemon itself if nobody
    /// else is.
    Mcp,
    /// List notes.
    Ls,
    /// Create a note. Use `-` as the text to read it from standard input.
    New {
        note: String,
        #[arg(default_value = "", allow_hyphen_values = true)]
        text: String,
    },
    /// Print a note.
    Cat { note: String },
    /// Add text to the end of a note.
    Append {
        note: String,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Insert text at a character position.
    Insert {
        note: String,
        pos: usize,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Replace every occurrence of one string with another.
    Replace {
        note: String,
        #[arg(allow_hyphen_values = true)]
        from: String,
        #[arg(allow_hyphen_values = true)]
        to: String,
    },
    /// Replace a note's text with standard input, keeping concurrent edits.
    Write { note: String },
    /// Move or rename a note, or a folder with everything in it. Links
    /// are kept working.
    Mv { note: String, to: String },
    /// Delete a note. It is kept in the trash.
    Rm { note: String },
    /// List the deleted notes that can be brought back.
    Trash,
    /// Bring a deleted note back, by where it was.
    Restore { note: String },
    /// Print a note every time it changes.
    Watch { note: String },
    /// Show who changed a note and when.
    Log { note: String },
    /// Search the text of every note.
    Grep {
        #[arg(allow_hyphen_values = true)]
        query: String,
    },
    /// List the notes that link to a note.
    Backlinks { note: String },
    /// List every label with how many notes carry it, or the notes that
    /// carry one label.
    Labels { label: Option<String> },
    /// Run a relay: what the machines of a vault reach each other through.
    /// It keeps what they send it and can read none of it.
    Relay(sync::RelayArgs),
    /// Keep this vault in step with its other machines, through a relay.
    Sync {
        #[command(subcommand)]
        command: sync::SyncCmd,
    },
}

/// Wait for standard input to close, which it does when whoever holds the
/// other end goes, however they go; then end the program numbered `pid`
/// and what it started.
fn guard(pid: u32) {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut held = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut held);
    let id = pid.to_string();
    let mut end = match cfg!(windows) {
        // The program, and the tree of what it started.
        true => {
            let mut end = Command::new("taskkill");
            end.args(["/PID", &id, "/T", "/F"]);
            end
        }
        // The group it was started as the first of.
        false => {
            let mut end = Command::new("kill");
            end.args(["-TERM", "--", &format!("-{id}")]);
            end
        }
    };
    let _ = end
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // By itself, or asked to open something, this is the window.
    let command = match cli.command {
        None => return open_window(None, cli.vault.as_deref()),
        Some(Cmd::Open { path }) => return open_window(path.as_deref(), cli.vault.as_deref()),
        Some(Cmd::Tui { path, graphics }) => {
            return open_terminal(path.as_deref(), cli.vault.as_deref(), graphics.as_deref());
        }
        Some(command) => command,
    };

    if let Cmd::Init { dir } = &command {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("could not create {}", dir.display()))?;
        Vault::init(dir)?;
        println!(
            "Initialised vault in {}",
            std::path::absolute(dir)?.display()
        );
        return Ok(());
    }

    if let Cmd::Guard { pid } = &command {
        guard(*pid);
        return Ok(());
    }

    // The relay is no vault's, and joining may make the vault it is for.
    let command = match command {
        Cmd::Relay(relay) => return sync::relay(relay, cli.verbose).await,
        Cmd::Sync { command } => {
            return sync::run(command, cli.vault.as_deref(), cli.actor.as_deref()).await;
        }
        command => command,
    };

    let root = vault_root(cli.vault.as_deref())?;
    match command {
        Cmd::Init { .. } | Cmd::Guard { .. } | Cmd::Open { .. } => unreachable!("handled above"),
        Cmd::Relay(_) | Cmd::Sync { .. } => unreachable!("handled above"),
        Cmd::Daemon => run_daemon(&root, cli.verbose).await,
        Cmd::Mcp => mcp::serve(root, cli.actor).await,
        command => {
            let actor = cli.actor.as_deref().unwrap_or("cli");
            let client = Client::connect(&root, actor).await?;
            run_client(&client, &root, command).await
        }
    }
}

/// Start the window and leave it running by itself: the `folio-gui` that is
/// beside this program, or failing that whichever is found by that name.
fn open_window(path: Option<&Path>, vault: Option<&Path>) -> anyhow::Result<()> {
    use std::process::{Command, Stdio};

    let name = format!("folio-gui{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|this| Some(this.parent()?.join(&name)))
        .filter(|program| program.is_file());
    let mut window = Command::new(beside.unwrap_or_else(|| PathBuf::from(&name)));
    if let Some(vault) = vault {
        window.arg("--vault").arg(vault);
    }
    if let Some(path) = path {
        window.arg(path);
    }
    window
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("could not start the window ({name})"))?;
    Ok(())
}

/// Run folio in this terminal until it is quit: the `folio-tui` that is
/// beside this program, or failing that whichever is found by that name.
/// It has this terminal while it runs, and this program ends as it ends.
fn open_terminal(
    path: Option<&Path>,
    vault: Option<&Path>,
    graphics: Option<&str>,
) -> anyhow::Result<()> {
    let name = format!("folio-tui{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|this| Some(this.parent()?.join(&name)))
        .filter(|program| program.is_file());
    let mut terminal = std::process::Command::new(beside.unwrap_or_else(|| PathBuf::from(&name)));
    if let Some(vault) = vault {
        terminal.arg("--vault").arg(vault);
    }
    if let Some(graphics) = graphics {
        terminal.arg("--graphics").arg(graphics);
    }
    if let Some(path) = path {
        terminal.arg(path);
    }
    let ended = terminal
        .status()
        .with_context(|| format!("could not start folio in the terminal ({name})"))?;
    std::process::exit(ended.code().unwrap_or(1));
}

fn vault_root(explicit: Option<&Path>) -> anyhow::Result<PathBuf> {
    match explicit {
        Some(dir) => Ok(dir.to_path_buf()),
        None => {
            let cwd = std::env::current_dir()?;
            Vault::find_root(&cwd).with_context(|| {
                format!(
                    "{} is not inside a vault; run `folio init` or pass --vault",
                    cwd.display()
                )
            })
        }
    }
}

async fn run_daemon(root: &Path, verbose: bool) -> anyhow::Result<()> {
    let level = if verbose {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();

    let daemon = Daemon::start(root, Options::default())?;
    tracing::info!(endpoint = %daemon.endpoint(), "listening; press Ctrl-C to stop");
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down");
    daemon.shutdown().await;
    Ok(())
}

async fn run_client(client: &Client, root: &Path, command: Cmd) -> anyhow::Result<()> {
    match command {
        Cmd::Init { .. } | Cmd::Daemon | Cmd::Mcp | Cmd::Guard { .. } | Cmd::Open { .. } => {
            unreachable!("handled by main")
        }
        Cmd::Relay(_) | Cmd::Sync { .. } => unreachable!("handled by main"),
        Cmd::Tui { .. } => unreachable!("handled by main"),
        Cmd::Ls => {
            for note in client.list().await? {
                println!("{}", note.path);
            }
        }
        Cmd::New { note, text } => {
            let text = if text == "-" { read_stdin()? } else { text };
            client.create(&note, &text).await?;
        }
        Cmd::Cat { note } => print!("{}", client.open(&note).await?.text()),
        Cmd::Append { note, text } => {
            client.open(&note).await?.append(&text).await?;
            client.flush().await?;
        }
        Cmd::Insert { note, pos, text } => {
            let note = client.open(&note).await?;
            if pos > note.len_chars() {
                bail!(
                    "position {pos} is past the end of the note ({} characters)",
                    note.len_chars()
                );
            }
            note.insert(pos, &text).await?;
            client.flush().await?;
        }
        Cmd::Replace { note, from, to } => {
            let note = client.open(&note).await?;
            let before = note.text();
            if !before.contains(&from) {
                bail!("{from:?} does not occur in {}", note.path());
            }
            note.set_text(&before.replace(&from, &to)).await?;
            client.flush().await?;
        }
        Cmd::Write { note } => {
            let text = read_stdin()?;
            client.open(&note).await?.set_text(&text).await?;
            client.flush().await?;
        }
        Cmd::Mv { note, to } => match folio_core::NotePath::parse(&note) {
            Ok(_) => {
                let id = client.open(&note).await?.id();
                client.rename(id, &to).await?;
            }
            // Not a note's name: a folder's.
            Err(_) => {
                let (from, to) = (note.trim_matches('/'), to.trim_matches('/'));
                let moved = client.rename_folder(from, to).await?;
                println!("{moved} notes moved");
            }
        },
        Cmd::Trash => {
            for note in client.trash().await? {
                let when = note.deleted.map_or("?".to_owned(), format_utc);
                println!("{when}  {}", note.path);
            }
        }
        Cmd::Restore { note } => {
            let deleted = client.trash().await?;
            let Some(found) = deleted.iter().find(|deleted| deleted.path == note) else {
                bail!("nothing in the trash was at {note}");
            };
            println!("{}", client.restore(found.id).await?);
        }
        Cmd::Rm { note } => {
            let id = client.open(&note).await?.id();
            client.delete(id).await?;
        }
        Cmd::Watch { note } => watch(client, client.open(&note).await?).await?,
        Cmd::Log { note } => {
            for change in client.open(&note).await?.history()? {
                println!(
                    "{}  {:<16} {:>5} ops  replica {:016x}",
                    format_utc(change.timestamp),
                    change.actor.as_deref().unwrap_or("?"),
                    change.ops,
                    change.peer,
                );
            }
        }
        Cmd::Grep { query } => {
            for hit in client.search(&query, 1000).await? {
                println!("{}:{}: {}", hit.path, hit.line + 1, hit.context);
            }
        }
        Cmd::Labels { label } => {
            let notes = client.overview().await?;
            match label {
                Some(wanted) => {
                    let wanted = wanted.trim_start_matches('#').to_lowercase();
                    for note in notes
                        .iter()
                        .filter(|n| n.labels.iter().any(|l| l.to_lowercase() == wanted))
                    {
                        println!("{}", note.path);
                    }
                }
                None => {
                    let mut counts = std::collections::BTreeMap::<String, usize>::new();
                    for label in notes.iter().flat_map(|note| &note.labels) {
                        *counts.entry(label.to_lowercase()).or_default() += 1;
                    }
                    // (And those the vault keeps that no note has yet.)
                    for label in folio_core::labels::kept(root) {
                        counts.entry(label.to_lowercase()).or_default();
                    }
                    for (label, count) in counts {
                        println!("{count:>4}  #{label}");
                    }
                }
            }
        }
        Cmd::Backlinks { note } => {
            let id = client.open(&note).await?.id();
            for link in client.backlinks(id).await? {
                println!("{}:{}: {}", link.path, link.line + 1, link.context);
            }
        }
    }
    Ok(())
}

async fn watch(client: &Client, note: Note) -> anyhow::Result<()> {
    let mut changes = note.changes();
    let mut events = client.events();
    let mut shown = None;
    loop {
        let text = note.text();
        if shown.as_ref() != Some(&text) {
            println!("--- {} ---", note.path());
            print!("{text}");
            if !text.ends_with('\n') {
                println!();
            }
            shown = Some(text);
        }
        tokio::select! {
            changed = changes.changed() => changed?,
            event = events.recv() => {
                if let Ok(Event::Renamed { doc, to, .. }) = event
                    && doc == note.id() {
                        println!("--- moved to {to} ---");
                    }
            }
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
        if note.is_removed() {
            println!("--- deleted ---");
            return Ok(());
        }
    }
}

fn read_stdin() -> anyhow::Result<String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context("standard input is not valid UTF-8 text")?;
    Ok(text)
}

/// Seconds since the Unix epoch as `YYYY-MM-DD HH:MM:SSZ`.
fn format_utc(timestamp: i64) -> String {
    let days = timestamp.div_euclid(86_400);
    let secs = timestamp.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::format_utc;

    #[test]
    fn formats_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00Z");
        assert_eq!(format_utc(1_795_904_103), "2026-11-28 22:15:03Z");
    }
}
