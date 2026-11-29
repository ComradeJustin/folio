//! Colour for code: which stretches of a line are words of the language,
//! which are text, numbers, comments, and the names of things being called.
//!
//! This is not a parser. Each language is described by its words, how its
//! comments are written and what encloses its text; a line is read left to
//! right with that, and the only thing carried from one line to the next is
//! whether a comment or a piece of text is still open. That is enough to
//! make code readable, and is the same work for every language.

use crate::markdown::Tone;

/// A language there is colour for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    /// One that is not known: all of it is shown alike.
    #[default]
    Other,
    Python,
    JavaScript,
    Rust,
    Go,
    /// C, and the many languages that are written much like it.
    CLike,
    Shell,
    /// JSON, TOML, YAML: names and what they are set to.
    Data,
    Lua,
    Ruby,
    Sql,
}

impl Language {
    /// The language a code block says it holds.
    pub fn named(name: &str) -> Language {
        match name.to_ascii_lowercase().trim_matches(['{', '}', '.']) {
            "python" | "py" | "python3" => Language::Python,
            "javascript" | "js" | "node" | "typescript" | "ts" | "jsx" | "tsx" => {
                Language::JavaScript
            }
            "rust" | "rs" => Language::Rust,
            "go" | "golang" => Language::Go,
            "c" | "cpp" | "c++" | "h" | "hpp" | "java" | "csharp" | "cs" | "kotlin" | "kt"
            | "swift" | "scala" | "dart" | "php" | "zig" => Language::CLike,
            "bash" | "sh" | "shell" | "zsh" | "fish" | "powershell" | "ps1" | "pwsh"
            | "console" => Language::Shell,
            "json" | "toml" | "yaml" | "yml" | "ini" => Language::Data,
            "lua" => Language::Lua,
            "ruby" | "rb" => Language::Ruby,
            "sql" | "sqlite" | "postgres" | "mysql" => Language::Sql,
            _ => Language::Other,
        }
    }

    fn syntax(self) -> Option<&'static Syntax> {
        Some(match self {
            Language::Other => return None,
            Language::Python => &PYTHON,
            Language::JavaScript => &JAVASCRIPT,
            Language::Rust => &RUST,
            Language::Go => &GO,
            Language::CLike => &C_LIKE,
            Language::Shell => &SHELL,
            Language::Data => &DATA,
            Language::Lua => &LUA,
            Language::Ruby => &RUBY,
            Language::Sql => &SQL,
        })
    }
}

/// What is still open at the end of a line, and so at the start of the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Code,
    /// A comment that runs over lines.
    Comment,
    /// Text that runs over lines: which of the language's kinds of text.
    Text(u8),
}

/// A kind of text: what opens it, what closes it, and whether it may run on
/// over the end of a line.
struct Quote {
    open: &'static str,
    close: &'static str,
    lines: bool,
}

const fn quote(open: &'static str, close: &'static str, lines: bool) -> Quote {
    Quote { open, close, lines }
}

struct Syntax {
    /// The words of the language.
    words: &'static [&'static str],
    /// Words that stand for values, and the names of what comes with the
    /// language: `true`, `None`, `String`.
    names: &'static [&'static str],
    /// What starts a comment that runs to the end of its line.
    comment: &'static [&'static str],
    /// What opens and closes a comment that may run over lines.
    block: Option<(&'static str, &'static str)>,
    /// The kinds of text, the longest opening first.
    quotes: &'static [Quote],
    /// Whether words are words whatever their capitals.
    any_case: bool,
}

const PYTHON: Syntax = Syntax {
    words: &[
        "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def",
        "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in",
        "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return", "try",
        "while", "with", "yield",
    ],
    names: &[
        "True", "False", "None", "self", "cls", "int", "float", "str", "bool", "list", "dict",
        "set", "tuple", "bytes", "object",
    ],
    comment: &["#"],
    block: None,
    quotes: &[
        quote("\"\"\"", "\"\"\"", true),
        quote("'''", "'''", true),
        quote("\"", "\"", false),
        quote("'", "'", false),
    ],
    any_case: false,
};

const JAVASCRIPT: Syntax = Syntax {
    words: &[
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "of",
        "return",
        "static",
        "super",
        "switch",
        "throw",
        "try",
        "type",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ],
    names: &[
        "true",
        "false",
        "null",
        "undefined",
        "this",
        "NaN",
        "Infinity",
        "string",
        "number",
        "boolean",
        "any",
        "unknown",
        "never",
        "Promise",
        "Array",
        "Object",
        "Map",
        "Set",
    ],
    comment: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[
        quote("`", "`", true),
        quote("\"", "\"", false),
        quote("'", "'", false),
    ],
    any_case: false,
};

const RUST: Syntax = Syntax {
    words: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
        "pub", "ref", "return", "static", "struct", "super", "trait", "type", "unsafe", "use",
        "where", "while",
    ],
    names: &[
        "true", "false", "self", "Self", "Some", "None", "Ok", "Err", "bool", "char", "str", "u8",
        "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32",
        "f64", "String", "Vec", "Option", "Result", "Box",
    ],
    comment: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[quote("\"", "\"", true)],
    any_case: false,
};

const GO: Syntax = Syntax {
    words: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
    ],
    names: &[
        "true", "false", "nil", "iota", "string", "int", "int32", "int64", "uint", "float32",
        "float64", "bool", "byte", "rune", "error", "any",
    ],
    comment: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[
        quote("`", "`", true),
        quote("\"", "\"", false),
        quote("'", "'", false),
    ],
    any_case: false,
};

const C_LIKE: Syntax = Syntax {
    words: &[
        "abstract",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "do",
        "else",
        "enum",
        "extends",
        "final",
        "finally",
        "for",
        "fun",
        "func",
        "goto",
        "if",
        "implements",
        "import",
        "in",
        "interface",
        "internal",
        "let",
        "namespace",
        "new",
        "override",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "sizeof",
        "static",
        "struct",
        "switch",
        "template",
        "throw",
        "try",
        "typedef",
        "union",
        "using",
        "val",
        "var",
        "virtual",
        "volatile",
        "while",
    ],
    names: &[
        "true", "false", "null", "nullptr", "NULL", "nil", "this", "self", "void", "int", "long",
        "short", "char", "float", "double", "bool", "boolean", "unsigned", "signed", "string",
        "String", "auto",
    ],
    comment: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[quote("\"", "\"", false), quote("'", "'", false)],
    any_case: false,
};

const SHELL: Syntax = Syntax {
    words: &[
        "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if",
        "in", "local", "return", "select", "then", "until", "while",
    ],
    names: &["true", "false"],
    comment: &["#"],
    block: None,
    quotes: &[quote("\"", "\"", true), quote("'", "'", true)],
    any_case: false,
};

const DATA: Syntax = Syntax {
    words: &[],
    names: &["true", "false", "null", "yes", "no", "on", "off"],
    comment: &["#"],
    block: None,
    quotes: &[
        quote("\"\"\"", "\"\"\"", true),
        quote("\"", "\"", false),
        quote("'", "'", false),
    ],
    any_case: false,
};

const LUA: Syntax = Syntax {
    words: &[
        "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in",
        "local", "not", "or", "repeat", "return", "then", "until", "while",
    ],
    names: &["true", "false", "nil", "self"],
    comment: &["--"],
    block: Some(("--[[", "]]")),
    quotes: &[
        quote("[[", "]]", true),
        quote("\"", "\"", false),
        quote("'", "'", false),
    ],
    any_case: false,
};

const RUBY: Syntax = Syntax {
    words: &[
        "alias", "and", "begin", "break", "case", "class", "def", "do", "else", "elsif", "end",
        "ensure", "for", "if", "in", "module", "next", "not", "or", "redo", "require", "rescue",
        "retry", "return", "then", "unless", "until", "when", "while", "yield",
    ],
    names: &["true", "false", "nil", "self"],
    comment: &["#"],
    block: None,
    quotes: &[quote("\"", "\"", false), quote("'", "'", false)],
    any_case: false,
};

const SQL: Syntax = Syntax {
    words: &[
        "add",
        "all",
        "alter",
        "and",
        "as",
        "asc",
        "begin",
        "between",
        "by",
        "case",
        "commit",
        "create",
        "delete",
        "desc",
        "distinct",
        "drop",
        "else",
        "end",
        "exists",
        "from",
        "group",
        "having",
        "in",
        "index",
        "inner",
        "insert",
        "into",
        "is",
        "join",
        "key",
        "left",
        "like",
        "limit",
        "not",
        "offset",
        "on",
        "or",
        "order",
        "outer",
        "primary",
        "references",
        "right",
        "select",
        "set",
        "table",
        "then",
        "union",
        "unique",
        "update",
        "values",
        "view",
        "when",
        "where",
        "with",
    ],
    names: &[
        "null",
        "true",
        "false",
        "integer",
        "int",
        "text",
        "varchar",
        "real",
        "boolean",
        "date",
        "timestamp",
    ],
    comment: &["--"],
    block: Some(("/*", "*/")),
    quotes: &[quote("'", "'", true), quote("\"", "\"", false)],
    any_case: true,
};

/// Whether `chars` has `wanted` at `at`.
fn has(chars: &[char], at: usize, wanted: &str) -> bool {
    let mut rest = chars[at..].iter();
    wanted.chars().all(|c| rest.next() == Some(&c))
}

/// Where `close` is found from `from` on, as the place just past it. A
/// character after a backslash is never the start of it.
fn closes(chars: &[char], from: usize, close: &str) -> Option<usize> {
    let mut at = from;
    while at < chars.len() {
        if chars[at] == '\\' {
            at += 2;
        } else if has(chars, at, close) {
            return Some(at + close.chars().count());
        } else {
            at += 1;
        }
    }
    None
}

/// What each character of a line of code is, and so what colour it gets.
/// `state` is what was open at the start of the line, and is left as what
/// is open at the end of it.
pub fn line(chars: &[char], language: Language, state: &mut State) -> Vec<Tone> {
    let count = chars.len();
    let Some(syntax) = language.syntax() else {
        return vec![Tone::Code; count];
    };
    let mut tones = vec![Tone::Text; count];
    let paint = |tones: &mut [Tone], from: usize, to: usize, tone: Tone| {
        tones[from..to.min(count)].fill(tone);
    };
    let mut at = 0;

    // What was open when the line began runs on until it is closed.
    let open = match *state {
        State::Code => None,
        State::Comment => syntax.block.map(|(_, close)| (close, Tone::Comment)),
        State::Text(kind) => syntax
            .quotes
            .get(kind as usize)
            .map(|quote| (quote.close, Tone::Code)),
    };
    if let Some((close, tone)) = open {
        let end = match tone {
            // A comment is closed by its end wherever that is.
            Tone::Comment => (0..count)
                .find(|&at| has(chars, at, close))
                .map(|at| at + close.chars().count()),
            _ => closes(chars, 0, close),
        };
        paint(&mut tones, 0, end.unwrap_or(count), tone);
        match end {
            Some(end) => {
                *state = State::Code;
                at = end;
            }
            None => return tones,
        }
    }

    let word = |c: char| c.is_alphanumeric() || c == '_';
    while at < count {
        let c = chars[at];
        if syntax.comment.iter().any(|mark| has(chars, at, mark))
            // (Lua's long comments start as its short ones do.)
            && !syntax.block.is_some_and(|(open, _)| has(chars, at, open))
        {
            paint(&mut tones, at, count, Tone::Comment);
            break;
        }
        if let Some((open, close)) = syntax.block
            && has(chars, at, open)
        {
            let from = at + open.chars().count();
            let end = (from..count)
                .find(|&at| has(chars, at, close))
                .map(|at| at + close.chars().count());
            paint(&mut tones, at, end.unwrap_or(count), Tone::Comment);
            match end {
                Some(end) => at = end,
                None => {
                    *state = State::Comment;
                    break;
                }
            }
            continue;
        }
        let quoted =
            (syntax.quotes.iter().enumerate()).find(|(_, quote)| has(chars, at, quote.open));
        if let Some((kind, quote)) = quoted {
            let from = at + quote.open.chars().count();
            let end = closes(chars, from, quote.close);
            paint(&mut tones, at, end.unwrap_or(count), Tone::Code);
            match end {
                Some(end) => at = end,
                None => {
                    if quote.lines {
                        *state = State::Text(kind as u8);
                    }
                    break;
                }
            }
            continue;
        }
        let after_word = at > 0 && word(chars[at - 1]);
        if c.is_ascii_digit() && !after_word {
            let end = (at..count)
                .find(|&at| !(word(chars[at]) || chars[at] == '.'))
                .unwrap_or(count);
            paint(&mut tones, at, end, Tone::Number);
            at = end;
            continue;
        }
        if (c.is_alphabetic() || c == '_') && !after_word {
            let end = (at..count).find(|&at| !word(chars[at])).unwrap_or(count);
            let name: String = chars[at..end].iter().collect();
            let is = |list: &[&str]| match syntax.any_case {
                true => list.iter().any(|known| known.eq_ignore_ascii_case(&name)),
                false => list.contains(&name.as_str()),
            };
            let called = chars[end..].iter().find(|c| !c.is_whitespace()) == Some(&'(');
            let tone = match () {
                () if is(syntax.words) => Tone::Keyword,
                () if is(syntax.names) => Tone::Name,
                () if called => Tone::Call,
                () => Tone::Text,
            };
            paint(&mut tones, at, end, tone);
            at = end;
            continue;
        }
        at += 1;
    }
    tones
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line, with each stretch of it that is not plain marked by what it
    /// is: `k` a word of the language, `n` a name, `c` a call, `s` text,
    /// `0` a number, `#` a comment.
    fn marked(source: &str, language: &str, state: &mut State) -> String {
        let chars: Vec<char> = source.chars().collect();
        let tones = line(&chars, Language::named(language), state);
        let marks = tones.iter().map(|tone| match tone {
            Tone::Keyword => 'k',
            Tone::Name => 'n',
            Tone::Call => 'c',
            Tone::Code => 's',
            Tone::Number => '0',
            Tone::Comment => '#',
            _ => '.',
        });
        marks.collect()
    }

    fn one(source: &str, language: &str) -> String {
        marked(source, language, &mut State::Code)
    }

    #[test]
    fn a_line_is_told_apart_into_what_it_is_made_of() {
        assert_eq!(
            one("def area(r): return 3.14 * r  # of a circle", "python"),
            "kkk.cccc.....kkkkkk.0000......#############"
        );
        assert_eq!(
            one("x = None if \"a#b\" in names else f'{n}'", "py"),
            "....nnnn.kk.sssss.kk.......kkkk..sssss"
        );
        assert_eq!(
            one("const n = items.map(x => x * 2); // twice", "js"),
            "kkkkk...........ccc..........0...########"
        );
        assert_eq!(
            one("let v: Vec<&'a str> = vec![\"a\"; 2];", "rust"),
            "kkk....nnn.....nnn.........sss..0.."
        );
        assert_eq!(
            one("SELECT name FROM notes -- all", "sql"),
            "kkkkkk......kkkk.......######"
        );
        assert_eq!(
            one("{\"n\": 12, \"ok\": true}", "json"),
            ".sss..00..ssss..nnnn."
        );
        assert_eq!(
            one("if [ -f \"$f\" ]; then echo hi; fi # ok", "bash"),
            "kk......ssss....kkkk..........kk.####"
        );
        // A word inside a longer one is not a word; nor is a digit in a name.
        assert_eq!(
            one("format = information2", "python"),
            "....................."
        );
        // A language there are no words for is shown all alike.
        assert_eq!(one("anything at all", "cobol"), "sssssssssssssss");
    }

    #[test]
    fn what_is_open_at_the_end_of_a_line_is_open_at_the_start_of_the_next() {
        let mut state = State::Code;
        assert_eq!(
            marked("x = \"\"\"first", "python", &mut state),
            "....ssssssss"
        );
        assert_eq!(state, State::Text(0));
        assert_eq!(
            marked("still text, def not a word", "python", &mut state),
            "s".repeat(26)
        );
        assert_eq!(
            marked("last\"\"\" + y", "python", &mut state),
            "sssssss...."
        );
        assert_eq!(state, State::Code);

        assert_eq!(marked("a /* one", "js", &mut state), "..######");
        assert_eq!(state, State::Comment);
        assert_eq!(
            marked("two */ let b = 1;", "js", &mut state),
            "######.kkk.....0."
        );
        assert_eq!(state, State::Code);

        // Text that may not run over a line ends with its line.
        assert_eq!(
            marked("s = 'never closed", "python", &mut state),
            "....sssssssssssss"
        );
        assert_eq!(state, State::Code);
        // An escaped quotation mark does not close the text it is in.
        assert_eq!(one("'it\\'s' + x", "js"), "sssssss....");
        // Lua's long comment, and its short one.
        assert_eq!(marked("--[[ long", "lua", &mut state), "#########");
        assert_eq!(state, State::Comment);
        assert_eq!(
            marked("]] local x -- short", "lua", &mut state),
            "##.kkkkk...########"
        );
    }
}
