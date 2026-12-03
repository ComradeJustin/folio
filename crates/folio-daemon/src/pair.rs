//! Pairs a vault with a relay and with its other devices, for `folio sync
//! start`, `join` and `stop`. The command line and the window share this code,
//! so both behave the same. It writes the sync settings, notifies the daemon
//! and waits for the result, with a temporary daemon if necessary. [`start`]
//! and [`join`] write settings at once, and [`started`] and [`joined`] wait for
//! the relay.

use std::{
    fmt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::Context;
use folio_core::{SIDECAR_DIR, Vault};
use folio_ipc::{Client, IpcError, SyncState, SyncStatus};
use folio_sync::{Config, VaultKey, code, config};

use crate::{Daemon, Options};

/// Maximum wait for the relay to receive a started vault.
const START_PATIENCE: Duration = Duration::from_secs(120);

/// Maximum wait for the fetch of a joined vault.
const JOIN_PATIENCE: Duration = Duration::from_secs(600);

/// A sync request refusal that the requester can correct. Each variant displays
/// the same text as the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// A start folder that is not a vault.
    NotAVault(PathBuf),
    /// A start on a vault that is already synced through `relay`.
    Started {
        relay: String,
    },
    /// Relay address text that is not a host and a port.
    Address(String),
    /// A join folder that is already synced with another vault or through
    /// another relay.
    Elsewhere {
        root: PathBuf,
        relay: String,
    },
    /// A relay of the vault to join that the daemon did not reach. Nothing is
    /// joined.
    Unreached {
        relay: String,
        trouble: String,
    },
    Nobody,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NotAVault(root) => {
                write!(
                    f,
                    "{} is not a vault: run `folio init` first",
                    root.display()
                )
            }
            Refused::Started { relay } => write!(
                f,
                "this vault already syncs {}: `folio sync code` prints its pairing code, and `folio sync stop` removes it",
                through(relay)
            ),
            Refused::Address(relay) => write!(
                f,
                "{relay:?} is not the address of a relay: write it as HOST:PORT"
            ),
            Refused::Elsewhere { root, relay } => write!(
                f,
                "{} already syncs {}: run `folio sync stop` there first",
                root.display(),
                through(relay)
            ),
            Refused::Unreached { relay, trouble } => write!(
                f,
                "cannot reach the relay at {relay} ({trouble}): folio did not join the vault"
            ),
            Refused::Nobody => f.write_str(
                "cannot find another device of this vault on this network: folio did not join the vault",
            ),
        }
    }
}

pub fn through(relay: &str) -> String {
    match relay.is_empty() {
        true => "with its other devices on the same network".to_owned(),
        false => format!("through {relay}"),
    }
}

impl std::error::Error for Refused {}

/// Returns the device name: `asked` if it forms a valid name, else
/// `config::machine_name`.
pub fn device(asked: Option<&str>) -> String {
    let named = asked.map(config::device_name);
    let named = named.filter(|name| !name.is_empty());
    named.unwrap_or_else(config::machine_name)
}

/// Checks that `relay` is a host and a port. The error appears where the user
/// types the address, before any connection.
fn check_address(relay: &str) -> Result<(), Refused> {
    let port = relay
        .rsplit_once(':')
        .map(|(host, port)| (host, port.parse::<u16>()));
    match port {
        Some((host, Ok(_))) if !host.is_empty() => Ok(()),
        _ => Err(Refused::Address(relay.to_owned())),
    }
}

/// Starts the sync of a vault through a relay: creates its key and writes its
/// settings. Sends nothing: [`started`] sends the vault.
pub fn start(root: &Path, relay: &str, name: Option<&str>) -> anyhow::Result<Config> {
    if !root.join(SIDECAR_DIR).is_dir() {
        return Err(Refused::NotAVault(root.to_path_buf()).into());
    }
    if let Some(config) = Config::load(root)? {
        let relay = config.relay;
        return Err(Refused::Started { relay }.into());
    }
    let relay = relay.trim();
    if !relay.is_empty() {
        check_address(relay)?;
    }
    let config = Config {
        relay: relay.to_owned(),
        key: VaultKey::generate()?,
        device: device(name),
    };
    config.save(root)?;
    Ok(config)
}

/// Sends a newly started vault to its relay and returns a status message. An
/// unreached relay is not a failure: the settings stay, and the daemon sends
/// the vault later.
pub async fn started(
    root: &Path,
    config: &Config,
    who: &str,
    progress: &mut dyn FnMut(&SyncStatus),
) -> anyhow::Result<String> {
    if config.relay.is_empty() {
        reload_if_running(root, who).await;
        return Ok(format!(
            "This vault syncs as {} with its other devices on the same network while its window or daemon runs.",
            config.device
        ));
    }
    let status = take_up(root, who, START_PATIENCE, progress).await?;
    Ok(match status.state {
        SyncState::Unreached => format!(
            "folio cannot reach the relay at {} ({}). It will send the vault when it can reach the relay.",
            config.relay,
            status.trouble.as_deref().unwrap_or("no answer"),
        ),
        _ if status.in_step() && !status.nearby.is_empty() => format!(
            "folio cannot reach the relay at {}. This vault is in sync with {} on this network as {}.",
            config.relay,
            status.nearby.join(", "),
            config.device
        ),
        _ if status.in_step() => format!(
            "This vault is in sync with {} as {}.",
            config.relay, config.device
        ),
        _ => format!(
            "folio continues to send the vault to {} while the vault's daemon or window runs.",
            config.relay
        ),
    })
}

/// Joins a vault by pairing code: makes `root` a vault if necessary and writes
/// the sync settings. Fails before any change if the code is invalid.
pub fn join(code: &str, root: &Path, name: Option<&str>) -> anyhow::Result<(PathBuf, Config)> {
    let (key, relay) = code::decode(code)?;
    std::fs::create_dir_all(root).with_context(|| format!("cannot create {}", root.display()))?;
    let root = std::path::absolute(root)?;
    Vault::init(&root)?;
    let config = match Config::load(&root)? {
        Some(config) if config.key == key && config.relay == relay => config,
        Some(config) => {
            let relay = config.relay;
            return Err(Refused::Elsewhere { root, relay }.into());
        }
        None => {
            let device = device(name);
            let config = Config { relay, key, device };
            config.save(&root)?;
            config
        }
    };
    Ok((root, config))
}

/// Fetches a newly joined vault from its relay and returns a status message. If
/// the relay is unreached, removes the sync settings and leaves the folder
/// unchanged.
pub async fn joined(
    root: &Path,
    who: &str,
    progress: &mut dyn FnMut(&SyncStatus),
) -> anyhow::Result<String> {
    let status = take_up(root, who, JOIN_PATIENCE, progress).await?;
    if status.state == SyncState::Unreached {
        Config::remove(root)?;
        reload_if_running(root, who).await;
        let trouble = status.trouble.unwrap_or_else(|| "no answer".to_owned());
        let relay = status.relay;
        return Err(match relay.is_empty() {
            true => Refused::Nobody.into(),
            false => Refused::Unreached { relay, trouble }.into(),
        });
    }
    Ok(match status.in_step() {
        true => format!(
            "folio joined the vault as {}: {}",
            status.device,
            root.display()
        ),
        false => format!(
            "folio joined the vault as {}. It continues to fetch the vault while the vault's daemon or window runs.",
            status.device
        ),
    })
}

/// Removes the relay and the key on this device and returns a message. The
/// notes stay on all devices.
pub async fn stop(root: &Path, who: &str) -> anyhow::Result<&'static str> {
    Ok(match Config::remove(root)? {
        true => {
            reload_if_running(root, who).await;
            "folio stopped syncing on this device. The notes are as they were."
        }
        false => "Syncing was off for this vault.",
    })
}

/// Notifies the vault's daemon, if one is active, of a change to the sync
/// settings.
async fn reload_if_running(root: &Path, who: &str) {
    if let Ok(client) = Client::connect(root, who).await {
        let _ = client.sync_reload().await;
    }
}

/// Applies the vault's sync settings and waits until the vault is in sync, the
/// relay is unreachable, or `patience` ends. Starts a temporary daemon if none
/// is active, and sends each status to `progress`.
async fn take_up(
    root: &Path,
    who: &str,
    patience: Duration,
    progress: &mut dyn FnMut(&SyncStatus),
) -> anyhow::Result<SyncStatus> {
    let (daemon, client) = match Client::connect(root, who).await {
        Ok(client) => {
            client.sync_reload().await?;
            (None, client)
        }
        Err(IpcError::NotRunning(_)) => {
            let daemon = Daemon::start(root, Options::default())?;
            (Some(daemon), Client::connect(root, who).await?)
        }
        Err(e) => return Err(e.into()),
    };
    let began = Instant::now();
    let status = loop {
        let status = client.sync_status().await?;
        let over = status.in_step()
            || matches!(status.state, SyncState::Unreached | SyncState::Off)
            || began.elapsed() > patience;
        if over {
            break status;
        }
        progress(&status);
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    drop(client);
    if let Some(daemon) = daemon
        && let Err(e) = daemon.shutdown().await
    {
        tracing::warn!(error = %e, "cannot write everything after pairing");
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relays_address_is_a_host_and_a_port() {
        for right in ["relay.example.org:7878", "127.0.0.1:1", "[::1]:7878"] {
            assert_eq!(check_address(right), Ok(()), "{right}");
        }
        for wrong in ["relay.example.org", "host:port", ":7878", "", "host:70000"] {
            let refused = check_address(wrong).unwrap_err();
            assert!(refused.to_string().contains("HOST:PORT"), "{wrong:?}");
        }
    }

    #[test]
    fn a_machine_is_called_what_was_asked_or_what_it_calls_itself() {
        assert_eq!(device(Some("  desk ")), "desk");
        assert_eq!(device(Some("lap/top")), "laptop");
        assert_eq!(device(Some("...")), config::machine_name());
        assert_eq!(device(Some("")), config::machine_name());
        assert_eq!(device(None), config::machine_name());
    }

    #[test]
    fn what_is_refused_is_refused_before_anything_is_written() {
        let dir = tempfile::TempDir::new().unwrap();
        let refused = start(dir.path(), "host:1", None).unwrap_err();
        assert!(matches!(
            refused.downcast_ref::<Refused>(),
            Some(Refused::NotAVault(_))
        ));
        Vault::init(dir.path()).unwrap();
        let refused = start(dir.path(), "host", None).unwrap_err();
        assert!(matches!(
            refused.downcast_ref::<Refused>(),
            Some(Refused::Address(_))
        ));
        assert_eq!(Config::load(dir.path()).unwrap(), None);

        let near = tempfile::TempDir::new().unwrap();
        Vault::init(near.path()).unwrap();
        let config = start(near.path(), "  ", Some("desk")).unwrap();
        assert_eq!(config.relay, "");
        let refused = start(near.path(), "host:1", None).unwrap_err();
        assert!(
            refused.to_string().contains("on the same network"),
            "{refused}"
        );
        let (key, relay) = code::decode(&config.code()).unwrap();
        assert_eq!((key, relay.as_str()), (config.key.clone(), ""));

        let config = start(dir.path(), "host:1", Some("desk")).unwrap();
        assert_eq!(
            (config.relay.as_str(), config.device.as_str()),
            ("host:1", "desk")
        );
        assert_eq!(Config::load(dir.path()).unwrap(), Some(config.clone()));
        let refused = start(dir.path(), "other:2", None).unwrap_err();
        assert_eq!(
            refused.downcast_ref::<Refused>(),
            Some(&Refused::Started {
                relay: "host:1".to_owned()
            })
        );
        assert_eq!(Config::load(dir.path()).unwrap(), Some(config.clone()));

        let other = dir.path().join("other");
        let mut mistyped = config.code().into_bytes();
        mistyped[7] = if mistyped[7] == b'7' { b'8' } else { b'7' };
        let mistyped = String::from_utf8(mistyped).unwrap();
        let refused = join(&mistyped, &other, None).unwrap_err();
        assert!(
            refused.to_string().contains("not a pairing code"),
            "{refused}"
        );
        assert!(!other.exists());

        let (root, joined) = join(&config.code(), &other, Some("laptop")).unwrap();
        assert!(root.is_absolute() && root.join(SIDECAR_DIR).is_dir());
        assert_eq!(joined.key, config.key);
        assert_eq!(
            (joined.relay.as_str(), joined.device.as_str()),
            ("host:1", "laptop")
        );
        let (_, again) = join(&config.code(), &other, Some("another name")).unwrap();
        assert_eq!(again, joined);
        let third = Config {
            relay: "host:1".to_owned(),
            key: VaultKey::generate().unwrap(),
            device: "x".to_owned(),
        };
        let refused = join(&third.code(), &other, None).unwrap_err();
        assert!(matches!(
            refused.downcast_ref::<Refused>(),
            Some(Refused::Elsewhere { .. })
        ));
        assert_eq!(Config::load(&other).unwrap(), Some(joined));
    }
}
