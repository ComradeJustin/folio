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

struct NoteClipboard {
    system: arboard::Clipboard,
    root: PathBuf,
    note: String,
}

impl Clipboard for NoteClipboard {
    fn get(&mut self) -> Option<String> {
        self.system.get_text().ok().filter(|s| !s.is_empty())
    }

    fn get_for_note(&mut self) -> Option<String> {
        if let Ok(image) = self.system.get_image() {
            let width = image.width.try_into().ok()?;
            let height = image.height.try_into().ok()?;
            let path = attach::save_pixels(&self.root, width, height, &image.bytes).ok()?;
            return Some(attach::image_link(&self.note, &path, ""));
        }
        if let Ok(files) = self.system.get().file_list() {
            let links: Vec<_> = files
                .iter()
                .filter(|file| file.is_absolute() && attach::is_image(file) && file.is_file())
                .filter_map(|file| attach::import_file(&self.root, file).ok())
                .map(|path| attach::image_link(&self.note, &path, ""))
                .collect();
            if !links.is_empty() {
                return Some(links.join("\n"));
            }
        }
        self.get()
    }

    fn set(&mut self, text: &str) {
        let _ = self.system.set_text(text.to_owned());
    }
}
