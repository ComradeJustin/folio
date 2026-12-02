use std::path::{Path, PathBuf};

use folio_editor::Clipboard;

use crate::attach;

pub fn text() -> Option<String> {
    arboard::Clipboard::new()
        .ok()?
        .get_text()
        .ok()
        .filter(|s| !s.is_empty())
}

pub fn for_note(root: &Path, note: &str) -> Option<Box<dyn Clipboard>> {
    Some(Box::new(NoteClipboard {
        system: arboard::Clipboard::new().ok()?,
        root: root.to_owned(),
        note: note.to_owned(),
    }))
}

trait Source {
    fn text(&mut self) -> Option<String>;
    fn files(&mut self) -> Vec<PathBuf>;
    fn picture(&mut self) -> Option<(usize, usize, Vec<u8>)>;
    fn set_text(&mut self, text: &str);
}

impl Source for arboard::Clipboard {
    fn text(&mut self) -> Option<String> {
        self.get_text().ok().filter(|s| !s.is_empty())
    }

    fn files(&mut self) -> Vec<PathBuf> {
        self.get().file_list().unwrap_or_default()
    }

    fn picture(&mut self) -> Option<(usize, usize, Vec<u8>)> {
        let image = self.get_image().ok()?;
        Some((image.width, image.height, image.bytes.into_owned()))
    }

    fn set_text(&mut self, text: &str) {
        let _ = arboard::Clipboard::set_text(self, text.to_owned());
    }
}

struct NoteClipboard<S> {
    system: S,
    root: PathBuf,
    note: String,
}

impl<S: Source> Clipboard for NoteClipboard<S> {
    fn get(&mut self) -> Option<String> {
        self.system.text()
    }

    fn get_for_note(&mut self) -> Option<String> {
        // Copied image files first (the text with them is only their path), then text.
        let links: Vec<_> = self
            .system
            .files()
            .iter()
            .filter(|file| file.is_absolute() && attach::is_image(file) && file.is_file())
            .filter_map(|file| attach::import_file(&self.root, file).ok())
            .map(|path| attach::image_link(&self.note, &path, ""))
            .collect();
        if !links.is_empty() {
            return Some(links.join("\n"));
        }
        if let Some(text) = self.get() {
            return Some(text);
        }
        let (width, height, pixels) = self.system.picture()?;
        let (width, height) = (width.try_into().ok()?, height.try_into().ok()?);
        let path = attach::save_pixels(&self.root, width, height, &pixels).ok()?;
        Some(attach::image_link(&self.note, &path, ""))
    }

    fn set(&mut self, text: &str) {
        self.system.set_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Held {
        text: Option<String>,
        files: Vec<PathBuf>,
        picture: Option<(usize, usize, Vec<u8>)>,
    }

    impl Source for Held {
        fn text(&mut self) -> Option<String> {
            self.text.clone()
        }
        fn files(&mut self) -> Vec<PathBuf> {
            self.files.clone()
        }
        fn picture(&mut self) -> Option<(usize, usize, Vec<u8>)> {
            self.picture.clone()
        }
        fn set_text(&mut self, text: &str) {
            self.text = Some(text.to_owned());
        }
    }

    fn pasted(root: &Path, held: Held) -> Option<String> {
        let mut clipboard = NoteClipboard {
            system: held,
            root: root.to_owned(),
            note: "inbox.md".to_owned(),
        };
        clipboard.get_for_note()
    }

    fn assets(root: &Path) -> usize {
        std::fs::read_dir(root.join("assets")).map_or(0, |entries| entries.count())
    }

    fn pixel() -> Option<(usize, usize, Vec<u8>)> {
        Some((1, 1, vec![10, 20, 30, 255]))
    }

    #[test]
    fn text_is_pasted_rather_than_a_picture_of_it() {
        let vault = tempfile::tempdir().unwrap();
        let held = Held {
            text: Some("1\t2\n".into()),
            picture: pixel(),
            ..Held::default()
        };
        assert_eq!(pasted(vault.path(), held).as_deref(), Some("1\t2\n"));
        assert_eq!(assets(vault.path()), 0, "no picture was saved");
    }

    #[test]
    fn a_picture_alone_is_saved_and_linked() {
        let vault = tempfile::tempdir().unwrap();
        let held = Held {
            picture: pixel(),
            ..Held::default()
        };
        let link = pasted(vault.path(), held).unwrap();
        assert!(
            link.starts_with("![](assets/pasted-") && link.ends_with(".png)"),
            "{link}"
        );
        assert_eq!(assets(vault.path()), 1);
    }

    #[test]
    fn copied_picture_files_are_linked_rather_than_their_paths() {
        let vault = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let chart = elsewhere.path().join("chart.png");
        let notes = elsewhere.path().join("notes.txt");
        std::fs::write(&chart, b"png").unwrap();
        std::fs::write(&notes, b"text").unwrap();
        let held = Held {
            text: Some(chart.display().to_string()),
            files: vec![chart, notes.clone()],
            ..Held::default()
        };
        let link = pasted(vault.path(), held).unwrap();
        assert!(
            link.starts_with("![](assets/chart-") && !link.contains('\n'),
            "{link}"
        );

        let held = Held {
            text: Some("a path".into()),
            files: vec![notes],
            ..Held::default()
        };
        assert_eq!(pasted(vault.path(), held).as_deref(), Some("a path"));
    }

    #[test]
    fn a_picture_that_cannot_be_saved_pastes_nothing() {
        let vault = tempfile::tempdir().unwrap();
        let held = Held {
            picture: Some((2, 2, vec![0; 4])),
            ..Held::default()
        };
        assert_eq!(pasted(vault.path(), held), None);
        assert_eq!(assets(vault.path()), 0);
    }
}
