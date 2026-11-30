//! Packages that are not on the machine: fetched once, found afterwards
//! where they were put, and said to be on their way meanwhile. Nothing here
//! goes near the network: a table of what is at which address stands in for
//! the registry, and a folder made for the test for where packages are kept.

use std::io;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use folio_typst::{Engine, Look, Outcome, Packages, Piece, Preview, REGISTRY, Renderer};

const LONG: Duration = Duration::from_secs(120);

/// A document that needs a package to say anything.
const PAPER: &str = "#import \"@preview/hello:0.1.0\": greeting\n#greeting\n";

fn look() -> Look {
    Look::new([212, 212, 206], 11.0, 2.0)
}

/// A block of Typst in a note, importing the same package.
fn block() -> Piece {
    Piece::Markup {
        source: PAPER.to_owned(),
        width_pt: 200,
        folder: String::new(),
    }
}

/// A package as the registry sends one: its files, in a compressed archive.
fn archive(files: &[(&str, &str)]) -> Vec<u8> {
    let packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(packed);
    for (name, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, name, text.as_bytes())
            .unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

/// What stands in for the registry: it has one package, `hello`, in one
/// version; it notes every address it is asked for; and it can be made to
/// keep whoever asks waiting, or to be out of reach.
#[derive(Clone)]
struct Registry {
    asked: Arc<Mutex<Vec<String>>>,
    /// When there is one, a package is not sent until something comes
    /// through it.
    gate: Arc<Mutex<Option<Receiver<()>>>>,
    reachable: bool,
}

impl Registry {
    fn new() -> Self {
        Registry {
            asked: Arc::default(),
            gate: Arc::default(),
            reachable: true,
        }
    }

    /// The same, sending no package until it is told to through what is
    /// returned.
    fn held() -> (Self, Sender<()>) {
        let (open, gate) = channel();
        let registry = Registry::new();
        *registry.gate.lock().unwrap() = Some(gate);
        (registry, open)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn fetch(&self, url: &str) -> io::Result<Vec<u8>> {
        self.asked.lock().unwrap().push(url.to_owned());
        if !self.reachable {
            return Err(io::Error::other("no route to host"));
        }
        let hello = format!("{REGISTRY}/preview/hello-0.1.0.tar.gz");
        let index = format!("{REGISTRY}/preview/index.json");
        if url == hello {
            if let Some(gate) = self.gate.lock().unwrap().as_ref() {
                let _ = gate.recv();
            }
            let manifest =
                "[package]\nname = \"hello\"\nversion = \"0.1.0\"\nentrypoint = \"lib.typ\"\n";
            let library = "#let greeting = [Hello from a package.]\n";
            Ok(archive(&[("typst.toml", manifest), ("lib.typ", library)]))
        } else if url == index {
            Ok(br#"[{"name": "hello", "version": "0.1.0"}]"#.to_vec())
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    /// Packages kept in `folder` and fetched from here, with fetching
    /// switched on.
    fn packages(&self, folder: &Path) -> Packages {
        let registry = self.clone();
        let packages = Packages::fetched_by(folder, move |url| registry.fetch(url));
        packages.set_fetching(true);
        packages
    }
}

/// Wait for something to be so that is brought about on another thread.
fn eventually<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + LONG;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < deadline, "{what} never came about");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The first thing the compiler called an error.
fn error(preview: &Preview) -> &str {
    let first = preview.problems.iter().find(|problem| !problem.warning);
    first.map_or("", |problem| problem.message.as_str())
}

#[test]
fn a_package_is_fetched_once_and_then_found_where_it_was_put() {
    let kept = tempfile::tempdir().unwrap();
    let registry = Registry::new();
    let renderer = Renderer::with_packages(None, registry.packages(kept.path()), || {});

    renderer.show("paper.typ", 1, None, || PAPER.to_owned());
    assert!(renderer.wait_idle(LONG));
    let preview = renderer.preview("paper.typ").expect("compiled");
    assert_eq!(preview.problems, [], "typeset once it had arrived");
    assert_eq!((preview.pages.len(), preview.is_stale()), (1, false));
    assert!(preview.fetching.is_empty());

    // It was asked for by the one address, of the registry; and it is kept
    // as the Typst command line keeps what it downloads, so that each finds
    // what the other fetched.
    let address = format!("{REGISTRY}/preview/hello-0.1.0.tar.gz");
    assert_eq!(registry.asked(), [address.as_str()]);
    assert!(kept.path().join("preview/hello/0.1.0/typst.toml").is_file());
    assert!(kept.path().join("preview/hello/0.1.0/lib.typ").is_file());

    // Whatever wants it next finds it there: the same renderer, and one
    // that starts with nothing but the folder.
    assert!(renderer.piece(&block(), &look()).is_none());
    assert!(renderer.wait_idle(LONG));
    assert!(matches!(
        renderer.piece(&block(), &look()),
        Some(Outcome::Picture(_))
    ));
    let later = Registry::new();
    let engine = Engine::with_packages(None, later.packages(kept.path()));
    assert!(engine.picture(&block(), &look()).is_ok());
    assert_eq!(registry.asked(), [address.as_str()]);
    assert_eq!(later.asked(), [] as [&str; 0]);

    // What a package wrote on a page is not somewhere in the note to go
    // to: pointing at it leads nowhere, where the same words written in
    // the note lead to them.
    let pointed_at = |text: &str| {
        let mut document = engine.document("paper.typ").unwrap();
        assert_eq!(document.update(text.to_owned()), []);
        // Every few points of where the first line of a page stands.
        let points = (60..100u16)
            .step_by(2)
            .flat_map(|y| (60..200u16).step_by(3).map(move |x| (x, y)));
        let found = points.filter_map(|(x, y)| document.written_at(0, x.into(), y.into()));
        found.collect::<Vec<usize>>()
    };
    assert!(!pointed_at("Hello from a package.\n").is_empty());
    assert!(pointed_at(PAPER).is_empty());
}

#[test]
fn while_a_package_is_on_its_way_that_is_said_and_then_it_is_typeset() {
    let kept = tempfile::tempdir().unwrap();
    let (registry, open) = Registry::held();
    let (woken, wakes) = channel();
    let renderer = Renderer::with_packages(None, registry.packages(kept.path()), move || {
        let _ = woken.send(());
    });

    // A document, a block in a note and a PDF all want the package. None
    // of them is in error for it: each waits, and says what for.
    let name = "@preview/hello:0.1.0";
    renderer.show("paper.typ", 1, None, || PAPER.to_owned());
    let preview = eventually("the preview", || renderer.preview("paper.typ"));
    assert_eq!(preview.fetching, [name]);
    assert_eq!(error(&preview), "", "{:?}", preview.problems);
    assert!(preview.pages.is_empty() && preview.is_stale());

    let waiting = eventually("the block", || renderer.piece(&block(), &look()));
    assert!(
        matches!(&waiting, Outcome::Fetching(what) if &**what == name),
        "{waiting:?}"
    );

    let (told, written) = channel();
    let file = kept.path().join("paper.pdf");
    renderer.export("paper.typ", PAPER.to_owned(), file.clone(), move |how| {
        told.send(how).unwrap();
    });
    assert!(
        written.recv_timeout(Duration::from_millis(300)).is_err(),
        "nothing is said of the PDF until the package is there"
    );
    assert!(
        !renderer.wait_idle(Duration::from_millis(10)),
        "a fetch is something that is not yet done"
    );

    // The package arrives. Nothing has to ask again for the document or
    // the PDF: they are typeset by themselves, and the window is woken.
    while wakes.try_recv().is_ok() {}
    open.send(()).unwrap();
    assert!(renderer.wait_idle(LONG));
    wakes.try_recv().expect("woken when it arrived");
    let preview = renderer.preview("paper.typ").unwrap();
    assert_eq!(preview.problems, []);
    assert_eq!((preview.pages.len(), preview.is_stale()), (1, false));
    assert!(preview.fetching.is_empty());
    assert_eq!(written.recv_timeout(LONG), Ok(Ok(())));
    assert!(std::fs::read(&file).unwrap().starts_with(b"%PDF-"));
    // The block is typeset when what shows it asks for it again, as it
    // does at the next frame.
    assert!(renderer.piece(&block(), &look()).is_none());
    assert!(renderer.wait_idle(LONG));
    assert!(matches!(
        renderer.piece(&block(), &look()),
        Some(Outcome::Picture(_))
    ));
    // All of them wanted it, and it was fetched once.
    assert_eq!(registry.asked().len(), 1, "{:?}", registry.asked());
}

#[test]
fn a_package_that_cannot_be_fetched_says_what_went_wrong() {
    let kept = tempfile::tempdir().unwrap();
    let registry = Registry::new();
    let renderer = Renderer::with_packages(None, registry.packages(kept.path()), || {});
    let import = |package: &str| format!("#import \"@preview/{package}\": *\nText.\n");
    let compiled = |path: &str, revision, text: String| {
        renderer.show(path, revision, None, || text);
        assert!(renderer.wait_idle(LONG));
        renderer.preview(path).expect("compiled")
    };

    // No such package.
    let preview = compiled("a.typ", 1, import("nothing:1.0.0"));
    assert_eq!(
        error(&preview),
        "package not found (searched for @preview/nothing:1.0.0)"
    );
    assert_eq!(preview.problems[0].at, Some((0, 8)));
    assert!(preview.fetching.is_empty() && preview.pages.is_empty());

    // No such version of one that there is.
    let preview = compiled("b.typ", 1, import("hello:9.9.9"));
    assert_eq!(
        error(&preview),
        "package found, but version 9.9.9 does not exist (latest is 0.1.0)"
    );

    // What was found out is remembered a while: typing on does not ask the
    // registry again with every key.
    let asked = registry.asked().len();
    let preview = compiled("b.typ", 2, import("hello:9.9.9") + "More.\n");
    assert!(error(&preview).contains("version 9.9.9 does not exist"));
    assert_eq!(registry.asked().len(), asked);
    // Nothing was asked of anywhere but the registry.
    let prefix = format!("{REGISTRY}/preview/");
    assert!(
        registry.asked().iter().all(|url| url.starts_with(&prefix)),
        "{:?}",
        registry.asked()
    );

    // No network.
    let offline = Registry {
        reachable: false,
        ..Registry::new()
    };
    let away = tempfile::tempdir().unwrap();
    let renderer = Renderer::with_packages(None, offline.packages(away.path()), || {});
    renderer.show("c.typ", 1, None, || PAPER.to_owned());
    assert!(renderer.wait_idle(LONG));
    let preview = renderer.preview("c.typ").expect("compiled");
    assert_eq!(
        error(&preview),
        "failed to download package (no route to host)"
    );
    // A block in a note says the same, as what is wrong with it.
    assert!(renderer.piece(&block(), &look()).is_none());
    assert!(renderer.wait_idle(LONG));
    let failed = renderer.piece(&block(), &look());
    assert!(
        matches!(&failed, Some(Outcome::Failed(why)) if why.contains("no route to host")),
        "{failed:?}"
    );
    // Nothing half fetched is left where packages are kept.
    assert!(!away.path().join("preview/hello/0.1.0").exists());
}

#[test]
fn with_fetching_switched_off_nothing_is_asked_for() {
    let kept = tempfile::tempdir().unwrap();
    let registry = Registry::new();
    let packages = registry.packages(kept.path());
    packages.set_fetching(false);
    let renderer = Renderer::with_packages(None, packages, || {});

    // What is not on the machine is not found, as it was before there was
    // any fetching.
    renderer.show("paper.typ", 1, None, || PAPER.to_owned());
    assert!(renderer.piece(&block(), &look()).is_none());
    assert!(renderer.wait_idle(LONG));
    let preview = renderer.preview("paper.typ").expect("compiled");
    let missing = "package not found (searched for @preview/hello:0.1.0)";
    assert_eq!(error(&preview), missing);
    assert!(preview.fetching.is_empty());
    let failed = renderer.piece(&block(), &look());
    assert!(
        matches!(&failed, Some(Outcome::Failed(why)) if &**why == missing),
        "{failed:?}"
    );
    assert_eq!(registry.asked(), [] as [&str; 0]);

    // Switched on, what could not be typeset for want of it is tried again
    // without being asked for again.
    renderer.set_fetching(true);
    assert!(renderer.wait_idle(LONG));
    let preview = renderer.preview("paper.typ").unwrap();
    assert_eq!(preview.problems, []);
    assert_eq!(preview.pages.len(), 1);
    assert!(renderer.piece(&block(), &look()).is_none());
    assert!(renderer.wait_idle(LONG));
    assert!(matches!(
        renderer.piece(&block(), &look()),
        Some(Outcome::Picture(_))
    ));
    assert_eq!(registry.asked().len(), 1);
}
