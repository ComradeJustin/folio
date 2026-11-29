//! What a new note starts with.
//!
//! A preset is a note to copy: its labels, its headings, whatever a kind of
//! note always begins with. `{{title}}`, `{{date}}` and `{{time}}` in it are
//! filled in when it is used.
//!
//! A few come with the program. A vault adds its own, or replaces those, by
//! keeping notes in a `templates` folder: `templates/meeting.md` is the
//! preset called `meeting`. They are ordinary notes, edited like any other.

use std::path::Path;

/// The folder of a vault that its own presets are kept in.
pub const FOLDER: &str = "templates";

/// The preset that notes start from when no other is chosen.
pub const DEFAULT: &str = "note";

/// The preset for the note of a day.
pub const DAILY: &str = "daily";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub name: String,
    /// A line saying what it is for.
    pub about: String,
    pub text: String,
    /// Whether it is one of the vault's own, in its `templates` folder.
    pub own: bool,
}

/// The presets that come with the program: name, what for, and text.
const BUILT_IN: &[(&str, &str, &str)] = &[
    (
        DEFAULT,
        "a title, and a place for labels",
        "---\ntags: []\n---\n# {{title}}\n\n",
    ),
    (
        "meeting",
        "who, notes and things to do",
        "---\ntags: [meeting]\n---\n# {{title}}\n\n{{date}}\n\n## Who\n\n- \n\n## Notes\n\n\n## To do\n\n- [ ] \n",
    ),
    (
        "project",
        "a goal, next steps and a log",
        "---\ntags: [project]\n---\n# {{title}}\n\n## Goal\n\n\n## Next\n\n- [ ] \n\n## Log\n\n- {{date}}: started\n",
    ),
    (
        "reading",
        "notes on something read",
        "---\ntags: [reading]\n---\n# {{title}}\n\nBy \n\n## In short\n\n\n## Notes\n\n- \n",
    ),
    (
        "lab",
        "a notebook with code to run",
        "---\ntags: [lab]\n---\n# {{title}}\n\n```python\n\n```\n",
    ),
    (
        DAILY,
        "the note of a day",
        "---\ntags: [daily]\n---\n# {{title}}\n\n",
    ),
    ("plain", "only a title", "# {{title}}\n\n"),
];

/// What a preset's text says it is for: its first line of prose, if a
/// built-in of the same name does not say.
fn about(name: &str, text: &str) -> String {
    if let Some((_, about, _)) = BUILT_IN.iter().find(|(known, ..)| *known == name) {
        return (*about).to_owned();
    }
    let mut lines = text.lines().map(str::trim);
    // Past any front matter.
    if lines.clone().next() == Some("---") {
        lines
            .by_ref()
            .skip(1)
            .take_while(|line| !matches!(*line, "---" | "..."))
            .for_each(drop);
    }
    let prose = lines.find(|line| !line.is_empty() && !line.starts_with('#'));
    prose
        .unwrap_or("one of this vault's own")
        .chars()
        .take(60)
        .collect()
}

/// Every preset a vault has: its own first, then those that come with the
/// program and that it has not replaced.
pub fn all(root: &Path) -> Vec<Preset> {
    let mut own: Vec<Preset> = std::fs::read_dir(root.join(FOLDER))
        .map(|entries| entries.flatten().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_stem()?.to_str()?.to_owned();
            let markdown = path.extension().is_some_and(|extension| extension == "md");
            let text = std::fs::read_to_string(&path).ok().filter(|_| markdown)?;
            Some(Preset {
                about: about(&name, &text),
                name,
                text,
                own: true,
            })
        })
        .collect();
    own.sort_by(|a, b| a.name.cmp(&b.name));
    let built_in = BUILT_IN
        .iter()
        .filter(|(name, ..)| !own.iter().any(|preset| preset.name == *name));
    let built_in: Vec<Preset> = built_in
        .map(|(name, about, text)| Preset {
            name: (*name).to_owned(),
            about: (*about).to_owned(),
            text: (*text).to_owned(),
            own: false,
        })
        .collect();
    own.into_iter().chain(built_in).collect()
}

/// The preset of a name, or the usual one if there is none of that name.
pub fn find(root: &Path, name: &str) -> Preset {
    let mut presets = all(root);
    let at = presets.iter().position(|preset| preset.name == name);
    let at = at
        .or_else(|| presets.iter().position(|preset| preset.name == DEFAULT))
        .unwrap_or(0);
    presets.swap_remove(at)
}

/// A preset's text for a note called `title`, now.
pub fn fill(text: &str, title: &str) -> String {
    let now = chrono::Local::now();
    text.replace("{{title}}", title)
        .replace("{{date}}", &now.format("%Y-%m-%d").to_string())
        .replace("{{time}}", &now.format("%H:%M").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vault_has_the_presets_that_come_and_its_own() {
        let vault = tempfile::tempdir().unwrap();
        let names = |root: &Path| {
            all(root)
                .into_iter()
                .map(|preset| preset.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(vault.path()),
            [
                "note", "meeting", "project", "reading", "lab", "daily", "plain"
            ]
        );
        assert!(
            all(vault.path())
                .iter()
                .all(|preset| !preset.own && !preset.about.is_empty())
        );

        // Its own come first, and replace those of the same name.
        std::fs::create_dir(vault.path().join(FOLDER)).unwrap();
        std::fs::write(
            vault.path().join("templates/meeting.md"),
            "---\ntags: [team]\n---\n# {{title}}\n",
        )
        .unwrap();
        std::fs::write(
            vault.path().join("templates/recipe.md"),
            "# {{title}}\n\nServes four.\n\n## Method\n",
        )
        .unwrap();
        std::fs::write(vault.path().join("templates/notes.txt"), "not a preset").unwrap();
        assert_eq!(
            names(vault.path()),
            [
                "meeting", "recipe", "note", "project", "reading", "lab", "daily", "plain"
            ]
        );
        let recipe = find(vault.path(), "recipe");
        assert!(recipe.own);
        assert_eq!(recipe.about, "Serves four.");
        assert!(find(vault.path(), "meeting").text.contains("[team]"));

        // One that is not there is the usual one.
        assert_eq!(find(vault.path(), "no such").name, DEFAULT);
    }

    #[test]
    fn a_preset_is_filled_in_for_the_note() {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let text = fill(
            "# {{title}}\n\n{{date}} at {{time}}, about {{title}}.\n",
            "Budget",
        );
        assert!(text.starts_with(&format!("# Budget\n\n{today} at ")));
        assert!(text.ends_with(", about Budget.\n"));
        assert!(!text.contains("{{"));
        // Every one that comes with the program has a title and ends a line.
        for (name, _, text) in BUILT_IN {
            assert!(text.contains("{{title}}") && text.ends_with('\n'), "{name}");
        }
    }
}
