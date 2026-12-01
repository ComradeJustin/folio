//! What a device keeps to sync a vault by: `.folio/sync.json`.
//!
//! The relay's address, the vault's key, and what this device is called.
//! The file is the key, so it is the user's alone to read where the system
//! has a way to say so, and nothing here ever sends it anywhere or prints
//! it. A vault without the file is not synced.
//!
//! Where this device has got to in the relay's log, and the rest of what it
//! keeps count of, is beside it in `.folio/sync/` and is written as it
//! changes; this file is written once.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use folio_core::SIDECAR_DIR;
use serde::{Deserialize, Serialize};

use crate::{code, keys::VaultKey};

/// A vault's settings for syncing, on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Where the relay is: `host:port`.
    pub relay: String,
    pub key: VaultKey,
    /// What the other devices call this one, in a note's history.
    pub device: String,
}

/// The file as it is written.
#[derive(Serialize, Deserialize)]
struct Written {
    relay: String,
    key: String,
    device: String,
}

impl Config {
    /// Where a vault's settings for syncing are kept.
    pub fn file(root: &Path) -> PathBuf {
        root.join(SIDECAR_DIR).join("sync.json")
    }

    /// The folder a device keeps its place in the log in.
    pub fn state_dir(root: &Path) -> PathBuf {
        root.join(SIDECAR_DIR).join("sync")
    }

    /// The vault's settings, or nothing if it is not synced.
    pub fn load(root: &Path) -> io::Result<Option<Config>> {
        let file = Self::file(root);
        let text = match fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let unreadable = |why: &str| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} {why}", file.display()),
            )
        };
        let written: Written =
            serde_json::from_str(&text).map_err(|_| unreadable("could not be read"))?;
        let key = VaultKey::from_hex(&written.key).ok_or_else(|| unreadable("has no key in it"))?;
        // (A name that was written into the file by hand is held to what a
        // name may be, as one given on the command line is.)
        let device = match device_name(&written.device) {
            name if name.is_empty() => machine_name(),
            name => name,
        };
        Ok(Some(Config {
            relay: written.relay,
            key,
            device,
        }))
    }

    /// Write the settings, for the user alone to read.
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let written = Written {
            relay: self.relay.clone(),
            key: self.key.to_hex(),
            device: self.device.clone(),
        };
        let text = serde_json::to_string_pretty(&written).expect("three strings");
        write_private(&Self::file(root), text.as_bytes())
    }

    /// Forget the relay and the key on this device, and where it had got
    /// to. The notes are not touched. Says whether there was anything to
    /// forget.
    pub fn remove(root: &Path) -> io::Result<bool> {
        let was = match fs::remove_file(Self::file(root)) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        match fs::remove_dir_all(Self::state_dir(root)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(was)
    }

    /// The code that takes this vault to another device.
    pub fn code(&self) -> String {
        code::encode(&self.key, &self.relay)
    }
}

/// Write a file that only the user may read.
///
/// On Unix the file is made with that said of it, and is told so again in
/// case it was there already with more allowed. On Windows a file in the
/// user's own folders is already the user's alone by what it inherits, and
/// there is no more portable way to say so than to leave it at that.
fn write_private(file: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;

    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options.open(file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        out.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    out.write_all(bytes)?;
    out.sync_all()
}

/// What this machine is called, to name a device by when nothing else is
/// said. Whatever characters cannot be part of a file's name are left out
/// of it, since a note may come to be named after the device it came from.
pub fn machine_name() -> String {
    let found = machine_name_as_the_system_has_it();
    let name = device_name(found.as_deref().unwrap_or(""));
    match name.is_empty() {
        true => "device".to_owned(),
        false => name,
    }
}

/// A name for a device that can stand in a note's name: one line, nothing a
/// file system refuses, and not too long to read.
pub fn device_name(wanted: &str) -> String {
    let kept: String = wanted
        .chars()
        .filter(|c| !c.is_control() && !"/\\:*?\"<>|()".contains(*c))
        .collect();
    let trimmed = kept.trim().trim_matches('.').trim();
    let cut: String = trimmed.chars().take(40).collect();
    cut.trim().to_owned()
}

/// The name the system has for this machine, however this system says it.
fn machine_name_as_the_system_has_it() -> Option<String> {
    let said = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|said| !said.trim().is_empty())
    };
    if cfg!(windows) {
        // Windows always says, in its environment.
        return said("COMPUTERNAME");
    }
    // Elsewhere a shell may say, without passing it on to what it starts;
    // Linux keeps it in a file; and every Unix has a command for it, which
    // is what a Mac is left with.
    said("HOSTNAME")
        .or_else(|| fs::read_to_string("/etc/hostname").ok())
        .or_else(|| {
            let ran = std::process::Command::new("hostname")
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            String::from_utf8(ran.stdout).ok()
        })
        // (A machine's full name on a network is longer than what it is
        // called.)
        .map(|name| name.trim().split('.').next().unwrap_or("").to_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join(SIDECAR_DIR)).unwrap();
        dir
    }

    #[test]
    fn settings_are_kept_and_read_back_and_forgotten() {
        let dir = vault();
        assert_eq!(Config::load(dir.path()).unwrap(), None);

        let config = Config {
            relay: "relay.example.org:7878".to_owned(),
            key: VaultKey::generate().unwrap(),
            device: "laptop".to_owned(),
        };
        config.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), Some(config.clone()));
        // The code it gives is the code for its key and its relay.
        let (key, relay) = code::decode(&config.code()).unwrap();
        assert_eq!((key, relay), (config.key.clone(), config.relay.clone()));

        fs::create_dir_all(Config::state_dir(dir.path())).unwrap();
        fs::write(Config::state_dir(dir.path()).join("state"), b"x").unwrap();
        assert!(Config::remove(dir.path()).unwrap());
        assert_eq!(Config::load(dir.path()).unwrap(), None);
        assert!(!Config::state_dir(dir.path()).exists());
        assert!(
            !Config::remove(dir.path()).unwrap(),
            "nothing left to forget"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_file_with_the_key_is_the_users_alone_to_read() {
        use std::os::unix::fs::PermissionsExt;

        let dir = vault();
        // Even if it was there before, with more allowed.
        fs::write(Config::file(dir.path()), b"{}").unwrap();
        let open = fs::Permissions::from_mode(0o644);
        fs::set_permissions(Config::file(dir.path()), open).unwrap();

        let config = Config {
            relay: "host:1".to_owned(),
            key: VaultKey::generate().unwrap(),
            device: "laptop".to_owned(),
        };
        config.save(dir.path()).unwrap();
        let mode = fs::metadata(Config::file(dir.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_file_that_is_not_settings_is_said_to_be_unreadable() {
        let dir = vault();
        fs::write(Config::file(dir.path()), b"not json").unwrap();
        assert!(Config::load(dir.path()).is_err());
        fs::write(
            Config::file(dir.path()),
            br#"{"relay": "host:1", "key": "abc", "device": "x"}"#,
        )
        .unwrap();
        let error = Config::load(dir.path()).unwrap_err();
        // It says which file, and nothing of what was in it.
        assert!(error.to_string().contains("sync.json"), "{error}");
        assert!(!error.to_string().contains("abc"), "{error}");
    }

    #[test]
    fn a_name_written_into_the_file_by_hand_is_held_to_what_a_name_may_be() {
        let dir = vault();
        let key = VaultKey::generate().unwrap().to_hex();
        let written = |device: &str| {
            let text = format!(r#"{{"relay": "host:1", "key": "{key}", "device": "{device}"}}"#);
            fs::write(Config::file(dir.path()), text).unwrap();
            Config::load(dir.path()).unwrap().unwrap().device
        };
        assert_eq!(written("../../elsewhere"), "elsewhere");
        assert_eq!(written("lap/top"), "laptop");
        assert_eq!(written(""), machine_name());
    }

    #[test]
    fn a_device_is_named_by_what_can_stand_in_a_file_name() {
        assert_eq!(device_name("  laptop \n"), "laptop");
        assert_eq!(device_name("my/lap:top*"), "mylaptop");
        assert_eq!(device_name("Ana's MacBook (work)"), "Ana's MacBook work");
        assert_eq!(device_name("..."), "");
        assert_eq!(device_name(&"x".repeat(100)).chars().count(), 40);
        // This machine has some name, and it is one of those.
        let name = machine_name();
        assert!(!name.is_empty());
        assert_eq!(device_name(&name), name);
    }
}
