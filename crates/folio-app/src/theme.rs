//! The colours of the window, as a vault says them.
//!
//! A number of sets come with the program: `dark` and `light`, which are
//! folio's own, and the ones programmers know by name (Gruvbox, Solarized,
//! Nord and the rest). A vault adds its own by keeping files in
//! `.folio/themes`: `.folio/themes/paper.json` is the theme called `paper`.
//! Such a file says which of those that come it starts from, and the colours
//! that differ:
//!
//! ```json
//! { "base": "light", "background": "#fbf7ee", "accent": "#b4541c" }
//! ```
//!
//! Nothing here knows what a colour looks like: a colour is a name and what
//! is written for it. The window is what makes pixels of them.

use std::{collections::BTreeMap, path::Path};

use folio_core::SIDECAR_DIR;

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

/// A theme that comes with the program.
pub struct Preset {
    /// What it is called in the settings file, and by a theme that starts
    /// from it.
    pub name: &'static str,
    /// What it is called on screen.
    pub label: &'static str,
    /// Whether it is dark text on a light ground.
    pub light: bool,
    /// Its colours, each as it is written. `dark` and `light` have none
    /// here: theirs are the ones the window starts from.
    pub colours: &'static [(&'static str, &'static str)],
}

macro_rules! preset {
    ($name:literal, $label:literal, light: $light:literal, { $($key:ident: $value:literal),* $(,)? }) => {
        Preset {
            name: $name,
            label: $label,
            light: $light,
            colours: &[$((stringify!($key), $value)),*],
        }
    };
}

/// The themes that come with the program, in the order they are listed.
pub const PRESETS: &[Preset] = &[
    preset!("dark", "Dark", light: false, {}),
    preset!("light", "Light", light: true, {}),
    preset!("gruvbox-dark", "Gruvbox Dark", light: false, {
        background: "#282828", text: "#ebdbb2", dim: "#928374", heading: "#fabd2f",
        accent: "#83a598", code: "#b8bb26", code_background: "#32302f", quote: "#a89984",
        rule: "#504945", warning: "#fe8019", error: "#fb4934", keyword: "#fb4934",
        name: "#83a598", call: "#8ec07c", number: "#d3869b", comment: "#928374",
        cursor: "#665c54", selection: "#504945", search_match: "#6b5a1e",
        current_line: "#2f2d2c", status_background: "#32302f", status_text: "#a89984",
        panel: "#3c3836", panel_border: "#665c54", panel_selected: "#504945",
        mode_normal: "#83a598", mode_insert: "#b8bb26", mode_visual: "#d3869b",
        misspelled: "#fb4934",
    }),
    preset!("gruvbox-light", "Gruvbox Light", light: true, {
        background: "#fbf1c7", text: "#3c3836", dim: "#928374", heading: "#b57614",
        accent: "#076678", code: "#79740e", code_background: "#f2e5bc", quote: "#7c6f64",
        rule: "#d5c4a1", warning: "#af3a03", error: "#9d0006", keyword: "#9d0006",
        name: "#076678", call: "#427b58", number: "#8f3f71", comment: "#928374",
        cursor: "#bdae93", selection: "#d5c4a1", search_match: "#f4d77a",
        current_line: "#f4e8be", status_background: "#ebdbb2", status_text: "#504945",
        panel: "#f2e5bc", panel_border: "#d5c4a1", panel_selected: "#e0d0a5",
        mode_normal: "#076678", mode_insert: "#79740e", mode_visual: "#8f3f71",
        misspelled: "#cc241d",
    }),
    preset!("solarized-dark", "Solarized Dark", light: false, {
        background: "#002b36", text: "#93a1a1", dim: "#586e75", heading: "#b58900",
        accent: "#268bd2", code: "#2aa198", code_background: "#073642", quote: "#839496",
        rule: "#094552", warning: "#cb4b16", error: "#dc322f", keyword: "#859900",
        name: "#268bd2", call: "#6c71c4", number: "#d33682", comment: "#586e75",
        cursor: "#31606c", selection: "#164e5c", search_match: "#5a4b00",
        current_line: "#04313d", status_background: "#073642", status_text: "#93a1a1",
        panel: "#0a3b47", panel_border: "#1f5461", panel_selected: "#12505f",
        mode_normal: "#268bd2", mode_insert: "#859900", mode_visual: "#d33682",
        misspelled: "#dc322f",
    }),
    preset!("solarized-light", "Solarized Light", light: true, {
        background: "#fdf6e3", text: "#586e75", dim: "#93a1a1", heading: "#cb4b16",
        accent: "#268bd2", code: "#2aa198", code_background: "#eee8d5", quote: "#657b83",
        rule: "#ddd6c1", warning: "#cb4b16", error: "#dc322f", keyword: "#859900",
        name: "#268bd2", call: "#6c71c4", number: "#d33682", comment: "#93a1a1",
        cursor: "#c4c0ae", selection: "#dcd5bd", search_match: "#f1d98a",
        current_line: "#f6efdc", status_background: "#eee8d5", status_text: "#586e75",
        panel: "#f5efdc", panel_border: "#d9d2bc", panel_selected: "#e4ddc8",
        mode_normal: "#268bd2", mode_insert: "#859900", mode_visual: "#d33682",
        misspelled: "#dc322f",
    }),
    preset!("nord", "Nord", light: false, {
        background: "#2e3440", text: "#d8dee9", dim: "#6c7a96", heading: "#88c0d0",
        accent: "#81a1c1", code: "#a3be8c", code_background: "#3b4252", quote: "#a9b4c8",
        rule: "#434c5e", warning: "#d08770", error: "#bf616a", keyword: "#81a1c1",
        name: "#8fbcbb", call: "#88c0d0", number: "#b48ead", comment: "#616e88",
        cursor: "#5a657d", selection: "#434c5e", search_match: "#645c3a",
        current_line: "#333a47", status_background: "#353c4a", status_text: "#aeb7c9",
        panel: "#3b4252", panel_border: "#556076", panel_selected: "#485167",
        mode_normal: "#81a1c1", mode_insert: "#a3be8c", mode_visual: "#b48ead",
        misspelled: "#bf616a",
    }),
    preset!("dracula", "Dracula", light: false, {
        background: "#282a36", text: "#f8f8f2", dim: "#6272a4", heading: "#bd93f9",
        accent: "#8be9fd", code: "#f1fa8c", code_background: "#21222c", quote: "#b9bfd6",
        rule: "#44475a", warning: "#ffb86c", error: "#ff5555", keyword: "#ff79c6",
        name: "#8be9fd", call: "#50fa7b", number: "#bd93f9", comment: "#6272a4",
        cursor: "#6e7391", selection: "#44475a", search_match: "#5d5b34",
        current_line: "#2f3140", status_background: "#21222c", status_text: "#c0c4d6",
        panel: "#343746", panel_border: "#4d5066", panel_selected: "#44475a",
        mode_normal: "#bd93f9", mode_insert: "#50fa7b", mode_visual: "#ff79c6",
        misspelled: "#ff5555",
    }),
    preset!("one-dark", "One Dark", light: false, {
        background: "#282c34", text: "#abb2bf", dim: "#636d83", heading: "#e06c75",
        accent: "#61afef", code: "#98c379", code_background: "#21252b", quote: "#9da5b4",
        rule: "#3e4451", warning: "#e5c07b", error: "#f44747", keyword: "#c678dd",
        name: "#e06c75", call: "#61afef", number: "#d19a66", comment: "#7f848e",
        cursor: "#566074", selection: "#3e4451", search_match: "#5c4f2a",
        current_line: "#2c313a", status_background: "#21252b", status_text: "#9da5b4",
        panel: "#30353f", panel_border: "#181a1f", panel_selected: "#3a3f4b",
        mode_normal: "#61afef", mode_insert: "#98c379", mode_visual: "#c678dd",
        misspelled: "#e06c75",
    }),
    preset!("tokyo-night", "Tokyo Night", light: false, {
        background: "#1a1b26", text: "#c0caf5", dim: "#565f89", heading: "#bb9af7",
        accent: "#7aa2f7", code: "#9ece6a", code_background: "#16161e", quote: "#a9b1d6",
        rule: "#292e42", warning: "#e0af68", error: "#f7768e", keyword: "#bb9af7",
        name: "#73daca", call: "#7aa2f7", number: "#ff9e64", comment: "#565f89",
        cursor: "#545c7e", selection: "#283457", search_match: "#3d59a1",
        current_line: "#202330", status_background: "#16161e", status_text: "#a9b1d6",
        panel: "#1f2231", panel_border: "#2f3549", panel_selected: "#283457",
        mode_normal: "#7aa2f7", mode_insert: "#9ece6a", mode_visual: "#bb9af7",
        misspelled: "#f7768e",
    }),
    preset!("catppuccin-mocha", "Catppuccin Mocha", light: false, {
        background: "#1e1e2e", text: "#cdd6f4", dim: "#6c7086", heading: "#f5e0dc",
        accent: "#89b4fa", code: "#a6e3a1", code_background: "#181825", quote: "#a6adc8",
        rule: "#313244", warning: "#fab387", error: "#f38ba8", keyword: "#cba6f7",
        name: "#94e2d5", call: "#89b4fa", number: "#fab387", comment: "#7f849c",
        cursor: "#585b70", selection: "#3e4058", search_match: "#3e5767",
        current_line: "#2a2b3c", status_background: "#181825", status_text: "#a6adc8",
        panel: "#262637", panel_border: "#45475a", panel_selected: "#34364a",
        mode_normal: "#89b4fa", mode_insert: "#a6e3a1", mode_visual: "#cba6f7",
        misspelled: "#f38ba8",
    }),
    preset!("catppuccin-latte", "Catppuccin Latte", light: true, {
        background: "#eff1f5", text: "#4c4f69", dim: "#8c8fa1", heading: "#7287fd",
        accent: "#1e66f5", code: "#40a02b", code_background: "#e6e9ef", quote: "#6c6f85",
        rule: "#ccd0da", warning: "#fe640b", error: "#d20f39", keyword: "#8839ef",
        name: "#179299", call: "#1e66f5", number: "#fe640b", comment: "#8c8fa1",
        cursor: "#acb0be", selection: "#c9cfe6", search_match: "#f0d9a0",
        current_line: "#e9ebf1", status_background: "#e6e9ef", status_text: "#5c5f77",
        panel: "#e2e5ec", panel_border: "#ccd0da", panel_selected: "#d0d6ea",
        mode_normal: "#1e66f5", mode_insert: "#40a02b", mode_visual: "#8839ef",
        misspelled: "#d20f39",
    }),
    preset!("monokai", "Monokai", light: false, {
        background: "#272822", text: "#f8f8f2", dim: "#75715e", heading: "#fd971f",
        accent: "#66d9ef", code: "#e6db74", code_background: "#1e1f1c", quote: "#b8b8a8",
        rule: "#3e3d32", warning: "#fd971f", error: "#f92672", keyword: "#f92672",
        name: "#66d9ef", call: "#a6e22e", number: "#ae81ff", comment: "#75715e",
        cursor: "#696756", selection: "#49483e", search_match: "#5f5a2a",
        current_line: "#2e2f29", status_background: "#1e1f1c", status_text: "#b8b8a8",
        panel: "#33342c", panel_border: "#4d4c41", panel_selected: "#45443a",
        mode_normal: "#66d9ef", mode_insert: "#a6e22e", mode_visual: "#ae81ff",
        misspelled: "#f92672",
    }),
    preset!("rose-pine", "Rosé Pine", light: false, {
        background: "#191724", text: "#e0def4", dim: "#6e6a86", heading: "#c4a7e7",
        accent: "#9ccfd8", code: "#f6c177", code_background: "#1f1d2e", quote: "#908caa",
        rule: "#34314a", warning: "#f6c177", error: "#eb6f92", keyword: "#3e8fb0",
        name: "#9ccfd8", call: "#ebbcba", number: "#ea9a97", comment: "#6e6a86",
        cursor: "#524f67", selection: "#403d52", search_match: "#56472f",
        current_line: "#21202e", status_background: "#1f1d2e", status_text: "#908caa",
        panel: "#26233a", panel_border: "#403d52", panel_selected: "#37344d",
        mode_normal: "#c4a7e7", mode_insert: "#9ccfd8", mode_visual: "#ebbcba",
        misspelled: "#eb6f92",
    }),
    preset!("everforest", "Everforest", light: false, {
        background: "#2d353b", text: "#d3c6aa", dim: "#7a8478", heading: "#e69875",
        accent: "#7fbbb3", code: "#83c092", code_background: "#272e33", quote: "#9da9a0",
        rule: "#475258", warning: "#dbbc7f", error: "#e67e80", keyword: "#e67e80",
        name: "#7fbbb3", call: "#a7c080", number: "#d699b6", comment: "#859289",
        cursor: "#5c6a72", selection: "#543a48", search_match: "#55543f",
        current_line: "#313b40", status_background: "#343f44", status_text: "#9da9a0",
        panel: "#374247", panel_border: "#4f585e", panel_selected: "#434f55",
        mode_normal: "#a7c080", mode_insert: "#7fbbb3", mode_visual: "#d699b6",
        misspelled: "#e67e80",
    }),
    preset!("kanagawa", "Kanagawa", light: false, {
        background: "#1f1f28", text: "#dcd7ba", dim: "#727169", heading: "#e6c384",
        accent: "#7e9cd8", code: "#98bb6c", code_background: "#1a1a22", quote: "#c8c093",
        rule: "#363646", warning: "#ffa066", error: "#e46876", keyword: "#957fb8",
        name: "#e6c384", call: "#7e9cd8", number: "#d27e99", comment: "#727169",
        cursor: "#54546d", selection: "#2a3b56", search_match: "#2d4f67",
        current_line: "#25252f", status_background: "#16161d", status_text: "#a09c88",
        panel: "#2a2a37", panel_border: "#3d3d50", panel_selected: "#363646",
        mode_normal: "#7e9cd8", mode_insert: "#98bb6c", mode_visual: "#957fb8",
        misspelled: "#e46876",
    }),
    preset!("github-dark", "GitHub Dark", light: false, {
        background: "#0d1117", text: "#e6edf3", dim: "#6e7681", heading: "#79c0ff",
        accent: "#58a6ff", code: "#a5d6ff", code_background: "#161b22", quote: "#8b949e",
        rule: "#30363d", warning: "#d29922", error: "#f85149", keyword: "#ff7b72",
        name: "#ffa657", call: "#d2a8ff", number: "#79c0ff", comment: "#8b949e",
        cursor: "#555d69", selection: "#1e4273", search_match: "#4d3a10",
        current_line: "#131820", status_background: "#161b22", status_text: "#9da7b3",
        panel: "#1c2128", panel_border: "#30363d", panel_selected: "#223450",
        mode_normal: "#58a6ff", mode_insert: "#3fb950", mode_visual: "#d2a8ff",
        misspelled: "#f85149",
    }),
    preset!("github-light", "GitHub Light", light: true, {
        background: "#ffffff", text: "#1f2328", dim: "#8c959f", heading: "#0550ae",
        accent: "#0969da", code: "#0a3069", code_background: "#f6f8fa", quote: "#57606a",
        rule: "#d0d7de", warning: "#9a6700", error: "#cf222e", keyword: "#cf222e",
        name: "#953800", call: "#8250df", number: "#0550ae", comment: "#6e7781",
        cursor: "#afb8c1", selection: "#bbdfff", search_match: "#fbe58a",
        current_line: "#f6f8fa", status_background: "#f6f8fa", status_text: "#57606a",
        panel: "#f6f8fa", panel_border: "#d0d7de", panel_selected: "#ddf4ff",
        mode_normal: "#0969da", mode_insert: "#1a7f37", mode_visual: "#8250df",
        misspelled: "#cf222e",
    }),
];

/// The theme of that name that comes with the program, if one does.
pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.name == name)
}

/// What a theme is called on screen: the name of one that comes with the
/// program as it is usually written, and a vault's own as its file is named.
pub fn label(name: &str) -> String {
    preset(name).map_or_else(|| name.to_owned(), |preset| preset.label.to_owned())
}

/// A theme: what it is called, whether it is dark text on a light ground,
/// and the colours it says for itself, as they are written (`#rrggbb`).
/// What it does not say is as `dark` or `light` has it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Colours {
    pub name: String,
    /// Whether it starts from the light set rather than the dark.
    pub light: bool,
    pub set: BTreeMap<String, String>,
}

impl Colours {
    /// One that comes with the program.
    fn of(preset: &Preset) -> Colours {
        let written = |(name, colour): &(&str, &str)| ((*name).to_owned(), (*colour).to_owned());
        Colours {
            name: preset.name.to_owned(),
            light: preset.light,
            set: preset.colours.iter().map(written).collect(),
        }
    }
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
            (json && preset(&name).is_none()).then_some(name)
        })
        .collect();
    own.sort();
    let built_in = PRESETS.iter().map(|preset| preset.name.to_owned());
    built_in.chain(own).collect()
}

/// The theme of a name. One that is not there, or cannot be read, is the
/// dark one.
pub fn load(root: &Path, name: &str) -> Colours {
    if let Some(preset) = preset(name) {
        return Colours::of(preset);
    }
    let read = std::fs::read_to_string(folder(root).join(format!("{name}.json")));
    let parsed = read
        .ok()
        .and_then(|text| serde_json::from_str::<BTreeMap<String, String>>(&text).ok());
    let Some(mut own) = parsed else {
        return Colours::of(&PRESETS[0]);
    };
    // What it starts from: any of those that come with the program.
    let base = own.remove("base").and_then(|base| preset(&base));
    let mut colours = Colours::of(base.unwrap_or(&PRESETS[0]));
    colours.name = name.to_owned();
    colours.set.extend(own);
    colours
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vault_has_the_themes_that_come_and_its_own() {
        let vault = tempfile::tempdir().unwrap();
        let root = vault.path();
        let come: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
        assert_eq!(names(root), come);
        assert_eq!(&come[..2], ["dark", "light"]);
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
        // (One of the vault's that is called as one that comes is passed over.)
        std::fs::write(folder(root).join("nord.json"), "{}").unwrap();
        assert_eq!(names(root)[come.len()..], ["broken", "paper"]);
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

    #[test]
    fn the_themes_that_come_say_every_colour() {
        let written = |colour: &str| {
            colour.len() == 7
                && colour.starts_with('#')
                && colour[1..].chars().all(|digit| digit.is_ascii_hexdigit())
        };
        let mut names: Vec<&str> = Vec::new();
        for preset in PRESETS {
            assert!(!names.contains(&preset.name), "{} twice", preset.name);
            names.push(preset.name);
            assert!(!preset.label.is_empty());
            // folio's own two are what the window starts from.
            if preset.colours.is_empty() {
                assert!(["dark", "light"].contains(&preset.name));
                continue;
            }
            for (name, _) in COLOURS {
                let said: Vec<_> = (preset.colours.iter())
                    .filter(|(has, _)| has == name)
                    .collect();
                assert_eq!(said.len(), 1, "{} says {name} once", preset.name);
                assert!(written(said[0].1), "{} {name}", preset.name);
            }
            assert_eq!(preset.colours.len(), COLOURS.len(), "{}", preset.name);
            // What is written on the ground can be read on it.
            let colours = Colours::of(preset);
            let light = |name: &str| {
                let colour = &colours.set[name];
                let part = |at: usize| u32::from_str_radix(&colour[at..at + 2], 16).unwrap();
                (part(1) * 299 + part(3) * 587 + part(5) * 114) / 1000
            };
            let apart = light("text").abs_diff(light("background"));
            assert!(apart > 100, "{}: text on its ground", preset.name);
            assert_eq!(
                light("background") > light("text"),
                preset.light,
                "{}",
                preset.name
            );
        }
        assert_eq!(label("gruvbox-dark"), "Gruvbox Dark");
        assert_eq!(label("paper"), "paper");

        // A vault's own can start from any of them.
        let vault = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder(vault.path())).unwrap();
        std::fs::write(
            folder(vault.path()).join("mine.json"),
            r##"{ "base": "nord", "accent": "#ff0000" }"##,
        )
        .unwrap();
        let mine = load(vault.path(), "mine");
        assert_eq!(mine.name, "mine");
        assert_eq!(mine.set["accent"], "#ff0000");
        assert_eq!(mine.set["background"], "#2e3440");
    }
}
