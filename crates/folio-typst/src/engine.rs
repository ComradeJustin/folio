//! Compiles the three kinds of Typst content: inline math in a note, a Typst
//! block in a note, and a whole Typst document. Main types: [`Engine`],
//! [`Piece`], [`Look`] and [`Document`].

use std::path::{Path, PathBuf};

use typst::foundations::Datetime;
use typst_layout::PagedDocument;
use typst_pdf::{PdfOptions, Timestamp};

use crate::latex;
use crate::packages::Packages;
use crate::picture::{MARK_PT, Picture, rasterize};
use crate::world::{Compiled, Files, Problem, Shared, compile, written_at};

/// Syntax of math in a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MathSyntax {
    /// LaTeX syntax, the usual meaning of `$...$` in Markdown.
    #[default]
    Latex,
    Typst,
}

/// Text colour, size and scale that make a piece match the text around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Look {
    /// Text colour, as RGB.
    pub color: [u8; 3],
    /// Text size in thousandths of a point.
    size: u32,
    /// Pixels per point, in thousandths.
    scale: u32,
}

impl Look {
    pub fn new(color: [u8; 3], size_pt: f32, pixels_per_pt: f32) -> Self {
        let thousandths = |value: f32| (value.clamp(0.001, 10_000.0) * 1000.0).round() as u32;
        Look {
            color,
            size: thousandths(size_pt),
            scale: thousandths(pixels_per_pt),
        }
    }

    pub fn size_pt(&self) -> f32 {
        self.size as f32 / 1000.0
    }

    pub fn pixels_per_pt(&self) -> f32 {
        self.scale as f32 / 1000.0
    }

    /// Returns the Typst settings for every piece: the page setup, no fill, and
    /// text in the colour and size of the note.
    fn preamble(&self, page: &str) -> String {
        let [r, g, b] = self.color;
        let ink = format!("rgb({r}, {g}, {b})");
        format!(
            "#set page({page}, fill: none)\n\
             #set text(size: {size}pt, fill: {ink})\n\
             #set line(stroke: {ink})\n\
             #set table(stroke: {ink})\n",
            size = self.size_pt(),
        )
    }
}

/// A piece of a note to render as a picture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Piece {
    /// Math. `display` math stands alone, else the math is inline and its
    /// picture has a baseline.
    Math {
        source: String,
        syntax: MathSyntax,
        display: bool,
    },
    /// Typst markup, set to `width_pt` points. `folder` is the note folder in
    /// the vault, for relative paths in the markup.
    Markup {
        source: String,
        width_pt: u32,
        folder: String,
    },
    /// An image file at a path relative to note folder `folder`. Its size is
    /// natural size times `scale` thousandths, at most `widest_pt` by
    /// `tallest_pt`.
    Image {
        path: String,
        folder: String,
        scale: u32,
        widest_pt: u32,
        tallest_pt: u32,
    },
    /// A piece at most `widest_pt` wide. A wider result shrinks to fit, so a
    /// long formula shows whole.
    Within { piece: Box<Piece>, widest_pt: u32 },
}

/// The Typst compiler and its resources, ready for use. Construction reads the
/// installed fonts, which takes a short time.
pub struct Engine {
    shared: Shared,
    root: Option<PathBuf>,
}

/// Reason that a piece has no typeset result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unset {
    /// Typeset failure, with the error text.
    Failed(String),
    /// Imported packages in fetch. The piece typesets after they arrive.
    Fetching(Vec<String>),
}

impl From<String> for Unset {
    fn from(why: String) -> Self {
        Unset::Failed(why)
    }
}

impl From<&str> for Unset {
    fn from(why: &str) -> Self {
        Unset::Failed(why.to_owned())
    }
}

impl Unset {
    /// Returns the reason as text, for callers that do not distinguish the two
    /// cases.
    fn said(self) -> String {
        match self {
            Unset::Failed(why) => why,
            Unset::Fetching(packages) => format!("folio fetches {}", packages.join(", ")),
        }
    }
}

impl Engine {
    /// Returns an engine that reads files only from vault `root`, with packages
    /// from the folders of the Typst command line.
    pub fn new(root: Option<&Path>) -> Self {
        Self::with_packages(root, Packages::system())
    }

    /// Returns an engine with packages from `packages`.
    pub fn with_packages(root: Option<&Path>, packages: Packages) -> Self {
        Engine {
            shared: Shared::new(packages),
            root: root.map(Path::to_path_buf),
        }
    }

    /// Renders a piece of a note as a picture, or returns the failure reason.
    pub fn picture(&self, piece: &Piece, look: &Look) -> Result<Picture, String> {
        self.typeset(piece, look).map_err(Unset::said)
    }

    /// Renders a piece as a picture, or returns the failure reason or the
    /// packages in fetch.
    pub(crate) fn typeset(&self, piece: &Piece, look: &Look) -> Result<Picture, Unset> {
        let (piece, widest_pt) = match piece {
            Piece::Within { piece, widest_pt } => (piece.as_ref(), Some(*widest_pt)),
            piece => (piece, None),
        };
        let (text, folder) = match piece {
            Piece::Within { .. } => return Err("a piece is fitted to one width".into()),
            Piece::Math {
                source,
                syntax,
                display,
            } => {
                let math = match syntax {
                    MathSyntax::Typst => source.trim().to_owned(),
                    MathSyntax::Latex => latex::to_typst(source)?,
                };
                if math.is_empty() {
                    return Err("there is nothing to show".into());
                }
                let page = "width: auto, height: auto, margin: 1pt";
                let body = if *display {
                    format!("$ {math} $")
                } else {
                    // The mark gives the baseline, and the bounds edges make
                    // the page as tall as the math.
                    format!(
                        "#set text(top-edge: \"bounds\", bottom-edge: \"bounds\")\n\
                         #box(width: {MARK_PT}pt, height: {MARK_PT}pt, fill: rgb(0, 0, 0, 0))${math}$"
                    )
                };
                (look.preamble(page) + &body, "")
            }
            Piece::Markup {
                source,
                width_pt,
                folder,
            } => {
                let page = format!("width: {width_pt}pt, height: auto, margin: 1pt");
                (look.preamble(&page) + source, folder.as_str())
            }
            Piece::Image {
                path,
                folder,
                scale,
                widest_pt,
                tallest_pt,
            } => {
                if path.contains("://") {
                    return Err("folio does not fetch pictures from the web".into());
                }
                // Quote the path as a Typst string, with forward slashes.
                let quoted = path.replace('\\', "/").replace('"', "\\\"");
                let scale = *scale as f32 / 1000.0;
                let body = format!(
                    "#context {{\n\
                     let natural = measure(image(\"{quoted}\"))\n\
                     let fit = calc.min({scale}, {widest_pt}pt / natural.width, {tallest_pt}pt / natural.height)\n\
                     image(\"{quoted}\", width: natural.width * fit)\n\
                     }}"
                );
                let page = "width: auto, height: auto, margin: 0pt";
                (look.preamble(page) + &body, folder.as_str())
            }
        };
        let path = format!("/{folder}/.folio-piece.typ").replace("//", "/");
        let files = Files::new(&self.shared, self.root.as_deref(), &path, text)?;
        let Compiled {
            document,
            problems,
            fetching,
        } = compile(&self.shared, &files);
        let Some(document) = document else {
            if !fetching.is_empty() {
                return Err(Unset::Fetching(fetching));
            }
            let first = problems.first();
            return Err(first.map_or_else(
                || "cannot typeset this".into(),
                |first| describe(first).into(),
            ));
        };
        let page = document.pages().first().ok_or("there is nothing to show")?;
        let wide = page.frame.width().to_pt() as f32;
        let fit = widest_pt.map_or(1.0, |widest| (widest as f32 / wide.max(1.0)).min(1.0));
        Ok(rasterize(page, look.pixels_per_pt() * fit))
    }

    /// Starts an incremental compilation of the `.typ` note at `path` in the
    /// vault.
    pub fn document(&self, path: &str) -> Result<Document<'_>, String> {
        let path = format!("/{path}").replace("//", "/");
        let files = Files::new(&self.shared, self.root.as_deref(), &path, String::new())?;
        Ok(Document {
            engine: self,
            files,
            pages: None,
            fetching: Vec::new(),
        })
    }

    /// Returns the PDF of the `.typ` note at `path` with text `text`. Fails
    /// with the first error and its line if the text has errors.
    pub fn pdf(&self, path: &str, text: String) -> Result<Vec<u8>, String> {
        self.export(path, text).map_err(Unset::said)
    }

    /// Returns the PDF of a document, or the failure reason or the packages in
    /// fetch.
    pub(crate) fn export(&self, path: &str, text: String) -> Result<Vec<u8>, Unset> {
        let mut document = self.document(path)?;
        let problems = document.update(text);
        if !document.fetching.is_empty() {
            return Err(Unset::Fetching(document.fetching));
        }
        if let Some(problem) = problems.iter().find(|problem| !problem.warning) {
            let line = problem
                .at
                .map_or(String::new(), |(line, _)| format!("line {}: ", line + 1));
            return Err(format!("{line}{}", describe(problem)).into());
        }
        let pages = document
            .pages
            .as_ref()
            .ok_or("there is nothing to export")?;
        let options = PdfOptions {
            timestamp: now(),
            ..PdfOptions::default()
        };
        typst_pdf::pdf(pages, &options).map_err(|errors| {
            let first = errors.first().map(|error| error.message.to_string());
            first.map_or_else(|| "cannot make a PDF of this".into(), Unset::Failed)
        })
    }
}

fn describe(problem: &Problem) -> String {
    match problem.hints.first() {
        Some(hint) => format!("{} ({hint})", problem.message),
        None => problem.message.clone(),
    }
}

/// Returns the current UTC time for the PDF creation date.
fn now() -> Option<Timestamp> {
    use chrono::{Datelike, Timelike};
    let now = chrono::Utc::now();
    let small = |part: u32| u8::try_from(part).ok();
    let datetime = Datetime::from_ymd_hms(
        now.year(),
        small(now.month())?,
        small(now.day())?,
        small(now.hour())?,
        small(now.minute())?,
        small(now.second())?,
    )?;
    Some(Timestamp::new_utc(datetime))
}

/// A Typst document in edit, compiled again on each text change, with reuse of
/// unchanged parts.
pub struct Document<'a> {
    engine: &'a Engine,
    files: Files,
    /// Pages from the last successful compilation.
    pages: Option<PagedDocument>,
    /// Packages from the last compilation that are in fetch.
    fetching: Vec<String>,
}

/// A position in the pages of a document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Page index, zero-based.
    pub page: usize,
    /// Start of the text line, in points from the left and top edges of the
    /// page.
    pub x_pt: f32,
    pub y_pt: f32,
}

impl Document<'_> {
    /// Compiles the current text and returns the compiler problems. Replaces
    /// the pages only on success, so a partial line keeps the preview.
    pub fn update(&mut self, text: String) -> Vec<Problem> {
        self.files.set_text(text);
        self.compile()
    }

    /// Compiles the same text again, for example after an imported package
    /// arrives.
    pub fn again(&mut self) -> Vec<Problem> {
        self.files.again();
        self.compile()
    }

    fn compile(&mut self) -> Vec<Problem> {
        let Compiled {
            document,
            problems,
            fetching,
        } = compile(&self.engine.shared, &self.files);
        if let Some(document) = document {
            self.pages = Some(document);
        }
        self.fetching = fetching;
        // Release compiler cache entries that recent compilations did not use.
        typst::comemo::evict(10);
        problems
    }

    /// Returns the imported packages in fetch at the last compilation. While
    /// any remain, the problems come from their absence, and [`Self::again`]
    /// recompiles after arrival.
    pub fn fetching(&self) -> &[String] {
        &self.fetching
    }

    /// Returns the size of each page, in points.
    pub fn page_sizes(&self) -> Vec<(f32, f32)> {
        let pages = self.pages.iter().flat_map(|document| document.pages());
        pages
            .map(|page| {
                (
                    page.frame.width().to_pt() as f32,
                    page.frame.height().to_pt() as f32,
                )
            })
            .collect()
    }

    /// Returns a hash of the page contents, which changes when they change.
    pub fn page_stamp(&self, index: usize) -> Option<u128> {
        let page = self.pages.as_ref()?.pages().get(index)?;
        Some(typst::utils::hash128(&page.frame))
    }

    pub fn page(&self, index: usize, pixels_per_pt: f32) -> Option<Picture> {
        let page = self.pages.as_ref()?.pages().get(index)?;
        Some(rasterize(page, pixels_per_pt))
    }

    /// Returns the position on the pages of the text at a source byte offset.
    pub fn locate(&self, byte: usize) -> Option<Place> {
        let source = self.files.source()?;
        let position = typst_ide::jump_from_cursor(self.pages.as_ref()?, &source, byte)
            .into_iter()
            .next()?;
        Some(Place {
            page: position.page.get() - 1,
            x_pt: position.point.x.to_pt() as f32,
            y_pt: position.point.y.to_pt() as f32,
        })
    }

    /// Returns the source byte offset of the content at a point of a page, in
    /// points from its top left corner. Returns `None` if nothing is there or
    /// the content comes from a package or another file.
    pub fn written_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<usize> {
        let pages = self.pages.as_ref()?;
        written_at(&self.engine.shared, &self.files, pages, page, (x_pt, y_pt))
    }
}
