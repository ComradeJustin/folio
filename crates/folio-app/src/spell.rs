//! Spell check of note prose, with suggestions for misspelled words. Code,
//! math, links, labels, front matter, capitalised names, `camelCase`, words
//! with digits, file names and addresses are not checked. The English
//! dictionary comes with the program, and accepted words are in
//! `.folio/words.txt`, one for each line.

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

/// Loads the dictionary into memory. The first load in a process is slow, so
/// call it where the delay does not block the user.
pub fn warm_up() {
    let _ = FstDictionary::curated();
}

pub struct Speller {
    dictionary: Arc<FstDictionary>,
    /// Words that the user accepts, in lower case.
    own: HashSet<String>,
    file: PathBuf,
    /// Cache of earlier lookups, by word.
    known: RefCell<HashMap<String, bool>>,
}

impl Speller {
    /// Returns the speller with the dictionary and the accepted words of the
    /// vault.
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

    /// Returns true if the word is spelled correctly.
    pub fn knows(&self, word: &str) -> bool {
        if let Some(known) = self.known.borrow().get(word) {
            return *known;
        }
        // The dictionary uses straight apostrophes.
        let plain = word.replace('\u{2019}', "'");
        let stem = plain.strip_suffix("'s").unwrap_or(&plain);
        let known = self.own.contains(&plain.to_lowercase())
            || self.dictionary.contains_word_str(&plain)
            || self.dictionary.contains_word_str(stem);
        self.known.borrow_mut().insert(word.to_owned(), known);
        known
    }

    /// Returns suggestions for `word`, most likely first.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut found = suggest_correct_spelling_str(word, 8, 2, &self.dictionary);
        // Capitalise the suggestions if the word is capitalised.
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

    /// Returns the certain correction of a misspelled word, if any. The
    /// correction is one edit away, starts with the same letter, and is the
    /// only transposition match, else the only match.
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
        // Capitalise the correction if the word is capitalised.
        let mut chars = meant.chars();
        match (
            word.chars().next().is_some_and(char::is_uppercase),
            chars.next(),
        ) {
            (true, Some(first)) => Some(first.to_uppercase().chain(chars).collect()),
            _ => Some(meant),
        }
    }

    /// Accepts a word as correct in this vault, and writes it to the word file.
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

    /// Returns the byte ranges of misspelled words in the text of a displayed
    /// line.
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

    /// Returns the next misspelled word after `from`, or the previous one
    /// before it, with wraparound. Returns its line and its character columns.
    pub fn next_misspelling(
        &self,
        lines: &[&str],
        from: (usize, usize),
        forward: bool,
    ) -> Option<(usize, Range<usize>)> {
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

    /// Returns the character columns of the misspelled word at `column`, if
    /// any. `block` is the block position of the line.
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

/// Returns the edit distance between two words, with substitution, deletion,
/// insertion and adjacent transposition.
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

/// Returns the block position at the start of `line`.
pub fn block_before(lines: &[&str], line: usize) -> Block {
    let mut block = Block::default();
    lines
        .iter()
        .take(line)
        .for_each(|source| skip_line(source, &mut block));
    block
}

/// Returns the byte ranges of the words in `within` that need a check.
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
                // Quotation marks around a word are not part of it.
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

/// Returns true if the word is a candidate for a dictionary lookup.
fn worth_checking(text: &str, word: Range<usize>) -> bool {
    let letters = &text[word.clone()];
    let before = text[..word.start].chars().next_back();
    let mut after = text[word.end..].chars();
    let (next, then) = (after.next(), after.next());
    let glued =
        |c: char| c.is_ascii_digit() || matches!(c, '_' | '/' | '\\' | '@' | '#' | '~' | '$' | '`');
    // A period with no space after it marks a file name or an address, as in
    // "file.txt" or "example.com".
    let dotted =
        before == Some('.') || (next == Some('.') && then.is_some_and(char::is_alphanumeric));
    letters.chars().count() > 1
        && letters.is_ascii()
        // Skip all-capital names and words with inner capitals.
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

    /// Returns the misspelled words of `source` as strings.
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
        assert_eq!(meant("teh").as_deref(), Some("the"));
        assert_eq!(meant("Teh").as_deref(), Some("The"), "written as it was");
        assert_eq!(meant("recieve").as_deref(), Some("receive"));
        assert_eq!(meant("taht").as_deref(), Some("that"));
        assert_eq!(meant("mistaek").as_deref(), Some("mistake"));
        assert_eq!(meant("adress").as_deref(), Some("address"));
        assert_eq!(meant("thr"), None);
        assert_eq!(meant("wich"), None);
        assert_eq!(meant("qwertzia"), None);
        assert_eq!(meant("the"), None);
        assert_eq!(meant("te"), None);

        speller.accept("teh").unwrap();
        assert_eq!(speller.correction("teh"), None);
    }
}
