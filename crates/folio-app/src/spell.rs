//! Spelling: which words of a note are not words, and what they may have
//! been meant to be.
//!
//! Only prose is checked. Code, math, links, labels and front matter are
//! left alone, and so are things that are not meant to be dictionary words:
//! names in capitals, `camelCase`, anything with a digit in it, file names
//! and addresses.
//!
//! The dictionary is English, and comes with the program. Words a user says
//! are fine are kept in the vault, in `.folio/words.txt`, one to a line.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use folio_core::SIDECAR_DIR;
use harper_core::spell::{Dictionary, FstDictionary, suggest_correct_spelling_str};

use crate::markdown::{Block, Line, LineKind, Tone, render_line, skip_line};

/// Read the dictionary into memory. The first call in a process takes a
/// moment; it is worth making it somewhere that does not keep anyone waiting.
pub fn warm_up() {
    let _ = FstDictionary::curated();
}

pub struct Speller {
    dictionary: Arc<FstDictionary>,
    /// Words the user has said are fine, in lower case.
    own: HashSet<String>,
    file: PathBuf,
    /// What has been looked up already.
    known: RefCell<HashMap<String, bool>>,
}

impl Speller {
    /// The dictionary, with the vault's own words.
    pub fn open(root: &Path) -> Speller {
        let file = root.join(SIDECAR_DIR).join("words.txt");
        let own = std::fs::read_to_string(&file).unwrap_or_default();
        Speller {
            dictionary: FstDictionary::curated(),
            own: own
                .lines()
                .map(|word| word.trim().to_lowercase())
                .filter(|word| !word.is_empty())
                .collect(),
            file,
            known: RefCell::default(),
        }
    }

    /// Whether a word is spelled as some word is.
    pub fn knows(&self, word: &str) -> bool {
        if let Some(known) = self.known.borrow().get(word) {
            return *known;
        }
        // The dictionary writes its apostrophes straight.
        let plain = word.replace('\u{2019}', "'");
        let stem = plain.strip_suffix("'s").unwrap_or(&plain);
        let known = self.own.contains(&plain.to_lowercase())
            || self.dictionary.contains_word_str(&plain)
            || self.dictionary.contains_word_str(stem);
        self.known.borrow_mut().insert(word.to_owned(), known);
        known
    }

    /// Words that `word` may have been meant to be, likeliest first.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut found = suggest_correct_spelling_str(word, 8, 2, &self.dictionary);
        // Written the way the word was: capitalised if it was.
        if word.chars().next().is_some_and(char::is_uppercase) {
            for suggestion in &mut found {
                let mut chars = suggestion.chars();
                if let Some(first) = chars.next() {
                    *suggestion = first.to_uppercase().chain(chars).collect();
                }
            }
        }
        found.dedup();
        found
    }

    /// What a misspelled word was surely meant to be, if that is clear
    /// enough to put right without asking: a word one slip of the fingers
    /// away that starts as this one does, when two letters changing places
    /// gives exactly one such word, or failing that when there is only one
    /// such word at all.
    pub fn correction(&self, word: &str) -> Option<String> {
        let typed = word.to_lowercase();
        let first = typed.chars().next()?;
        if typed.chars().count() < 3 || self.knows(word) {
            return None;
        }
        let mut near: Vec<String> = suggest_correct_spelling_str(word, 40, 2, &self.dictionary)
            .into_iter()
            .map(|found| found.to_lowercase())
            .filter(|found| found.starts_with(first) && slips(&typed, found) == 1)
            .collect();
        near.sort_unstable();
        near.dedup();
        let letters = |word: &str| {
            let mut letters: Vec<char> = word.chars().collect();
            letters.sort_unstable();
            letters
        };
        let swapped: Vec<&String> = near
            .iter()
            .filter(|found| letters(found) == letters(&typed))
            .collect();
        let meant = match (swapped.as_slice(), near.as_slice()) {
            ([only], _) => (*only).clone(),
            ([], [only]) => only.clone(),
            _ => return None,
        };
        // Written the way the word was: capitalised if it was.
        let mut chars = meant.chars();
        match (
            word.chars().next().is_some_and(char::is_uppercase),
            chars.next(),
        ) {
            (true, Some(first)) => Some(first.to_uppercase().chain(chars).collect()),
            _ => Some(meant),
        }
    }

    /// Take a word as spelled correctly from now on, in this vault.
    pub fn accept(&mut self, word: &str) -> io::Result<()> {
        let word = word.replace('\u{2019}', "'").to_lowercase();
        if self.own.insert(word) {
            let mut words: Vec<&str> = self.own.iter().map(String::as_str).collect();
            words.sort_unstable();
            std::fs::write(&self.file, words.join("\n") + "\n")?;
        }
        self.known.borrow_mut().clear();
        Ok(())
    }

    /// The misspelled words of a line as it is displayed: bytes of its text.
    pub fn misspelled(&self, line: &Line) -> Vec<Range<usize>> {
        let prose = matches!(
            line.kind,
            LineKind::Text
                | LineKind::Heading(_)
                | LineKind::ListItem
                | LineKind::Task { .. }
                | LineKind::Quote
                | LineKind::Table
        );
        if !prose {
            return Vec::new();
        }
        let mut wrong = Vec::new();
        for span in &line.spans {
            if !matches!(
                span.style.tone,
                Tone::Text | Tone::Heading | Tone::Quote | Tone::Done
            ) {
                continue;
            }
            for word in words(&line.text, span.range.clone()) {
                if !self.knows(&line.text[word.clone()]) {
                    wrong.push(word);
                }
            }
        }
        wrong
    }

    /// The first misspelled word after a position in a note (or the last
    /// before it), going round the ends: its line, and its columns in
    /// characters.
    pub fn next_misspelling(
        &self,
        lines: &[&str],
        from: (usize, usize),
        forward: bool,
    ) -> Option<(usize, Range<usize>)> {
        // Every misspelling, in order; then the one that comes after.
        let mut block = Block::default();
        let mut all = Vec::new();
        for (index, source) in lines.iter().enumerate() {
            let line = render_line(source, &mut block, false);
            for bytes in self.misspelled(&line) {
                let start = line.text[..bytes.start].chars().count();
                let end = start + line.text[bytes].chars().count();
                all.push((index, start..end));
            }
        }
        let here = |(line, columns): &(usize, Range<usize>)| (*line, columns.start);
        if forward {
            all.iter()
                .find(|found| here(found) > from)
                .or(all.first())
                .cloned()
        } else {
            all.iter()
                .rev()
                .find(|found| here(found) < from)
                .or(all.last())
                .cloned()
        }
    }

    /// The misspelled word that a column of a line is in, if it is in one,
    /// as columns in characters. `block` is where the line is in the note.
    pub fn misspelling_at(
        &self,
        source: &str,
        block: Block,
        column: usize,
    ) -> Option<Range<usize>> {
        let mut block = block;
        let line = render_line(source, &mut block, false);
        self.misspelled(&line).into_iter().find_map(|bytes| {
            let start = line.text[..bytes.start].chars().count();
            let end = start + line.text[bytes].chars().count();
            (start..=end).contains(&column).then_some(start..end)
        })
    }
}

/// How many slips of the fingers lie between two words: a letter wrong,
/// one missing, one too many, or two next to each other changed round.
fn slips(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let differ = usize::from(a[i - 1] != b[j - 1]);
            let mut least = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + differ);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = least;
        }
    }
    rows[a.len()][b.len()]
}

/// Where the block structure of a note stands at the start of a line.
pub fn block_before(lines: &[&str], line: usize) -> Block {
    let mut block = Block::default();
    lines
        .iter()
        .take(line)
        .for_each(|source| skip_line(source, &mut block));
    block
}

/// The words in a stretch of text that are worth checking, as bytes of the
/// whole text.
fn words(text: &str, within: Range<usize>) -> Vec<Range<usize>> {
    let part = |c: char| c.is_alphabetic() || matches!(c, '\'' | '\u{2019}');
    let mut found = Vec::new();
    let mut start = None;
    let stretch = &text[within.clone()];
    let ends = stretch
        .char_indices()
        .map(|(at, c)| (within.start + at, Some(c)));
    for (at, c) in ends.chain([(within.end, None)]) {
        match (start, c.is_some_and(part)) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                start = None;
                // Quotation marks are not part of the word they are round.
                let raw = &text[from..at];
                let word = raw.trim_matches(['\'', '\u{2019}']);
                let from = from + (raw.len() - raw.trim_start_matches(['\'', '\u{2019}']).len());
                if worth_checking(text, from..from + word.len()) {
                    found.push(from..from + word.len());
                }
            }
            _ => {}
        }
    }
    found
}

/// Whether a word is one a dictionary could be expected to have.
fn worth_checking(text: &str, word: Range<usize>) -> bool {
    let letters = &text[word.clone()];
    let before = text[..word.start].chars().next_back();
    let mut after = text[word.end..].chars();
    let (next, then) = (after.next(), after.next());
    let glued =
        |c: char| c.is_ascii_digit() || matches!(c, '_' | '/' | '\\' | '@' | '#' | '~' | '$' | '`');
    // "file.txt", "example.com": a full stop with no space after it.
    let dotted =
        before == Some('.') || (next == Some('.') && then.is_some_and(char::is_alphanumeric));
    letters.chars().count() > 1
        && letters.is_ascii()
        // Names in capitals, and capitals in the middle.
        && !letters.chars().skip(1).any(char::is_uppercase)
        && !before.is_some_and(glued)
        && !next.is_some_and(glued)
        && !dotted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speller() -> (tempfile::TempDir, Speller) {
        let vault = tempfile::tempdir().unwrap();
        std::fs::create_dir(vault.path().join(SIDECAR_DIR)).unwrap();
        let speller = Speller::open(vault.path());
        (vault, speller)
    }

    /// The misspelled words of a line of a note, as text.
    fn wrong(speller: &Speller, source: &str, hide: bool) -> Vec<String> {
        let mut block = block_before(&[], 0);
        render_line("x", &mut block, false);
        let line = render_line(source, &mut block, hide);
        speller
            .misspelled(&line)
            .into_iter()
            .map(|range| line.text[range].to_owned())
            .collect()
    }

    #[test]
    fn misspelled_words_are_found_in_prose() {
        let (_vault, speller) = speller();
        assert_eq!(
            wrong(&speller, "This sentance has a mistaek in it.", true),
            ["sentance", "mistaek"]
        );
        assert!(
            wrong(
                &speller,
                "Nothing wrong here, it's fine; don't worry. The cat's toy.",
                true
            )
            .is_empty()
        );
        assert!(wrong(&speller, "Capitals At The Start Are Fine", true).is_empty());
        // In a heading, a list and a quotation too, with the markup out of
        // the way or not.
        assert_eq!(wrong(&speller, "## A **bolld** claim", true), ["bolld"]);
        assert_eq!(wrong(&speller, "## A **bolld** claim", false), ["bolld"]);
        assert_eq!(wrong(&speller, "- [ ] by the dentst", true), ["dentst"]);
        assert_eq!(wrong(&speller, "> a qoute", true), ["qoute"]);
    }

    #[test]
    fn what_is_not_prose_is_left_alone() {
        let (_vault, speller) = speller();
        for source in [
            "`somecode` and $xyzzy^2$ and [[Zxqv note]] and #zxlabel",
            "see file.txt or example.com/zxpath or me@zxmail.org",
            "NASA and HTTP and camelCase and snake_case and x2 and zx9",
            "[link text](zxtarget.md) and ![](zxpic.png)",
            "a 'quoted' word and a \u{201c}curly\u{201d} one",
            "naïve café",
        ] {
            assert_eq!(
                wrong(&speller, source, true),
                Vec::<String>::new(),
                "{source}"
            );
        }
        // Code blocks and front matter are not prose at all.
        let lines = [
            "---",
            "tags: [zxqv]",
            "---",
            "```",
            "zxqv = 1",
            "```",
            "$$",
            "zxqv",
            "$$",
            "zxqv here",
        ];
        let found = speller.next_misspelling(&lines, (0, 0), true);
        assert_eq!(found, Some((9, 0..4)));
    }

    #[test]
    fn misspellings_can_be_gone_to_and_corrected() {
        let (_vault, speller) = speller();
        let lines = ["A frist line.", "", "Then a secnd and a thrid."];
        let next = |from, forward| speller.next_misspelling(&lines, from, forward);
        assert_eq!(next((0, 0), true), Some((0, 2..7)));
        assert_eq!(next((0, 2), true), Some((2, 7..12)));
        assert_eq!(next((2, 7), true), Some((2, 19..24)));
        assert_eq!(next((2, 19), true), Some((0, 2..7)), "round to the top");
        assert_eq!(next((2, 19), false), Some((2, 7..12)));
        assert_eq!(
            next((0, 2), false),
            Some((2, 19..24)),
            "round to the bottom"
        );
        assert_eq!(speller.next_misspelling(&["all fine"], (0, 0), true), None);

        // The word under the cursor, anywhere in it or at its end.
        let block = block_before(&lines, 2);
        assert_eq!(speller.misspelling_at(lines[2], block, 9), Some(7..12));
        assert_eq!(speller.misspelling_at(lines[2], block, 12), Some(7..12));
        assert_eq!(speller.misspelling_at(lines[2], block, 2), None);

        let suggestions = speller.suggest("secnd");
        assert!(
            suggestions.iter().any(|word| word == "second"),
            "{suggestions:?}"
        );
        let capital = speller.suggest("Frist");
        assert!(capital.iter().any(|word| word == "First"), "{capital:?}");
    }

    #[test]
    fn a_vault_keeps_its_own_words() {
        let (vault, mut speller) = speller();
        assert!(!speller.knows("qwertzia"));
        speller.accept("Qwertzia").unwrap();
        assert!(speller.knows("qwertzia") && speller.knows("Qwertzia"));
        assert!(wrong(&speller, "my qwertzia grows", true).is_empty());

        // Another session in the same vault knows it too.
        let again = Speller::open(vault.path());
        assert!(again.knows("qwertzia"));
        assert!(!again.knows("qwzx"));
    }

    #[test]
    fn a_slip_is_put_right_only_where_it_is_clear_what_was_meant() {
        assert_eq!(slips("the", "the"), 0);
        assert_eq!(slips("teh", "the"), 1, "two letters changed round");
        assert_eq!(slips("adress", "address"), 1);
        assert_eq!(slips("helo", "hello"), 1);
        assert_eq!(slips("cat", "dog"), 3);

        let (_vault, mut speller) = speller();
        let meant = |word: &str| speller.correction(word);
        // Letters changed round: there is one word they can have been.
        assert_eq!(meant("teh").as_deref(), Some("the"));
        assert_eq!(meant("Teh").as_deref(), Some("The"), "written as it was");
        assert_eq!(meant("recieve").as_deref(), Some("receive"));
        assert_eq!(meant("taht").as_deref(), Some("that"));
        // One letter out, and only one word it can be.
        assert_eq!(meant("mistaek").as_deref(), Some("mistake"));
        assert_eq!(meant("adress").as_deref(), Some("address"));
        // Several words it could be: left for the writer to say.
        assert_eq!(meant("thr"), None);
        assert_eq!(meant("wich"), None);
        // Nothing near it, nothing wrong with it, or too short to tell.
        assert_eq!(meant("qwertzia"), None);
        assert_eq!(meant("the"), None);
        assert_eq!(meant("te"), None);

        // A word the vault has made its own is not corrected.
        speller.accept("teh").unwrap();
        assert_eq!(speller.correction("teh"), None);
    }
}
