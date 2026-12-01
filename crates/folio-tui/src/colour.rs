//! Colours, and how many of them a terminal can show.
//!
//! A theme says its colours in full. A terminal that takes them so is given
//! them so; one that has 256 gets the nearest of those, and one that has
//! sixteen the nearest of those.

/// A colour: red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// A colour part of the way from this one to another: none of the way
    /// is this one, all of the way the other.
    pub fn mixed(self, to: Rgb, way: f32) -> Rgb {
        let part = |from: u8, to: u8| (from as f32 + (to as f32 - from as f32) * way).round() as u8;
        Rgb(part(self.0, to.0), part(self.1, to.1), part(self.2, to.2))
    }

    /// A colour as it is written in a theme: `#rrggbb`, or `#rgb`.
    pub fn written(written: &str) -> Option<Rgb> {
        let digits = written.trim().strip_prefix('#')?;
        let part = |from: usize, len: usize| {
            let part = digits.get(from..from + len)?;
            let value = u8::from_str_radix(part, 16).ok()?;
            // One digit stands for itself twice: `c` is `cc`.
            Some(if len == 1 { value * 17 } else { value })
        };
        match digits.len() {
            6 => Some(Rgb(part(0, 2)?, part(2, 2)?, part(4, 2)?)),
            3 => Some(Rgb(part(0, 1)?, part(1, 1)?, part(2, 1)?)),
            _ => None,
        }
    }

    /// How unlike another colour this one looks: more for a difference in
    /// green than in red or blue, and of those two the one there is more
    /// light of. (Plain distance takes a light blue for a grey.)
    fn far_from(self, other: Rgb) -> u32 {
        let part = |one: u8, other: u8| (one as i32 - other as i32).pow(2) as u32;
        let red = (self.0 as u32 + other.0 as u32) / 2;
        ((512 + red) * part(self.0, other.0)
            + 1024 * part(self.1, other.1)
            + (767 - red) * part(self.2, other.2))
            / 256
    }
}

/// How many colours a terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Depth {
    /// Any colour, as it is said.
    #[default]
    True,
    /// The 256 that xterm made usual: sixteen of the terminal's own, a cube
    /// of six by six by six, and twenty-four greys.
    Indexed,
    /// The eight of old, each dull or bright.
    Sixteen,
}

/// The steps of each of red, green and blue in the cube of 256.
const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// The sixteen as xterm shows them. A terminal's own may differ, each
/// having a theme of its own, but they are these in kind.
const SIXTEEN: [Rgb; 16] = [
    Rgb(0, 0, 0),
    Rgb(205, 0, 0),
    Rgb(0, 205, 0),
    Rgb(205, 205, 0),
    Rgb(0, 0, 238),
    Rgb(205, 0, 205),
    Rgb(0, 205, 205),
    Rgb(229, 229, 229),
    Rgb(127, 127, 127),
    Rgb(255, 0, 0),
    Rgb(0, 255, 0),
    Rgb(255, 255, 0),
    Rgb(92, 92, 255),
    Rgb(255, 0, 255),
    Rgb(0, 255, 255),
    Rgb(255, 255, 255),
];

/// The colour of a number among the 256, from the sixteenth on.
pub fn indexed_colour(index: u8) -> Rgb {
    match index {
        0..=15 => SIXTEEN[index as usize],
        16..=231 => {
            let at = index - 16;
            Rgb(
                CUBE[(at / 36) as usize],
                CUBE[(at / 6 % 6) as usize],
                CUBE[(at % 6) as usize],
            )
        }
        _ => {
            let grey = 8 + 10 * (index - 232);
            Rgb(grey, grey, grey)
        }
    }
}

/// The nearest of the 256 to a colour. The first sixteen are passed over:
/// what they are is the terminal's to say, and is not known here.
pub fn nearest_indexed(colour: Rgb) -> u8 {
    let step = |part: u8| {
        let nearest = |one: &usize, other: &usize| {
            let far = |at: &usize| (CUBE[*at] as i32 - part as i32).abs();
            far(one).cmp(&far(other))
        };
        (0..6).min_by(nearest).unwrap_or(0)
    };
    let (red, green, blue) = (step(colour.0), step(colour.1), step(colour.2));
    let cube = 16 + 36 * red + 6 * green + blue;
    let level = (colour.0 as u32 + colour.1 as u32 + colour.2 as u32) / 3;
    let grey = 232 + ((level.saturating_sub(8) + 5) / 10).min(23);
    let (cube, grey) = (cube as u8, grey as u8);
    match colour.far_from(indexed_colour(grey)) < colour.far_from(indexed_colour(cube)) {
        true => grey,
        false => cube,
    }
}

/// The nearest of the sixteen to a colour.
pub fn nearest_sixteen(colour: Rgb) -> u8 {
    let nearest = |one: &usize, other: &usize| {
        let far = |at: &usize| colour.far_from(SIXTEEN[*at]);
        far(one).cmp(&far(other))
    };
    (0..16).min_by(nearest).unwrap_or(7) as u8
}

impl Depth {
    /// What the terminal says of itself, in what it has put in the
    /// environment: `COLORTERM` where it takes any colour, a `TERM` that
    /// ends in `256color` where it has those. `said` reads a variable.
    pub fn detect(said: impl Fn(&str) -> Option<String>, windows: bool) -> Depth {
        let colours = said("COLORTERM").unwrap_or_default().to_lowercase();
        let term = said("TERM").unwrap_or_default().to_lowercase();
        if colours.contains("truecolor") || colours.contains("24bit") || term.contains("direct") {
            return Depth::True;
        }
        // A console of Windows that takes escape sequences at all takes any
        // colour, and says nothing of it: there is no `TERM` there.
        if said("WT_SESSION").is_some() || (windows && term.is_empty()) {
            return Depth::True;
        }
        match term.contains("256") {
            true => Depth::Indexed,
            false => Depth::Sixteen,
        }
    }

    /// One named outright: `true`, `256` or `16`.
    pub fn named(name: &str) -> Option<Depth> {
        match name.to_lowercase().as_str() {
            "true" | "truecolor" | "24bit" => Some(Depth::True),
            "256" => Some(Depth::Indexed),
            "16" => Some(Depth::Sixteen),
            _ => None,
        }
    }

    /// The parameters that choose a colour for text, as they go in the
    /// sequence that sets how what follows is drawn.
    pub fn ink(self, colour: Rgb) -> String {
        match self {
            Depth::True => format!("38;2;{};{};{}", colour.0, colour.1, colour.2),
            Depth::Indexed => format!("38;5;{}", nearest_indexed(colour)),
            Depth::Sixteen => match nearest_sixteen(colour) {
                dull @ 0..=7 => format!("{}", 30 + dull),
                bright => format!("{}", 90 + bright - 8),
            },
        }
    }

    /// The same for what is behind the text.
    pub fn ground(self, colour: Rgb) -> String {
        match self {
            Depth::True => format!("48;2;{};{};{}", colour.0, colour.1, colour.2),
            Depth::Indexed => format!("48;5;{}", nearest_indexed(colour)),
            Depth::Sixteen => match nearest_sixteen(colour) {
                dull @ 0..=7 => format!("{}", 40 + dull),
                bright => format!("{}", 100 + bright - 8),
            },
        }
    }

    /// The colour a terminal of this depth shows for one that was asked
    /// for: for a picture of a frame that no terminal draws.
    pub fn shown(self, colour: Rgb) -> Rgb {
        match self {
            Depth::True => colour,
            Depth::Indexed => indexed_colour(nearest_indexed(colour)),
            Depth::Sixteen => SIXTEEN[nearest_sixteen(colour) as usize],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_colour_is_said_in_full_or_as_the_nearest_there_is() {
        // The accent of the dark theme: a light blue.
        let accent = Rgb(126, 178, 250);
        assert_eq!(Depth::True.ink(accent), "38;2;126;178;250");
        assert_eq!(Depth::True.ground(accent), "48;2;126;178;250");
        // Of the 256: the step of the cube nearest each part.
        assert_eq!(nearest_indexed(accent), 16 + 36 * 2 + 6 * 3 + 5);
        assert_eq!(indexed_colour(nearest_indexed(accent)), Rgb(135, 175, 255));
        assert_eq!(Depth::Indexed.ink(accent), "38;5;111");
        assert_eq!(Depth::Indexed.ground(accent), "48;5;111");
        // Of the sixteen: the bright blue.
        assert_eq!(nearest_sixteen(accent), 12);
        assert_eq!(Depth::Sixteen.ink(accent), "94");
        assert_eq!(Depth::Sixteen.ground(accent), "104");

        // A grey is one of the greys, not a corner of the cube.
        let ground = Rgb(24, 25, 28);
        assert_eq!(nearest_indexed(ground), 234);
        assert_eq!(indexed_colour(234), Rgb(28, 28, 28));
        assert_eq!(Depth::Sixteen.ground(ground), "40");
        // Black and white are the ends of the cube.
        assert_eq!(nearest_indexed(Rgb(0, 0, 0)), 16);
        assert_eq!(nearest_indexed(Rgb(255, 255, 255)), 231);
        assert_eq!(Depth::Sixteen.ink(Rgb(250, 249, 246)), "97");
        // A dull colour is one of the first eight.
        assert_eq!(Depth::Sixteen.ink(Rgb(190, 20, 20)), "31");
    }

    #[test]
    fn a_terminal_says_how_many_colours_it_has() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                let found = pairs.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| (*value).to_owned())
            }
        };
        let both = env(&[("COLORTERM", "truecolor"), ("TERM", "xterm-256color")]);
        assert_eq!(Depth::detect(both, false), Depth::True);
        assert_eq!(
            Depth::detect(env(&[("COLORTERM", "24bit")]), false),
            Depth::True
        );
        assert_eq!(
            Depth::detect(env(&[("TERM", "xterm-256color")]), false),
            Depth::Indexed
        );
        assert_eq!(
            Depth::detect(env(&[("TERM", "xterm")]), false),
            Depth::Sixteen
        );
        assert_eq!(Depth::detect(env(&[]), false), Depth::Sixteen);
        // Windows says nothing, and has them all.
        assert_eq!(Depth::detect(env(&[]), true), Depth::True);
        assert_eq!(
            Depth::detect(env(&[("WT_SESSION", "x"), ("TERM", "xterm")]), false),
            Depth::True
        );
        assert_eq!(Depth::named("256"), Some(Depth::Indexed));
        assert_eq!(Depth::named("lots"), None);
    }

    #[test]
    fn colours_are_read_as_themes_write_them() {
        assert_eq!(Rgb::written("#fbf7ee"), Some(Rgb(251, 247, 238)));
        assert_eq!(Rgb::written(" #abc "), Some(Rgb(170, 187, 204)));
        assert_eq!(Rgb::written("fbf7ee"), None);
        assert_eq!(Rgb::written("#12"), None);
        assert_eq!(Rgb(0, 0, 0).mixed(Rgb(100, 200, 50), 0.5), Rgb(50, 100, 25));
    }
}
