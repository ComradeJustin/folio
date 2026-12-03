//! Finds the packages that a text imports, and fetches absent ones. Lookup
//! order: the manual packages folder of the Typst command line, next its
//! download folder. An absent package of the registry namespace goes into the
//! download folder, which folio and the command line share. A fetch never
//! blocks: the text reports the package as in fetch, and watchers receive a
//! call when the fetch ends.

use std::any::Any;
use std::collections::HashMap;
use std::io::{self, Cursor, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use typst::diag::PackageError;
use typst::syntax::package::PackageSpec;
use typst_kit::downloader::{Downloader, SystemDownloader};
use typst_kit::files::FsRoot;
use typst_kit::packages::{FsPackages, UniversePackages};

/// Package registry URL, the only fetch source, over HTTPS only.
pub const REGISTRY: &str = "https://packages.typst.org";

/// Delay before the retry of a failed fetch, because each key recompiles the
/// text.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Package sources. A clone is cheap and shares the same state.
#[derive(Clone)]
pub struct Packages {
    inner: Arc<Inner>,
}

struct Inner {
    /// Packages that the user installed manually.
    data: Option<FsPackages>,
    /// Packages downloaded by folio or the Typst command line, and the target
    /// of each fetch.
    cache: Option<FsPackages>,
    /// Package fetcher, if any.
    registry: Option<UniversePackages>,
    /// True if absent packages are fetched.
    on: AtomicBool,
    fetches: Mutex<HashMap<PackageSpec, Fetch>>,
    watch: OnceLock<Watch>,
}

/// State of a package fetch: in progress or failed.
enum Fetch {
    Going,
    /// Failure reason, and the time of the failure.
    Failed(PackageError, Instant),
}

/// Callbacks for the start and end of a fetch, called on the fetch thread.
struct Watch {
    started: Box<dyn Fn() + Send + Sync>,
    ended: Box<dyn Fn() + Send + Sync>,
}

/// Reason that a package is not readable.
pub(crate) enum Missing {
    /// The package is in fetch and can arrive soon.
    Fetching,
    Failed(PackageError),
}

/// A downloader wrapper that passes only requests to the registry.
struct ToRegistry<D>(D);

impl<D> ToRegistry<D> {
    fn allow(url: &str) -> io::Result<()> {
        let within = url
            .strip_prefix(REGISTRY)
            .is_some_and(|rest| rest.starts_with('/'));
        match within {
            true => Ok(()),
            false => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{url} is not the package registry"),
            )),
        }
    }
}

impl<D: Downloader> Downloader for ToRegistry<D> {
    fn stream(&self, key: &dyn Any, url: &str) -> io::Result<(Option<usize>, Box<dyn Read>)> {
        Self::allow(url)?;
        self.0.stream(key, url)
    }

    fn download(&self, key: &dyn Any, url: &str) -> io::Result<Vec<u8>> {
        Self::allow(url)?;
        self.0.download(key, url)
    }
}

/// A downloader that calls a function with the URL of the requested file.
struct By<F>(F);

impl<F> Downloader for By<F>
where
    F: Fn(&str) -> io::Result<Vec<u8>> + Send + Sync + 'static,
{
    fn stream(&self, _: &dyn Any, url: &str) -> io::Result<(Option<usize>, Box<dyn Read>)> {
        let data = (self.0)(url)?;
        Ok((Some(data.len()), Box::new(Cursor::new(data))))
    }
}

impl Packages {
    /// Returns the package sources of the Typst command line, with fetches from
    /// the registry. No fetch occurs until [`Self::set_fetching`] enables it.
    pub fn system() -> Self {
        // The user agent names the program and its version only.
        let fetcher = SystemDownloader::new(concat!("folio/", env!("CARGO_PKG_VERSION")));
        Self::new(
            FsPackages::system_data(),
            FsPackages::system_cache(),
            Some(UniversePackages::new(ToRegistry(fetcher))),
        )
    }

    /// Returns packages kept in `folder` and fetched by `fetch`, which receives
    /// a URL and returns its contents. `fetch` returns
    /// [`io::ErrorKind::NotFound`] for a URL with no content.
    pub fn fetched_by(
        folder: impl Into<PathBuf>,
        fetch: impl Fn(&str) -> io::Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        Self::new(
            None,
            Some(FsPackages::new(folder)),
            Some(UniversePackages::new(ToRegistry(By(fetch)))),
        )
    }

    fn new(
        data: Option<FsPackages>,
        cache: Option<FsPackages>,
        registry: Option<UniversePackages>,
    ) -> Self {
        Packages {
            inner: Arc::new(Inner {
                data,
                cache,
                registry,
                on: AtomicBool::new(false),
                fetches: Mutex::default(),
                watch: OnceLock::new(),
            }),
        }
    }

    /// Sets whether absent packages are fetched. Returns true if the setting
    /// changed.
    pub fn set_fetching(&self, on: bool) -> bool {
        let changed = self.inner.on.swap(on, Ordering::AcqRel) != on;
        if changed && on {
            // A switch off and on again clears failed fetches, so they retry.
            self.inner
                .fetches()
                .retain(|_, fetch| matches!(fetch, Fetch::Going));
        }
        changed
    }

    /// Returns the name of a package in fetch, if any.
    pub fn fetching(&self) -> Option<String> {
        let fetches = self.inner.fetches();
        let mut going = fetches
            .iter()
            .filter(|(_, fetch)| matches!(fetch, Fetch::Going));
        going.next().map(|(spec, _)| spec.to_string())
    }

    /// Sets `started` and `ended` as calls for the start and end of each fetch.
    /// Only the first call has an effect.
    pub(crate) fn watch(
        &self,
        started: impl Fn() + Send + Sync + 'static,
        ended: impl Fn() + Send + Sync + 'static,
    ) {
        let _ = self.inner.watch.set(Watch {
            started: Box::new(started),
            ended: Box::new(ended),
        });
    }

    /// Returns the folder of a package. An absent package starts a fetch, if
    /// enabled, and returns [`Missing`] until it arrives.
    pub(crate) fn obtain(&self, spec: &PackageSpec) -> Result<FsRoot, Missing> {
        let inner = &self.inner;
        let kept = [&inner.data, &inner.cache].into_iter().flatten();
        if let Some(root) = kept.filter_map(|kept| kept.obtain(spec)).next() {
            return Ok(root);
        }
        let fetched = inner.on.load(Ordering::Acquire)
            && inner.registry.is_some()
            && inner.cache.is_some()
            && spec.namespace == UniversePackages::NAMESPACE;
        if !fetched {
            return Err(Missing::Failed(PackageError::NotFound(spec.clone())));
        }
        let mut fetches = inner.fetches();
        match fetches.get(spec) {
            Some(Fetch::Going) => return Err(Missing::Fetching),
            Some(Fetch::Failed(why, when)) if when.elapsed() < RETRY_AFTER => {
                return Err(Missing::Failed(why.clone()));
            }
            _ => {}
        }
        fetches.insert(spec.clone(), Fetch::Going);
        drop(fetches);
        if let Some(watch) = inner.watch.get() {
            (watch.started)();
        }
        let (fetching, wanted) = (self.inner.clone(), spec.clone());
        let begun = std::thread::Builder::new()
            .name("typst-fetch".to_owned())
            .spawn(move || {
                // Any panic in the fetch still ends it, as a failure.
                let fetch = || fetching.fetch(&wanted);
                let fetched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fetch));
                let broke =
                    || PackageError::Other(Some("the fetch stopped before it was complete".into()));
                fetching.ended(wanted, fetched.unwrap_or_else(|_| Err(broke())));
            });
        match begun {
            Ok(_) => Err(Missing::Fetching),
            Err(e) => {
                let why = PackageError::Other(Some(format!("cannot start a fetch: {e}").into()));
                inner.ended(spec.clone(), Err(why.clone()));
                Err(Missing::Failed(why))
            }
        }
    }
}

impl Inner {
    fn fetches(&self) -> MutexGuard<'_, HashMap<PackageSpec, Fetch>> {
        self.fetches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Downloads a package from the registry and unpacks it into the download
    /// folder.
    fn fetch(&self, spec: &PackageSpec) -> Result<(), PackageError> {
        let (Some(registry), Some(cache)) = (&self.registry, &self.cache) else {
            return Err(PackageError::NotFound(spec.clone()));
        };
        let mut archive = registry.package(spec).map_err(|why| match why {
            // Report a network error with the registry host only, because the
            // message already names the package.
            PackageError::NetworkFailed(Some(said)) => {
                let rest = said.strip_prefix(REGISTRY);
                let short = rest.and_then(|rest| rest.split_once(": "));
                let host = REGISTRY.trim_start_matches("https://");
                let said = short.map_or(said.to_string(), |(_, why)| format!("{host}: {why}"));
                PackageError::NetworkFailed(Some(said.into()))
            }
            other => other,
        })?;
        // Unpack beside the target and move it there, so a package is complete
        // or absent.
        cache.store(spec, |folder| {
            archive
                .unpack(folder)
                .map_err(|e| PackageError::MalformedArchive(Some(e.to_string().into())))
        })?;
        // A package that is absent after the fetch counts as failed, to prevent
        // repeated requests.
        match cache.obtain(spec) {
            Some(_) => Ok(()),
            None => Err(PackageError::Other(Some(
                "folio fetched it, but it is not there".into(),
            ))),
        }
    }

    /// Records the result of a fetch and notifies the watcher.
    fn ended(&self, spec: PackageSpec, fetched: Result<(), PackageError>) {
        let mut fetches = self.fetches();
        match fetched {
            // On success, the package is in the download folder, where lookup
            // finds it.
            Ok(()) => fetches.remove(&spec),
            Err(why) => fetches.insert(spec, Fetch::Failed(why, Instant::now())),
        };
        drop(fetches);
        if let Some(watch) = self.watch.get() {
            (watch.ended)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_registry_is_asked_and_only_over_https() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = asked.clone();
        let fetcher = ToRegistry(By(move |url: &str| {
            noted.lock().unwrap().push(url.to_owned());
            Ok(Vec::new())
        }));
        let index = "https://packages.typst.org/preview/index.json";
        assert!(fetcher.download(&(), index).is_ok());
        for elsewhere in [
            "http://packages.typst.org/preview/index.json",
            "https://packages.typst.org.example.com/preview/index.json",
            "https://example.com/https://packages.typst.org/",
            "https://packages.typst.org",
            "file:///etc/passwd",
        ] {
            let refused = fetcher.download(&(), elsewhere).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
            assert!(fetcher.stream(&(), elsewhere).is_err(), "{elsewhere}");
        }
        assert_eq!(*asked.lock().unwrap(), [index]);
    }
}
