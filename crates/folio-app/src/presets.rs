//! Presets: notes that a new note copies, with `{{title}}`, `{{date}}` and
//! `{{time}}` filled in. Built-in presets come with the program. A vault adds
//! or replaces presets with notes in its `templates` folder, and
//! `templates/meeting.md` is the preset `meeting`.

use std::path::Path;

/// Vault folder that holds the presets of the vault.
pub const FOLDER: &str = "templates";

/// Preset for a new note when the user selects no other preset.
pub const DEFAULT: &str = "note";

/// Preset for the daily note.
pub const DAILY: &str = "daily";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub name: String,
    /// One-line description of the preset use.
    pub about: String,
    pub text: String,
    /// True if the preset is in the `templates` folder of the vault.
    pub own: bool,
}

/// Built-in presets, each as name, description and text.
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

/// Returns the description of a preset: the built-in description of that name,
/// else the first prose line of `text`.
fn about(name: &str, text: &str) -> String {
    if let Some((_, about, _)) = BUILT_IN.iter().find(|(known, ..)| *known == name) {
        return (*about).to_owned();
    }
    let mut lines = text.lines().map(str::trim);
    // Skip any front matter.
    if lines.clone().next() == Some("---") {
        lines
            .by_ref()
            .skip(1)
            .take_while(|line| !matches!(*line, "---" | "..."))
            .for_each(drop);
    }
    let prose = lines.find(|line| !line.is_empty() && !line.starts_with('#'));
    prose
        .unwrap_or("a preset of this vault")
        .chars()
        .take(60)
        .collect()
}

/// Returns all presets of a vault: vault presets first, built-in presets that
/// the vault does not replace last.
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

/// Returns the preset `name`, else the [`DEFAULT`] preset.
pub fn find(root: &Path, name: &str) -> Preset {
    let mut presets = all(root);
    let at = presets.iter().position(|preset| preset.name == name);
    let at = at
        .or_else(|| presets.iter().position(|preset| preset.name == DEFAULT))
        .unwrap_or(0);
    presets.swap_remove(at)
}

/// Returns the preset text with `{{title}}` as `title`, and `{{date}}` and
/// `{{time}}` as the current local time.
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
        for (name, _, text) in BUILT_IN {
            assert!(text.contains("{{title}}") && text.ends_with('\n'), "{name}");
        }
    }
}
