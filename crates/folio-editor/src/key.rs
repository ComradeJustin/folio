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
    /// Only meaningful for keys that are not characters; for characters
    /// Shift is already part of which character it is.
    pub shift: bool,
}

impl KeyPress {
    pub fn plain(key: Key) -> Self {
        KeyPress {
            key,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    pub fn ctrl(c: char) -> Self {
        KeyPress {
            key: Key::Char(c),
            ctrl: true,
            alt: false,
            shift: false,
        }
    }
}

/// Parse Vim-style key notation: plain characters stand for themselves, and
/// `<Esc>`, `<CR>`, `<BS>`, `<Del>`, `<Tab>`, `<Left>`, `<Right>`, `<Up>`,
/// `<Down>`, `<Home>`, `<End>`, `<PageUp>`, `<PageDown>`, `<Space>` and `<lt>`
/// name the rest. `C-`, `S-` and `A-` (or `M-`) prefixes add modifiers, as in
/// `<C-r>` or `<C-S-Tab>`. Anything else in angle brackets is typed as is.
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
    // Modifier prefixes, in any order.
    let mut press = KeyPress::plain(Key::Esc);
    let mut rest = name;
    while rest.len() > 2
        && let Some((prefix, after)) = rest.split_at_checked(2)
    {
        match prefix.to_ascii_lowercase().as_str() {
            "c-" => press.ctrl = true,
            "s-" => press.shift = true,
            "a-" | "m-" => press.alt = true,
            _ => break,
        }
        rest = after;
    }
    let modified = rest.len() != name.len();

    press.key = match rest.to_ascii_lowercase().as_str() {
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
        _ => {
            // `<C-r>`: a modifier with a single character.
            let mut chars = rest.chars();
            match (modified, chars.next(), chars.next()) {
                (true, Some(c), None) => Key::Char(c),
                _ => return None,
            }
        }
    };
    Some(press)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notation() {
        let plain = |c| KeyPress::plain(Key::Char(c));
        assert_eq!(
            parse_keys("i<<lt>a<Esc><C-r><nope>"),
            [
                plain('i'),
                plain('<'),
                plain('<'),
                plain('a'),
                KeyPress::plain(Key::Esc),
                KeyPress::ctrl('r'),
                plain('<'),
                plain('n'),
                plain('o'),
                plain('p'),
                plain('e'),
                plain('>'),
            ]
        );
        assert_eq!(
            parse_keys("<C-Left>"),
            [KeyPress {
                key: Key::Left,
                ctrl: true,
                alt: false,
                shift: false
            }]
        );
        assert_eq!(
            parse_keys("<C-S-Tab>"),
            [KeyPress {
                key: Key::Tab,
                ctrl: true,
                alt: false,
                shift: true
            }]
        );
        assert_eq!(
            parse_keys("<A-Left>"),
            [KeyPress {
                key: Key::Left,
                ctrl: false,
                alt: true,
                shift: false
            }]
        );
        assert_eq!(parse_keys("<C-[>"), [KeyPress::ctrl('[')]);
        assert_eq!(parse_keys("<Space>"), [plain(' ')]);
    }
}
