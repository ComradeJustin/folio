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

use std::ops::Range;

use folio_core::links::is_fence;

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
    /// A horizontal rule.
    Rule,
    /// Front matter: its `---` lines, its labels line, anything else in it.
    FrontFence,
    FrontLabels,
    FrontOther,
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
    /// Displayed bytes where a task's checkbox goes.
    pub checkbox: Option<Range<usize>>,
}

impl Line {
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
    front: Front,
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

/// Builds one display line: the text, its styles and its map to the source.
struct Out {
    text: String,
    spans: Vec<Span>,
    map: Vec<u32>,
    hid_something: bool,
    code: Vec<Range<usize>>,
    labels: Vec<(Range<usize>, u8)>,
    /// Whether markup is left out (the rendered view) or shown dimmed (the
    /// source view).
    hide: bool,
}

impl Out {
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
            checkbox,
        }
    }
}

/// Turn one source line into a display line, moving `block` on past it.
///
/// With `hide` set, markup is left out; without it, every character of the
/// source is shown and only styled. `first_line` says whether this is the
/// first line of the note, where front matter can begin.
pub fn render_line(source: &str, block: &mut Block, hide: bool) -> Line {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Out {
        text: String::new(),
        spans: Vec::new(),
        map: Vec::new(),
        hid_something: false,
        code: Vec::new(),
        labels: Vec::new(),
        hide,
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

    if is_fence(source) {
        block.in_fence = !block.in_fence;
        // Of an opening fence, the rendered view keeps only the language.
        let ticks = chars
            .iter()
            .position(|c| !matches!(c, '`' | '~' | ' ' | '\t'))
            .unwrap_or(chars.len());
        out.markup(&chars[..ticks], 0);
        for (index, &c) in chars.iter().enumerate().skip(ticks) {
            out.push(c, index, dim);
        }
        return out.finish(LineKind::Fence, None);
    }
    if block.in_fence {
        whole(&mut out, Style::tone(Tone::Code));
        return out.finish(LineKind::Code, None);
    }

    let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
    let rest = &chars[indent..];
    if rest.is_empty() {
        whole(&mut out, plain);
        return out.finish(LineKind::Text, None);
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
    if block.front == Front::Past && is_fence(source) {
        block.in_fence = !block.in_fence;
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
                        inline(&src[i + run..end], base + i + run, inner, out);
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
        render_line(
            source,
            &mut Block {
                front: Front::Past,
                in_fence: false,
            },
            true,
        )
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
        let mut block = Block {
            front: Front::Past,
            in_fence: false,
        };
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
}
