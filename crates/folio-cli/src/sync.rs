//! `folio relay` and `folio sync`: sync of a vault between devices. The relay
//! is a separate program on a host that all devices reach. The vault daemon
//! does the sync, so `folio sync` writes the vault settings, notifies the
//! daemon and prints the state. Start, join and stop use
//! [`folio_daemon::pair`], as the window does.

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

/// The vault daemon identifies these commands by this name.
const WHO: &str = "cli";

#[derive(Args)]
pub struct RelayArgs {
    /// Set where the relay listens, as HOST:PORT.
    #[arg(long, value_name = "ADDR")]
    listen: String,
    /// Set the folder where the relay keeps the data that vaults send.
    #[arg(long, value_name = "DIR")]
    data: PathBuf,
    /// Set the maximum size of one change to a note or file, in bytes.
    #[arg(long, value_name = "BYTES", default_value_t = folio_sync::proto::DEFAULT_MAX_FRAME)]
    max_frame: usize,
    /// Set how many seconds a device can send nothing before the relay treats
    /// it as gone.
    #[arg(long, value_name = "SECONDS", default_value_t = 120)]
    idle_timeout: u64,
    /// Set how many bytes one vault can keep on the relay.
    #[arg(long, value_name = "BYTES", default_value_t = 1024 * 1024 * 1024)]
    room_limit: u64,
    /// Set the maximum number of vaults that the relay accepts.
    #[arg(long, value_name = "COUNT", default_value_t = 256)]
    max_rooms: usize,
}

#[derive(Subcommand)]
pub enum SyncCmd {
    /// Start to sync this vault through a relay, make its key and print a
    /// pairing code for other devices.
    Start {
        /// Set the address of the relay.
        #[arg(long, value_name = "HOST:PORT")]
        relay: Option<String>,
        /// Set the name of this device on the other devices. The default is the
        /// system name of this device.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Join a vault with its pairing code into a folder or this folder, and
    /// keep the notes there.
    Join {
        code: String,
        folder: Option<PathBuf>,
        /// Set the name of this device on the other devices.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Print the pairing code of the vault again, which lets any holder join
    /// the vault.
    Code,
    /// Show the state of the vault with its relay.
    Status,
    /// Delete the relay and the key on this device, and keep the notes.
    Stop,
}

/// Runs the relay until Ctrl-C.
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
        .with_context(|| format!("cannot listen on {}", args.listen))?;
    // The caller reads the listen address here, with the actual port if the
    // relay chose it.
    println!("{}", relay.local_addr());
    std::io::stdout().flush()?;
    tokio::signal::ctrl_c().await?;
    tracing::info!("the relay stops");
    relay.shutdown().await;
    Ok(())
}

pub async fn run(
    command: SyncCmd,
    vault: Option<&Path>,
    said_name: Option<&str>,
) -> anyhow::Result<()> {
    // The device name comes from the command, else `--as`, else the system name
    // of the device.
    let asked = |name: &Option<String>| name.as_deref().or(said_name).map(str::to_owned);
    match command {
        SyncCmd::Start { relay, name } => {
            let root = crate::vault_root(vault)?;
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
                None => bail!("syncing is off for this vault: `folio sync start` starts it"),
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
                // No daemon runs, so show the last state that it stored.
                (None, Some(kept)) => print_status("the vault's daemon is not active", &kept),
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

/// Shows the sync progress of a vault during a wait on one terminal line, which
/// each update overwrites.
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

    /// Clears the progress line at the end of the wait.
    fn over(&self) {
        if self.shown && !self.said.is_empty() {
            eprint!("\r{:<40}\r", "");
        }
    }
}

fn print_status(said: &str, status: &SyncStatus) {
    println!("Sync: {said}");
    if status.device.is_empty() {
        return;
    }
    if !status.relay.is_empty() {
        println!("  relay    {}", status.relay);
    }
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
        println!("  in sync  {}", crate::format_utc(at));
    }
    if let Some(trouble) = &status.trouble {
        println!("  trouble  {trouble}");
    }
}
