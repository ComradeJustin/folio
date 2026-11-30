//! Packages a text imports: where they are looked for, and how one that is
//! not on the machine is fetched.
//!
//! A package is looked for where the Typst command line keeps them: among
//! those put there by hand, then among those that have been downloaded. One
//! that is in neither place, and is of the registry's own namespace, is
//! fetched from the registry into the second, so that folio and the command
//! line share what either of them has fetched.
//!
//! A fetch takes as long as the network does, so nothing waits for one. The
//! text that wanted the package is told that it is on its way, which is not
//! the same as its being wrong; and whoever is watching is told when the
//! fetch is over, to typeset again what was waiting for it.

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

/// The registry, which is the only place anything is fetched from, and
/// only over HTTPS.
pub const REGISTRY: &str = "https://packages.typst.org";

/// How long a fetch that failed is left alone. A text is compiled again
/// with every key, and a package that is not there, or a network that is
/// down, should not be asked after as often as that.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// Where packages come from. Cheap to copy: every copy is the same one.
#[derive(Clone)]
pub struct Packages {
    inner: Arc<Inner>,
}

struct Inner {
    /// Packages put on the machine by hand.
    data: Option<FsPackages>,
    /// Packages that were downloaded: by folio, or by the Typst command
    /// line. What is fetched is put here.
    cache: Option<FsPackages>,
    /// What fetches, if anything does.
    registry: Option<UniversePackages>,
    /// Whether packages are fetched at all.
    on: AtomicBool,
    fetches: Mutex<HashMap<PackageSpec, Fetch>>,
    watch: OnceLock<Watch>,
}

/// A fetch that is not over, or that failed.
enum Fetch {
    Going,
    /// Why, and when that was found out.
    Failed(PackageError, Instant),
}

/// Whoever is to be told when a fetch starts and when it is over. Both are
/// called from whichever thread it happens on.
struct Watch {
    started: Box<dyn Fn() + Send + Sync>,
    ended: Box<dyn Fn() + Send + Sync>,
}

/// Why a package cannot be read from.
pub(crate) enum Missing {
    /// It is being fetched, and may be there before long.
    Fetching,
    Failed(PackageError),
}

/// Lets a request through only if it is one to the registry.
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

/// Fetches by calling a function with the address of what is wanted.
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
    /// Packages as the Typst command line has them: in its folders on this
    /// machine, and fetched into them from the registry. Nothing is fetched
    /// until [`Self::set_fetching`] says that it may be.
    pub fn system() -> Self {
        // The request says which program is asking, and nothing else.
        let fetcher = SystemDownloader::new(concat!("folio/", env!("CARGO_PKG_VERSION")));
        Self::new(
            FsPackages::system_data(),
            FsPackages::system_cache(),
            Some(UniversePackages::new(ToRegistry(fetcher))),
        )
    }

    /// Packages kept in a folder, and fetched into it by a function that is
    /// given the address of what is wanted and returns what is there. An
    /// address with nothing at it is an error of the kind
    /// [`io::ErrorKind::NotFound`]. This is how something other than the
    /// network stands in for the registry.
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

    /// Say whether a package that is not on the machine is fetched. Returns
    /// whether that is a change.
    pub fn set_fetching(&self, on: bool) -> bool {
        let changed = self.inner.on.swap(on, Ordering::AcqRel) != on;
        if changed && on {
            // What failed before is tried afresh: to switch this off and
            // on again is to ask for that.
            self.inner
                .fetches()
                .retain(|_, fetch| matches!(fetch, Fetch::Going));
        }
        changed
    }

    /// A package that is being fetched at present, by name, if any is.
    pub fn fetching(&self) -> Option<String> {
        let fetches = self.inner.fetches();
        let mut going = fetches
            .iter()
            .filter(|(_, fetch)| matches!(fetch, Fetch::Going));
        going.next().map(|(spec, _)| spec.to_string())
    }

    /// Have `started` called whenever a fetch starts and `ended` whenever
    /// one is over, however it went. Only the first to ask is told.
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

    /// The folder a package's files are in. One that is not on the machine
    /// is sent for, if packages are fetched, and is missing meanwhile.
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
                // (Whatever goes wrong in there, the fetch is over.)
                let fetch = || fetching.fetch(&wanted);
                let fetched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fetch));
                let broke = || PackageError::Other(Some("fetching it stopped short".into()));
                fetching.ended(wanted, fetched.unwrap_or_else(|_| Err(broke())));
            });
        match begun {
            Ok(_) => Err(Missing::Fetching),
            Err(e) => {
                let why = PackageError::Other(Some(format!("could not start a fetch: {e}").into()));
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

    /// Fetch a package from the registry and unpack it among those that
    /// were downloaded.
    fn fetch(&self, spec: &PackageSpec) -> Result<(), PackageError> {
        let (Some(registry), Some(cache)) = (&self.registry, &self.cache) else {
            return Err(PackageError::NotFound(spec.clone()));
        };
        let mut archive = registry.package(spec).map_err(|why| match why {
            // What went wrong on the way is said of the registry, without
            // the whole address of the archive: the package has been named.
            PackageError::NetworkFailed(Some(said)) => {
                let rest = said.strip_prefix(REGISTRY);
                let short = rest.and_then(|rest| rest.split_once(": "));
                let host = REGISTRY.trim_start_matches("https://");
                let said = short.map_or(said.to_string(), |(_, why)| format!("{host}: {why}"));
                PackageError::NetworkFailed(Some(said.into()))
            }
            other => other,
        })?;
        // (Unpacked beside where it is to be and then moved there, so that
        // a package is all there or not there at all.)
        cache.store(spec, |folder| {
            archive
                .unpack(folder)
                .map_err(|e| PackageError::MalformedArchive(Some(e.to_string().into())))
        })?;
        // A package that is not there after all has failed to be fetched,
        // and is not sent for over and over.
        match cache.obtain(spec) {
            Some(_) => Ok(()),
            None => Err(PackageError::Other(Some(
                "it was fetched and is not there".into(),
            ))),
        }
    }

    /// Note how a fetch went, and tell whoever is watching that it is over.
    fn ended(&self, spec: PackageSpec, fetched: Result<(), PackageError>) {
        let mut fetches = self.fetches();
        match fetched {
            // (It is among the downloaded ones now, and found there.)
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
