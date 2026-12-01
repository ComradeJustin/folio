//! The colours of each part of the screen, made from a vault's theme.
//!
//! These are the window's own (`folio-gui` keeps the same table, with the
//! same names): a theme chosen in one is the theme in the other.

use folio_app::{
    markdown::{LABEL_COLORS, Tone},
    theme::Colours,
};

use crate::colour::Rgb;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub background: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub heading: Rgb,
    pub accent: Rgb,
    pub code: Rgb,
    pub code_background: Rgb,
    pub quote: Rgb,
    pub rule: Rgb,
    pub warning: Rgb,
    /// The mark under what will not run, or cannot be typeset.
    pub error: Rgb,
    /// In code: the words of the language, values with names, what is
    /// called, numbers and comments.
    pub keyword: Rgb,
    pub name: Rgb,
    pub call: Rgb,
    pub number: Rgb,
    pub comment: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub search_match: Rgb,
    pub current_line: Rgb,
    pub status_background: Rgb,
    pub status_text: Rgb,
    pub panel: Rgb,
    pub panel_border: Rgb,
    pub panel_selected: Rgb,
    pub mode_normal: Rgb,
    pub mode_insert: Rgb,
    pub mode_visual: Rgb,
    /// The mark under a misspelled word.
    pub misspelled: Rgb,
    /// Text and background for each label colour.
    pub labels: [(Rgb, Rgb); LABEL_COLORS as usize],
}

impl Theme {
    pub fn dark() -> Self {
        Theme {
            background: Rgb(24, 25, 28),
            text: Rgb(212, 212, 206),
            dim: Rgb(118, 122, 130),
            heading: Rgb(236, 224, 196),
            accent: Rgb(126, 178, 250),
            code: Rgb(156, 198, 134),
            code_background: Rgb(31, 33, 38),
            quote: Rgb(160, 164, 176),
            rule: Rgb(58, 61, 70),
            warning: Rgb(232, 170, 110),
            error: Rgb(242, 92, 92),
            keyword: Rgb(198, 150, 232),
            name: Rgb(128, 214, 208),
            call: Rgb(126, 178, 250),
            number: Rgb(240, 190, 120),
            comment: Rgb(118, 122, 130),
            cursor: Rgb(88, 96, 114),
            selection: Rgb(46, 62, 92),
            search_match: Rgb(92, 76, 36),
            current_line: Rgb(30, 31, 35),
            status_background: Rgb(32, 34, 39),
            status_text: Rgb(158, 162, 170),
            panel: Rgb(36, 38, 44),
            panel_border: Rgb(62, 66, 76),
            panel_selected: Rgb(52, 60, 78),
            mode_normal: Rgb(126, 178, 250),
            mode_insert: Rgb(156, 198, 134),
            mode_visual: Rgb(198, 150, 232),
            misspelled: Rgb(226, 104, 104),
            labels: [
                (Rgb(142, 190, 255), Rgb(36, 52, 80)),
                (Rgb(166, 212, 144), Rgb(40, 58, 40)),
                (Rgb(240, 190, 120), Rgb(74, 54, 28)),
                (Rgb(214, 164, 242), Rgb(60, 42, 78)),
                (Rgb(240, 150, 150), Rgb(78, 38, 40)),
                (Rgb(128, 214, 208), Rgb(30, 62, 62)),
            ],
        }
    }

    /// The colours for light surroundings: dark text on pale paper.
    pub fn light() -> Self {
        Theme {
            background: Rgb(250, 249, 246),
            text: Rgb(40, 42, 46),
            dim: Rgb(108, 112, 120),
            heading: Rgb(24, 52, 100),
            accent: Rgb(36, 96, 200),
            code: Rgb(28, 116, 60),
            code_background: Rgb(238, 237, 232),
            quote: Rgb(92, 96, 106),
            rule: Rgb(210, 209, 203),
            warning: Rgb(176, 98, 16),
            error: Rgb(204, 44, 44),
            keyword: Rgb(130, 60, 172),
            name: Rgb(0, 118, 120),
            call: Rgb(30, 90, 190),
            number: Rgb(166, 98, 0),
            comment: Rgb(108, 112, 120),
            cursor: Rgb(172, 184, 206),
            selection: Rgb(192, 212, 246),
            search_match: Rgb(250, 226, 140),
            current_line: Rgb(242, 241, 236),
            status_background: Rgb(236, 235, 230),
            status_text: Rgb(78, 82, 90),
            panel: Rgb(226, 225, 220),
            panel_border: Rgb(198, 197, 191),
            panel_selected: Rgb(204, 216, 238),
            mode_normal: Rgb(36, 96, 200),
            mode_insert: Rgb(28, 128, 68),
            mode_visual: Rgb(140, 68, 182),
            misspelled: Rgb(212, 60, 60),
            labels: [
                (Rgb(28, 78, 170), Rgb(214, 228, 250)),
                (Rgb(36, 108, 48), Rgb(216, 238, 212)),
                (Rgb(148, 88, 8), Rgb(250, 232, 198)),
                (Rgb(118, 58, 160), Rgb(236, 222, 246)),
                (Rgb(170, 48, 48), Rgb(250, 222, 222)),
                (Rgb(16, 108, 104), Rgb(208, 238, 234)),
            ],
        }
    }

    /// The colours a vault has chosen: one of the sets that come with the
    /// program, with whatever the vault's own theme says in place of it.
    /// What is written for a colour and is not one is passed over.
    pub fn of(colours: &Colours) -> Self {
        let mut theme = match colours.light {
            true => Theme::light(),
            false => Theme::dark(),
        };
        for (name, written) in &colours.set {
            let Some(colour) = Rgb::written(written) else {
                continue;
            };
            let place = match name.as_str() {
                "background" => &mut theme.background,
                "text" => &mut theme.text,
                "dim" => &mut theme.dim,
                "heading" => &mut theme.heading,
                "accent" => &mut theme.accent,
                "code" => &mut theme.code,
                "code_background" => &mut theme.code_background,
                "quote" => &mut theme.quote,
                "rule" => &mut theme.rule,
                "warning" => &mut theme.warning,
                "error" => &mut theme.error,
                "keyword" => &mut theme.keyword,
                "name" => &mut theme.name,
                "call" => &mut theme.call,
                "number" => &mut theme.number,
                "comment" => &mut theme.comment,
                "cursor" => &mut theme.cursor,
                "selection" => &mut theme.selection,
                "search_match" => &mut theme.search_match,
                "current_line" => &mut theme.current_line,
                "status_background" => &mut theme.status_background,
                "status_text" => &mut theme.status_text,
                "panel" => &mut theme.panel,
                "panel_border" => &mut theme.panel_border,
                "panel_selected" => &mut theme.panel_selected,
                "mode_normal" => &mut theme.mode_normal,
                "mode_insert" => &mut theme.mode_insert,
                "mode_visual" => &mut theme.mode_visual,
                "misspelled" => &mut theme.misspelled,
                _ => continue,
            };
            *place = colour;
        }
        // A theme with colours of its own has its labels in them: each of
        // its hues, on a ground that is mostly the page's.
        if !colours.set.is_empty() {
            let hues = [
                theme.accent,
                theme.code,
                theme.number,
                theme.keyword,
                theme.error,
                theme.name,
            ];
            for (label, hue) in theme.labels.iter_mut().zip(hues) {
                *label = (hue, hue.mixed(theme.background, 0.8));
            }
        }
        theme
    }

    /// The colour of a stretch of text, by what it is.
    pub fn tone(&self, tone: Tone) -> Rgb {
        match tone {
            Tone::Text => self.text,
            Tone::Dim | Tone::Done => self.dim,
            Tone::Heading => self.heading,
            Tone::Marker | Tone::Link => self.accent,
            Tone::Code => self.code,
            Tone::Quote => self.quote,
            Tone::Keyword => self.keyword,
            Tone::Name => self.name,
            Tone::Call => self.call,
            Tone::Number => self.number,
            Tone::Comment => self.comment,
            Tone::Label(color) => self.label(color).0,
        }
    }

    /// The text and ground of a label, by which of the label colours it has.
    pub fn label(&self, color: u8) -> (Rgb, Rgb) {
        self.labels[color as usize % self.labels.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vaults_theme_puts_its_colours_in_place_of_the_usual_ones() {
        let mut colours = Colours {
            light: true,
            ..Colours::default()
        };
        assert_eq!(Theme::of(&colours), Theme::light());
        colours
            .set
            .insert("background".to_owned(), "#fbf7ee".to_owned());
        colours.set.insert("accent".to_owned(), "#c00".to_owned());
        colours.set.insert("text".to_owned(), "not one".to_owned());
        let theme = Theme::of(&colours);
        assert_eq!(theme.background, Rgb(251, 247, 238));
        assert_eq!(theme.accent, Rgb(204, 0, 0));
        assert_eq!(theme.text, Theme::light().text);
        // And its labels are in its own hues.
        assert_eq!(theme.label(0).0, Rgb(204, 0, 0));
        assert_eq!(theme.tone(Tone::Link), Rgb(204, 0, 0));
        assert_eq!(theme.tone(Tone::Label(6)), theme.label(0).0);
    }
}
