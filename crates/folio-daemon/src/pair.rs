//! Pairing a vault with a relay, and with its other machines: what `folio
//! sync start`, `join` and `stop` do.
//!
//! A vault can be synced without a relay: its machines then find each
//! other when they are on the same network, and one of them carries the
//! vault for the rest. Its relay's address is empty, here and in its
//! pairing code.
//!
//! It is here, and not in the command line, so that a window does the same
//! and says the same: there is one way to start, one to join and one to
//! stop, whoever asks. The syncing itself is the daemon's work. What is
//! here writes the vault's settings for it, tells the daemon they have
//! changed, and waits to see how the vault then stands with its relay.
//! Where no daemon is running, one is run here for as long as that takes.
//!
//! Starting and joining are each in two steps. The first checks what was
//! asked and writes the settings, and is done at once: [`start`], [`join`].
//! The second waits for the relay, which can take as long as the network
//! does, and says how it went: [`started`], [`joined`]. A command waits for
//! it where it stands; a window has it wait off to one side.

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

/// How long a vault that is started is waited for to be sent.
const START_PATIENCE: Duration = Duration::from_secs(120);

/// How long a vault that is joined is waited for to be fetched.
const JOIN_PATIENCE: Duration = Duration::from_secs(600);

/// Why something asked of syncing was not done, where that is for whoever
/// asked to put right. Each is said as the command line says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The folder to start syncing is not a vault.
    NotAVault(PathBuf),
    /// The vault to start syncing is synced already, through this relay.
    Started { relay: String },
    /// What was given for the relay's address is not one.
    Address(String),
    /// The folder to join in syncs already, with another vault or through
    /// another relay.
    Elsewhere { root: PathBuf, relay: String },
    /// The relay of the vault to join was not reached. Nothing was joined.
    Unreached { relay: String, trouble: String },
    /// The vault to join has no relay, and none of its machines was found
    /// on this network. Nothing was joined.
    Nobody,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NotAVault(root) => {
                write!(
                    f,
                    "{} is not a vault; run `folio init` first",
                    root.display()
                )
            }
            Refused::Started { relay } => write!(
                f,
                "this vault already syncs {}; `folio sync code` prints its pairing code, and \
                 `folio sync stop` forgets it",
                through(relay)
            ),
            Refused::Address(relay) => write!(
                f,
                "{relay:?} is not a relay's address: it is written HOST:PORT"
            ),
            Refused::Elsewhere { root, relay } => write!(
                f,
                "{} already syncs {}; `folio sync stop` there first",
                root.display(),
                through(relay)
            ),
            Refused::Unreached { relay, trouble } => write!(
                f,
                "the relay at {relay} was not reached ({trouble}); nothing was joined"
            ),
            Refused::Nobody => f.write_str(
                "none of this vault's other machines was found on this network; nothing was \
                 joined",
            ),
        }
    }
}

/// How a vault is said to sync: through its relay, or without one.
pub fn through(relay: &str) -> String {
    match relay.is_empty() {
        true => "with its other machines on the same network".to_owned(),
        false => format!("through {relay}"),
    }
}

impl std::error::Error for Refused {}

/// What this machine is called on the others: what was asked for, if that
/// can be a name, and otherwise what the machine calls itself.
pub fn device(asked: Option<&str>) -> String {
    let named = asked.map(config::device_name);
    let named = named.filter(|name| !name.is_empty());
    named.unwrap_or_else(config::machine_name)
}

/// A relay's address is a host and a port. Said here, where it is typed,
/// rather than found out when nothing connects.
fn check_address(relay: &str) -> Result<(), Refused> {
    let port = relay
        .rsplit_once(':')
        .map(|(host, port)| (host, port.parse::<u16>()));
    match port {
        Some((host, Ok(_))) if !host.is_empty() => Ok(()),
        _ => Err(Refused::Address(relay.to_owned())),
    }
}

/// Start syncing a vault: through a relay, or, given no address, with its
/// other machines whenever they are on the same network. Its key is made
/// and its settings written. The pairing code that takes the vault to
/// another machine is the settings' ([`Config::code`]). Nothing has been
/// sent yet: [`started`] sees to that.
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

/// Have a vault that was just started sent to its relay, and say how that
/// went. A relay that is not reached is not a failure: the settings stay,
/// and the vault is sent when it is.
pub async fn started(
    root: &Path,
    config: &Config,
    who: &str,
    progress: &mut dyn FnMut(&SyncStatus),
) -> anyhow::Result<String> {
    // A vault with no relay has nowhere to be sent until another machine
    // joins it: there is nothing to wait for.
    if config.relay.is_empty() {
        reload_if_running(root, who).await;
        return Ok(format!(
            "Syncing as {} with this vault's other machines on the same network, while its \
             window or daemon runs.",
            config.device
        ));
    }
    let status = take_up(root, who, START_PATIENCE, progress).await?;
    Ok(match status.state {
        SyncState::Unreached => format!(
            "The relay at {} was not reached ({}). The vault will be sent when it is.",
            config.relay,
            status.trouble.as_deref().unwrap_or("no answer"),
        ),
        _ if status.in_step() && !status.nearby.is_empty() => format!(
            "The relay at {} was not reached. In step with {} on this network as {}.",
            config.relay,
            status.nearby.join(", "),
            config.device
        ),
        _ if status.in_step() => format!("In step with {} as {}.", config.relay, config.device),
        _ => format!(
            "Still sending to {}; it goes on while the vault's daemon or window runs.",
            config.relay
        ),
    })
}

/// Join a vault from another machine, by its pairing code, in a folder:
/// the folder is made if it is not there and made a vault if it is not
/// one, and the settings are written. A folder that has notes keeps them.
/// A code that was mistyped is refused before anything is made. Returns
/// the vault's folder in full, and the settings. Nothing has been fetched
/// yet: [`joined`] sees to that.
pub fn join(code: &str, root: &Path, name: Option<&str>) -> anyhow::Result<(PathBuf, Config)> {
    let (key, relay) = code::decode(code)?;
    std::fs::create_dir_all(root)
        .with_context(|| format!("could not create {}", root.display()))?;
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

/// Have a vault that was just joined fetched, and say how that went: from
/// its relay, or from its machines on this network if it has no relay or
/// the relay is not reached. If neither is reached nothing was joined: the
/// folder is left as it was found, without settings it cannot sync by.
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
        true => format!("Joined as {}: {}", status.device, root.display()),
        false => format!(
            "Joined as {}; still fetching, which goes on while the vault's daemon or window runs.",
            status.device
        ),
    })
}

/// Forget the relay and the key on this machine, and say so. The notes
/// stay, here and on the others.
pub async fn stop(root: &Path, who: &str) -> anyhow::Result<&'static str> {
    Ok(match Config::remove(root)? {
        true => {
            reload_if_running(root, who).await;
            "Stopped syncing on this machine. The notes are as they were."
        }
        false => "This vault was not synced.",
    })
}

/// Tell the vault's daemon, if one is running, that the settings for
/// syncing have changed.
async fn reload_if_running(root: &Path, who: &str) {
    if let Ok(client) = Client::connect(root, who).await {
        let _ = client.sync_reload().await;
    }
}

/// Have the vault's settings for syncing taken up, and wait until the
/// vault is in step with its relay, the relay turns out not to be
/// reachable, or `patience` runs out. The daemon that is running is told;
/// if none is, one is run here meanwhile. `progress` is told how the vault
/// stands for as long as that is waited for.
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
    // What could not be written now is written when the vault is next opened.
    if let Some(daemon) = daemon
        && let Err(e) = daemon.shutdown().await
    {
        tracing::warn!(error = %e, "could not write everything after pairing");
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
        // What cannot be a name is no name.
        assert_eq!(device(Some("...")), config::machine_name());
        assert_eq!(device(Some("")), config::machine_name());
        assert_eq!(device(None), config::machine_name());
    }

    #[test]
    fn what_is_refused_is_refused_before_anything_is_written() {
        let dir = tempfile::TempDir::new().unwrap();
        // A folder that is no vault is not made one by starting.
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

        // Nor is another relay taken once it syncs without one, which it
        // does when no address is given.
        let near = tempfile::TempDir::new().unwrap();
        Vault::init(near.path()).unwrap();
        let config = start(near.path(), "  ", Some("desk")).unwrap();
        assert_eq!(config.relay, "");
        let refused = start(near.path(), "host:1", None).unwrap_err();
        assert!(
            refused.to_string().contains("on the same network"),
            "{refused}"
        );
        // Its code takes the key and no address.
        let (key, relay) = code::decode(&config.code()).unwrap();
        assert_eq!((key, relay.as_str()), (config.key.clone(), ""));

        // Started, it has a key; and it is not started twice.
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

        // A code that was mistyped makes no folder.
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

        // The right one makes it, a vault, with the same key and the name
        // that was asked for; and joining again with it changes nothing.
        let (root, joined) = join(&config.code(), &other, Some("laptop")).unwrap();
        assert!(root.is_absolute() && root.join(SIDECAR_DIR).is_dir());
        assert_eq!(joined.key, config.key);
        assert_eq!(
            (joined.relay.as_str(), joined.device.as_str()),
            ("host:1", "laptop")
        );
        let (_, again) = join(&config.code(), &other, Some("another name")).unwrap();
        assert_eq!(again, joined);
        // But not another vault's code, in a folder that has one.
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
