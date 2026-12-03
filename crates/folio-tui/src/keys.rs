//! Converts terminal key events into editor key presses. The main type is
//! [`Keyboard`], the key input mode of the terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use folio_editor::{Key, KeyPress};

/// The input mode of keys from the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyboard {
    /// Legacy byte input: Ctrl with a letter is a control character, and Alt is
    /// an Esc prefix. Some keys are ambiguous: Ctrl-I is Tab, Ctrl-[ is Esc.
    Bytes,
    /// The kitty keyboard protocol, where the terminal supports it. Each key
    /// arrives with its held modifiers.
    Kitty,
    /// Windows console input: one record per key, with its held modifiers.
    Console,
}

impl Keyboard {
    /// Returns the default mode of the system terminals: `Console` on Windows,
    /// else `Bytes`.
    pub fn usual() -> Keyboard {
        match cfg!(windows) {
            true => Keyboard::Console,
            false => Keyboard::Bytes,
        }
    }
}

/// Returns the key press of `event`, or `None` if the editor has no name for
/// the key.
pub fn press(event: &KeyEvent, keyboard: Keyboard) -> Option<KeyPress> {
    // A release is not a press, and a held key repeats its press.
    if event.kind == KeyEventKind::Release {
        return None;
    }
    let held = event.modifiers;
    let (ctrl, alt, shift) = (
        held.contains(KeyModifiers::CONTROL),
        held.contains(KeyModifiers::ALT),
        held.contains(KeyModifiers::SHIFT),
    );
    let named = |key: Key| KeyPress {
        key,
        ctrl,
        alt,
        shift,
    };
    let typed = |c: char, ctrl: bool, alt: bool| KeyPress {
        key: Key::Char(c),
        ctrl,
        alt,
        shift: false,
    };
    Some(match event.code {
        KeyCode::Insert if shift && !ctrl && !alt => KeyPress::ctrl('v'),
        KeyCode::Enter => named(Key::Enter),
        KeyCode::Esc => named(Key::Esc),
        KeyCode::Backspace => named(Key::Backspace),
        KeyCode::Delete => named(Key::Delete),
        KeyCode::Tab => named(Key::Tab),
        // A terminal reports Shift-Tab as its own key, `BackTab`.
        KeyCode::BackTab => KeyPress {
            shift: true,
            ..named(Key::Tab)
        },
        KeyCode::Left => named(Key::Left),
        KeyCode::Right => named(Key::Right),
        KeyCode::Up => named(Key::Up),
        KeyCode::Down => named(Key::Down),
        KeyCode::Home => named(Key::Home),
        KeyCode::End => named(Key::End),
        KeyCode::PageUp => named(Key::PageUp),
        KeyCode::PageDown => named(Key::PageDown),
        // Windows sends AltGr as Ctrl and Alt, and AltGr types ordinary text.
        KeyCode::Char(c) if ctrl && alt && keyboard == Keyboard::Console => typed(c, false, false),
        // Ctrl with a capital is the same command as with the small letter, so
        // Ctrl-W works with Caps Lock.
        KeyCode::Char(c) if ctrl => typed(command_char(c, keyboard), true, alt),
        // Alt with a key is its own key, not the character without Alt, and
        // Shift is part of the character.
        KeyCode::Char(c) => typed(c, false, alt),
        _ => return None,
    })
}

/// Returns the command character for Ctrl with `c`: lower case, or the Vim
/// meaning of a control byte.
fn command_char(c: char, keyboard: Keyboard) -> char {
    match (keyboard, c) {
        // As bytes, Ctrl with 4, 5, 6 and 7 equals Ctrl with `\`, `]`, `^` and
        // `_`, as in Vim.
        (Keyboard::Bytes, '4') => '\\',
        (Keyboard::Bytes, '5') => ']',
        (Keyboard::Bytes, '6') => '^',
        (Keyboard::Bytes, '7') => '_',
        _ => c.to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(code: KeyCode, held: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, held)
    }

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

    #[test]
    fn letters_are_typed_and_ctrl_makes_commands_of_them() {
        let plain = |c| Some(KeyPress::plain(Key::Char(c)));
        for keyboard in [Keyboard::Bytes, Keyboard::Kitty, Keyboard::Console] {
            assert_eq!(
                press(&event(KeyCode::Char('w'), NONE), keyboard),
                plain('w')
            );
            assert_eq!(
                press(&event(KeyCode::Char('W'), SHIFT), keyboard),
                plain('W')
            );
            assert_eq!(
                press(&event(KeyCode::Char('\u{4e2d}'), NONE), keyboard),
                plain('\u{4e2d}')
            );
            let ctrl_w = Some(KeyPress::ctrl('w'));
            assert_eq!(press(&event(KeyCode::Char('w'), CTRL), keyboard), ctrl_w);
            assert_eq!(
                press(&event(KeyCode::Char('W'), CTRL | SHIFT), keyboard),
                ctrl_w
            );
            assert_eq!(
                press(&event(KeyCode::Char(' '), CTRL), keyboard),
                Some(KeyPress::ctrl(' '))
            );
            let with_alt = press(&event(KeyCode::Char('x'), ALT), keyboard).unwrap();
            assert_eq!(
                (with_alt.key, with_alt.alt, with_alt.ctrl),
                (Key::Char('x'), true, false)
            );
        }
    }

    #[test]
    fn named_keys_keep_what_is_held_with_them() {
        let names = [
            (KeyCode::Enter, Key::Enter),
            (KeyCode::Esc, Key::Esc),
            (KeyCode::Backspace, Key::Backspace),
            (KeyCode::Delete, Key::Delete),
            (KeyCode::Tab, Key::Tab),
            (KeyCode::Left, Key::Left),
            (KeyCode::Right, Key::Right),
            (KeyCode::Up, Key::Up),
            (KeyCode::Down, Key::Down),
            (KeyCode::Home, Key::Home),
            (KeyCode::End, Key::End),
            (KeyCode::PageUp, Key::PageUp),
            (KeyCode::PageDown, Key::PageDown),
        ];
        for keyboard in [Keyboard::Bytes, Keyboard::Kitty, Keyboard::Console] {
            for (code, key) in names {
                assert_eq!(
                    press(&event(code, NONE), keyboard),
                    Some(KeyPress::plain(key))
                );
                let held = press(&event(code, CTRL | SHIFT), keyboard).unwrap();
                assert_eq!(
                    (held.key, held.ctrl, held.alt, held.shift),
                    (key, true, false, true)
                );
            }
            for held in [NONE, SHIFT] {
                let back = press(&event(KeyCode::BackTab, held), keyboard).unwrap();
                assert_eq!((back.key, back.shift), (Key::Tab, true));
            }
            assert_eq!(press(&event(KeyCode::F(5), NONE), keyboard), None);
            assert_eq!(press(&event(KeyCode::Insert, NONE), keyboard), None);
        }
    }

    #[test]
    fn each_way_of_sending_keys_is_read_for_what_it_is() {
        assert_eq!(
            press(&event(KeyCode::Char('4'), CTRL), Keyboard::Bytes),
            Some(KeyPress::ctrl('\\'))
        );
        assert_eq!(
            press(&event(KeyCode::Char('5'), CTRL), Keyboard::Bytes),
            Some(KeyPress::ctrl(']'))
        );
        for keyboard in [Keyboard::Kitty, Keyboard::Console] {
            assert_eq!(
                press(&event(KeyCode::Char('4'), CTRL), keyboard),
                Some(KeyPress::ctrl('4'))
            );
        }
        assert_eq!(
            press(&event(KeyCode::Char('@'), CTRL | ALT), Keyboard::Console),
            Some(KeyPress::plain(Key::Char('@')))
        );
        let chord = press(&event(KeyCode::Char('d'), CTRL | ALT), Keyboard::Kitty).unwrap();
        assert_eq!(
            (chord.key, chord.ctrl, chord.alt),
            (Key::Char('d'), true, true)
        );

        let up = KeyEvent::new_with_kind(KeyCode::Char('a'), NONE, KeyEventKind::Release);
        assert_eq!(press(&up, Keyboard::Kitty), None);
        assert_eq!(press(&up, Keyboard::Console), None);
        let again = KeyEvent::new_with_kind(KeyCode::Char('a'), NONE, KeyEventKind::Repeat);
        assert_eq!(
            press(&again, Keyboard::Kitty),
            Some(KeyPress::plain(Key::Char('a')))
        );
        assert_eq!(
            press(&event(KeyCode::Esc, NONE), Keyboard::Kitty),
            Some(KeyPress::plain(Key::Esc))
        );
        assert_eq!(
            press(&event(KeyCode::Char('['), CTRL), Keyboard::Kitty),
            Some(KeyPress::ctrl('['))
        );
        assert_eq!(
            press(&event(KeyCode::Char('i'), CTRL), Keyboard::Kitty),
            Some(KeyPress::ctrl('i'))
        );
    }
}
