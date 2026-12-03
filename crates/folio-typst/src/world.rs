//! Supplies fonts, files, packages and the date to the Typst compiler. `Shared`
//! holds the standard library and the fonts, `Loader` serves files, and `Files`
//! keeps them between compilations.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Mutex;

use typst::diag::{FileError, FileResult, PackageError, Severity, SourceDiagnostic};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::introspection::PagedPosition;
use typst::layout::{Abs, Point};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_ide::{IdeWorld, Jump};
use typst_kit::datetime::Time;
use typst_kit::files::{FileLoader, FileStore, FsRoot};
use typst_kit::fonts::FontStore;
use typst_layout::PagedDocument;

use crate::packages::{Missing, Packages};

/// State shared by all compilations: the standard library and the fonts.
pub(crate) struct Shared {
    library: LazyHash<Library>,
    fonts: FontStore,
    packages: Packages,
}

impl Shared {
    /// Creates the shared state with the Typst fonts before the installed
    /// fonts, and the given `packages`.
    pub fn new(packages: Packages) -> Self {
        let mut fonts = FontStore::new();
        fonts.extend(typst_kit::fonts::embedded());
        fonts.extend(typst_kit::fonts::system());
        Shared {
            library: LazyHash::new(<Library as LibraryExt>::default()),
            fonts,
            packages,
        }
    }
}

/// A file loader: the main text from memory, project files from `root`,
/// packages from `packages`.
pub(crate) struct Loader {
    root: Option<FsRoot>,
    main: FileId,
    pub text: String,
    packages: Packages,
    /// Packages that are missing because a fetch is in progress, since the last
    /// reset.
    fetching: Mutex<Vec<String>>,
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
            VirtualRoot::Package(spec) => match self.packages.obtain(spec) {
                Ok(root) => root.load(id.vpath()),
                Err(Missing::Failed(why)) => Err(FileError::Package(why)),
                // The compiler receives only a package error, and `fetching`
                // records the cause for the caller.
                Err(Missing::Fetching) => {
                    let name = spec.to_string();
                    let mut fetching = self.fetching.lock().unwrap_or_else(|p| p.into_inner());
                    if !fetching.contains(&name) {
                        fetching.push(name);
                    }
                    let why = PackageError::Other(Some("folio fetches it".into()));
                    Err(FileError::Package(why))
                }
            },
        }
    }
}

/// The files of one document, kept between compilations for an incremental
/// parse of a new text.
pub(crate) struct Files {
    store: FileStore<Loader>,
    main: FileId,
}

impl Files {
    /// Creates the file set for `text` at `path` in project directory `root`.
    /// `path` only resolves relative paths and is never read.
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
            fetching: Mutex::default(),
        };
        Ok(Files {
            store: FileStore::new(loader),
            main,
        })
    }

    /// Replaces the main text and marks every other file for a reload.
    pub fn set_text(&mut self, text: String) {
        self.again();
        self.store.loader_mut().text = text;
    }

    /// Marks every file for a reload after an outside change, such as a package
    /// arrival.
    pub fn again(&mut self) {
        self.store.reset();
        let fetching = &mut self.store.loader_mut().fetching;
        fetching
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// Returns the names of packages that the last compilation needed and that
    /// are still in transit.
    pub fn fetching(&self) -> Vec<String> {
        let fetching = &self.store.loader().fetching;
        fetching.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Returns the main text as the compiler parsed it.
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

impl IdeWorld for Space<'_> {
    fn upcast(&self) -> &dyn World {
        self
    }
}

/// Returns the main-text byte offset under point `x_pt`, `y_pt` on zero-based
/// `page`, in points from the top left. Returns `None` for empty space, a link,
/// or content from another file such as a package.
pub(crate) fn written_at(
    shared: &Shared,
    files: &Files,
    document: &PagedDocument,
    page: usize,
    (x_pt, y_pt): (f32, f32),
) -> Option<usize> {
    let world = Space {
        shared,
        files,
        time: Time::system(),
    };
    let position = PagedPosition {
        page: NonZeroUsize::new(page.checked_add(1)?)?,
        point: Point::new(Abs::pt(x_pt as f64), Abs::pt(y_pt as f64)),
    };
    match typst_ide::jump_from_click(&world, document, &position)? {
        Jump::File(file, byte) if file == files.main => Some(byte),
        _ => None,
    }
}

/// A compiler diagnostic for a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    pub hints: Vec<String>,
    /// Line and column in the main text, both zero-based, if the problem has a
    /// place there.
    pub at: Option<(usize, usize)>,
    /// True if the problem is a warning, not an error.
    pub warning: bool,
}

/// The result of a compilation: the laid-out pages unless there are errors, and
/// all problems. Errors for missing packages in `fetching` are not faults of
/// the text.
pub(crate) struct Compiled {
    pub document: Option<PagedDocument>,
    pub problems: Vec<Problem>,
    pub fetching: Vec<String>,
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
        // Prefix the file name when the problem is in a file other than the
        // main text.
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
            // Errors come first: they are the reason for no document.
            problems.splice(0..0, errors.iter().map(describe));
            None
        }
    };
    Compiled {
        document,
        problems,
        fetching: files.fetching(),
    }
}
