/// A key, after the frontend has applied the keyboard layout and Shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPress {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
}

impl KeyPress {
    pub fn plain(key: Key) -> Self {
        KeyPress {
            key,
            ctrl: false,
            alt: false,
        }
    }

    pub fn ctrl(c: char) -> Self {
        KeyPress {
            key: Key::Char(c),
            ctrl: true,
            alt: false,
        }
    }
}

/// Parse Vim-style key notation: plain characters stand for themselves, and
/// `<Esc>`, `<CR>`, `<BS>`, `<Del>`, `<Tab>`, `<Left>`, `<Right>`, `<Up>`,
/// `<Down>`, `<Home>`, `<End>`, `<PageUp>`, `<PageDown>`, `<Space>`, `<lt>`
/// and `<C-x>` name the rest. Anything else in angle brackets is typed as is.
pub fn parse_keys(notation: &str) -> Vec<KeyPress> {
    let mut out = Vec::new();
    let mut rest = notation;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(close) = rest.find('>')
            && let Some(press) = named(&rest[1..close])
        {
            out.push(press);
            rest = &rest[close + 1..];
            continue;
        }
        out.push(KeyPress::plain(Key::Char(c)));
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn named(name: &str) -> Option<KeyPress> {
    if let Some(rest) = name.strip_prefix("C-").or_else(|| name.strip_prefix("c-")) {
        let mut chars = rest.chars();
        return match (chars.next(), chars.next()) {
            (Some(c), None) => Some(KeyPress::ctrl(c)),
            // `<C-Left>` and friends: Ctrl with a named key.
            _ => named(rest).map(|press| KeyPress {
                ctrl: true,
                ..press
            }),
        };
    }
    let key = match name.to_ascii_lowercase().as_str() {
        "esc" => Key::Esc,
        "cr" | "enter" | "return" => Key::Enter,
        "bs" => Key::Backspace,
        "del" => Key::Delete,
        "tab" => Key::Tab,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "space" => Key::Char(' '),
        "lt" => Key::Char('<'),
        _ => return None,
    };
    Some(KeyPress::plain(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notation() {
        assert_eq!(
            parse_keys("i<<lt>a<Esc><C-r><nope>"),
            [
                KeyPress::plain(Key::Char('i')),
                KeyPress::plain(Key::Char('<')),
                KeyPress::plain(Key::Char('<')),
                KeyPress::plain(Key::Char('a')),
                KeyPress::plain(Key::Esc),
                KeyPress::ctrl('r'),
                KeyPress::plain(Key::Char('<')),
                KeyPress::plain(Key::Char('n')),
                KeyPress::plain(Key::Char('o')),
                KeyPress::plain(Key::Char('p')),
                KeyPress::plain(Key::Char('e')),
                KeyPress::plain(Key::Char('>')),
            ]
        );
        assert_eq!(
            parse_keys("<C-Left>"),
            [KeyPress {
                key: Key::Left,
                ctrl: true,
                alt: false
            }]
        );
    }
}
