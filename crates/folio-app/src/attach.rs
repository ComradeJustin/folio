//! Bringing pictures into a vault.
//!
//! A picture that is pasted, dropped on the window or produced by running
//! code is saved under `assets/` at the top of the vault and linked from the
//! note with an ordinary Markdown image, `![](../assets/name.png)`, so that
//! any other tool shows it too.

use std::{
    io,
    path::{Component, Path},
};

use folio_core::hash_bytes;

/// The folder, at the top of a vault, that pictures are saved in.
pub const ASSETS: &str = "assets";

/// Files that are pictures a note can show.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// Whether a file is a picture, by its name.
pub fn is_image(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    IMAGE_EXTENSIONS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(extension))
}

/// How to get from a note to a file, both given as paths in the vault:
/// `projects/plan.md` and `assets/a.png` give `../assets/a.png`.
pub fn relative(note: &str, target: &str) -> String {
    let folder: Vec<&str> = note.split('/').filter(|part| !part.is_empty()).collect();
    let folder = &folder[..folder.len().saturating_sub(1)];
    let to: Vec<&str> = target.split('/').filter(|part| !part.is_empty()).collect();
    let shared = folder.iter().zip(&to).take_while(|(a, b)| a == b).count();
    // Not past the file's own name, which a note in the same folder shares
    // nothing of.
    let shared = shared.min(to.len().saturating_sub(1));
    let mut parts = vec![".."; folder.len() - shared];
    parts.extend(&to[shared..]);
    parts.join("/")
}

/// The Markdown that shows the picture at `target` in a note at `note`.
pub fn image_link(note: &str, target: &str, alt: &str) -> String {
    let path = relative(note, target);
    // A path with a space in it has to be bracketed to stay one path.
    if path.contains(' ') {
        format!("![{alt}](<{path}>)")
    } else {
        format!("![{alt}]({path})")
    }
}

/// A short name for some bytes that is the same whenever they are: the same
/// picture saved twice is one file.
fn stamp(bytes: &[u8]) -> String {
    hash_bytes(bytes)[..5]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Save bytes as `assets/{prefix}-{stamp}.{extension}` and return that path.
pub fn save_asset(root: &Path, prefix: &str, extension: &str, bytes: &[u8]) -> io::Result<String> {
    let name = format!("{prefix}-{}.{extension}", stamp(bytes));
    let folder = root.join(ASSETS);
    std::fs::create_dir_all(&folder)?;
    let file = folder.join(&name);
    if !file.exists() {
        std::fs::write(file, bytes)?;
    }
    Ok(format!("{ASSETS}/{name}"))
}

/// Save pixels (four bytes each: red, green, blue, opacity) as a PNG in the
/// vault's assets, and return its path in the vault.
pub fn save_pixels(root: &Path, width: u32, height: u32, rgba: &[u8]) -> io::Result<String> {
    if width == 0 || height == 0 || rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a picture"));
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(rgba).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    save_asset(root, "pasted", "png", &bytes)
}

/// Where in the vault a file is, if it is in it.
pub fn import_path(root: &Path, file: &Path) -> Option<String> {
    let (root, file) = (root.canonicalize().ok()?, file.canonicalize().ok()?);
    let within = file.strip_prefix(root).ok()?;
    let parts: Option<Vec<&str>> = within
        .components()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    Some(parts?.join("/"))
}

/// Make a file part of the vault: one that is in it already stays where it
/// is, and any other is copied into the assets. Returns its path in the
/// vault.
pub fn import_file(root: &Path, file: &Path) -> io::Result<String> {
    if let Some(path) = import_path(root, file) {
        return Ok(path);
    }
    let bytes = std::fs::read(file)?;
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("picture");
    // A name that is safe in a link: no spaces, nothing a path would trip on.
    let safe = |c: char| {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            c
        } else {
            '-'
        }
    };
    let stem: String = stem.chars().map(safe).collect();
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    save_asset(root, stem.trim_matches('-'), &extension, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_relative_to_the_note() {
        assert_eq!(relative("note.md", "assets/a.png"), "assets/a.png");
        assert_eq!(
            relative("projects/plan.md", "assets/a.png"),
            "../assets/a.png"
        );
        assert_eq!(relative("a/b/c.md", "a/pics/x.png"), "../pics/x.png");
        assert_eq!(relative("a/b/c.md", "a/b/x.png"), "x.png");
        assert_eq!(relative("a/note.md", "a"), "../a");
        assert_eq!(
            image_link("x/n.md", "assets/a.png", ""),
            "![](../assets/a.png)"
        );
        assert_eq!(
            image_link("n.md", "my pics/a b.png", "plot"),
            "![plot](<my pics/a b.png>)"
        );
        assert!(is_image(Path::new("a/B.PNG")) && !is_image(Path::new("a/b.md")));
    }

    #[test]
    fn pictures_are_saved_once_under_assets() {
        let vault = tempfile::tempdir().unwrap();
        let pixels = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let saved = save_pixels(vault.path(), 2, 1, &pixels).unwrap();
        assert!(
            saved.starts_with("assets/pasted-") && saved.ends_with(".png"),
            "{saved}"
        );
        assert!(vault.path().join(&saved).is_file());
        assert_eq!(
            save_pixels(vault.path(), 2, 1, &pixels).unwrap(),
            saved,
            "the same picture is the same file"
        );
        assert!(save_pixels(vault.path(), 3, 1, &pixels).is_err());

        // A file from elsewhere is copied in; one already in the vault is not.
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = elsewhere.path().join("My Plot (1).PNG");
        std::fs::write(&outside, b"not really a png").unwrap();
        let imported = import_file(vault.path(), &outside).unwrap();
        assert!(
            imported.starts_with("assets/My-Plot--1-") && imported.ends_with(".png"),
            "{imported}"
        );
        assert_eq!(
            std::fs::read(vault.path().join(&imported)).unwrap(),
            b"not really a png"
        );
        assert_eq!(
            import_file(vault.path(), &vault.path().join(&saved)).unwrap(),
            saved
        );
    }
}
