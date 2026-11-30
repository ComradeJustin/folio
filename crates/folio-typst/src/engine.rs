//! Compiling the three kinds of thing folio shows: math within a note, a
//! block of Typst within a note, and a whole Typst document.

use std::path::{Path, PathBuf};

use typst::foundations::Datetime;
use typst_layout::PagedDocument;
use typst_pdf::{PdfOptions, Timestamp};

use crate::latex;
use crate::picture::{MARK_PT, Picture, rasterize};
use crate::world::{Compiled, Files, Problem, Shared, compile};

/// How math in a note is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MathSyntax {
    /// As in LaTeX, which is what `$...$` means in Markdown everywhere else.
    #[default]
    Latex,
    Typst,
}

/// How a piece should look, so that it sits well in the text around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Look {
    /// The colour of text.
    pub color: [u8; 3],
    /// Text size in thousandths of a point.
    size: u32,
    /// Pixels to the point, in thousandths.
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

    /// Settings every piece starts with: no page to speak of, and text in
    /// the colour and size of the note's own.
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

/// A piece of a note to turn into a picture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Piece {
    /// Math. `display` math stands on its own; otherwise it sits in a line
    /// of text and its picture has a baseline.
    Math {
        source: String,
        syntax: MathSyntax,
        display: bool,
    },
    /// Typst markup, set to a width in points. `folder` is where in the
    /// vault the note is, for paths written in the markup.
    Markup {
        source: String,
        width_pt: u32,
        folder: String,
    },
    /// A picture in a file, at a path as written in a note in `folder`. It is
    /// shown at its own size times `scale` (in thousandths), but no larger
    /// than `widest_pt` by `tallest_pt`.
    Image {
        path: String,
        folder: String,
        scale: u32,
        widest_pt: u32,
        tallest_pt: u32,
    },
    /// A piece that is to be no wider than `widest_pt`. It is set as it
    /// would be anyway, and where that is too wide, drawn as much smaller
    /// as makes it fit: a long formula is all there, small, rather than
    /// cut off at the edge of the text.
    Within { piece: Box<Piece>, widest_pt: u32 },
}

/// The compiler and what it needs, ready to use. Making one reads the fonts
/// installed on the machine, which takes a moment.
pub struct Engine {
    shared: Shared,
    root: Option<PathBuf>,
}

impl Engine {
    /// `root` is the vault: the only place files may be read from.
    pub fn new(root: Option<&Path>) -> Self {
        Engine {
            shared: Shared::new(),
            root: root.map(Path::to_path_buf),
        }
    }

    /// Turn a piece of a note into a picture, or say why not.
    pub fn picture(&self, piece: &Piece, look: &Look) -> Result<Picture, String> {
        let (piece, widest_pt) = match piece {
            Piece::Within { piece, widest_pt } => (piece.as_ref(), Some(*widest_pt)),
            piece => (piece, None),
        };
        let (text, folder) = match piece {
            Piece::Within { .. } => return Err("a piece is fitted to one width".to_owned()),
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
                    return Err("nothing to show".to_owned());
                }
                let page = "width: auto, height: auto, margin: 1pt";
                let body = if *display {
                    format!("$ {math} $")
                } else {
                    // The mark shows where the baseline is; the edges make
                    // the page as tall as the math and no taller.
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
                    return Err("pictures are not fetched from the web".to_owned());
                }
                // As a Typst string: forward slashes, and quotes escaped.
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
        let Compiled { document, problems } = compile(&self.shared, &files);
        let Some(document) = document else {
            return Err(problems
                .first()
                .map_or_else(|| "could not be typeset".to_owned(), describe));
        };
        let page = document.pages().first().ok_or("nothing to show")?;
        let wide = page.frame.width().to_pt() as f32;
        let fit = widest_pt.map_or(1.0, |widest| (widest as f32 / wide.max(1.0)).min(1.0));
        Ok(rasterize(page, look.pixels_per_pt() * fit))
    }

    /// Start compiling a document that will change: a `.typ` note at `path`
    /// in the vault.
    pub fn document(&self, path: &str) -> Result<Document<'_>, String> {
        let path = format!("/{path}").replace("//", "/");
        let files = Files::new(&self.shared, self.root.as_deref(), &path, String::new())?;
        Ok(Document {
            engine: self,
            files,
            pages: None,
        })
    }

    /// The PDF of a whole document: a `.typ` note at `path` in the vault,
    /// as its text is. A text with errors has no PDF: the first of them is
    /// why not, with its line.
    pub fn pdf(&self, path: &str, text: String) -> Result<Vec<u8>, String> {
        let mut document = self.document(path)?;
        let problems = document.update(text);
        if let Some(problem) = problems.iter().find(|problem| !problem.warning) {
            let line = problem
                .at
                .map_or(String::new(), |(line, _)| format!("line {}: ", line + 1));
            return Err(format!("{line}{}", describe(problem)));
        }
        let pages = document.pages.as_ref().ok_or("nothing to export")?;
        let options = PdfOptions {
            timestamp: now(),
            ..PdfOptions::default()
        };
        typst_pdf::pdf(pages, &options).map_err(|errors| {
            let first = errors.first().map(|error| error.message.to_string());
            first.unwrap_or_else(|| "could not be made a PDF".to_owned())
        })
    }
}

fn describe(problem: &Problem) -> String {
    match problem.hints.first() {
        Some(hint) => format!("{} ({hint})", problem.message),
        None => problem.message.clone(),
    }
}

/// The time now, for a PDF to say when it was made.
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

/// A Typst document being edited: compiled again each time its text changes,
/// reusing what did not change.
pub struct Document<'a> {
    engine: &'a Engine,
    files: Files,
    /// The pages from the last compilation that worked.
    pages: Option<PagedDocument>,
}

/// Where in a document's pages something is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Zero-based.
    pub page: usize,
    /// Points from the top of that page.
    pub y_pt: f32,
}

impl Document<'_> {
    /// Compile the text as it is now. Returns what the compiler said; the
    /// pages are replaced only if it worked, so that a half-typed line does
    /// not blank the preview.
    pub fn update(&mut self, text: String) -> Vec<Problem> {
        self.files.set_text(text);
        let Compiled { document, problems } = compile(&self.engine.shared, &self.files);
        if let Some(document) = document {
            self.pages = Some(document);
        }
        // Let go of what the compiler remembered and has not used lately.
        typst::comemo::evict(10);
        problems
    }

    /// The size of each page, in points.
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

    /// Something that changes when a page's contents do, to tell whether a
    /// picture of it is still good.
    pub fn page_stamp(&self, index: usize) -> Option<u128> {
        let page = self.pages.as_ref()?.pages().get(index)?;
        Some(typst::utils::hash128(&page.frame))
    }

    pub fn page(&self, index: usize, pixels_per_pt: f32) -> Option<Picture> {
        let page = self.pages.as_ref()?.pages().get(index)?;
        Some(rasterize(page, pixels_per_pt))
    }

    /// Where the text at a byte offset of the source ended up on the pages.
    pub fn locate(&self, byte: usize) -> Option<Place> {
        let source = self.files.source()?;
        let position = typst_ide::jump_from_cursor(self.pages.as_ref()?, &source, byte)
            .into_iter()
            .next()?;
        Some(Place {
            page: position.page.get() - 1,
            y_pt: position.point.y.to_pt() as f32,
        })
    }
}
