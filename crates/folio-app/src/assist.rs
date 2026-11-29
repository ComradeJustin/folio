//! Help with what to type.
//!
//! Two kinds. While typing, a short list of what could come next: the
//! command being typed in a piece of math, the note being linked to, the
//! label being put on; in a block of code, the names the note's code
//! defines, what is in the things it imports, and the words of the
//! language; in Typst, its functions. And on request, a reference of how
//! things are written, in Markdown and in math, which can be searched and
//! which puts the thing chosen into the note.

use crate::{check::Names, run};

/// Something that could be typed, offered in place of what has been.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// What is shown: the thing itself.
    pub label: String,
    /// What it is, or looks like.
    pub hint: String,
    /// What is put in the note.
    pub insert: String,
    /// How far back from the end of what was put in the cursor is left: in
    /// the first pair of braces, say, ready to fill them.
    pub back: usize,
}

impl Suggestion {
    fn new(label: &str, hint: &str, insert: &str, back: usize) -> Self {
        Suggestion {
            label: label.to_owned(),
            hint: hint.to_owned(),
            insert: insert.to_owned(),
            back,
        }
    }
}

/// What is being typed just before the cursor, as far as there is help for
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typing {
    /// A command in math: the letters after the backslash.
    Command(String),
    /// The name of a note in a `[[link`.
    Link(String),
    /// A `#label`.
    Label(String),
    /// A label in the note's header, where they are written without the
    /// `#`: what has been typed of it, and the labels the header has
    /// already.
    Tag { typed: String, already: Vec<String> },
    /// What a code block holds, after its backticks.
    Language(String),
    /// A name in a block of code: the names joined by full stops that it
    /// comes after (`np.linalg` in `np.linalg.no`), and what has been typed
    /// of the name itself.
    Code { owner: String, typed: String },
    /// A Typst function, after its `#`.
    Typst(String),
}

/// Whether a line of code, as far as it is given, ends inside a string or
/// after the start of a comment: where a name is not a name.
fn in_words(chars: &[char], language: &str) -> bool {
    let hash = run::is_python(language)
        || matches!(
            language,
            "bash"
                | "sh"
                | "shell"
                | "zsh"
                | "fish"
                | "ruby"
                | "rb"
                | "r"
                | "julia"
                | "jl"
                | "perl"
                | "pl"
                | "powershell"
                | "ps1"
                | "pwsh"
        );
    let script = matches!(language, "javascript" | "js" | "node" | "typescript" | "ts");
    let slashes = script || matches!(language, "go" | "rust" | "c" | "cpp" | "java" | "php");
    let mut quote = None;
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        match quote {
            Some(_) if c == '\\' => at += 1,
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if matches!(c, '"' | '\'') || (script && c == '`') => quote = Some(c),
            None if hash && c == '#' => return true,
            None if slashes && c == '/' && chars.get(at + 1) == Some(&'/') => return true,
            None => {}
        }
        at += 1;
    }
    quote.is_some()
}

/// What is being typed at the end of `before`, a line of code up to the
/// cursor, and the column it starts at.
pub fn typing_code(before: &str, language: &str) -> Option<(usize, Typing)> {
    let chars: Vec<char> = before.chars().collect();
    let part = |c: &char| c.is_alphanumeric() || *c == '_';
    let typed = chars.iter().rev().take_while(|c| part(c)).count();
    let start = chars.len() - typed;
    if chars.get(start).is_some_and(|c| c.is_numeric()) || in_words(&chars[..start], language) {
        return None;
    }
    let word: String = chars[start..].iter().collect();
    if start > 0 && chars[start - 1] == '.' {
        let dot = start - 1;
        let owned = chars[..dot]
            .iter()
            .rev()
            .take_while(|c| part(c) || **c == '.')
            .count();
        let owner: String = chars[dot - owned..dot].iter().collect();
        let named = owner
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_');
        return named.then_some((start, Typing::Code { owner, typed: word }));
    }
    // A letter alone could be the start of anything.
    (typed >= 2).then_some((
        start,
        Typing::Code {
            owner: String::new(),
            typed: word,
        },
    ))
}

/// A Typst function being typed at the end of `before`: a `#` and what
/// follows it, where a `#` starts one.
pub fn typing_typst(before: &str) -> Option<(usize, Typing)> {
    let chars: Vec<char> = before.chars().collect();
    let typed = chars
        .iter()
        .rev()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '.'))
        .count();
    let start = chars.len() - typed;
    let hash = start.checked_sub(1).filter(|&at| chars[at] == '#')?;
    if hash > 0 && (chars[hash - 1].is_alphanumeric() || chars[hash - 1] == '\\') {
        return None;
    }
    Some((hash, Typing::Typst(chars[start..].iter().collect())))
}

/// The names written in some code, each once, in the order they first come.
pub fn words(code: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in code.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let named = word.chars().next().is_some_and(|c| !c.is_numeric());
        if named && word.chars().count() >= 3 && !found.iter().any(|known| known == word) {
            found.push(word.to_owned());
        }
    }
    found
}

/// Names for a block of code in `language`. After a full stop, what is in
/// `owner`, as far as that is known. Otherwise what the note's Python
/// defines, the words of the language, what comes with Python, and the
/// names already written in the note's code (`written`), in that order.
pub fn code(
    language: &str,
    owner: &str,
    typed: &str,
    names: &Names,
    written: &[String],
) -> Vec<Suggestion> {
    let plain = |name: &str, hint: &str| Suggestion::new(name, hint, name, 0);
    if !owner.is_empty() {
        let Some(inside) = names.members.get(owner) else {
            return Vec::new();
        };
        // Those that start as typed, capitals and all, come before those
        // that start so but for their capitals, or only have it in them.
        let mut found = matching(inside.iter(), |name| name.as_str(), typed);
        found.sort_by_key(|name| !name.starts_with(typed));
        return found
            .into_iter()
            .filter(|name| name.as_str() != typed)
            .map(|name| plain(name, owner))
            .collect();
    }
    let python = run::is_python(language);
    let (keywords, built_in): (&[&str], &[&str]) = match language {
        _ if python => (PYTHON_KEYWORDS, PYTHON_BUILT_IN),
        "javascript" | "js" | "node" | "typescript" | "ts" => (JAVASCRIPT_KEYWORDS, &[]),
        "bash" | "sh" | "shell" | "zsh" => (SHELL_KEYWORDS, &[]),
        _ => (&[], &[]),
    };
    let defined = names
        .defined
        .iter()
        .filter(|_| python)
        .map(|(name, kind)| plain(name, kind));
    let all = defined
        .chain(keywords.iter().map(|word| plain(word, "keyword")))
        .chain(built_in.iter().map(|word| plain(word, "comes with Python")))
        .chain(written.iter().map(|word| plain(word, "in this note")));
    // Those that start as typed, capitals and all, before those that start
    // so but for their capitals; and each name only once.
    let lower = typed.to_lowercase();
    let mut found: Vec<Suggestion> = Vec::new();
    let mut loose: Vec<Suggestion> = Vec::new();
    for suggestion in all {
        let name = &suggestion.label;
        let known = |list: &[Suggestion]| list.iter().any(|other| other.label == *name);
        if name == typed || known(&found) || known(&loose) {
            continue;
        }
        if name.starts_with(typed) {
            found.push(suggestion);
        } else if name.to_lowercase().starts_with(&lower) {
            loose.push(suggestion);
        }
    }
    found.extend(loose);
    found.truncate(MOST);
    found
}

/// Typst functions that start as typed, then the rest that have it in them.
pub fn typst(typed: &str) -> Vec<Suggestion> {
    matching(TYPST.iter(), |(name, ..)| name, typed)
        .into_iter()
        .map(|(name, hint, insert, back)| Suggestion::new(&format!("#{name}"), hint, insert, *back))
        .collect()
}

const PYTHON_KEYWORDS: &[&str] = &[
    "def", "return", "import", "from", "for", "while", "if", "elif", "else", "class", "try",
    "except", "finally", "with", "lambda", "yield", "pass", "break", "continue", "raise", "assert",
    "global", "nonlocal", "True", "False", "None", "and", "not", "async", "await", "match", "case",
    "del",
];

const PYTHON_BUILT_IN: &[&str] = &[
    "print",
    "len",
    "range",
    "enumerate",
    "zip",
    "sorted",
    "reversed",
    "sum",
    "min",
    "max",
    "abs",
    "round",
    "open",
    "isinstance",
    "int",
    "float",
    "str",
    "list",
    "dict",
    "set",
    "tuple",
    "bool",
    "type",
    "input",
    "map",
    "filter",
    "any",
    "all",
    "repr",
    "format",
    "super",
    "property",
    "staticmethod",
    "classmethod",
    "getattr",
    "setattr",
    "hasattr",
    "iter",
    "next",
    "divmod",
    "pow",
    "bytes",
    "frozenset",
    "Exception",
    "ValueError",
    "TypeError",
    "KeyError",
    "IndexError",
    "RuntimeError",
    "FileNotFoundError",
    "ZeroDivisionError",
    "NotImplementedError",
    "StopIteration",
];

const JAVASCRIPT_KEYWORDS: &[&str] = &[
    "function",
    "return",
    "const",
    "let",
    "var",
    "if",
    "else",
    "for",
    "while",
    "switch",
    "case",
    "break",
    "continue",
    "class",
    "extends",
    "new",
    "this",
    "typeof",
    "instanceof",
    "import",
    "export",
    "default",
    "async",
    "await",
    "try",
    "catch",
    "finally",
    "throw",
    "null",
    "undefined",
    "true",
    "false",
    "console",
    "require",
    "document",
    "window",
    "Object",
    "Array",
    "String",
    "Number",
    "Promise",
    "JSON",
    "Math",
];

const SHELL_KEYWORDS: &[&str] = &[
    "echo", "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac",
    "function", "return", "export", "local", "read", "exit", "printf", "source", "shift",
];

/// Typst functions: the name, what it is for, what is put in, and how far
/// back the cursor is left. The common ones come first.
const TYPST: &[(&str, &str, &str, usize)] = &[
    ("set", "a rule for what follows", "#set ", 0),
    ("show", "change how something looks", "#show ", 0),
    ("let", "give a value or a function a name", "#let ", 0),
    ("image", "a picture", "#image(\"\")", 2),
    (
        "figure",
        "a picture or table with a caption",
        "#figure(image(\"\"), caption: [])",
        16,
    ),
    ("table", "a table", "#table(columns: 2, [], [])", 6),
    ("link", "a link", "#link(\"\")[]", 4),
    ("emph", "emphasis", "#emph[]", 1),
    ("strong", "strong emphasis", "#strong[]", 1),
    ("text", "text with its own settings", "#text()[]", 3),
    ("align", "left, center or right", "#align(center)[]", 1),
    (
        "footnote",
        "a note at the foot of the page",
        "#footnote[]",
        1,
    ),
    ("cite", "a source, by its key", "#cite(<>)", 2),
    (
        "bibliography",
        "the list of sources",
        "#bibliography(\"\")",
        2,
    ),
    ("heading", "a heading", "#heading[]", 1),
    ("list", "a list", "#list([], [])", 6),
    ("enum", "a numbered list", "#enum([], [])", 6),
    (
        "grid",
        "things side by side",
        "#grid(columns: 2, [], [])",
        6,
    ),
    ("box", "something kept in the line", "#box[]", 1),
    ("block", "something on its own", "#block[]", 1),
    ("rect", "a rectangle", "#rect[]", 1),
    ("circle", "a circle", "#circle[]", 1),
    ("line", "a line", "#line(length: 100%)", 0),
    ("v", "space down the page", "#v(1em)", 0),
    ("h", "space along the line", "#h(1em)", 0),
    ("pagebreak", "a new page", "#pagebreak()", 0),
    ("outline", "the table of contents", "#outline()", 0),
    ("import", "use what another file defines", "#import \"\"", 1),
    ("include", "put another file here", "#include \"\"", 1),
    ("underline", "underlined", "#underline[]", 1),
    ("strike", "struck out", "#strike[]", 1),
    ("highlight", "marked", "#highlight[]", 1),
    ("smallcaps", "small capitals", "#smallcaps[]", 1),
    ("sub", "set low", "#sub[]", 1),
    ("super", "set high", "#super[]", 1),
    ("raw", "code, as written", "#raw(\"\")", 2),
    ("quote", "a quotation", "#quote[]", 1),
    ("columns", "text in columns", "#columns(2)[]", 1),
    (
        "place",
        "something put at a place on the page",
        "#place(top + right)[]",
        1,
    ),
    ("rotate", "something turned", "#rotate(90deg)[]", 1),
    ("lorem", "filler text", "#lorem(30)", 0),
    (
        "set text",
        "the typeface and size",
        "#set text(size: 11pt)",
        0,
    ),
    (
        "set page",
        "the paper and its margins",
        "#set page(margin: 2cm)",
        0,
    ),
    (
        "set par",
        "how paragraphs are set",
        "#set par(justify: true)",
        0,
    ),
    (
        "set heading",
        "numbered headings",
        "#set heading(numbering: \"1.\")",
        0,
    ),
    (
        "datetime.today",
        "today's date",
        "#datetime.today().display()",
        0,
    ),
];

/// What is being typed at the end of `before` (a line up to the cursor), and
/// the column it starts at. `in_math` is whether the line is inside a block
/// of math; math within the line is seen here.
pub fn typing(before: &str, in_math: bool) -> Option<(usize, Typing)> {
    let chars: Vec<char> = before.chars().collect();
    let tail = |start: usize| chars[start..].iter().collect::<String>();

    // The language of a code block being opened.
    let ticks = chars.iter().take_while(|&&c| c == '`').count();
    if ticks >= 3 && chars[ticks..].iter().all(|c| c.is_alphanumeric()) {
        return Some((0, Typing::Language(tail(ticks))));
    }

    // A command: a backslash and letters, inside math. Math within a line
    // is open if an odd number of dollar signs came before.
    let letters = chars
        .iter()
        .rev()
        .take_while(|c| c.is_ascii_alphabetic())
        .count();
    let word = chars.len() - letters;
    if word > 0 && chars[word - 1] == '\\' {
        let slash = word - 1;
        let escaped = |at: usize| at > 0 && chars[at - 1] == '\\';
        let dollars = (0..slash)
            .filter(|&at| chars[at] == '$' && !escaped(at))
            .count();
        if (in_math || dollars % 2 == 1) && !escaped(slash) {
            return Some((slash, Typing::Command(tail(word))));
        }
    }

    // A link to a note: `[[` and a name, not yet closed.
    if let Some(open) = (0..chars.len().saturating_sub(1))
        .rev()
        .find(|&at| chars[at] == '[' && chars[at + 1] == '[')
    {
        let name = &chars[open + 2..];
        if !name.iter().any(|c| matches!(c, ']' | '[' | '|')) {
            return Some((open, Typing::Link(name.iter().collect())));
        }
    }

    // A label: `#` after a space or at the start, and at least one letter.
    let named = chars
        .iter()
        .rev()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
        .count();
    let name = chars.len() - named;
    if named > 0
        && name > 0
        && chars[name - 1] == '#'
        && (name == 1 || chars[name - 2].is_whitespace())
    {
        return Some((name - 1, Typing::Label(tail(name))));
    }
    None
}

/// A label being typed in a note's header: on the `tags:` line of its front
/// matter, or in the list under one. `lines` are the note's lines, `line`
/// the one being typed on, and `before` that line up to the cursor. Gives
/// the column the label starts at. The header need not be closed yet: it is
/// being written.
pub fn typing_tag(lines: &[&str], line: usize, before: &str) -> Option<(usize, Typing)> {
    let fence = |text: &str| text.trim_end() == "---";
    if line == 0 || !lines.first().is_some_and(|first| fence(first)) {
        return None;
    }
    if lines.iter().take(line).skip(1).any(|above| fence(above)) {
        return None;
    }
    // Where on a line its labels start: after the key, if it has it.
    let keyed = |text: &str| {
        let lower = text.to_ascii_lowercase();
        let keys = ["tags:", "tag:", "labels:"];
        keys.iter()
            .find(|key| lower.starts_with(**key))
            .map(|key| key.len())
    };
    let item = |text: &str| text.trim_start().starts_with('-');
    // The line the labels start on, and where on this line they do.
    let (first, from) = match keyed(before) {
        Some(from) => (line, from),
        // One of a list: every line back to the key is one too, and the
        // key's own line has nothing else on it.
        None if item(before) => {
            let mut above = line;
            let key = loop {
                above = above.checked_sub(1)?;
                let text = lines.get(above)?;
                match keyed(text) {
                    Some(from) if text[from..].trim().is_empty() => break above,
                    Some(_) => return None,
                    None if item(text) => {}
                    None => return None,
                }
            };
            (key, before.find('-')? + 1)
        }
        None => return None,
    };
    let value = &before[from..];
    // A list in brackets that has been closed has no more to come.
    if value.contains(']') {
        return None;
    }
    let between = |c: char| matches!(c, ',' | '[' | ']' | '"' | '\'' | '#') || c.is_whitespace();
    let last = value.char_indices().rev().find(|(_, c)| between(*c));
    let start = from + last.map_or(0, |(at, c)| at + c.len_utf8());
    let typed = &before[start..];
    // What the header has already: on the lines of the list so far, and on
    // the whole of this one, but for what is being typed.
    let written = lines.iter().take(line + 1).skip(first);
    let mut already: Vec<String> = Vec::new();
    for text in written {
        let labels = match keyed(text) {
            Some(from) => &text[from..],
            None => text.trim_start().trim_start_matches('-'),
        };
        already.extend(
            labels
                .split(between)
                .filter(|label| !label.is_empty())
                .map(str::to_owned),
        );
    }
    if let Some(at) = already
        .iter()
        .rposition(|label| label.starts_with(typed) && !typed.is_empty())
    {
        already.remove(at);
    }
    Some((
        before[..start].chars().count(),
        Typing::Tag {
            typed: typed.to_owned(),
            already,
        },
    ))
}

/// Labels for a note's header: those in use that it does not have yet,
/// written as the header writes them, without a `#`.
pub fn tags(typed: &str, known: &[String], already: &[String]) -> Vec<Suggestion> {
    let has = |label: &String| already.iter().any(|has| has.eq_ignore_ascii_case(label));
    let free: Vec<&String> = known.iter().filter(|label| !has(label)).collect();
    matching(free.iter().copied(), |label| label.as_str(), typed)
        .into_iter()
        .filter(|label| !label.eq_ignore_ascii_case(typed))
        .map(|label| {
            // One with a space in it is one label only inside quotes.
            let insert = match label.contains([' ', ',']) {
                true => format!("\"{label}\""),
                false => label.clone(),
            };
            Suggestion::new(label, "label", &insert, 0)
        })
        .collect()
}

/// The most suggestions offered at once.
pub const MOST: usize = 8;

/// The best of `known` for what has been typed of a name: those that start
/// with it first, then those that have it somewhere, in the order given.
fn matching<'a, T>(
    known: impl Iterator<Item = &'a T> + Clone,
    name: impl Fn(&T) -> &str,
    typed: &str,
) -> Vec<&'a T> {
    let typed = typed.to_lowercase();
    let starts = known
        .clone()
        .filter(|item| name(item).to_lowercase().starts_with(&typed));
    let holds = known.filter(|item| {
        let lower = name(item).to_lowercase();
        !lower.starts_with(&typed) && lower.contains(&typed)
    });
    starts.chain(holds).take(MOST).collect()
}

/// Commands that start as typed (capitals mattering, as they do in LaTeX),
/// then the rest that contain it.
pub fn commands(typed: &str) -> Vec<Suggestion> {
    let exact = COMMANDS.iter().filter(|(name, ..)| name.starts_with(typed));
    let loose = COMMANDS.iter().filter(|(name, ..)| {
        !name.starts_with(typed) && name.to_lowercase().contains(&typed.to_lowercase())
    });
    exact
        .chain(loose)
        .take(MOST)
        .map(|(name, hint, insert, back)| {
            Suggestion::new(&format!("\\{name}"), hint, insert, *back)
        })
        .collect()
}

/// Notes to link to: `names` are their names, with a line about each.
/// `closed` is whether the link's closing brackets are already there.
pub fn links(typed: &str, names: &[(String, String)], closed: bool) -> Vec<Suggestion> {
    let close = if closed { "" } else { "]]" };
    matching(names.iter(), |(name, _)| name.as_str(), typed)
        .into_iter()
        .map(|(name, about)| Suggestion::new(name, about, &format!("[[{name}{close}"), 0))
        .collect()
}

/// Labels that are in use.
pub fn labels(typed: &str, known: &[String]) -> Vec<Suggestion> {
    matching(known.iter(), |label| label.as_str(), typed)
        .into_iter()
        // One that is typed out in full already needs no suggesting.
        .filter(|label| !label.eq_ignore_ascii_case(typed) || known.len() > 1)
        .map(|label| Suggestion::new(&format!("#{label}"), "", &format!("#{label}"), 0))
        .collect()
}

/// What a code block can hold that something is done with.
pub fn languages(typed: &str) -> Vec<Suggestion> {
    let known: Vec<(&str, &str)> = LANGUAGES.to_vec();
    matching(known.iter(), |(name, _)| name, typed)
        .into_iter()
        .map(|(name, about)| Suggestion::new(name, about, &format!("```{name}"), 0))
        .collect()
}

const LANGUAGES: &[(&str, &str)] = &[
    ("python", "runs, and keeps what it defines"),
    ("javascript", "runs with node"),
    ("bash", "runs"),
    ("typst", "typeset in place"),
    ("powershell", "runs"),
    ("ruby", "runs"),
    ("lua", "runs"),
    ("r", "runs with Rscript"),
    ("julia", "runs"),
    ("go", "runs"),
    ("rust", "shown as code"),
    ("json", "shown as code"),
    ("text", "shown as written"),
];

/// LaTeX commands: the name, what it gives, what is put in, and how far
/// back the cursor is left. The common ones come first.
const COMMANDS: &[(&str, &str, &str, usize)] = &[
    ("frac", "a over b", "\\frac{}{}", 3),
    ("sqrt", "\u{221a} root", "\\sqrt{}", 1),
    ("sum", "\u{2211} with limits", "\\sum_{}^{}", 4),
    ("int", "\u{222b} with limits", "\\int_{}^{}", 4),
    ("prod", "\u{220f} with limits", "\\prod_{}^{}", 4),
    ("lim", "limit", "\\lim_{}", 1),
    ("infty", "\u{221e}", "\\infty", 0),
    ("partial", "\u{2202}", "\\partial", 0),
    ("nabla", "\u{2207}", "\\nabla", 0),
    ("cdot", "\u{22c5} dot", "\\cdot", 0),
    ("times", "\u{d7}", "\\times", 0),
    ("div", "\u{f7}", "\\div", 0),
    ("pm", "\u{b1}", "\\pm", 0),
    ("leq", "\u{2264}", "\\leq", 0),
    ("geq", "\u{2265}", "\\geq", 0),
    ("neq", "\u{2260}", "\\neq", 0),
    ("approx", "\u{2248}", "\\approx", 0),
    ("equiv", "\u{2261}", "\\equiv", 0),
    ("to", "\u{2192}", "\\to", 0),
    ("rightarrow", "\u{2192}", "\\rightarrow", 0),
    ("leftarrow", "\u{2190}", "\\leftarrow", 0),
    ("Rightarrow", "\u{21d2}", "\\Rightarrow", 0),
    ("Leftrightarrow", "\u{21d4}", "\\Leftrightarrow", 0),
    ("implies", "\u{27f9}", "\\implies", 0),
    ("in", "\u{2208}", "\\in", 0),
    ("notin", "\u{2209}", "\\notin", 0),
    ("subset", "\u{2282}", "\\subset", 0),
    ("subseteq", "\u{2286}", "\\subseteq", 0),
    ("cup", "\u{222a}", "\\cup", 0),
    ("cap", "\u{2229}", "\\cap", 0),
    ("forall", "\u{2200}", "\\forall", 0),
    ("exists", "\u{2203}", "\\exists", 0),
    ("alpha", "\u{3b1}", "\\alpha", 0),
    ("beta", "\u{3b2}", "\\beta", 0),
    ("gamma", "\u{3b3}", "\\gamma", 0),
    ("delta", "\u{3b4}", "\\delta", 0),
    ("epsilon", "\u{3f5}", "\\epsilon", 0),
    ("varepsilon", "\u{3b5}", "\\varepsilon", 0),
    ("theta", "\u{3b8}", "\\theta", 0),
    ("lambda", "\u{3bb}", "\\lambda", 0),
    ("mu", "\u{3bc}", "\\mu", 0),
    ("pi", "\u{3c0}", "\\pi", 0),
    ("rho", "\u{3c1}", "\\rho", 0),
    ("sigma", "\u{3c3}", "\\sigma", 0),
    ("tau", "\u{3c4}", "\\tau", 0),
    ("phi", "\u{3d5}", "\\phi", 0),
    ("varphi", "\u{3c6}", "\\varphi", 0),
    ("chi", "\u{3c7}", "\\chi", 0),
    ("psi", "\u{3c8}", "\\psi", 0),
    ("omega", "\u{3c9}", "\\omega", 0),
    ("Gamma", "\u{393}", "\\Gamma", 0),
    ("Delta", "\u{394}", "\\Delta", 0),
    ("Theta", "\u{398}", "\\Theta", 0),
    ("Lambda", "\u{39b}", "\\Lambda", 0),
    ("Sigma", "\u{3a3}", "\\Sigma", 0),
    ("Phi", "\u{3a6}", "\\Phi", 0),
    ("Psi", "\u{3a8}", "\\Psi", 0),
    ("Omega", "\u{3a9}", "\\Omega", 0),
    ("mathbb", "blackboard: \u{211d}", "\\mathbb{}", 1),
    ("mathbf", "bold", "\\mathbf{}", 1),
    ("mathrm", "upright", "\\mathrm{}", 1),
    ("mathcal", "calligraphic", "\\mathcal{}", 1),
    ("text", "words in math", "\\text{}", 1),
    ("left", "tall brackets", "\\left(  \\right)", 9),
    ("binom", "n choose k", "\\binom{}{}", 3),
    ("hat", "x\u{302}", "\\hat{}", 1),
    ("bar", "x\u{304}", "\\bar{}", 1),
    ("vec", "x\u{20d7}", "\\vec{}", 1),
    ("dot", "x\u{307}", "\\dot{}", 1),
    ("overline", "line above", "\\overline{}", 1),
    ("underbrace", "brace below", "\\underbrace{}_{}", 4),
    ("ldots", "\u{2026}", "\\ldots", 0),
    ("cdots", "\u{22ef}", "\\cdots", 0),
    ("quad", "a wide space", "\\quad", 0),
    ("sin", "sine", "\\sin", 0),
    ("cos", "cosine", "\\cos", 0),
    ("tan", "tangent", "\\tan", 0),
    ("log", "logarithm", "\\log", 0),
    ("ln", "natural logarithm", "\\ln", 0),
    ("exp", "exponential", "\\exp", 0),
    ("max", "maximum", "\\max", 0),
    ("min", "minimum", "\\min", 0),
    (
        "begin{aligned}",
        "equations lined up",
        "\\begin{aligned}\n\n\\end{aligned}",
        14,
    ),
    (
        "begin{cases}",
        "one of several",
        "\\begin{cases}\n\n\\end{cases}",
        12,
    ),
    (
        "begin{pmatrix}",
        "matrix in ( )",
        "\\begin{pmatrix}\n\n\\end{pmatrix}",
        14,
    ),
    (
        "begin{bmatrix}",
        "matrix in [ ]",
        "\\begin{bmatrix}\n\n\\end{bmatrix}",
        14,
    ),
];

/// How things are written: what it is called, what it looks like, what is
/// put in the note for it, and how far back the cursor is left.
pub const REFERENCE: &[(&str, &str, &str, usize)] = &[
    ("Heading", "# Title    ## Section    ### Smaller", "## ", 0),
    ("Bold", "**bold**", "****", 2),
    ("Italic", "*italic*", "**", 1),
    ("Struck out", "~~gone~~", "~~~~", 2),
    ("Code in a line", "`code`", "``", 1),
    (
        "Link to a note",
        "[[Note name]]  or  [[Note name|shown text]]",
        "[[]]",
        2,
    ),
    ("Link", "[shown text](https://example.com)", "[]()", 3),
    (
        "Picture",
        "![what it shows](assets/picture.png)",
        "![]()",
        1,
    ),
    ("List", "- item", "- ", 0),
    ("Numbered list", "1. item", "1. ", 0),
    ("Task", "- [ ] to do    - [x] done", "- [ ] ", 0),
    ("Quotation", "> quoted text", "> ", 0),
    ("Rule", "---  on a line of its own", "---\n", 0),
    (
        "Label",
        "#label in the text, or tags: [a, b] in front matter",
        "#",
        0,
    ),
    (
        "Front matter",
        "--- / tags: [a, b] / ---  at the very top",
        "---\ntags: []\n---\n",
        6,
    ),
    ("Code block", "```language ... ```", "```\n\n```", 4),
    (
        "Python to run",
        "```python ... ```  then Space r",
        "```python\n\n```",
        4,
    ),
    (
        "Typst block",
        "```typst ... ```  typeset in place",
        "```typst\n\n```",
        4,
    ),
    (
        "Table",
        "a Typst block with #table(columns: 2, [a], [b])",
        "```typst\n#table(columns: 2, [], [])\n```",
        12,
    ),
    ("Math in a line", "$x^2$", "$$", 1),
    (
        "Math on its own",
        "$$ ... $$  on one line or around several",
        "$$\n\n$$",
        3,
    ),
    ("Fraction", "\\frac{a}{b}", "\\frac{}{}", 3),
    ("Power and index", "x^{2}    x_{i}", "^{}", 1),
    ("Root", "\\sqrt{x}    \\sqrt[3]{x}", "\\sqrt{}", 1),
    ("Sum", "\\sum_{i=1}^{n} i", "\\sum_{}^{}", 4),
    ("Integral", "\\int_{a}^{b} f(x)\\,dx", "\\int_{}^{}", 4),
    ("Limit", "\\lim_{x \\to 0}", "\\lim_{}", 1),
    (
        "Greek letters",
        "\\alpha \\beta \\gamma \\pi \\Omega",
        "\\",
        0,
    ),
    (
        "Bold and blackboard",
        "\\mathbf{v}    \\mathbb{R}",
        "\\mathbf{}",
        1,
    ),
    ("Words in math", "\\text{if } x > 0", "\\text{}", 1),
    (
        "Matrix",
        "\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}",
        "\\begin{pmatrix}  &  \\\\  &  \\end{pmatrix}",
        27,
    ),
    (
        "Cases",
        "\\begin{cases} a & x > 0 \\\\ b & \\text{otherwise} \\end{cases}",
        "\\begin{cases}  &  \\\\  &  \\end{cases}",
        25,
    ),
    (
        "Equations lined up",
        "\\begin{aligned} a &= b \\\\ &= c \\end{aligned}",
        "\\begin{aligned}\n\n\\end{aligned}",
        14,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_being_typed_is_recognised() {
        // A command, only in math.
        assert_eq!(
            typing("so $x = \\fr", false),
            Some((8, Typing::Command("fr".into())))
        );
        assert_eq!(
            typing("\\al", true),
            Some((0, Typing::Command("al".into())))
        );
        assert_eq!(typing("$a$ and \\al", false), None, "that math is closed");
        assert_eq!(typing("a path C:\\Users", false), None);
        assert_eq!(typing("$a \\\\", true), None, "a line break, not a command");
        assert_eq!(
            typing("$x + \\", false),
            Some((5, Typing::Command(String::new())))
        );

        // A link, until it is closed or given other text to show.
        assert_eq!(
            typing("see [[Pro", false),
            Some((4, Typing::Link("Pro".into())))
        );
        assert_eq!(
            typing("see [[", false),
            Some((4, Typing::Link(String::new())))
        );
        assert_eq!(typing("see [[Plan]] and", false), None);
        assert_eq!(typing("see [[Plan|the", false), None);

        // A label, but not a heading or the middle of a word.
        assert_eq!(
            typing("about #pro", false),
            Some((6, Typing::Label("pro".into())))
        );
        assert_eq!(
            typing("#idea", false),
            Some((0, Typing::Label("idea".into())))
        );
        assert_eq!(typing("# Heading", false), None);
        assert_eq!(typing("issue#12", false), None);
        assert_eq!(typing("about #", false), None);

        // What a code block holds.
        assert_eq!(
            typing("```py", false),
            Some((0, Typing::Language("py".into())))
        );
        assert_eq!(
            typing("```", false),
            Some((0, Typing::Language(String::new())))
        );
        assert_eq!(typing("``", false), None);
        assert_eq!(typing("plain words", false), None);
    }

    #[test]
    fn a_label_in_the_header_is_recognised_without_its_hash() {
        let tag = |typed: &str, already: &[&str]| Typing::Tag {
            typed: typed.to_owned(),
            already: already.iter().map(|label| (*label).to_owned()).collect(),
        };
        let at = |text: &str, line: usize, before: &str| {
            let lines: Vec<&str> = text.lines().collect();
            typing_tag(&lines, line, before)
        };
        // On the line of the key, in brackets or without.
        let note = "---\ntags: [work, pro\n---\ntext\n";
        assert_eq!(
            at(note, 1, "tags: [work, pro"),
            Some((13, tag("pro", &["work"])))
        );
        assert_eq!(at(note, 1, "tags: [wo"), Some((7, tag("wo", &["pro"]))));
        assert_eq!(
            at("---\ntags: \n---\n", 1, "tags: "),
            Some((6, tag("", &[]))),
            "with nothing typed yet, what there is can be offered"
        );
        assert_eq!(
            at("---\nTags: a, b\n", 1, "Tags: a, b"),
            Some((9, tag("b", &["a"])))
        );
        // The header need not be closed yet.
        assert_eq!(
            at("---\nlabels: id", 1, "labels: id"),
            Some((8, tag("id", &[])))
        );
        // In a list under the key.
        let list = "---\ntitle: T\ntags:\n  - work\n  - re\n---\n";
        assert_eq!(at(list, 4, "  - re"), Some((4, tag("re", &["work"]))));
        assert_eq!(at(list, 3, "  - wo"), Some((4, tag("wo", &[]))));

        // Not once the brackets are closed, nor on another key's line or
        // list, nor outside the header, nor in a note without one.
        assert_eq!(at("---\ntags: [a] b\n---\n", 1, "tags: [a] b"), None);
        assert_eq!(at(list, 1, "title: T"), None);
        assert_eq!(at("---\nauthors:\n  - me\n---\n", 2, "  - me"), None);
        assert_eq!(at("---\ntags: [a]\n---\ntags: b\n", 3, "tags: b"), None);
        assert_eq!(at("tags: a\n", 0, "tags: a"), None);
        assert_eq!(at("text\ntags: a\n", 1, "tags: a"), None);

        // Those in use that the header does not have, as it writes them.
        let known = ["work", "reading", "two words", "Project"].map(str::to_owned);
        let offered = |typed: &str, already: &[&str]| -> Vec<String> {
            let already: Vec<String> = already.iter().map(|label| (*label).to_owned()).collect();
            let found = tags(typed, &known, &already);
            found.into_iter().map(|found| found.insert).collect()
        };
        assert_eq!(
            offered("", &["work"]),
            ["reading", "\"two words\"", "Project"]
        );
        assert_eq!(offered("pro", &[]), ["Project"]);
        assert_eq!(offered("w", &[]), ["work", "\"two words\""]);
        assert!(offered("work", &[]).is_empty(), "typed out in full already");
        assert!(offered("zz", &[]).is_empty());
    }

    #[test]
    fn suggestions_fit_what_was_typed() {
        let found = commands("fr");
        assert_eq!(
            (
                found[0].label.as_str(),
                found[0].insert.as_str(),
                found[0].back
            ),
            ("\\frac", "\\frac{}{}", 3)
        );
        assert_eq!(
            commands("").len(),
            MOST,
            "the common ones, with nothing typed yet"
        );
        // Capitals matter where both exist.
        assert_eq!(commands("Om")[0].label, "\\Omega");
        assert_eq!(commands("om")[0].label, "\\omega");
        assert!(commands("zzz").is_empty());

        let notes = [
            ("Plan".to_owned(), "work".to_owned()),
            ("Project ideas".to_owned(), String::new()),
        ];
        let found = links("p", &notes, false);
        assert_eq!(
            found.iter().map(|s| s.insert.as_str()).collect::<Vec<_>>(),
            ["[[Plan]]", "[[Project ideas]]"]
        );
        assert_eq!(links("idea", &notes, true)[0].insert, "[[Project ideas");

        let known = [
            "project".to_owned(),
            "reading".to_owned(),
            "prose".to_owned(),
        ];
        let found = labels("pro", &known);
        assert_eq!(
            found.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            ["#project", "#prose"]
        );

        assert_eq!(languages("py")[0].insert, "```python");
    }

    #[test]
    fn names_in_code_are_recognised() {
        let code = |owner: &str, typed: &str| Typing::Code {
            owner: owner.into(),
            typed: typed.into(),
        };
        assert_eq!(typing_code("    pri", "python"), Some((4, code("", "pri"))));
        assert_eq!(
            typing_code("x = np.lin", "python"),
            Some((7, code("np", "lin")))
        );
        assert_eq!(
            typing_code("np.linalg.", "python"),
            Some((10, code("np.linalg", "")))
        );
        // One letter is not enough to go on; nor is a number a name.
        assert_eq!(typing_code("x", "python"), None);
        assert_eq!(typing_code("x = 12", "python"), None);
        assert_eq!(typing_code("x = 1.5", "python"), None);
        // Not in a string, nor in a comment.
        assert_eq!(typing_code("print(\"hello wor", "python"), None);
        assert_eq!(typing_code("x = 1  # then pri", "python"), None);
        assert_eq!(typing_code("let s = 'it\\'s don", "js"), None);
        assert_eq!(typing_code("let a = 1; // retu", "js"), None);
        assert_eq!(
            typing_code("print(\"a\", val", "python"),
            Some((11, code("", "val")))
        );
        // A `#` is not a comment everywhere.
        assert_eq!(typing_code("a #pri", "js"), Some((3, code("", "pri"))));

        assert_eq!(
            typing_typst("see #fig"),
            Some((4, Typing::Typst("fig".into())))
        );
        assert_eq!(typing_typst("#"), Some((0, Typing::Typst(String::new()))));
        assert_eq!(typing_typst("#set tex"), None, "past the function's name");
        assert_eq!(typing_typst("issue#1"), None);
        assert_eq!(typing_typst("no hash"), None);

        assert_eq!(
            words("total = add(total, x1)\nprint(total, 42)"),
            ["total", "add", "print"]
        );
    }

    #[test]
    fn code_is_suggested_from_what_is_known() {
        let mut names = Names {
            defined: vec![
                ("prices".to_owned(), "variable".to_owned()),
                ("price_of".to_owned(), "function(item)".to_owned()),
            ],
            ..Names::default()
        };
        names.members.insert(
            "np".to_owned(),
            vec![
                "array".to_owned(),
                "linspace".to_owned(),
                "logspace".to_owned(),
            ],
        );
        let written = ["printer".to_owned(), "prices".to_owned()];
        let labels = |found: &[Suggestion]| -> Vec<String> {
            found.iter().map(|s| s.label.clone()).collect()
        };

        // What the note defines first, then what comes with the language,
        // then what is written elsewhere; nothing twice.
        let found = code("python", "", "pri", &names, &written);
        assert_eq!(labels(&found), ["prices", "price_of", "print", "printer"]);
        assert_eq!(found[1].hint, "function(item)");
        assert_eq!((found[0].insert.as_str(), found[0].back), ("prices", 0));
        // What is typed out already needs no suggesting.
        assert_eq!(
            labels(&code("python", "", "print", &names, &written)),
            ["printer"]
        );
        assert!(code("python", "", "zzz", &names, &written).is_empty());
        // Capitals as typed come first.
        assert_eq!(labels(&code("python", "", "Tr", &names, &[]))[0], "True");
        assert_eq!(
            labels(&code("python", "", "tr", &names, &[]))[..2],
            ["try", "True"]
        );

        // After a full stop, what is in the thing before it.
        assert_eq!(
            labels(&code("python", "np", "", &names, &written)),
            ["array", "linspace", "logspace"]
        );
        assert_eq!(
            labels(&code("python", "np", "space", &names, &written)),
            ["linspace", "logspace"]
        );
        let mut os = Names::default();
        let inside = ["PathLike", "pardir", "path", "spawnl"].map(str::to_owned);
        os.members.insert("os".to_owned(), inside.to_vec());
        assert_eq!(
            labels(&code("python", "os", "pa", &os, &[])),
            ["pardir", "path", "PathLike", "spawnl"],
            "as typed first, then but for capitals, then anywhere in the name"
        );
        assert!(code("python", "unknown", "", &names, &written).is_empty());

        // Another language has its own words, and no Python.
        assert_eq!(labels(&code("js", "", "fun", &names, &[])), ["function"]);
        assert_eq!(
            labels(&code("lua", "", "pri", &names, &written)),
            ["printer", "prices"]
        );

        let found = typst("fig");
        assert_eq!((found[0].label.as_str(), found[0].back), ("#figure", 16));
        assert_eq!(typst("").len(), MOST);
    }

    #[test]
    fn everything_in_the_reference_leaves_the_cursor_inside_it() {
        for (name, shown, insert, back) in REFERENCE {
            assert!(*back <= insert.chars().count(), "{name}");
            assert!(!shown.is_empty() && !insert.is_empty(), "{name}");
        }
        for (name, _, insert, back) in TYPST {
            assert!(
                insert.starts_with('#') && *back <= insert.chars().count(),
                "{name}"
            );
        }
        for (name, _, insert, back) in COMMANDS {
            assert!(
                insert.starts_with('\\') && *back <= insert.chars().count(),
                "{name}"
            );
        }
    }
}
