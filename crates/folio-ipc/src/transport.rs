//! [`Endpoint`]: the address where the daemon of a vault listens. The daemon
//! selects an endpoint, listens on it and writes it to `.folio/endpoint`.
//! Clients read that file, so any form of the vault path finds the daemon. The
//! endpoint is a named pipe on Windows, and on Unix a socket file in
//! `$XDG_RUNTIME_DIR/folio/` or the vault sidecar.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use folio_core::SIDECAR_DIR;
pub use interprocess::local_socket::tokio::{Listener, Stream};
use interprocess::local_socket::{ListenerOptions, Name, tokio::prelude::*};

/// A local-socket address, in a form that can be written to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// Socket file, on Unix.
    File(PathBuf),
    /// Name in the socket namespace of the OS, a named pipe on Windows.
    Named(String),
}

impl Endpoint {
    /// Returns the endpoint for the daemon of the vault at `root`, derived from
    /// the path and stable across restarts.
    pub fn for_vault(root: &Path) -> io::Result<Endpoint> {
        let root = std::path::absolute(root)?;
        let digest = blake3::hash(root.as_os_str().as_encoded_bytes());
        let tag = &digest.to_hex()[..16];

        if cfg!(windows) {
            return Ok(Endpoint::Named(format!("folio-{tag}")));
        }
        let socket = match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
            Some(runtime_dir) => {
                let dir = PathBuf::from(runtime_dir).join("folio");
                fs::create_dir_all(&dir)?;
                dir.join(format!("{tag}.sock"))
            }
            None => root.join(SIDECAR_DIR).join("daemon.sock"),
        };
        Ok(Endpoint::File(socket))
    }

    /// Returns the endpoint that the daemon of the vault recorded, if any.
    pub fn read(root: &Path) -> io::Result<Option<Endpoint>> {
        match fs::read_to_string(endpoint_file(root)) {
            Ok(text) => Ok(Endpoint::parse(text.trim())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Records this endpoint in the vault for clients to find.
    pub fn publish(&self, root: &Path) -> io::Result<()> {
        fs::write(endpoint_file(root), self.to_string())
    }

    /// Removes the endpoint record, on a clean daemon shutdown.
    pub fn unpublish(root: &Path) {
        let _ = fs::remove_file(endpoint_file(root));
    }

    fn parse(text: &str) -> Option<Endpoint> {
        let (kind, value) = text.split_once(':')?;
        match kind {
            "file" => Some(Endpoint::File(PathBuf::from(value))),
            "named" => Some(Endpoint::Named(value.to_owned())),
            _ => None,
        }
    }

    fn name(&self) -> io::Result<Name<'_>> {
        match self {
            Endpoint::File(path) => path
                .as_path()
                .to_fs_name::<interprocess::local_socket::GenericFilePath>(),
            Endpoint::Named(name) => name
                .as_str()
                .to_ns_name::<interprocess::local_socket::GenericNamespaced>(),
        }
    }

    /// Listens on this endpoint. The caller must hold the vault lock, because a
    /// stale socket file is replaced.
    pub fn listen(&self) -> io::Result<Listener> {
        ListenerOptions::new()
            .name(self.name()?)
            .try_overwrite(true)
            .create_tokio()
    }

    pub async fn connect(&self) -> io::Result<Stream> {
        Stream::connect(self.name()?).await
    }
}

/// Waits for the next client connection.
pub async fn accept(listener: &Listener) -> io::Result<Stream> {
    listener.accept().await
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endpoint::File(path) => write!(f, "file:{}", path.display()),
            Endpoint::Named(name) => write!(f, "named:{name}"),
        }
    }
}

fn endpoint_file(root: &Path) -> PathBuf {
    root.join(SIDECAR_DIR).join("endpoint")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_round_trip_through_text() {
        for endpoint in [
            Endpoint::Named("folio-abc".into()),
            Endpoint::File(PathBuf::from("/run/user/1000/folio/a.sock")),
        ] {
            assert_eq!(Endpoint::parse(&endpoint.to_string()), Some(endpoint));
        }
        assert_eq!(Endpoint::parse("nonsense"), None);
    }
}
