//! What the compiler sees of the outside: fonts, files, packages and the
//! date.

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

/// The parts that are costly to make and the same for every compilation: the
/// standard library and the fonts.
pub(crate) struct Shared {
    library: LazyHash<Library>,
    fonts: FontStore,
    packages: Packages,
}

impl Shared {
    /// Typst's own fonts, then whatever is installed; and packages from
    /// where they are given as being.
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

/// Serves one text from memory, as the main file, and everything else from
/// disk: files of the project from a directory, packages from where the
/// Typst command line keeps them.
pub(crate) struct Loader {
    root: Option<FsRoot>,
    main: FileId,
    pub text: String,
    packages: Packages,
    /// The packages that were wanted, since the files were last read
    /// afresh, and were not there because they are still being fetched.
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
                // It has been sent for. The compiler is told only that it is
                // not there; whoever compiles is told why, apart from that.
                Err(Missing::Fetching) => {
                    let name = spec.to_string();
                    let mut fetching = self.fetching.lock().unwrap_or_else(|p| p.into_inner());
                    if !fetching.contains(&name) {
                        fetching.push(name);
                    }
                    let why = PackageError::Other(Some("it is being fetched".into()));
                    Err(FileError::Package(why))
                }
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
            fetching: Mutex::default(),
        };
        Ok(Files {
            store: FileStore::new(loader),
            main,
        })
    }

    /// Replace the main text, and read every other file afresh next time.
    pub fn set_text(&mut self, text: String) {
        self.again();
        self.store.loader_mut().text = text;
    }

    /// Read every file afresh next time, the main text being as it was:
    /// something outside it has changed, such as a package having arrived.
    pub fn again(&mut self) {
        self.store.reset();
        let fetching = &mut self.store.loader_mut().fetching;
        fetching
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// The packages that the last compilation wanted and that are still
    /// being fetched, by name.
    pub fn fetching(&self) -> Vec<String> {
        let fetching = &self.store.loader().fetching;
        fetching.lock().unwrap_or_else(|p| p.into_inner()).clone()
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

impl IdeWorld for Space<'_> {
    fn upcast(&self) -> &dyn World {
        self
    }
}

/// Where in the main text what is at a point of a page was written: how
/// many bytes in. `page` counts from nothing, and the point is in points
/// from the page's top left corner. There is no such place where nothing is
/// at the point; where what is there came from another file, a package's
/// say; or where it is a link, which leads somewhere else.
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
/// and everything the compiler said. Where it wanted packages that are
/// still being fetched, those are named, and what the compiler said for
/// want of them is no fault of the text.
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
    Compiled {
        document,
        problems,
        fetching: files.fetching(),
    }
}
