//! What the vault knows about each note without opening it: where it links,
//! how it is labelled, what it is called.
//!
//! One entry per note, built from its text. Links are kept as written.
//! Nothing here is saved; the index is rebuilt from the note files when a
//! vault is opened, which reads them anyway to see what changed.

use std::collections::HashMap;

use crate::{
    DocId, Hash, NotePath,
    links::{Backlink, LinkKind, Resolver, files_in_text, links_in_text},
    structure::{NoteSummary, headings, labels_in_text},
};

struct Entry {
    /// Hash of the text this entry was built from.
    hash: Hash,
    links: Vec<IndexedLink>,
    /// The files it names that are not notes, as it writes them.
    files: Vec<String>,
    labels: Vec<String>,
    title: Option<String>,
}

struct IndexedLink {
    kind: LinkKind,
    target: String,
    line: usize,
    context: String,
}

#[derive(Default)]
pub(crate) struct LinkIndex {
    entries: HashMap<DocId, Entry>,
    /// Counts the times anything in the index changed.
    changes: u64,
}

impl LinkIndex {
    /// Record a note's links, unless the text is the one already indexed.
    pub fn update(&mut self, id: DocId, hash: Hash, text: &str) {
        if self
            .entries
            .get(&id)
            .is_some_and(|entry| entry.hash == hash)
        {
            return;
        }
        let lines: Vec<&str> = text.lines().collect();
        let links = links_in_text(text)
            .into_iter()
            .map(|(line, link)| IndexedLink {
                kind: link.kind,
                target: link.target,
                line,
                context: lines
                    .get(line)
                    .map_or_else(String::new, |text| text.trim().to_owned()),
            })
            .collect();
        // A note's title is its first heading, in whichever syntax it uses.
        let title = [false, true]
            .into_iter()
            .find_map(|typst| headings(text, typst).into_iter().next())
            .map(|heading| heading.text);
        let labels = labels_in_text(text);
        let files = files_in_text(text);
        self.changes += 1;
        self.entries.insert(
            id,
            Entry {
                hash,
                links,
                files,
                labels,
                title,
            },
        );
    }

    /// The files a note names that are not notes, as it writes them.
    pub fn files(&self, id: DocId) -> &[String] {
        self.entries.get(&id).map_or(&[], |entry| &entry.files)
    }

    /// A number that is another whenever the index has changed.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// The notes with a link in them of which `asked` says yes. Each link
    /// is asked about as it is written, without its note being opened.
    pub fn with_links(&self, mut asked: impl FnMut(DocId, LinkKind, &str) -> bool) -> Vec<DocId> {
        let mut found = Vec::new();
        for (id, entry) in &self.entries {
            if (entry.links.iter()).any(|link| asked(*id, link.kind, &link.target)) {
                found.push(*id);
            }
        }
        found.sort();
        found
    }

    /// Every note with its title and labels, in the order given.
    pub fn overview(&self, notes: &[(DocId, NotePath)]) -> Vec<NoteSummary> {
        notes
            .iter()
            .map(|(id, path)| {
                let entry = self.entries.get(id);
                NoteSummary {
                    id: *id,
                    path: path.clone(),
                    title: entry.and_then(|entry| entry.title.clone()),
                    // In a Typst note a `#word` is code, not a label.
                    labels: entry
                        .filter(|_| !path.as_str().ends_with(".typ"))
                        .map_or_else(Vec::new, |entry| entry.labels.clone()),
                }
            })
            .collect()
    }

    /// True if `text` (by its hash) is what is indexed for this note.
    pub fn is_current(&self, id: DocId, hash: Hash) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|entry| entry.hash == hash)
    }

    pub fn remove(&mut self, id: DocId) {
        if self.entries.remove(&id).is_some() {
            self.changes += 1;
        }
    }

    /// Every link that resolves to `target`, given the notes that exist now.
    pub fn backlinks(&self, target: DocId, notes: &[(DocId, NotePath)]) -> Vec<Backlink> {
        let Some((_, target_path)) = notes.iter().find(|(id, _)| *id == target) else {
            return Vec::new();
        };
        let paths: Vec<NotePath> = notes.iter().map(|(_, path)| path.clone()).collect();
        let resolver = Resolver::new(&paths);

        let mut found = Vec::new();
        for (source, source_path) in notes {
            if *source == target {
                continue;
            }
            let Some(entry) = self.entries.get(source) else {
                continue;
            };
            for link in &entry.links {
                if resolver.resolve(link.kind, &link.target, source_path) == Some(target_path) {
                    found.push(Backlink {
                        doc: *source,
                        path: source_path.clone(),
                        line: link.line,
                        context: link.context.clone(),
                    });
                }
            }
        }
        found.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        found
    }
}
