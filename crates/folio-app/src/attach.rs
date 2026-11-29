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
    save_in(root, ASSETS, prefix, extension, bytes)
}

/// Save bytes in a folder of the vault, as `{prefix}-{stamp}.{extension}`,
/// and return the path of the file in the vault.
pub fn save_in(
    root: &Path,
    folder: &str,
    prefix: &str,
    extension: &str,
    bytes: &[u8],
) -> io::Result<String> {
    let name = format!("{prefix}-{}.{extension}", stamp(bytes));
    let mut directory = root.to_path_buf();
    directory.extend(folder.split('/'));
    std::fs::create_dir_all(&directory)?;
    let file = directory.join(&name);
    if !file.exists() {
        std::fs::write(file, bytes)?;
    }
    Ok(format!("{folder}/{name}"))
}

/// Where in the vault a path written in a note leads: `../assets/a.png`
/// written in `projects/plan.md` is `assets/a.png`. Nothing if it leads out
/// of the vault, or is not the path of a file at all (an address, say).
pub fn resolve(note: &str, written: &str) -> Option<String> {
    let elsewhere = written.is_empty()
        || written.contains("://")
        || written.starts_with(['/', '\\', '#'])
        || written.starts_with("data:")
        || written.chars().nth(1) == Some(':');
    if elsewhere {
        return None;
    }
    let mut parts: Vec<&str> = note.split('/').filter(|part| !part.is_empty()).collect();
    parts.pop();
    for part in written.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The changes to a note's text that keep its pictures in view when the
/// note moves from `from` to `to`: each a stretch of the text, in
/// characters, and what to put in its place. `moved` says where a file the
/// note shows has gone, if that is moving as well.
///
/// The last change in the text comes first, so that making them in the
/// order given leaves the places of those still to be made as they were.
pub fn relinks(
    text: &str,
    from: &str,
    to: &str,
    moved: &dyn Fn(&str) -> Option<String>,
) -> Vec<(usize, usize, String)> {
    let mut changes = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut line_start = 0;
    for line in text.split('\n') {
        let chars: Vec<char> = line.chars().collect();
        let count = chars.len();
        let here = line_start;
        line_start += count + 1;

        // What is written in a block of code is not a picture.
        let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
        let mark = chars
            .get(indent)
            .copied()
            .filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |mark| {
            chars[indent..].iter().take_while(|&&c| c == mark).count()
        });
        match fence {
            Some((open, length)) => {
                let closes = mark == Some(open)
                    && run >= length
                    && chars[indent + run..].iter().all(|c| c.is_whitespace());
                if closes {
                    fence = None;
                }
                continue;
            }
            None if run >= 3 => {
                fence = mark.map(|mark| (mark, run));
                continue;
            }
            None => {}
        }

        let mut at = 0;
        while at + 1 < count {
            if chars[at] != '!' || chars[at + 1] != '[' {
                at += 1;
                continue;
            }
            let Some(alt_end) = (at + 2..count).find(|&j| matches!(chars[j], ']' | '[')) else {
                break;
            };
            if chars[alt_end] != ']' || chars.get(alt_end + 1) != Some(&'(') {
                at = alt_end;
                continue;
            }
            let Some(close) = (alt_end + 2..count).find(|&j| chars[j] == ')') else {
                break;
            };
            // The path: in angle brackets, or as far as the first space.
            let mut start = alt_end + 2;
            while start < close && chars[start].is_whitespace() {
                start += 1;
            }
            let (path, end) = if chars.get(start) == Some(&'<') {
                let end = (start + 1..close)
                    .find(|&j| chars[j] == '>')
                    .unwrap_or(close);
                (start + 1..end, (end + 1).min(close))
            } else {
                let end = (start..close)
                    .find(|&j| chars[j].is_whitespace())
                    .unwrap_or(close);
                (start..end, end)
            };
            let written: String = chars[path].iter().collect();
            let written = written.replace("%20", " ");
            at = close + 1;
            let Some(target) = resolve(from, &written) else {
                continue;
            };
            let target = moved(&target).unwrap_or(target);
            // Left as written if that still leads to the file.
            if resolve(to, &written).as_deref() == Some(target.as_str()) {
                continue;
            }
            let link = relative(to, &target);
            let link = if link.contains(' ') {
                format!("<{link}>")
            } else {
                link
            };
            changes.push((here + start, here + end, link));
        }
    }
    changes.reverse();
    changes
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
    fn paths_written_in_a_note_lead_somewhere_in_the_vault() {
        assert_eq!(
            resolve("projects/plan.md", "../assets/a.png").as_deref(),
            Some("assets/a.png")
        );
        assert_eq!(
            resolve("n.md", "./pics/a.png").as_deref(),
            Some("pics/a.png")
        );
        assert_eq!(resolve("a/b/n.md", "x.png").as_deref(), Some("a/b/x.png"));
        // Out of the vault, or not a file of it.
        assert_eq!(resolve("n.md", "../a.png"), None);
        assert_eq!(resolve("n.md", "https://example.com/a.png"), None);
        assert_eq!(resolve("n.md", "/etc/a.png"), None);
        assert_eq!(resolve("n.md", "C:/a.png"), None);
        assert_eq!(resolve("n.md", ""), None);
    }

    #[test]
    fn a_note_that_moves_keeps_its_pictures_in_view() {
        let nowhere = |_: &str| None;
        let apply = |text: &str, changes: Vec<(usize, usize, String)>| {
            let mut chars: Vec<char> = text.chars().collect();
            for (start, end, with) in changes {
                chars.splice(start..end, with.chars());
            }
            chars.into_iter().collect::<String>()
        };
        let text = "# Plan\n\n![a](assets/a.png) and ![b](<my pics/b c.png> \"title\")\n\
                    ```\n![not](assets/code.png)\n```\n\
                    ![web](https://example.com/x.png)\n![near](near.png)\n";

        // Deeper into the vault: everything is further away, except what is
        // not a file of the vault.
        let changes = relinks(text, "plan.md", "projects/2026/plan.md", &nowhere);
        assert_eq!(changes.len(), 3);
        assert_eq!(
            apply(text, changes),
            "# Plan\n\n![a](../../assets/a.png) and ![b](<../../my pics/b c.png> \"title\")\n\
             ```\n![not](assets/code.png)\n```\n\
             ![web](https://example.com/x.png)\n![near](../../near.png)\n"
        );

        // A note that is only renamed where it is has nothing to change.
        assert!(relinks(text, "plan.md", "the-plan.md", &nowhere).is_empty());

        // A folder that moves takes its pictures along: a note in it goes on
        // writing them the same way, and a note outside it follows them.
        let inside = "![x](pics/x.png)\n![up](../assets/y.png)\n";
        let with_folder = |path: &str| crate::folders::moved(path, "old", "new/place");
        assert_eq!(
            apply(
                inside,
                relinks(inside, "old/n.md", "new/place/n.md", &with_folder)
            ),
            "![x](pics/x.png)\n![up](../../assets/y.png)\n"
        );
        let outside = "![x](old/pics/x.png)\n";
        assert_eq!(
            apply(outside, relinks(outside, "top.md", "top.md", &with_folder)),
            "![x](new/place/pics/x.png)\n"
        );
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
