//! The colours of the window, as a vault says them.
//!
//! Two sets come with the program, `dark` and `light`. A vault adds its own
//! by keeping files in `.folio/themes`: `.folio/themes/paper.json` is the
//! theme called `paper`. Such a file says which of the two it starts from,
//! and the colours that differ:
//!
//! ```json
//! { "base": "light", "background": "#fbf7ee", "accent": "#b4541c" }
//! ```
//!
//! Nothing here knows what a colour looks like: a colour is a name and what
//! is written for it. The window is what makes pixels of them.

use std::{collections::BTreeMap, path::Path};

use folio_core::SIDECAR_DIR;

/// The themes that come with the program.
pub const BUILT_IN: &[&str] = &["dark", "light"];

/// The names of the colours a theme can set, each with what it is the
/// colour of.
pub const COLOURS: &[(&str, &str)] = &[
    ("background", "behind the note"),
    ("text", "the note's text"),
    ("dim", "what recedes: markup, line numbers, hints"),
    ("heading", "headings"),
    ("accent", "links, list markers, what is chosen"),
    ("code", "code, and text in code"),
    ("code_background", "behind code"),
    ("quote", "quotations, and what code printed"),
    ("rule", "rules, and the bar beside a quotation"),
    ("warning", "messages, and what only looks wrong"),
    ("error", "what will not run"),
    ("keyword", "in code: the words of the language"),
    ("name", "in code: values with names"),
    ("call", "in code: what is called"),
    ("number", "in code: numbers"),
    ("comment", "in code: comments"),
    ("cursor", "the cursor"),
    ("selection", "behind what is selected"),
    ("search_match", "behind what a search found"),
    ("current_line", "behind the cursor's line"),
    ("status_background", "behind the status line and the panels"),
    ("status_text", "the status line's text"),
    ("panel", "lists and menus"),
    ("panel_border", "the edges of lists and panels"),
    ("panel_selected", "behind the row that is chosen"),
    ("mode_normal", "the Normal mode's mark"),
    ("mode_insert", "the Insert mode's mark"),
    (
        "mode_visual",
        "the Visual mode's mark, and what others changed",
    ),
    ("misspelled", "under misspelled words"),
];

/// A theme: what it is called, which built-in set it starts from, and the
/// colours it says for itself, as they are written (`#rrggbb`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Colours {
    pub name: String,
    /// Whether it starts from the light set rather than the dark.
    pub light: bool,
    pub set: BTreeMap<String, String>,
}

fn folder(root: &Path) -> std::path::PathBuf {
    root.join(SIDECAR_DIR).join("themes")
}

/// The themes a vault can choose from: those that come with the program,
/// then its own, by name.
pub fn names(root: &Path) -> Vec<String> {
    let mut own: Vec<String> = std::fs::read_dir(folder(root))
        .map(|entries| entries.flatten().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let path = entry.path();
            let json = path
                .extension()
                .is_some_and(|extension| extension == "json");
            let name = path.file_stem()?.to_str()?.to_owned();
            (json && !BUILT_IN.contains(&name.as_str())).then_some(name)
        })
        .collect();
    own.sort();
    let built_in = BUILT_IN.iter().map(|name| (*name).to_owned());
    built_in.chain(own).collect()
}

/// The theme of a name. One that is not there, or cannot be read, is the
/// dark one.
pub fn load(root: &Path, name: &str) -> Colours {
    let built_in = |name: &str| Colours {
        name: name.to_owned(),
        light: name == "light",
        set: BTreeMap::new(),
    };
    if BUILT_IN.contains(&name) {
        return built_in(name);
    }
    let read = std::fs::read_to_string(folder(root).join(format!("{name}.json")));
    let parsed = read
        .ok()
        .and_then(|text| serde_json::from_str::<BTreeMap<String, String>>(&text).ok());
    let Some(mut set) = parsed else {
        return built_in("dark");
    };
    let light = set.remove("base").is_some_and(|base| base == "light");
    Colours {
        name: name.to_owned(),
        light,
        set,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vault_has_the_themes_that_come_and_its_own() {
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        assert_eq!(names(root), ["dark", "light"]);
        assert!(load(root, "light").light);
        assert_eq!(
            load(root, "dark"),
            Colours {
                name: "dark".into(),
                ..Colours::default()
            }
        );

        std::fs::create_dir_all(folder(root)).unwrap();
        std::fs::write(
            folder(root).join("paper.json"),
            r##"{ "base": "light", "background": "#fbf7ee", "accent": "#b4541c" }"##,
        )
        .unwrap();
        std::fs::write(folder(root).join("broken.json"), "not json").unwrap();
        std::fs::write(folder(root).join("notes.txt"), "not a theme").unwrap();
        assert_eq!(names(root), ["dark", "light", "broken", "paper"]);
        let paper = load(root, "paper");
        assert!(paper.light && paper.name == "paper");
        assert_eq!(
            paper.set.get("background").map(String::as_str),
            Some("#fbf7ee")
        );
        assert_eq!(paper.set.len(), 2, "what it starts from is not a colour");
        // One that cannot be read, or is not there, is the dark one.
        assert_eq!(load(root, "broken").name, "dark");
        assert_eq!(load(root, "nowhere").name, "dark");
        // Every colour that can be set says what it is the colour of.
        assert!(
            COLOURS
                .iter()
                .all(|(name, about)| !name.is_empty() && !about.is_empty())
        );
    }
}
