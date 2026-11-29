//! What the compiler sees of the outside: fonts, files, packages and the
//! date.

use std::path::Path;

use typst::diag::{FileError, FileResult, PackageError, Severity, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_kit::datetime::Time;
use typst_kit::files::{FileLoader, FileStore, FsRoot};
use typst_kit::fonts::FontStore;
use typst_kit::packages::FsPackages;
use typst_layout::PagedDocument;

/// The parts that are costly to make and the same for every compilation: the
/// standard library and the fonts.
pub(crate) struct Shared {
    library: LazyHash<Library>,
    fonts: FontStore,
    packages: Vec<FsPackages>,
}

impl Shared {
    /// Typst's own fonts, then whatever is installed.
    pub fn new() -> Self {
        let mut fonts = FontStore::new();
        fonts.extend(typst_kit::fonts::embedded());
        fonts.extend(typst_kit::fonts::system());
        Shared {
            library: LazyHash::new(<Library as LibraryExt>::default()),
            fonts,
            // Where the Typst command line keeps packages: those installed
            // by hand, then those it has downloaded.
            packages: [FsPackages::system_data(), FsPackages::system_cache()]
                .into_iter()
                .flatten()
                .collect(),
        }
    }
}

/// Serves one text from memory, as the main file, and everything else from
/// disk: files of the project from a directory, packages from where the
/// Typst command line keeps them.
pub(crate) struct Loader {
    root: Option<FsRoot>,
    main: FileId,
    pub text: String,
    packages: Vec<FsPackages>,
}

impl FileLoader for Loader {
    fn load(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main {
            return Ok(Bytes::from_string(self.text.clone()));
        }
        match id.root() {
            VirtualRoot::Project => match &self.root {
                Some(root) => root.load(id.vpath()),
                None => Err(FileError::AccessDenied),
            },
            VirtualRoot::Package(spec) => match self
                .packages
                .iter()
                .find_map(|packages| packages.obtain(spec))
            {
                Some(root) => root.load(id.vpath()),
                // Packages are not fetched from the network.
                None => Err(FileError::Package(PackageError::NotFound(spec.clone()))),
            },
        }
    }
}

/// The files of one thing being compiled, kept between compilations so that
/// a changed text is re-read as an edit of the old one.
pub(crate) struct Files {
    store: FileStore<Loader>,
    main: FileId,
}

impl Files {
    /// `root` is the directory that project files are read from, and `path`
    /// where in it the main text counts as being (for relative paths in it;
    /// nothing is read from there).
    pub fn new(
        shared: &Shared,
        root: Option<&Path>,
        path: &str,
        text: String,
    ) -> Result<Self, String> {
        let vpath = VirtualPath::new(path).map_err(|e| format!("{path}: {e}"))?;
        let main = RootedPath::new(VirtualRoot::Project, vpath).intern();
        let loader = Loader {
            root: root.map(|root| FsRoot::new(root.to_path_buf())),
            main,
            text,
            packages: shared.packages.clone(),
        };
        Ok(Files {
            store: FileStore::new(loader),
            main,
        })
    }

    /// Replace the main text, and read every other file afresh next time.
    pub fn set_text(&mut self, text: String) {
        self.store.reset();
        self.store.loader_mut().text = text;
    }

    /// The main text as the compiler parsed it.
    pub fn source(&self) -> Option<Source> {
        self.store.source(self.main).ok()
    }
}

struct Space<'a> {
    shared: &'a Shared,
    files: &'a Files,
    time: Time,
}

impl World for Space<'_> {
    fn library(&self) -> &LazyHash<Library> {
        &self.shared.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.shared.fonts.book()
    }

    fn main(&self) -> FileId {
        self.files.main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        self.files.store.source(id)
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.files.store.file(id)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.shared.fonts.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        self.time.today(offset)
    }
}

/// Something the compiler had to say about a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    pub hints: Vec<String>,
    /// Zero-based line and column in the main text, if it is about a place
    /// there.
    pub at: Option<(usize, usize)>,
    /// A warning rather than an error.
    pub warning: bool,
}

/// What a compilation gave: the laid-out pages, unless there were errors,
/// and everything the compiler said.
pub(crate) struct Compiled {
    pub document: Option<PagedDocument>,
    pub problems: Vec<Problem>,
}

pub(crate) fn compile(shared: &Shared, files: &Files) -> Compiled {
    let world = Space {
        shared,
        files,
        time: Time::system(),
    };
    let result = typst::compile::<PagedDocument>(&world);
    let describe = |diagnostic: &SourceDiagnostic| {
        let file = diagnostic.span.id();
        let at = (file == Some(files.main))
            .then(|| {
                let start = world.range(diagnostic.span)?.start;
                world
                    .source(files.main)
                    .ok()?
                    .lines()
                    .byte_to_line_column(start)
            })
            .flatten();
        // Say which file, when it is not the one being looked at.
        let elsewhere = file
            .filter(|id| *id != files.main)
            .map(|id| format!("{}: ", id.vpath().get_without_slash()));
        Problem {
            message: format!("{}{}", elsewhere.unwrap_or_default(), diagnostic.message),
            hints: diagnostic
                .hints
                .iter()
                .map(|hint| hint.v.to_string())
                .collect(),
            at,
            warning: diagnostic.severity == Severity::Warning,
        }
    };
    let mut problems: Vec<Problem> = result.warnings.iter().map(describe).collect();
    let document = match result.output {
        Ok(document) => Some(document),
        Err(errors) => {
            // Errors first: they are why there is nothing to show.
            problems.splice(0..0, errors.iter().map(describe));
            None
        }
    };
    Compiled { document, problems }
}
