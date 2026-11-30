//! Showing Markdown as a document rather than as source.
//!
//! Each line of a note is turned into what a frontend should display: the
//! text with its markup taken out (`**bold**` becomes a bold "bold", `# Title`
//! a large "Title", `- [ ]` a checkbox), the styling of each stretch, and a
//! map from every displayed character back to the source character it came
//! from, so that clicks and search matches land in the right place.
//!
//! The same code also produces the *source* view of a line, with nothing
//! hidden but the same styling, for the line the cursor is on: you always
//! edit real text, never a rendering of it.
//!
//! This is deliberately line by line, not a full Markdown parser: one source
//! line is one display line, which is what keeps cursor movement simple.
//!
//! Some of a note is not shown as text at all but typeset into a picture:
//! math (`$...$` within a line, `$$...$$` on its own) and blocks of Typst.
//! This module finds those and leaves room for their pictures; making the
//! pictures is the frontend's business, so it is asked how wide each one is
//! and whether it has it yet. Until it does, the piece is shown as written.

use std::ops::Range;

use folio_core::links::is_fence;

use crate::highlight::{self, Language};

/// How many colours labels are spread over.
pub const LABEL_COLORS: u8 = 6;

/// Which of the label colours a label gets. The same label always gets the
/// same one.
pub fn label_color(label: &str) -> u8 {
    let hash = label
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5u32, |hash, byte| {
            (hash ^ byte as u32).wrapping_mul(16_777_619)
        });
    (hash % LABEL_COLORS as u32) as u8
}

/// What a stretch of text is, for a frontend to give a colour to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Text,
    /// Markup characters, and other things that should recede.
    Dim,
    Heading,
    /// List markers.
    Marker,
    Code,
    Quote,
    Link,
    /// A `#label`, with its colour index.
    Label(u8),
    /// A finished task, or struck-through text.
    Done,
    /// In code: a word of the language.
    Keyword,
    /// In code: a value that has a name, or something that comes with the
    /// language: `true`, `None`, `String`.
    Name,
    /// In code: the name of something being called.
    Call,
    /// In code: a number.
    Number,
    /// In code: a comment.
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub tone: Tone,
    pub bold: bool,
    pub italic: bool,
}

impl Style {
    const fn tone(tone: Tone) -> Self {
        Style {
            tone,
            bold: false,
            italic: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Bytes of the displayed text.
    pub range: Range<usize>,
    pub style: Style,
}

/// Something in a note that is shown typeset rather than as text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Typeset {
    /// Math in a line of text: `$...$`.
    Math(String),
    /// Math standing on its own: `$$...$$`.
    Display(String),
    /// Typst markup: a code block marked `typst`.
    Typst(String),
    /// A picture, `![](path)`: where it is, as written.
    Image(String),
}

impl Typeset {
    /// What it is written as, without what marks it off.
    pub fn source(&self) -> &str {
        match self {
            Typeset::Math(source)
            | Typeset::Display(source)
            | Typeset::Typst(source)
            | Typeset::Image(source) => source,
        }
    }
}

/// A typeset piece found in a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Embed {
    pub piece: Typeset,
    /// The source characters it is written in, delimiters included. For a
    /// piece written over several lines, those of the first.
    pub source: Range<usize>,
    /// The displayed bytes kept clear for its picture; `None` when it is
    /// shown as written instead.
    pub shown: Option<Range<usize>>,
}

/// Asked of a frontend: how many characters wide the picture of a piece is,
/// or `None` if there is no picture of it to show (yet, or at all).
pub type Pictures<'a> = &'a dyn Fn(&Typeset) -> Option<usize>;

/// What a line is as a whole, for the things drawn around its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Text,
    /// 1 is the largest.
    Heading(u8),
    ListItem,
    Task {
        checked: bool,
    },
    Quote,
    /// The line that opens or closes a code block.
    Fence,
    Code,
    /// A line of what running a code block printed, or of the fences round
    /// it.
    Printed,
    /// A horizontal rule.
    Rule,
    /// Front matter: its `---` lines, its labels line, anything else in it.
    FrontFence,
    FrontLabels,
    FrontOther,
    /// The `$$` that opens or closes a block of math.
    MathFence,
    /// Math standing on its own, shown as written.
    Math,
    /// A line that the picture of a whole block stands on. The block's other
    /// lines, this many of them, are [`LineKind::Collapsed`].
    Picture {
        collapsed: u16,
    },
    /// A line of a block whose picture is on the block's first line; it
    /// shows nothing.
    Collapsed,
    /// A row of a table, set out in columns with the table's other rows.
    Table,
}

/// One line, ready to display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub spans: Vec<Span>,
    pub kind: LineKind,
    /// For each displayed character, the source character it stands for.
    /// `None` when nothing was hidden, so the two are the same.
    pub map: Option<Vec<u32>>,
    /// Displayed bytes that are inline code, for a background.
    pub code: Vec<Range<usize>>,
    /// Displayed bytes that are labels, with their colour index.
    pub labels: Vec<(Range<usize>, u8)>,
    /// Displayed bytes that are struck through, for a line through them.
    pub struck: Vec<Range<usize>>,
    /// Displayed bytes where a task's checkbox goes.
    pub checkbox: Option<Range<usize>>,
    /// The typeset pieces in the line, in order.
    pub embeds: Vec<Embed>,
}

impl Line {
    /// A line with nothing on it but room for something.
    fn blank(kind: LineKind, embeds: Vec<Embed>) -> Line {
        Line {
            text: " ".to_owned(),
            spans: Vec::new(),
            kind,
            map: Some(vec![0]),
            code: Vec::new(),
            labels: Vec::new(),
            struck: Vec::new(),
            checkbox: None,
            embeds,
        }
    }

    /// The source character a displayed character stands for.
    pub fn source_column(&self, display_column: usize) -> usize {
        match &self.map {
            None => display_column,
            Some(map) => map.get(display_column).map_or_else(
                // Past the end of what is shown: past the end of the source.
                || map.last().map_or(0, |last| *last as usize + 1),
                |source| *source as usize,
            ),
        }
    }

    /// Where a stretch of source characters is shown, as displayed
    /// characters; `None` if all of it is hidden.
    pub fn display_columns(&self, source: Range<usize>) -> Option<Range<usize>> {
        match &self.map {
            None => Some(source),
            Some(map) => {
                let shown = |column: &u32| source.contains(&(*column as usize));
                let first = map.iter().position(shown)?;
                let last = map.iter().rposition(shown)?;
                Some(first..last + 1)
            }
        }
    }
}

/// Where in a note's block structure the next line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Block {
    pub in_fence: bool,
    /// Whether the code block being read is Typst to typeset.
    typst: bool,
    /// Whether the code block being read is what a run printed.
    output: bool,
    /// Inside a `$$` block.
    math: bool,
    front: Front,
    /// How many lines have been read.
    seen: u32,
    /// The line on which the block being read opened.
    opened: u32,
    /// What the code block being read holds, and what of it (a comment, a
    /// piece of text) is still open from the line before.
    language: Language,
    scan: highlight::State,
}

impl Block {
    /// Whether the next line is inside a `$$` block.
    pub fn in_math(&self) -> bool {
        self.math
    }

    /// Whether the next line is inside a code block.
    pub fn in_code(&self) -> bool {
        self.in_fence
    }

    /// Read a line that opens or closes a code block.
    fn fence(&mut self, source: &str) {
        self.in_fence = !self.in_fence;
        self.typst = self.in_fence && fence_language(source) == "typst";
        self.output = self.in_fence && fence_language(source) == "output";
        if self.in_fence {
            self.opened = self.seen - 1;
            self.language = Language::named(fence_language(source));
            self.scan = highlight::State::Code;
        }
    }

    /// Read a line that may open or close a block of math. Says whether it
    /// did.
    fn math_fence(&mut self, source: &str) -> bool {
        if source.trim() != "$$" {
            return false;
        }
        self.math = !self.math;
        if self.math {
            self.opened = self.seen - 1;
        }
        true
    }
}

/// What a code block is said to hold, on the line that opens it.
fn fence_language(source: &str) -> &str {
    let info = source
        .trim_start()
        .trim_start_matches(['`', '~'])
        .trim_start();
    info.split(|c: char| c.is_whitespace() || c == ',')
        .next()
        .unwrap_or("")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Front {
    /// At the very first line, where front matter may start.
    #[default]
    Start,
    Inside,
    /// Inside, in the list under a `tags:` key.
    InsideLabels,
    Past,
}

/// Nothing yet, to build a line on.
fn fresh_out(hide: bool, pictures: Pictures<'_>) -> Out<'_> {
    Out {
        text: String::new(),
        spans: Vec::new(),
        map: Vec::new(),
        hid_something: false,
        code: Vec::new(),
        labels: Vec::new(),
        struck: Vec::new(),
        embeds: Vec::new(),
        hide,
        pictures,
    }
}

/// Builds one display line: the text, its styles and its map to the source.
struct Out<'a> {
    text: String,
    spans: Vec<Span>,
    map: Vec<u32>,
    hid_something: bool,
    code: Vec<Range<usize>>,
    labels: Vec<(Range<usize>, u8)>,
    struck: Vec<Range<usize>>,
    embeds: Vec<Embed>,
    /// Whether markup is left out (the rendered view) or shown dimmed (the
    /// source view).
    hide: bool,
    pictures: Pictures<'a>,
}

impl Out<'_> {
    fn push(&mut self, c: char, source: usize, style: Style) {
        let start = self.text.len();
        self.text.push(c);
        self.map.push(source as u32);
        match self.spans.last_mut() {
            Some(span) if span.style == style && span.range.end == start => {
                span.range.end = self.text.len()
            }
            _ => self.spans.push(Span {
                range: start..self.text.len(),
                style,
            }),
        }
    }

    /// Text that is not in the source at all: a bullet, padding.
    fn insert(&mut self, text: &str, source: usize, style: Style) {
        for c in text.chars() {
            self.push(c, source, style);
        }
        self.hid_something = true;
    }

    /// Markup: left out of the rendered view, dimmed in the source view.
    fn markup(&mut self, chars: &[char], source: usize) {
        if self.hide {
            self.hid_something |= !chars.is_empty();
        } else {
            for (offset, &c) in chars.iter().enumerate() {
                self.push(c, source + offset, Style::tone(Tone::Dim));
            }
        }
    }

    fn finish(self, kind: LineKind, checkbox: Option<Range<usize>>) -> Line {
        Line {
            text: self.text,
            spans: self.spans,
            kind,
            map: self.hid_something.then_some(self.map),
            code: self.code,
            labels: self.labels,
            struck: self.struck,
            checkbox,
            embeds: self.embeds,
        }
    }

    /// Math written from `start` to `end` (delimiters of `fence` characters
    /// each included): its picture if there is one to show, and otherwise
    /// the math as written.
    fn math(
        &mut self,
        src: &[char],
        base: usize,
        start: usize,
        end: usize,
        fence: usize,
        style: Style,
    ) {
        let body: String = src[start + fence..end - fence].iter().collect();
        let piece = match fence {
            1 => Typeset::Math(body),
            _ => Typeset::Display(body.trim().to_owned()),
        };
        let inside = start + fence..end - fence;
        let tone = |at: usize| {
            if inside.contains(&at) {
                Tone::Code
            } else {
                Tone::Dim
            }
        };
        self.piece(src, base, start..end, piece, style, tone);
    }

    /// A piece written from `written.start` to `written.end`: room for its
    /// picture if there is one to show, and otherwise the piece as written,
    /// each character in the tone `tone` gives it.
    fn piece(
        &mut self,
        src: &[char],
        base: usize,
        written: Range<usize>,
        piece: Typeset,
        style: Style,
        tone: impl Fn(usize) -> Tone,
    ) {
        let source = base + written.start..base + written.end;
        let columns = if self.hide {
            (self.pictures)(&piece)
        } else {
            None
        };
        let shown = match columns {
            Some(columns) => {
                // Spaces that no line is broken at, as wide as the picture.
                let from = self.text.len();
                self.insert(
                    &"\u{a0}".repeat(columns.max(1)),
                    base + written.start,
                    style,
                );
                Some(from..self.text.len())
            }
            None => {
                for at in written {
                    self.push(src[at], base + at, Style::tone(tone(at)));
                }
                None
            }
        };
        self.embeds.push(Embed {
            piece,
            source,
            shown,
        });
    }

    /// A picture written as `![alt](path)` from `start`.
    fn image(&mut self, src: &[char], base: usize, start: usize, image: Image, style: Style) {
        let alt = start + 2..image.alt_end;
        let tone = |at: usize| {
            if alt.contains(&at) {
                Tone::Link
            } else {
                Tone::Dim
            }
        };
        self.piece(
            src,
            base,
            start..image.end,
            Typeset::Image(image.path),
            style,
            tone,
        );
    }
}

/// A picture as written: `![alt](path)`.
struct Image {
    /// Where the `]` that closes the alternative text is.
    alt_end: usize,
    path: String,
    /// Just past the closing bracket.
    end: usize,
}

/// The picture written at `start`, if `![` there begins one.
///
/// The path may be bracketed to hold spaces, `![](<my pictures/a.png>)`, and
/// may be followed by a title, which is not used.
fn image_at(src: &[char], start: usize) -> Option<Image> {
    if src.get(start..start + 2) != Some(&['!', '[']) {
        return None;
    }
    let alt_end = (start + 2..src.len()).find(|&j| matches!(src[j], ']' | '['))?;
    if src[alt_end] != ']' || src.get(alt_end + 1) != Some(&'(') {
        return None;
    }
    let close = (alt_end + 2..src.len()).find(|&j| src[j] == ')')?;
    let inside: String = src[alt_end + 2..close].iter().collect();
    let inside = inside.trim();
    let path = match inside.strip_prefix('<') {
        Some(bracketed) => bracketed.split('>').next().unwrap_or(""),
        None => inside.split_whitespace().next().unwrap_or(""),
    };
    // Spaces may be written the way they are in an address.
    let path = path.replace("%20", " ");
    (!path.is_empty()).then_some(Image {
        alt_end,
        path,
        end: close + 1,
    })
}

/// Where math opened at `start` with `fence` dollar signs ends: the index
/// just past its closing ones.
///
/// A single dollar opens math only if what follows is not a space, and
/// closes it only if what precedes is not a space and what follows is not a
/// digit, so that "$5 and $10" stays what it is.
fn math_end(src: &[char], start: usize, fence: usize) -> Option<usize> {
    let first = *src.get(start + fence)?;
    if fence == 1 && (first.is_whitespace() || first == '$') {
        return None;
    }
    let mut j = start + fence;
    while j < src.len() {
        match src[j] {
            '\\' => j += 1,
            '$' if fence == 2 => {
                if src.get(j + 1) == Some(&'$') && j > start + fence {
                    return Some(j + 2);
                }
            }
            '$' => {
                let closes = !src[j - 1].is_whitespace()
                    && src.get(j + 1).is_none_or(|next| !next.is_ascii_digit());
                return closes.then_some(j + 1);
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Turn one source line into a display line, moving `block` on past it.
///
/// With `hide` set, markup is left out; without it, every character of the
/// source is shown and only styled. Nothing is typeset: math is shown as
/// written.
pub fn render_line(source: &str, block: &mut Block, hide: bool) -> Line {
    render_line_with(source, block, hide, &|_| None)
}

/// As [`render_line`], with pictures for the math in the line where
/// `pictures` has them.
pub fn render_line_with(
    source: &str,
    block: &mut Block,
    hide: bool,
    pictures: Pictures<'_>,
) -> Line {
    block.seen += 1;
    let chars: Vec<char> = source.chars().collect();
    let mut out = Out {
        text: String::new(),
        spans: Vec::new(),
        map: Vec::new(),
        hid_something: false,
        code: Vec::new(),
        labels: Vec::new(),
        struck: Vec::new(),
        embeds: Vec::new(),
        hide,
        pictures,
    };
    let dim = Style::tone(Tone::Dim);
    let plain = Style::tone(Tone::Text);
    let whole = |out: &mut Out, style: Style| {
        for (index, &c) in chars.iter().enumerate() {
            out.push(c, index, style);
        }
    };

    // Front matter: only at the very top, between `---` lines.
    let trimmed_end = source.trim_end();
    match block.front {
        Front::Start if trimmed_end == "---" => {
            block.front = Front::Inside;
            out.markup(&chars, 0);
            return out.finish(LineKind::FrontFence, None);
        }
        Front::Start => block.front = Front::Past,
        Front::Inside | Front::InsideLabels if matches!(trimmed_end, "---" | "...") => {
            block.front = Front::Past;
            out.markup(&chars, 0);
            return out.finish(LineKind::FrontFence, None);
        }
        Front::Inside | Front::InsideLabels => {
            let key_end = ["tags:", "tag:", "labels:"]
                .iter()
                .find(|key| source.starts_with(**key))
                .map(|key| key.len());
            let list_item =
                block.front == Front::InsideLabels && source.trim_start().starts_with('-');
            if key_end.is_none() && !list_item {
                block.front = Front::Inside;
                whole(&mut out, dim);
                return out.finish(LineKind::FrontOther, None);
            }
            block.front = Front::InsideLabels;
            front_labels(&chars, key_end.unwrap_or(0), &mut out);
            return out.finish(LineKind::FrontLabels, None);
        }
        Front::Past => {}
    }

    // A block of math: `$$` on a line of its own, down to the next one.
    let in_math = block.math;
    if !block.in_fence && block.math_fence(source) {
        whole(&mut out, dim);
        return out.finish(LineKind::MathFence, None);
    }
    if in_math {
        whole(&mut out, Style::tone(Tone::Code));
        return out.finish(LineKind::Math, None);
    }

    if is_fence(source) {
        let printed = block.output;
        block.fence(source);
        let kind = if printed || block.output {
            LineKind::Printed
        } else {
            LineKind::Fence
        };
        // Of an opening fence, the rendered view keeps only the language.
        let ticks = chars
            .iter()
            .position(|c| !matches!(c, '`' | '~' | ' ' | '\t'))
            .unwrap_or(chars.len());
        out.markup(&chars[..ticks], 0);
        for (index, &c) in chars.iter().enumerate().skip(ticks) {
            out.push(c, index, dim);
        }
        return out.finish(kind, None);
    }
    if block.in_fence {
        // What a run printed is text, not code.
        if block.output {
            whole(&mut out, Style::tone(Tone::Quote));
            return out.finish(LineKind::Printed, None);
        }
        // Code has the colours of its language.
        let tones = highlight::line(&chars, block.language, &mut block.scan);
        for (index, (&c, tone)) in chars.iter().zip(tones).enumerate() {
            out.push(c, index, Style::tone(tone));
        }
        return out.finish(LineKind::Code, None);
    }

    let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
    let rest = &chars[indent..];
    if rest.is_empty() {
        whole(&mut out, plain);
        return out.finish(LineKind::Text, None);
    }

    // Math standing on its own, all on one line: `$$ ... $$`. Or a picture
    // with a line to itself.
    let end = chars.len() - chars.iter().rev().take_while(|c| c.is_whitespace()).count();
    let alone = if rest.starts_with(&['$', '$']) && math_end(&chars, indent, 2) == Some(end) {
        out.math(&chars, 0, indent, end, 2, plain);
        Some(LineKind::Math)
    } else if let Some(image) = image_at(&chars, indent).filter(|image| image.end == end) {
        out.image(&chars, 0, indent, image, plain);
        Some(LineKind::Text)
    } else {
        None
    };
    if let Some(written) = alone {
        return match out.embeds[0].shown {
            // The picture has the line to itself.
            Some(_) => Line::blank(LineKind::Picture { collapsed: 0 }, {
                out.embeds[0].shown = Some(0..1);
                out.embeds
            }),
            None => out.finish(written, None),
        };
    }

    // A rule: three or more of the same of `-`, `*`, `_`, and nothing else.
    if rest.len() >= 3
        && matches!(rest[0], '-' | '*' | '_')
        && rest.iter().all(|&c| c == rest[0] || c == ' ')
    {
        out.markup(&chars, 0);
        return out.finish(LineKind::Rule, None);
    }

    // A heading.
    let level = rest.iter().take_while(|&&c| c == '#').count();
    if (1..=6).contains(&level) && rest.get(level) == Some(&' ') {
        let style = Style {
            tone: Tone::Heading,
            bold: true,
            italic: false,
        };
        out.markup(&chars[..indent + level + 1], 0);
        inline(
            &chars[indent + level + 1..],
            indent + level + 1,
            style,
            &mut out,
        );
        return out.finish(LineKind::Heading(level as u8), None);
    }

    // A quotation.
    if rest[0] == '>' {
        let after = indent + 1 + usize::from(rest.get(1) == Some(&' '));
        if hide {
            // Room for the bar a frontend draws beside it.
            out.insert("  ", 0, plain);
        }
        out.markup(&chars[..after], 0);
        inline(&chars[after..], after, Style::tone(Tone::Quote), &mut out);
        return out.finish(LineKind::Quote, None);
    }

    // A list item, perhaps a task.
    if let Some(marker_len) = list_marker(rest) {
        let marker = Style::tone(Tone::Marker);
        for (index, &c) in chars[..indent].iter().enumerate() {
            out.push(c, index, plain);
        }
        let after_marker = indent + marker_len;
        let task = match chars.get(after_marker..after_marker + 3) {
            Some(['[', ' ', ']']) => Some(false),
            Some(['[', 'x' | 'X', ']']) => Some(true),
            _ => None,
        };
        let numbered = rest[0].is_ascii_digit();
        let (kind, checkbox, text_start, style) = match task {
            Some(checked) => {
                let text_start =
                    after_marker + 3 + usize::from(chars.get(after_marker + 3) == Some(&' '));
                let style = if checked {
                    Style::tone(Tone::Done)
                } else {
                    plain
                };
                let checkbox = if hide {
                    // The checkbox takes the place of the marker and brackets.
                    let start = out.text.len();
                    out.insert("  ", after_marker + 1, plain);
                    let range = start..out.text.len();
                    out.insert(" ", after_marker + 1, plain);
                    Some(range)
                } else {
                    for (offset, &c) in chars[indent..text_start].iter().enumerate() {
                        out.push(c, indent + offset, marker);
                    }
                    None
                };
                (LineKind::Task { checked }, checkbox, text_start, style)
            }
            None => {
                if hide && !numbered {
                    out.insert("\u{2022} ", indent, marker);
                } else {
                    for (offset, &c) in chars[indent..after_marker].iter().enumerate() {
                        out.push(c, indent + offset, marker);
                    }
                }
                (LineKind::ListItem, None, after_marker, plain)
            }
        };
        inline(
            &chars[text_start.min(chars.len())..],
            text_start,
            style,
            &mut out,
        );
        return out.finish(kind, checkbox);
    }

    inline(&chars, 0, plain, &mut out);
    out.finish(LineKind::Text, None)
}

/// Move `block` past a line without rendering it.
pub fn skip_line(source: &str, block: &mut Block) {
    block.seen += 1;
    let trimmed_end = source.trim_end();
    match block.front {
        Front::Start if trimmed_end == "---" => block.front = Front::Inside,
        Front::Start => block.front = Front::Past,
        Front::Inside | Front::InsideLabels if matches!(trimmed_end, "---" | "...") => {
            block.front = Front::Past
        }
        Front::Inside | Front::InsideLabels => {
            let key = ["tags:", "tag:", "labels:"]
                .iter()
                .any(|key| source.starts_with(key));
            let item = block.front == Front::InsideLabels && source.trim_start().starts_with('-');
            block.front = if key || item {
                Front::InsideLabels
            } else {
                Front::Inside
            };
            return;
        }
        Front::Past => {}
    }
    let in_math = block.math;
    if !block.in_fence && block.math_fence(source) || in_math {
        return;
    }
    if is_fence(source) {
        block.fence(source);
    } else if block.in_fence && !block.output {
        // What is open in the code at the end of this line is open at the
        // start of the next.
        let chars: Vec<char> = source.chars().collect();
        highlight::line(&chars, block.language, &mut block.scan);
    }
}

/// What to show of a note, and how.
pub struct Request<'a> {
    /// The text of a line, without its line break.
    pub line: &'a dyn Fn(usize) -> String,
    /// How many lines the note has.
    pub total: usize,
    /// The lines to show.
    pub lines: Range<usize>,
    /// Where the first of them is in the note's blocks: what [`skip_line`]
    /// over every line before it, from the note's first, leaves.
    pub block: Block,
    /// Whether markup is hidden and math typeset, or everything is shown as
    /// written.
    pub rendered: bool,
    /// The first and last of the lines being edited, which are always shown
    /// as written.
    pub editing: (usize, usize),
    /// The cursor's line, and its column in characters.
    pub cursor: (usize, usize),
    pub pictures: Pictures<'a>,
    /// How many characters fit across the text: a table is kept within
    /// that, since a table whose rows are broken is no table. Nothing, to
    /// have every column as wide as what is in it.
    pub columns: Option<usize>,
}

/// Lines ready to display.
pub struct Rendered {
    pub lines: Vec<Line>,
    /// The typeset piece that the cursor is in, if it is in one, and the
    /// first and last lines that piece is written on. Its picture is worth
    /// showing nearby, since the piece itself is shown as written while it
    /// is edited.
    pub under_cursor: Option<(Typeset, usize, usize)>,
}

/// A block is not looked for the end of beyond this many lines.
const LONGEST_BLOCK: usize = 400;

/// Turn a stretch of a note into display lines.
///
/// This is [`render_line`] for each line, and on top of that the things
/// that span lines: a block of math or of Typst is one picture, standing on
/// the block's first line with the rest collapsed, unless it is being edited.
pub fn render(request: &Request<'_>) -> Rendered {
    let Request {
        line,
        total,
        rendered,
        editing,
        cursor,
        pictures,
        columns,
        ..
    } = *request;
    let mut block = request.block;
    let last = request.lines.end.min(total);
    let mut lines = Vec::with_capacity(last.saturating_sub(request.lines.start));
    let mut under_cursor = None;
    let mut at = request.lines.start;
    // The table that the last row looked at belongs to.
    let mut table: Option<Table> = None;

    while at < last {
        let source = line(at);
        // A block that one picture can stand for: the line it opened on,
        // whether it is math, and whether this is that line.
        let outside =
            !block.in_fence && !matches!(block.front, Front::Inside | Front::InsideLabels);
        let opening = if block.math {
            Some((block.opened as usize, true, false))
        } else if block.in_fence && block.typst {
            Some((block.opened as usize, false, false))
        } else if outside && source.trim() == "$$" {
            Some((at, true, true))
        } else if outside && is_fence(&source) && fence_language(&source) == "typst" {
            Some((at, false, true))
        } else {
            None
        };
        let whole = opening.and_then(|(start, math, opens_here)| {
            let from = if opens_here { at + 1 } else { at };
            let closes = |text: String| {
                if math {
                    text.trim() == "$$"
                } else {
                    is_fence(&text)
                }
            };
            let end = (from..total.min(from + LONGEST_BLOCK))
                .find(|&candidate| closes(line(candidate)))?;
            Some((start, end, math))
        });

        let Some((start, end, math)) = whole else {
            let hide = rendered && !(editing.0..=editing.1).contains(&at);
            // A row of a table is set out in columns with the table's
            // other rows; the row being edited is shown as written.
            if hide && outside {
                if !table.as_ref().is_some_and(|table| table.has(at)) {
                    table = Table::at(at, line, total, pictures, columns);
                }
                if let Some(table) = &table {
                    lines.push(table.row(&source, &mut block, at, pictures));
                    at += 1;
                    continue;
                }
            }
            let shown = render_line_with(&source, &mut block, hide, pictures);
            if at == cursor.0
                && let Some(embed) = shown
                    .embeds
                    .iter()
                    .find(|embed| (embed.source.start..=embed.source.end).contains(&cursor.1))
            {
                under_cursor = Some((embed.piece.clone(), at, at));
            }
            lines.push(shown);
            at += 1;
            continue;
        };

        let body = (start + 1..end).map(line).collect::<Vec<_>>().join("\n");
        let piece = if math {
            Typeset::Display(body.trim().to_owned())
        } else {
            Typeset::Typst(body)
        };
        let edited = editing.0 <= end && editing.1 >= start;
        if (start..=end).contains(&cursor.0) {
            under_cursor = Some((piece.clone(), start, end));
        }
        let empty = piece.source().trim().is_empty();
        let pictured = rendered && !edited && !empty && pictures(&piece).is_some();
        let stop = (end + 1).min(last);
        for index in at..stop {
            let text = if index == at {
                source.clone()
            } else {
                line(index)
            };
            if !pictured {
                // All of a block being edited is shown as written, not only
                // the line the cursor is on.
                lines.push(render_line_with(
                    &text,
                    &mut block,
                    rendered && !edited,
                    pictures,
                ));
                continue;
            }
            skip_line(&text, &mut block);
            lines.push(if index == start {
                let source = 0..text.chars().count();
                let embed = Embed {
                    piece: piece.clone(),
                    source,
                    shown: Some(0..1),
                };
                Line::blank(
                    LineKind::Picture {
                        collapsed: (end - start).min(u16::MAX as usize) as u16,
                    },
                    vec![embed],
                )
            } else {
                Line::blank(LineKind::Collapsed, Vec::new())
            });
        }
        at = stop;
    }
    Rendered {
        lines,
        under_cursor,
    }
}

/// How what is in a column of a table sits in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Centre,
    Right,
}

/// A table: the lines it runs over, and how wide each column has to be for
/// everything in it to fit.
struct Table {
    start: usize,
    end: usize,
    widths: Vec<usize>,
    aligns: Vec<Align>,
}

/// The cells of a row of a table: where each is in the line, in characters,
/// without the spaces round it. Nothing if the line is not such a row: a
/// row starts with a `|`.
fn table_cells(chars: &[char]) -> Option<Vec<Range<usize>>> {
    let first = chars.iter().position(|c| !c.is_whitespace())?;
    let last = chars.iter().rposition(|c| !c.is_whitespace())?;
    if chars[first] != '|' {
        return None;
    }
    let mut cells = Vec::new();
    let mut start = first + 1;
    for at in first + 1..=last {
        let closes = chars[at] == '|' && chars[at - 1] != '\\';
        if !closes && at < last {
            continue;
        }
        // (A row need not end with a `|`.)
        let end = if closes { at } else { at + 1 };
        let from = (start..end)
            .find(|&at| !chars[at].is_whitespace())
            .unwrap_or(end);
        let to = (from..end)
            .rfind(|&at| !chars[at].is_whitespace())
            .map_or(from, |at| at + 1);
        cells.push(from..to);
        start = at + 1;
    }
    (!cells.is_empty()).then_some(cells)
}

/// What the line under a table's head says of its columns, if that is what
/// the line is: `|---|:-:|--:|`.
fn table_rule(chars: &[char]) -> Option<Vec<Align>> {
    let cells = table_cells(chars)?;
    let align = |cell: &Range<usize>| {
        let text = &chars[cell.clone()];
        let ruled = text.contains(&'-') && text.iter().all(|c| matches!(c, '-' | ':'));
        ruled.then(|| match (text.first(), text.last()) {
            (Some(':'), Some(':')) => Align::Centre,
            (_, Some(':')) => Align::Right,
            _ => Align::Left,
        })
    };
    cells.iter().map(align).collect()
}

/// The narrowest a column of a table is made to fit the table in.
const NARROWEST_COLUMN: usize = 3;

/// How many characters wide a cell is once it is rendered.
fn cell_width(chars: &[char], cell: Range<usize>, pictures: Pictures<'_>) -> usize {
    let mut out = fresh_out(true, pictures);
    let start = cell.start;
    inline(&chars[cell], start, Style::tone(Tone::Text), &mut out);
    out.text.chars().map(columns_of).sum()
}

/// How many columns a character takes where characters are set in columns:
/// two for the characters of Chinese, Japanese and Korean and for the
/// pictures that are characters, which are about twice as wide as a letter,
/// and one for everything else.
pub fn columns_of(c: char) -> usize {
    match c as u32 {
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

impl Table {
    fn has(&self, line: usize) -> bool {
        (self.start..=self.end).contains(&line)
    }

    /// The table that a line is a row of, if it is one: a run of rows, the
    /// second of which rules off the head.
    fn at(
        at: usize,
        line: &dyn Fn(usize) -> String,
        total: usize,
        pictures: Pictures<'_>,
        columns: Option<usize>,
    ) -> Option<Table> {
        let chars = |index: usize| line(index).chars().collect::<Vec<char>>();
        let row = |index: usize| table_cells(&chars(index)).is_some();
        if !row(at) {
            return None;
        }
        let (mut start, mut end) = (at, at);
        while start > 0 && at - start < LONGEST_BLOCK && row(start - 1) {
            start -= 1;
        }
        while end + 1 < total && end - at < LONGEST_BLOCK && row(end + 1) {
            end += 1;
        }
        if end == start {
            return None;
        }
        let aligns = table_rule(&chars(start + 1))?;
        let mut widths = vec![3; aligns.len()];
        for index in (start..=end).filter(|index| *index != start + 1) {
            let chars = chars(index);
            let cells = table_cells(&chars).unwrap_or_default();
            for (width, cell) in widths.iter_mut().zip(cells) {
                *width = (*width).max(cell_width(&chars, cell, pictures));
            }
        }
        // Wider than the text is, its rows would be broken across lines and
        // its columns lost. The widest columns give way, a character at a
        // time, until it fits; what does not fit in a cell is cut short
        // there, and is all to be seen on the row when the cursor is on it.
        if let Some(columns) = columns {
            let across = |widths: &[usize]| 1 + widths.iter().map(|width| width + 3).sum::<usize>();
            while across(&widths) > columns {
                let Some(widest) = widths.iter_mut().max_by_key(|width| **width) else {
                    break;
                };
                if *widest <= NARROWEST_COLUMN {
                    break;
                }
                *widest -= 1;
            }
        }
        Some(Table {
            start,
            end,
            widths,
            aligns,
        })
    }

    /// A row of the table, set out in its columns.
    fn row(&self, source: &str, block: &mut Block, at: usize, pictures: Pictures<'_>) -> Line {
        block.seen += 1;
        if block.front == Front::Start {
            block.front = Front::Past;
        }
        let chars: Vec<char> = source.chars().collect();
        let mut out = fresh_out(true, pictures);
        let dim = Style::tone(Tone::Dim);
        let columns = self.widths.len();
        if at == self.start + 1 {
            // The rule under the head.
            let mut rule = String::from("\u{251c}");
            for (column, width) in self.widths.iter().enumerate() {
                rule.push_str(&"\u{2500}".repeat(width + 2));
                rule.push(if column + 1 == columns {
                    '\u{2524}'
                } else {
                    '\u{253c}'
                });
            }
            out.insert(&rule, 0, dim);
            return out.finish(LineKind::Table, None);
        }
        let cells = table_cells(&chars).unwrap_or_default();
        let style = Style {
            tone: Tone::Text,
            bold: at == self.start,
            italic: false,
        };
        let end = chars.len().saturating_sub(1);
        out.insert("\u{2502} ", 0, dim);
        for (column, width) in self.widths.iter().enumerate() {
            let cell = cells
                .get(column)
                .cloned()
                .unwrap_or(chars.len()..chars.len());
            // What is in the cell, or as much of it as its column has room
            // for, with a mark that there is more.
            let mut shown = cell.clone();
            let mut wide = cell_width(&chars, shown.clone(), pictures);
            let cut = wide > *width;
            while cut && shown.end > shown.start && wide + 1 > *width {
                shown.end -= 1;
                wide = cell_width(&chars, shown.clone(), pictures);
            }
            let spare = width.saturating_sub(wide + usize::from(cut));
            let (before, after) = match self.aligns[column] {
                Align::Left => (0, spare),
                Align::Right => (spare, 0),
                Align::Centre => (spare / 2, spare - spare / 2),
            };
            out.insert(&" ".repeat(before), cell.start.min(end), style);
            inline(&chars[shown.clone()], shown.start, style, &mut out);
            if cut {
                out.insert("\u{2026}", shown.end.min(end), dim);
            }
            out.insert(&" ".repeat(after), cell.end.min(end), style);
            out.insert(" \u{2502}", cell.end.min(end), dim);
            if column + 1 < columns {
                out.insert(" ", cell.end.min(end), dim);
            }
        }
        out.finish(LineKind::Table, None)
    }
}

/// The length of a list marker at the start of `rest`, with its space:
/// `- `, `* `, `+ `, `12. `, `3) `.
fn list_marker(rest: &[char]) -> Option<usize> {
    match rest {
        ['-' | '*' | '+', ' ', ..] => Some(2),
        _ => {
            let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            let delimited = digits > 0
                && matches!(rest.get(digits), Some('.' | ')'))
                && rest.get(digits + 1) == Some(&' ');
            delimited.then_some(digits + 2)
        }
    }
}

/// A front matter labels line: the key recedes, each label stands out.
fn front_labels(chars: &[char], key_end: usize, out: &mut Out) {
    let dim = Style::tone(Tone::Dim);
    out.markup(&chars[..key_end], 0);
    let mut i = key_end;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphanumeric() || matches!(c, '_' | '/' | '#') {
            let end = (i..chars.len())
                .find(|&j| {
                    !(chars[j].is_alphanumeric() || matches!(chars[j], '_' | '-' | '/' | '#'))
                })
                .unwrap_or(chars.len());
            let name: String = chars[i..end].iter().collect();
            let color = label_color(name.trim_start_matches('#'));
            let start = out.text.len();
            // A little room on each side, for the chip drawn behind it.
            if out.hide {
                out.insert(" ", i, Style::tone(Tone::Label(color)));
            }
            for (offset, &c) in chars[i..end].iter().enumerate() {
                out.push(c, i + offset, Style::tone(Tone::Label(color)));
            }
            if out.hide {
                out.insert(" ", end.saturating_sub(1), Style::tone(Tone::Label(color)));
            }
            out.labels.push((start..out.text.len(), color));
            if out.hide {
                out.insert(" ", end.saturating_sub(1), dim);
            }
            i = end;
        } else {
            out.markup(&chars[i..i + 1], i);
            i += 1;
        }
    }
}

fn is_label_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/')
}

/// Where a run of `count` of `marker` closes an emphasis opened before
/// `from`.
fn closing(src: &[char], from: usize, marker: char, count: usize) -> Option<usize> {
    (from + 1..src.len().saturating_sub(count - 1)).find(|&j| {
        src[j..j + count].iter().all(|&c| c == marker)
            && !src[j - 1].is_whitespace()
            && src.get(j + count) != Some(&marker)
            && src[j - 1] != marker
            && (marker != '_' || src.get(j + count).is_none_or(|c| !c.is_alphanumeric()))
    })
}

/// The inline part of a line: emphasis, code, links and labels. `base` is
/// where `src` starts in the whole line.
fn inline(src: &[char], base: usize, style: Style, out: &mut Out) {
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        let next = src.get(i + 1).copied();
        let previous = if i > 0 { Some(src[i - 1]) } else { None };
        match c {
            '\\' if next.is_some_and(|n| n.is_ascii_punctuation()) => {
                out.markup(&src[i..i + 1], base + i);
                out.push(src[i + 1], base + i + 1, style);
                i += 2;
            }
            '!' if next == Some('[') => match image_at(src, i) {
                Some(image) => {
                    let end = image.end;
                    out.image(src, base, i, image, style);
                    i = end;
                }
                None => {
                    out.push(c, base + i, style);
                    i += 1;
                }
            },
            '$' => {
                let fence = if next == Some('$') { 2 } else { 1 };
                match math_end(src, i, fence) {
                    Some(end) => {
                        out.math(src, base, i, end, fence, style);
                        i = end;
                    }
                    None => {
                        out.push(c, base + i, style);
                        i += 1;
                    }
                }
            }
            '`' => match (i + 1..src.len()).find(|&j| src[j] == '`') {
                Some(end) if end > i + 1 => {
                    out.markup(&src[i..i + 1], base + i);
                    let start = out.text.len();
                    for (offset, &c) in src[i + 1..end].iter().enumerate() {
                        out.push(c, base + i + 1 + offset, Style::tone(Tone::Code));
                    }
                    out.code.push(start..out.text.len());
                    out.markup(&src[end..end + 1], base + end);
                    i = end + 1;
                }
                _ => {
                    out.push(c, base + i, style);
                    i += 1;
                }
            },
            // `[[Note]]`, `[[Note|shown text]]`.
            '[' if next == Some('[') => {
                let close = (i + 2..src.len().saturating_sub(1))
                    .find(|&j| src[j] == ']' && src[j + 1] == ']');
                match close {
                    Some(close) if close > i + 2 && !src[i + 2..close].contains(&'[') => {
                        let shown_from = src[i + 2..close]
                            .iter()
                            .position(|&c| c == '|')
                            .map_or(i + 2, |bar| i + 3 + bar);
                        let link = Style {
                            tone: Tone::Link,
                            ..style
                        };
                        out.markup(&src[i..shown_from], base + i);
                        for (offset, &c) in src[shown_from..close].iter().enumerate() {
                            out.push(c, base + shown_from + offset, link);
                        }
                        out.markup(&src[close..close + 2], base + close);
                        i = close + 2;
                    }
                    _ => {
                        out.push(c, base + i, style);
                        i += 1;
                    }
                }
            }
            // `[shown text](destination)`.
            '[' => {
                let label_end = (i + 1..src.len()).find(|&j| src[j] == ']');
                let target_end = label_end
                    .filter(|&end| end > i + 1 && src.get(end + 1) == Some(&'('))
                    .and_then(|end| (end + 2..src.len()).find(|&j| src[j] == ')'));
                match (label_end, target_end) {
                    (Some(label_end), Some(target_end)) => {
                        out.markup(&src[i..i + 1], base + i);
                        inline(
                            &src[i + 1..label_end],
                            base + i + 1,
                            Style {
                                tone: Tone::Link,
                                ..style
                            },
                            out,
                        );
                        out.markup(&src[label_end..target_end + 1], base + label_end);
                        i = target_end + 1;
                    }
                    _ => {
                        out.push(c, base + i, style);
                        i += 1;
                    }
                }
            }
            '*' | '_' | '~' => {
                let run = src[i..].iter().take_while(|&&m| m == c).count();
                let opens = src.get(i + run).is_some_and(|after| !after.is_whitespace())
                    && (c != '_' || previous.is_none_or(|p| !p.is_alphanumeric()))
                    && (c != '~' || run == 2)
                    && run <= 3;
                let end = if opens {
                    closing(src, i + run, c, run)
                } else {
                    None
                };
                match end {
                    Some(end) => {
                        let inner = match (c, run) {
                            ('~', _) => Style {
                                tone: Tone::Done,
                                ..style
                            },
                            (_, 1) => Style {
                                italic: true,
                                ..style
                            },
                            (_, 2) => Style {
                                bold: true,
                                ..style
                            },
                            _ => Style {
                                bold: true,
                                italic: true,
                                ..style
                            },
                        };
                        out.markup(&src[i..i + run], base + i);
                        let from = out.text.len();
                        inline(&src[i + run..end], base + i + run, inner, out);
                        if c == '~' && out.text.len() > from {
                            out.struck.push(from..out.text.len());
                        }
                        out.markup(&src[end..end + run], base + end);
                        i = end + run;
                    }
                    None => {
                        for offset in 0..run {
                            out.push(c, base + i + offset, style);
                        }
                        i += run;
                    }
                }
            }
            '#' if previous.is_none_or(|p| p.is_whitespace() || matches!(p, '(' | ',')) => {
                let len = src[i + 1..]
                    .iter()
                    .take_while(|&&c| is_label_char(c))
                    .count();
                let name: String = src[i + 1..i + 1 + len].iter().collect();
                if name.chars().any(|c| !c.is_ascii_digit() && c != '-') {
                    let color = label_color(&name);
                    let start = out.text.len();
                    for (offset, &c) in src[i..i + 1 + len].iter().enumerate() {
                        out.push(c, base + i + offset, Style::tone(Tone::Label(color)));
                    }
                    out.labels.push((start..out.text.len(), color));
                    i += 1 + len;
                } else {
                    out.push(c, base + i, style);
                    i += 1;
                }
            }
            _ => {
                out.push(c, base + i, style);
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(source: &str) -> Line {
        render_line(source, &mut past_front(), true)
    }

    /// A note's blocks as they are once any front matter is behind.
    fn past_front() -> Block {
        Block {
            front: Front::Past,
            ..Block::default()
        }
    }

    /// Every piece has a picture, as wide in characters as its source is
    /// long.
    fn with_pictures(piece: &Typeset) -> Option<usize> {
        Some(piece.source().chars().count())
    }

    fn note(
        lines: &[&str],
        rendered: bool,
        cursor: (usize, usize),
        pictures: Pictures<'_>,
    ) -> Rendered {
        render(&Request {
            line: &|index| lines[index].to_owned(),
            total: lines.len(),
            lines: 0..lines.len(),
            block: Block::default(),
            rendered,
            editing: (cursor.0, cursor.0),
            cursor,
            pictures,
            columns: None,
        })
    }

    fn shown(source: &str) -> String {
        rendered(source).text
    }

    /// The displayed text of the stretch with the given style property.
    fn styled(line: &Line, pick: impl Fn(&Style) -> bool) -> Vec<&str> {
        line.spans
            .iter()
            .filter(|span| pick(&span.style))
            .map(|span| &line.text[span.range.clone()])
            .collect()
    }

    #[test]
    fn inline_markup_is_taken_out() {
        assert_eq!(shown("plain text"), "plain text");
        assert_eq!(
            shown("some **bold** and *italic* and ***both***"),
            "some bold and italic and both"
        );
        assert_eq!(
            shown("__bold__ _italic_ ~~gone~~ `code`"),
            "bold italic gone code"
        );
        assert_eq!(
            shown("see [[Note]] or [[Other|this one]] or [text](a/b.md)"),
            "see Note or this one or text"
        );
        assert_eq!(shown("a \\*literal\\* star"), "a *literal* star");
        assert_eq!(
            shown("**bold with *nested* italic**"),
            "bold with nested italic"
        );

        let line = rendered("some **bold** and *italic* and `code`");
        assert_eq!(styled(&line, |s| s.bold), ["bold"]);
        assert_eq!(styled(&line, |s| s.italic), ["italic"]);
        assert_eq!(styled(&line, |s| s.tone == Tone::Code), ["code"]);
        assert_eq!(line.code, vec![25..29]);
        assert_eq!(
            styled(&rendered("x [[Note]] y"), |s| s.tone == Tone::Link),
            ["Note"]
        );
    }

    #[test]
    fn what_is_not_markup_is_left_alone() {
        for source in [
            "snake_case_name",
            "2 * 3 * 4",
            "a * b",
            "unclosed **bold",
            "f(a[0])",
            "[ ] not a link",
            "5 ~ 6",
            "a_b_ c_d",
        ] {
            let line = rendered(source);
            assert_eq!(line.text, source);
            assert!(line.map.is_none(), "{source:?} should be unchanged");
        }
    }

    #[test]
    fn lines_show_as_what_they_are() {
        let heading = rendered("## A *fine* title");
        assert_eq!(
            (heading.text.as_str(), heading.kind),
            ("A fine title", LineKind::Heading(2))
        );
        assert!(
            heading
                .spans
                .iter()
                .all(|span| span.style.bold && span.style.tone == Tone::Heading)
        );

        assert_eq!(shown("- item"), "\u{2022} item");
        assert_eq!(shown("  * nested"), "  \u{2022} nested");
        assert_eq!(shown("12. numbered"), "12. numbered");
        assert_eq!(shown("> quoted **text**"), "  quoted text");
        assert_eq!(rendered("---").kind, LineKind::Rule);
        assert_eq!(shown("---"), "");
        assert_eq!(rendered("#nospace").kind, LineKind::Text);

        let open = rendered("- [ ] call **now**");
        assert_eq!(
            (open.text.as_str(), open.kind),
            ("   call now", LineKind::Task { checked: false })
        );
        assert_eq!(open.checkbox, Some(0..2));
        let done = rendered("  - [x] done");
        assert_eq!(
            (done.text.as_str(), done.kind),
            ("     done", LineKind::Task { checked: true })
        );
        assert_eq!(done.checkbox, Some(2..4));
        assert_eq!(styled(&done, |s| s.tone == Tone::Done), ["done"]);
    }

    #[test]
    fn labels_stand_out() {
        let line = rendered("ship it #urgent and #work/q4, not #1");
        assert_eq!(line.text, "ship it #urgent and #work/q4, not #1");
        let labels: Vec<&str> = line
            .labels
            .iter()
            .map(|(range, _)| &line.text[range.clone()])
            .collect();
        assert_eq!(labels, ["#urgent", "#work/q4"]);
        assert_eq!(label_color("Urgent"), label_color("urgent"));
        assert!(label_color("anything") < LABEL_COLORS);
    }

    #[test]
    fn displayed_characters_map_back_to_the_source() {
        // "some **bold** text": the b of bold is source column 7.
        let line = rendered("some **bold** text");
        assert_eq!(line.text, "some bold text");
        assert_eq!(line.source_column(5), 7);
        assert_eq!(line.source_column(9), 13);
        assert_eq!(line.source_column(99), 18, "past the end is past the end");
        // A search match on "bold" in the source (columns 7..11) is shown at 5..9.
        assert_eq!(line.display_columns(7..11), Some(5..9));
        // A match wholly inside hidden markup is not shown anywhere.
        assert_eq!(line.display_columns(5..7), None);
        // One that straddles markup shows its visible part.
        assert_eq!(line.display_columns(3..9), Some(3..7));

        let bullet = rendered("- item");
        assert_eq!(bullet.source_column(2), 2);
        let plain = rendered("nothing hidden");
        assert_eq!(
            (plain.source_column(4), plain.display_columns(2..5)),
            (4, Some(2..5))
        );
    }

    #[test]
    fn the_source_view_hides_nothing() {
        let mut block = past_front();
        for source in [
            "## A *fine* title",
            "- [x] done **well**",
            "> quote",
            "see [[Note|label]] `code`",
            "---",
            "plain",
        ] {
            let line = render_line(source, &mut block, false);
            assert_eq!(line.text, source);
            assert!(line.map.is_none());
        }
        let line = render_line("a **b** c", &mut block, false);
        assert_eq!(styled(&line, |s| s.bold), ["b"]);
        assert_eq!(styled(&line, |s| s.tone == Tone::Dim), ["**", "**"]);
    }

    #[test]
    fn code_blocks_and_front_matter_are_tracked_across_lines() {
        let note = [
            "---",
            "title: T",
            "tags: [work, q4]",
            "---",
            "",
            "text",
            "```rust",
            "let **x**;",
            "```",
            "**after**",
        ];
        let mut block = Block::default();
        let lines: Vec<Line> = note
            .iter()
            .map(|source| render_line(source, &mut block, true))
            .collect();
        let kinds: Vec<LineKind> = lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::FrontFence,
                LineKind::FrontOther,
                LineKind::FrontLabels,
                LineKind::FrontFence,
                LineKind::Text,
                LineKind::Text,
                LineKind::Fence,
                LineKind::Code,
                LineKind::Fence,
                LineKind::Text,
            ]
        );
        assert_eq!(lines[2].text, " work   q4  ");
        assert_eq!(lines[2].labels.len(), 2);
        assert_eq!(lines[6].text, "rust");
        assert_eq!(lines[7].text, "let **x**;", "code is shown as written");
        assert_eq!(lines[9].text, "after");

        // Skipping lines leaves the same state as rendering them.
        let mut skipped = Block::default();
        note.iter()
            .for_each(|source| skip_line(source, &mut skipped));
        assert_eq!(skipped, block);

        // `---` further down is a rule, not front matter.
        let mut block = Block::default();
        render_line("text", &mut block, true);
        assert_eq!(render_line("---", &mut block, true).kind, LineKind::Rule);
    }

    #[test]
    fn math_in_a_line_makes_room_for_its_picture() {
        let line = render_line_with(
            "so $x^2$ and $\\frac{a}{b}$.",
            &mut past_front(),
            true,
            &with_pictures,
        );
        // Three and eleven unbreakable spaces, where the pictures go.
        assert_eq!(
            line.text,
            format!("so {} and {}.", "\u{a0}".repeat(3), "\u{a0}".repeat(11))
        );
        let pieces: Vec<&Typeset> = line.embeds.iter().map(|embed| &embed.piece).collect();
        assert_eq!(
            pieces,
            [
                &Typeset::Math("x^2".into()),
                &Typeset::Math("\\frac{a}{b}".into())
            ]
        );
        assert_eq!(line.embeds[0].source, 3..8);
        assert_eq!(
            line.embeds[0].shown,
            Some(3..9),
            "three characters of two bytes each"
        );
        // A click on the picture lands on the dollar sign that opens it.
        assert_eq!(line.source_column(4), 3);
        assert_eq!(
            line.source_column(6),
            8,
            "and just past it, just past the math"
        );

        // With no picture to show, the math is shown as written.
        let line = rendered("so $x^2$ here");
        assert_eq!(line.text, "so $x^2$ here");
        assert_eq!(line.embeds[0].shown, None);
        assert_eq!(styled(&line, |s| s.tone == Tone::Code), ["x^2"]);
        assert_eq!(styled(&line, |s| s.tone == Tone::Dim), ["$", "$"]);

        // So it is on the line being edited, whatever pictures there are.
        let line = render_line_with("so $x^2$ here", &mut past_front(), false, &with_pictures);
        assert_eq!(
            (line.text.as_str(), line.embeds[0].shown.clone()),
            ("so $x^2$ here", None)
        );
    }

    #[test]
    fn dollars_that_are_money_are_not_math() {
        for source in [
            "it costs $5 and then $10 more",
            "pay $5 or $ 6",
            "a lone $ sign",
            "escaped \\$x\\$ signs",
            "in code `$x$` it is code",
            "$ spaced out $",
            "empty $$ pair",
        ] {
            let line = render_line_with(source, &mut past_front(), true, &with_pictures);
            assert!(
                line.embeds.is_empty(),
                "{source:?} is not math, but gave {:?}",
                line.embeds
            );
        }
        // Math may hold an escaped dollar, and stand next to punctuation.
        let line = render_line_with(
            "($a\\$b$), then $c$.",
            &mut past_front(),
            true,
            &with_pictures,
        );
        let pieces: Vec<&Typeset> = line.embeds.iter().map(|embed| &embed.piece).collect();
        assert_eq!(
            pieces,
            [&Typeset::Math("a\\$b".into()), &Typeset::Math("c".into())]
        );
    }

    #[test]
    fn math_on_its_own_takes_the_whole_line() {
        let line = render_line_with("  $$ E = mc^2 $$", &mut past_front(), true, &with_pictures);
        assert_eq!(
            (line.text.as_str(), line.kind),
            (" ", LineKind::Picture { collapsed: 0 })
        );
        assert_eq!(line.embeds[0].piece, Typeset::Display("E = mc^2".into()));
        assert_eq!(line.embeds[0].shown, Some(0..1));

        let written = rendered("$$ E = mc^2 $$");
        assert_eq!(
            (written.text.as_str(), written.kind),
            ("$$ E = mc^2 $$", LineKind::Math)
        );

        // In the middle of a sentence it is math like any other.
        let line = render_line_with("as $$x$$ shows", &mut past_front(), true, &with_pictures);
        assert_eq!(
            (line.kind, &line.embeds[0].piece),
            (LineKind::Text, &Typeset::Display("x".into()))
        );
    }

    #[test]
    fn a_block_of_math_becomes_one_picture() {
        let lines = ["before", "$$", "a &= b \\\\", "c &= d", "$$", "after $x$"];
        let shown = note(&lines, true, (0, 0), &with_pictures);
        let kinds: Vec<LineKind> = shown.lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Text,
                LineKind::Picture { collapsed: 3 },
                LineKind::Collapsed,
                LineKind::Collapsed,
                LineKind::Collapsed,
                LineKind::Text,
            ]
        );
        assert_eq!(
            shown.lines[1].embeds[0].piece,
            Typeset::Display("a &= b \\\\\nc &= d".into())
        );
        assert_eq!(shown.under_cursor, None);
        assert!(
            shown.lines[5].embeds[0].shown.is_some(),
            "what follows is read as usual"
        );

        // With the cursor anywhere in it, all of it is shown as written, and
        // it is the piece to show a picture of nearby.
        let shown = note(&lines, true, (3, 0), &with_pictures);
        let kinds: Vec<LineKind> = shown.lines[1..5].iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::MathFence,
                LineKind::Math,
                LineKind::Math,
                LineKind::MathFence
            ]
        );
        assert_eq!(shown.lines[2].text, "a &= b \\\\");
        assert_eq!(
            shown.under_cursor,
            Some((Typeset::Display("a &= b \\\\\nc &= d".into()), 1, 4))
        );

        // Until there is a picture, it is shown as written too.
        let shown = note(&lines, true, (0, 0), &|_| None);
        assert_eq!(shown.lines[1].kind, LineKind::MathFence);

        // A view that starts inside the block collapses what it sees of it.
        let mut block = Block::default();
        lines[..3]
            .iter()
            .for_each(|source| skip_line(source, &mut block));
        let partial = render(&Request {
            line: &|index| lines[index].to_owned(),
            total: lines.len(),
            lines: 3..6,
            block,
            rendered: true,
            editing: (0, 0),
            cursor: (0, 0),
            pictures: &with_pictures,
            columns: None,
        });
        let kinds: Vec<LineKind> = partial.lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [LineKind::Collapsed, LineKind::Collapsed, LineKind::Text]
        );

        // One that never closes is not a block.
        let open = note(&["$$", "x"], true, (1, 0), &with_pictures);
        assert_eq!(open.lines[0].kind, LineKind::MathFence);
        assert_eq!(open.under_cursor, None);
    }

    #[test]
    fn a_typst_block_is_typeset_and_other_code_is_not() {
        let lines = [
            "```typst",
            "#table(columns: 2)[a][b]",
            "```",
            "```rust",
            "let x = \"$y$\";",
            "```",
            "end",
        ];
        let shown = note(&lines, true, (6, 0), &with_pictures);
        let kinds: Vec<LineKind> = shown.lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Picture { collapsed: 2 },
                LineKind::Collapsed,
                LineKind::Collapsed,
                LineKind::Fence,
                LineKind::Code,
                LineKind::Fence,
                LineKind::Text,
            ]
        );
        assert_eq!(
            shown.lines[0].embeds[0].piece,
            Typeset::Typst("#table(columns: 2)[a][b]".into())
        );
        assert!(shown.lines[4].embeds.is_empty(), "dollars in code are code");

        // Being edited, it is the code block it is written as.
        let shown = note(&lines, true, (1, 3), &with_pictures);
        assert_eq!(shown.lines[0].text, "```typst");
        assert_eq!(shown.lines[1].kind, LineKind::Code);
        assert_eq!(
            shown.under_cursor.map(|(_, first, last)| (first, last)),
            Some((0, 2))
        );

        // With rendering off nothing is typeset, but the piece under the
        // cursor is still known.
        let shown = note(&["a $x$ b"], false, (0, 3), &with_pictures);
        assert_eq!(shown.lines[0].text, "a $x$ b");
        assert_eq!(shown.under_cursor, Some((Typeset::Math("x".into()), 0, 0)));
        assert_eq!(
            note(&["a $x$ b"], false, (0, 0), &with_pictures).under_cursor,
            None
        );
    }

    #[test]
    fn pictures_are_found_where_they_are_written() {
        // On a line of its own, a picture has the line.
        let line = render_line_with(
            "  ![a plot](../assets/plot.png)",
            &mut past_front(),
            true,
            &with_pictures,
        );
        assert_eq!(line.kind, LineKind::Picture { collapsed: 0 });
        assert_eq!(
            line.embeds[0].piece,
            Typeset::Image("../assets/plot.png".into())
        );

        // Among words, it takes room in the line like math does.
        let line = render_line_with(
            "see ![](a.png) here",
            &mut past_front(),
            true,
            &with_pictures,
        );
        assert_eq!(line.text, format!("see {} here", "\u{a0}".repeat(5)));
        assert_eq!(line.embeds[0].source, 4..14);

        // Paths with spaces, bracketed or encoded, and titles.
        for (written, path) in [
            ("![](<my pictures/a b.png>)", "my pictures/a b.png"),
            ("![](my%20pictures/a.png)", "my pictures/a.png"),
            ("![alt](a.png \"A title\")", "a.png"),
        ] {
            let line = render_line_with(written, &mut past_front(), true, &with_pictures);
            assert_eq!(
                line.embeds[0].piece,
                Typeset::Image(path.into()),
                "{written}"
            );
        }

        // Shown as written, the alternative text stands out from the rest.
        let line = rendered("![a plot](p.png)");
        assert_eq!(line.text, "![a plot](p.png)");
        assert_eq!(styled(&line, |s| s.tone == Tone::Link), ["a plot"]);

        // What only looks like one is left alone, and so is one in code.
        for source in ["![] not one", "![a](", "wow! [link](a.md)", "`![](a.png)`"] {
            let line = render_line_with(source, &mut past_front(), true, &with_pictures);
            assert!(
                line.embeds
                    .iter()
                    .all(|embed| !matches!(embed.piece, Typeset::Image(_))),
                "{source}"
            );
        }
    }

    #[test]
    fn what_a_run_printed_is_told_apart_from_code() {
        let lines = [
            "```python",
            "print(1)",
            "```",
            "```output",
            "1",
            "```",
            "after",
        ];
        let shown = note(&lines, true, (6, 0), &|_| None);
        let kinds: Vec<LineKind> = shown.lines.iter().map(|line| line.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Fence,
                LineKind::Code,
                LineKind::Fence,
                LineKind::Printed,
                LineKind::Printed,
                LineKind::Printed,
                LineKind::Text,
            ]
        );
        assert_eq!(styled(&shown.lines[4], |s| s.tone == Tone::Quote), ["1"]);
    }

    #[test]
    fn skipping_lines_tracks_blocks_as_rendering_does() {
        let lines = [
            "$$", "x", "$$", "```typst", "= Hi", "```", "text", "```", "$$", "```",
        ];
        for upto in 0..=lines.len() {
            let (mut skipped, mut read) = (Block::default(), Block::default());
            for source in &lines[..upto] {
                skip_line(source, &mut skipped);
                render_line(source, &mut read, true);
            }
            assert_eq!(skipped, read, "after {upto} lines");
        }
    }

    #[test]
    fn what_is_struck_through_says_where() {
        let line = rendered("keep ~~gone~~ this");
        assert_eq!(line.text, "keep gone this");
        assert_eq!((line.struck.len(), line.struck[0].clone()), (1, 5..9));
        // Shown as written, the marks are there and the same word is struck.
        let source = render_line("keep ~~gone~~ this", &mut past_front(), false);
        let struck: Vec<&str> = (source.struck.iter())
            .map(|range| &source.text[range.clone()])
            .collect();
        assert_eq!(struck, ["gone"]);
        // A task that is done recedes, and nothing of it is struck.
        assert!(rendered("- [x] done").struck.is_empty());
        assert!(rendered("no ~ marks ~ here").struck.is_empty());
    }

    #[test]
    fn a_table_is_kept_as_wide_as_the_text() {
        let lines = [
            "| Name | Notes |",
            "|---|---|",
            "| Ada | Wrote the first program for a machine that was never built |",
            "| \u{6797} | \u{65e5}\u{672c}\u{8a9e} |",
        ];
        let set = |columns: Option<usize>| {
            render(&Request {
                line: &|index| lines[index].to_owned(),
                total: lines.len(),
                lines: 0..lines.len(),
                block: Block::default(),
                rendered: true,
                editing: (usize::MAX, usize::MAX),
                cursor: (usize::MAX, 0),
                pictures: &|_| None,
                columns,
            })
        };
        let across = |line: &Line| line.text.chars().map(columns_of).sum::<usize>();
        // With nothing to keep to, a column is as wide as what is in it.
        let free = set(None);
        assert!(free.lines[2].text.contains("never built"));
        // Kept to the width of the text, no row is wider than that, and
        // every row is as wide as every other: one whose characters are
        // twice as wide as a letter among them.
        let kept = set(Some(40));
        let widths: Vec<usize> = kept.lines.iter().map(across).collect();
        assert!(
            widths
                .iter()
                .all(|width| *width == widths[0] && *width <= 40),
            "{widths:?}"
        );
        // What a cell has no room for is cut, with a mark that it was.
        let cut = &kept.lines[2].text;
        assert!(
            cut.contains("Wrote the first") && cut.contains('\u{2026}'),
            "{cut}"
        );
        assert!(!cut.contains("never built"));
        // (A cell that is short is as it was.)
        assert!(kept.lines[2].text.contains(" Ada "));
        // A table too wide for any width is as narrow as it can be made.
        let narrow = set(Some(4));
        assert_eq!(narrow.lines.len(), 4);
        assert!(narrow.lines[2].text.contains('\u{2026}'));
    }

    #[test]
    fn a_table_is_set_out_in_columns() {
        let lines = [
            "Before.",
            "| Name | Qty | Price |",
            "|:-----|:---:|------:|",
            "| **Tea** | 2 | 3.50 |",
            "| Coffee beans | 10 |",
            "After.",
        ];
        let none = |_: &Typeset| None;
        let shown = note(&lines, true, (0, 0), &none);
        let text: Vec<&str> = shown.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(
            text,
            [
                "Before.",
                "\u{2502} Name         \u{2502} Qty \u{2502} Price \u{2502}",
                "\u{251c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{253c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{253c}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2524}",
                "\u{2502} Tea          \u{2502}  2  \u{2502}  3.50 \u{2502}",
                "\u{2502} Coffee beans \u{2502} 10  \u{2502}       \u{2502}",
                "After.",
            ]
        );
        let kinds: Vec<LineKind> = shown.lines.iter().map(|line| line.kind).collect();
        assert_eq!(kinds[1..5], [LineKind::Table; 4]);
        assert_eq!((kinds[0], kinds[5]), (LineKind::Text, LineKind::Text));
        // The head is bold, and so is what is written bold in a cell.
        assert_eq!(
            styled(&shown.lines[1], |s| s.bold),
            ["Name        ", "Qty", "Price"]
        );
        assert_eq!(styled(&shown.lines[3], |s| s.bold), ["Tea"]);
        // A place in a row is a place in what was written.
        let row = &shown.lines[3];
        let tea = row.text.chars().position(|c| c == 'T').unwrap();
        assert_eq!(row.source_column(tea), lines[3].find("Tea").unwrap());
        let price = row.text.chars().position(|c| c == '3').unwrap();
        assert_eq!(row.source_column(price), lines[3].find("3.50").unwrap());

        // The row being edited is shown as it is written; the others stay.
        let editing = note(&lines, true, (3, 4), &none);
        assert_eq!(editing.lines[3].text, lines[3]);
        assert!(
            editing.lines[4]
                .text
                .starts_with("\u{2502} Coffee beans \u{2502}")
        );
        // As is all of it when nothing is rendered.
        let source = note(&lines, false, (0, 0), &none);
        assert_eq!(source.lines[1].text, lines[1]);

        // Lines that only look like rows are not a table: there has to be
        // the rule under a head; and code is code.
        let not = ["| just | pipes |", "| and | more |"];
        assert_eq!(note(&not, true, (9, 0), &none).lines[0].text, not[0]);
        let code = ["```", "| a | b |", "|---|---|", "```"];
        assert_eq!(
            note(&code, true, (9, 0), &none).lines[1].kind,
            LineKind::Code
        );
    }

    #[test]
    fn code_has_the_colours_of_its_language() {
        let lines = [
            "```python",
            "def area(r):  # of a circle",
            "    return \"\"\"text",
            "more\"\"\" + 3",
            "```",
            "```",
            "def nothing",
            "```",
        ];
        let none = |_: &Typeset| None;
        let shown = note(&lines, true, (9, 0), &none);
        let toned = |line: usize, tone: Tone| styled(&shown.lines[line], |s| s.tone == tone);
        assert_eq!(toned(1, Tone::Keyword), ["def"]);
        assert_eq!(toned(1, Tone::Call), ["area"]);
        assert_eq!(toned(1, Tone::Comment), ["# of a circle"]);
        assert_eq!(toned(2, Tone::Keyword), ["return"]);
        assert_eq!(toned(2, Tone::Code), ["\"\"\"text"]);
        // What is open at the end of a line is open on the next.
        assert_eq!(toned(3, Tone::Code), ["more\"\"\""]);
        assert_eq!(toned(3, Tone::Number), ["3"]);
        // A block that does not say what it holds is all one colour.
        assert_eq!(toned(6, Tone::Code), ["def nothing"]);
        assert!(
            shown.lines[1..4]
                .iter()
                .all(|line| line.kind == LineKind::Code)
        );

        // Starting part-way down a block comes to the same thing.
        let mut block = Block::default();
        lines[..3]
            .iter()
            .for_each(|line| skip_line(line, &mut block));
        let fourth = render_line(lines[3], &mut block, true);
        assert_eq!(styled(&fourth, |s| s.tone == Tone::Code), ["more\"\"\""]);
    }
}
