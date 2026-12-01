//! `folio relay` and `folio sync`: carrying a vault between machines.
//!
//! The relay is a program of its own, run wherever the machines can all
//! reach. `folio sync` pairs a vault with it and with the vault's other
//! machines; the syncing itself is done by the vault's daemon, so these
//! commands write the vault's settings for it, tell the daemon they have
//! changed, and say how things stand. Where no daemon is running, one is
//! run here for as long as it takes to send or fetch what there is.

use std::{
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use clap::{Args, Subcommand};
use folio_core::Vault;
use folio_daemon::{Daemon, Options};
use folio_ipc::{Client, IpcError, SyncState, SyncStatus};
use folio_sync::{Config, Limits, Relay, VaultKey, code, config};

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
    /// Start syncing this vault through a relay: make its key, and print
    /// the pairing code that takes it to another machine.
    Start {
        /// Where the relay is.
        #[arg(long, value_name = "HOST:PORT")]
        relay: String,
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
    /// Say how the vault stands with its relay.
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
    let device = |name: Option<String>| {
        let asked = name.as_deref().or(said_name).map(config::device_name);
        let named = asked.filter(|name| !name.is_empty());
        named.unwrap_or_else(config::machine_name)
    };
    match command {
        SyncCmd::Start { relay, name } => {
            let root = crate::vault_root(vault)?;
            if !root.join(folio_core::SIDECAR_DIR).is_dir() {
                bail!("{} is not a vault; run `folio init` first", root.display());
            }
            if let Some(config) = Config::load(&root)? {
                bail!(
                    "this vault already syncs through {}; `folio sync code` prints its pairing \
                     code, and `folio sync stop` forgets it",
                    config.relay
                );
            }
            check_address(&relay)?;
            let config = Config {
                relay,
                key: VaultKey::generate()?,
                device: device(name),
            };
            config.save(&root)?;
            println!("{}", config.code());
            let status = take_up(&root, Duration::from_secs(120)).await?;
            match status.state {
                SyncState::Unreached => eprintln!(
                    "The relay at {} was not reached ({}). The vault will be sent when it is.",
                    config.relay,
                    status.trouble.as_deref().unwrap_or("no answer"),
                ),
                _ if status.in_step() => {
                    eprintln!("In step with {} as {}.", config.relay, config.device)
                }
                _ => eprintln!(
                    "Still sending to {}; it goes on while the vault's daemon or window runs.",
                    config.relay
                ),
            }
        }
        SyncCmd::Join { code, folder, name } => {
            let (key, relay) = code::decode(&code)?;
            let root = folder.or_else(|| vault.map(Path::to_path_buf));
            let root = root.unwrap_or_else(|| PathBuf::from("."));
            std::fs::create_dir_all(&root)
                .with_context(|| format!("could not create {}", root.display()))?;
            let root = std::path::absolute(&root)?;
            Vault::init(&root)?;
            match Config::load(&root)? {
                Some(config) if config.key == key && config.relay == relay => {}
                Some(config) => bail!(
                    "{} already syncs through {}; `folio sync stop` there first",
                    root.display(),
                    config.relay
                ),
                None => {
                    let device = device(name);
                    Config { relay, key, device }.save(&root)?;
                }
            }
            let status = take_up(&root, Duration::from_secs(600)).await?;
            if status.state == SyncState::Unreached {
                // Nothing was joined: the folder is left as it was found,
                // without a relay it cannot reach.
                Config::remove(&root)?;
                reload_if_running(&root).await;
                bail!(
                    "the relay at {} was not reached ({}); nothing was joined",
                    status.relay,
                    status.trouble.as_deref().unwrap_or("no answer"),
                );
            }
            match status.in_step() {
                true => eprintln!("Joined as {}: {}", status.device, root.display()),
                false => eprintln!(
                    "Joined as {}; still fetching, which goes on while the vault's daemon or \
                     window runs.",
                    status.device
                ),
            }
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
            let status = match Client::connect(&root, "cli").await {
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
            match Config::remove(&root)? {
                true => {
                    reload_if_running(&root).await;
                    println!("Stopped syncing on this machine. The notes are as they were.");
                }
                false => println!("This vault was not synced."),
            }
        }
    }
    Ok(())
}

/// A relay's address is a host and a port. Said here, where it is typed,
/// rather than found out when nothing connects.
fn check_address(relay: &str) -> anyhow::Result<()> {
    let port = relay
        .rsplit_once(':')
        .map(|(host, port)| (host, port.parse::<u16>()));
    match port {
        Some((host, Ok(_))) if !host.is_empty() => Ok(()),
        _ => bail!("{relay:?} is not a relay's address: it is written HOST:PORT"),
    }
}

fn print_status(said: &str, status: &SyncStatus) {
    println!("Sync: {said}");
    if status.relay.is_empty() {
        return;
    }
    println!("  relay    {}", status.relay);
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

/// Tell the vault's daemon, if one is running, that the settings for
/// syncing have changed.
async fn reload_if_running(root: &Path) {
    if let Ok(client) = Client::connect(root, "cli").await {
        let _ = client.sync_reload().await;
    }
}

/// Have the vault's settings for syncing taken up, and wait until the
/// vault is in step with its relay, the relay turns out not to be
/// reachable, or `patience` runs out. The daemon that is running is told;
/// if none is, one is run here meanwhile.
async fn take_up(root: &Path, patience: Duration) -> anyhow::Result<SyncStatus> {
    let (daemon, client) = match Client::connect(root, "cli").await {
        Ok(client) => {
            client.sync_reload().await?;
            (None, client)
        }
        Err(IpcError::NotRunning(_)) => {
            let daemon = Daemon::start(root, Options::default())?;
            (Some(daemon), Client::connect(root, "cli").await?)
        }
        Err(e) => return Err(e.into()),
    };
    let began = Instant::now();
    let shown = std::io::stderr().is_terminal();
    let mut said = String::new();
    let status = loop {
        let status = client.sync_status().await?;
        let over = status.in_step()
            || matches!(status.state, SyncState::Unreached | SyncState::Off)
            || began.elapsed() > patience;
        if over {
            break status;
        }
        // How far it has got, on one line that is written over.
        if shown && status.said() != said {
            said = status.said();
            eprint!("\r{said:<40}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    if shown && !said.is_empty() {
        eprint!("\r{:<40}\r", "");
    }
    drop(client);
    if let Some(daemon) = daemon {
        daemon.shutdown().await;
    }
    Ok(status)
}
