//! Help with what to type.
//!
//! Two kinds. While typing, a short list of what could come next: the
//! command being typed in a piece of math, the note being linked to, the
//! label being put on. And on request, a reference of how things are
//! written, in Markdown and in math, which can be searched and which puts
//! the thing chosen into the note.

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
    /// What a code block holds, after its backticks.
    Language(String),
}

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
    fn everything_in_the_reference_leaves_the_cursor_inside_it() {
        for (name, shown, insert, back) in REFERENCE {
            assert!(*back <= insert.chars().count(), "{name}");
            assert!(!shown.is_empty() && !insert.is_empty(), "{name}");
        }
        for (name, _, insert, back) in COMMANDS {
            assert!(
                insert.starts_with('\\') && *back <= insert.chars().count(),
                "{name}"
            );
        }
    }
}
