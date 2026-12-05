use std::{
    path::{Component, Path, PathBuf},
    sync::mpsc,
};

use folio_core::SIDECAR_DIR;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::actor::Command;

/// Watches the vault directory and sends the actor the paths to examine again.
/// Event kinds are ignored: the vault compares the disk with its state, so
/// duplicate or reordered events do no harm.
pub(crate) fn start(
    root: &Path,
    commands: mpsc::Sender<Command>,
) -> notify::Result<RecommendedWatcher> {
    let vault_root = root.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        match result {
            Ok(event) => {
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let paths: Vec<PathBuf> = event
                    .paths
                    .into_iter()
                    .filter(|path| !in_sidecar(&vault_root, path))
                    .collect();
                if !paths.is_empty() {
                    let _ = commands.send(Command::FsChanged(paths));
                }
            }
            Err(e) => {
                // Events are possibly lost, for example after an OS queue
                // overflow, so scan the whole vault.
                tracing::warn!(error = %e, "the filesystem watcher gave an error: folio scans the vault again");
                let _ = commands.send(Command::FsChanged(vec![vault_root.clone()]));
            }
        }
    })?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

/// Returns true if `path` is in the vault's sidecar folder, which holds the
/// daemon's own writes.
fn in_sidecar(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .ok()
        .and_then(|rel| rel.components().next())
        .is_some_and(|first| matches!(first, Component::Normal(name) if name == SIDECAR_DIR))
}
