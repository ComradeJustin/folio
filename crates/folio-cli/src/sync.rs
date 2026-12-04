//! `folio relay` and `folio sync`: carrying a vault between machines.
//!
//! The relay is a program of its own, run wherever the machines can all
//! reach. `folio sync` pairs a vault with it and with the vault's other
//! machines, or with those machines alone: a vault started without a relay
//! is synced whenever its machines are on the same network, where they
//! find each other. The syncing itself is done by the vault's daemon, so these
//! commands write the vault's settings for it, tell the daemon they have
//! changed, and say how things stand. Starting, joining and stopping are
//! done as a window does them, by what both call ([`folio_daemon::pair`]):
//! this is the asking and the printing.

use std::{
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail};
use clap::{Args, Subcommand};
use folio_daemon::pair;
use folio_ipc::{Client, IpcError, SyncStatus};
use folio_sync::{Config, Limits, Relay};

/// What these commands are to the vault's daemon.
const WHO: &str = "cli";

#[derive(Args)]
pub struct RelayArgs {
    /// Where to listen, as HOST:PORT.
    #[arg(long, value_name = "ADDR")]
    listen: String,
    /// The folder to keep what vaults send in.
    #[arg(long, value_name = "DIR")]
    data: PathBuf,
    /// The largest change to a note, or file, taken in one piece, in bytes.
    #[arg(long, value_name = "BYTES", default_value_t = folio_sync::proto::DEFAULT_MAX_FRAME)]
    max_frame: usize,
    /// How long a machine may say nothing before it is taken to be gone,
    /// in seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 120)]
    idle_timeout: u64,
    /// How much one vault may keep here, in bytes.
    #[arg(long, value_name = "BYTES", default_value_t = 1024 * 1024 * 1024)]
    room_limit: u64,
    /// How many vaults are taken.
    #[arg(long, value_name = "COUNT", default_value_t = 256)]
    max_rooms: usize,
}

#[derive(Subcommand)]
pub enum SyncCmd {
    /// Start syncing this vault: make its key, and print the pairing code
    /// that takes it to another machine. Through a relay, or without one:
    /// its machines then sync whenever they are on the same network.
    Start {
        /// Where the relay is. Without one, the vault's machines find each
        /// other when they are on the same network.
        #[arg(long, value_name = "HOST:PORT")]
        relay: Option<String>,
        /// What this machine is called on the others. Its own name, if
        /// nothing is said.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Join a vault from another machine, by its pairing code: in a folder,
    /// or in this one. A folder that has notes keeps them.
    Join {
        code: String,
        folder: Option<PathBuf>,
        /// What this machine is called on the others.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Print the vault's pairing code again. Whoever has it has the vault.
    Code,
    /// Say how the vault stands with its relay, or with its machines on
    /// this network.
    Status,
    /// Forget the relay and the key on this machine. The notes stay.
    Stop,
}

/// Run the relay until Ctrl-C.
pub async fn relay(args: RelayArgs, verbose: bool) -> anyhow::Result<()> {
    let level = match verbose {
        true => tracing::Level::DEBUG,
        false => tracing::Level::INFO,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();
    let limits = Limits {
        max_frame: args.max_frame,
        idle: Duration::from_secs(args.idle_timeout.max(1)),
        room_bytes: args.room_limit,
        max_rooms: args.max_rooms,
        only: None,
    };
    let relay = Relay::start(&args.listen, &args.data, limits)
        .await
        .with_context(|| format!("could not listen on {}", args.listen))?;
    // Where it is listening, for whoever started it to read: the port, if
    // it was left to choose one.
    println!("{}", relay.local_addr());
    std::io::stdout().flush()?;
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down");
    relay.shutdown().await;
    Ok(())
}

pub async fn run(
    command: SyncCmd,
    vault: Option<&Path>,
    said_name: Option<&str>,
) -> anyhow::Result<()> {
    // What this machine is called: what the command says, or what was said
    // with `--as`, or what the machine calls itself.
    let asked = |name: &Option<String>| name.as_deref().or(said_name).map(str::to_owned);
    match command {
        SyncCmd::Start { relay, name } => {
            let root = crate::vault_root(vault)?;
            // (An address that was given and is empty is a mistake, a
            // variable that was never set: not a way of asking for none.)
            if let Some(empty) = relay.as_ref().filter(|relay| relay.trim().is_empty()) {
                return Err(pair::Refused::Address(empty.clone()).into());
            }
            let relay = relay.unwrap_or_default();
            let config = pair::start(&root, &relay, asked(&name).as_deref())?;
            println!("{}", config.code());
            let mut waiting = Waiting::new();
            let went = pair::started(&root, &config, WHO, &mut |status| waiting.say(status)).await;
            waiting.over();
            eprintln!("{}", went?);
        }
        SyncCmd::Join { code, folder, name } => {
            let root = folder.or_else(|| vault.map(Path::to_path_buf));
            let root = root.unwrap_or_else(|| PathBuf::from("."));
            let (root, _) = pair::join(&code, &root, asked(&name).as_deref())?;
            let mut waiting = Waiting::new();
            let went = pair::joined(&root, WHO, &mut |status| waiting.say(status)).await;
            waiting.over();
            eprintln!("{}", went?);
        }
        SyncCmd::Code => {
            let root = crate::vault_root(vault)?;
            match Config::load(&root)? {
                Some(config) => println!("{}", config.code()),
                None => bail!("this vault is not synced; `folio sync start` starts it"),
            }
        }
        SyncCmd::Status => {
            let root = crate::vault_root(vault)?;
            let status = match Client::connect(&root, WHO).await {
                Ok(client) => Some(client.sync_status().await?),
                Err(IpcError::NotRunning(_)) => None,
                Err(e) => return Err(e.into()),
            };
            match (status, folio_daemon::kept_status(&root)) {
                (Some(status), _) => print_status(&status.said(), &status),
                // Nothing is running to do the syncing: what it had got to
                // when it last was.
                (None, Some(kept)) => print_status("the vault's daemon is not running", &kept),
                (None, None) => println!("Sync: off"),
            }
        }
        SyncCmd::Stop => {
            let root = crate::vault_root(vault)?;
            println!("{}", pair::stop(&root, WHO).await?);
        }
    }
    Ok(())
}

/// How far a vault has got with its relay while that is waited for, on one
/// line of a terminal that is written over.
struct Waiting {
    shown: bool,
    said: String,
}

impl Waiting {
    fn new() -> Waiting {
        Waiting {
            shown: std::io::stderr().is_terminal(),
            said: String::new(),
        }
    }

    fn say(&mut self, status: &SyncStatus) {
        if self.shown && status.said() != self.said {
            self.said = status.said();
            eprint!("\r{:<40}", self.said);
        }
    }

    /// The wait is over: the line is given back, empty.
    fn over(&self) {
        if self.shown && !self.said.is_empty() {
            eprint!("\r{:<40}\r", "");
        }
    }
}

fn print_status(said: &str, status: &SyncStatus) {
    println!("Sync: {said}");
    // (A vault that is not synced has no name for this machine.)
    if status.device.is_empty() {
        return;
    }
    if !status.relay.is_empty() {
        println!("  relay    {}", status.relay);
    }
    // Whom it is in step with on this network, while its machines are
    // looked for there.
    if status.looking {
        let nearby = match status.nearby.is_empty() {
            true => "nobody".to_owned(),
            false => status.nearby.join(", "),
        };
        println!("  nearby   {nearby}");
    }
    println!("  device   {}", status.device);
    if status.waiting > 0 && !said.contains("waiting") {
        let changes = match status.waiting {
            1 => "1 change".to_owned(),
            more => format!("{more} changes"),
        };
        println!("  waiting  {changes}");
    }
    if let Some(at) = status.in_step_at {
        println!("  in step  {}", crate::format_utc(at));
    }
    if let Some(trouble) = &status.trouble {
        println!("  trouble  {trouble}");
    }
}
