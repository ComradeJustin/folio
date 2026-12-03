//! Index of the links, labels and title of each note, built from the note text.
//! Links stay as written. The index is not saved: the vault rebuilds it from
//! the note files when it opens. The main type is `LinkIndex`.

use std::collections::HashMap;

use crate::{
    DocId, Hash, NotePath,
    links::{Backlink, LinkKind, Resolver, files_in_text, links_in_text},
    structure::{NoteSummary, headings, labels_in_text},
};

struct Entry {
    /// Hash of the text that the entry comes from.
    hash: Hash,
    links: Vec<IndexedLink>,
    /// Non-note files that the note names, as written in the note.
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
    /// Change counter, incremented on each change to the index.
    changes: u64,
}

impl LinkIndex {
    /// Records the links of a note, unless the index already holds this text.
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
        // The title is the first heading, in Markdown syntax first, else in
        // Typst syntax.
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

    /// Returns the non-note files that a note names, as written in the note.
    pub fn files(&self, id: DocId) -> &[String] {
        self.entries.get(&id).map_or(&[], |entry| &entry.files)
    }

    /// Returns a number that changes on each change to the index.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Returns the notes with a link for which `asked` returns true. The index
    /// passes each link as written and does not open the note.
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

    pub fn summary(&self, id: DocId, path: &NotePath, label: Option<&str>) -> Option<NoteSummary> {
        let entry = self.entries.get(&id);
        // In a Typst note, a `#word` is code, not a label.
        let labels = entry
            .filter(|_| !path.as_str().ends_with(".typ"))
            .map_or(&[][..], |entry| entry.labels.as_slice());
        if label.is_some_and(|wanted| !labels.iter().any(|s| s.eq_ignore_ascii_case(wanted))) {
            return None;
        }
        Some(NoteSummary {
            id,
            path: path.clone(),
            title: entry.and_then(|entry| entry.title.clone()),
            labels: labels.to_vec(),
        })
    }

    /// Returns true if the index holds the text with this hash for the note.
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

    /// Returns each link that resolves to `target` among the notes in `notes`.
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
