use std::{
    path::{Component, Path, PathBuf},
    sync::mpsc,
};

use folio_core::SIDECAR_DIR;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::actor::Command;

/// Watch the vault directory and tell the actor which paths to look at again.
///
/// Only the *paths* are passed on. What kind of event it was is ignored on
/// purpose: the vault compares the disk with what it knows, so duplicated,
/// reordered or oddly-typed events cannot confuse it.
pub(crate) fn start(
    root: &Path,
    commands: mpsc::Sender<Command>,
) -> notify::Result<RecommendedWatcher> {
    let vault_root = root.to_path_buf();
    let mut watcher =
        notify::recommended_watcher(move |result: notify::Result<notify::Event>| match result {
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
                // Events may have been lost (the OS queue overflowed, say), so
                // look at everything.
                tracing::warn!(error = %e, "filesystem watcher error; rescanning the vault");
                let _ = commands.send(Command::FsChanged(vec![vault_root.clone()]));
            }
        })?;
    watcher.watch(root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

/// Our own bookkeeping writes are not news.
fn in_sidecar(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .ok()
        .and_then(|rel| rel.components().next())
        .is_some_and(|first| matches!(first, Component::Normal(name) if name == SIDECAR_DIR))
}
