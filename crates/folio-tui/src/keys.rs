//! Keys, as a terminal says them, turned into the key presses the editor
//! takes.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use folio_editor::{Key, KeyPress};

/// How keys reach the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyboard {
    /// As bytes, the way terminals have always sent them: Ctrl with a
    /// letter is a control character, Alt is an Esc before the key, and
    /// some keys cannot be told from others (Ctrl-I is Tab, Ctrl-[ is Esc).
    Bytes,
    /// By the kitty keyboard protocol, where the terminal has it: every
    /// key is said with what is held down.
    Kitty,
    /// As the console of Windows hands them over: a record for each key,
    /// with what is held down.
    Console,
}

impl Keyboard {
    /// What a system's terminals do unless they say they do better.
    pub fn usual() -> Keyboard {
        match cfg!(windows) {
            true => Keyboard::Console,
            false => Keyboard::Bytes,
        }
    }
}

/// The key press that an event is, if it is one the editor has a name for.
pub fn press(event: &KeyEvent, keyboard: Keyboard) -> Option<KeyPress> {
    // (A key coming up is not a key pressed; one held down is pressed
    // again and again.)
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
        // Shift with Tab has a name of its own in a terminal.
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
        // Ctrl and Alt together is how AltGr arrives on Windows, and that
        // produces ordinary text.
        KeyCode::Char(c) if ctrl && alt && keyboard == Keyboard::Console => typed(c, false, false),
        // Ctrl with a letter is a command. A capital is the same command
        // as its small letter: Caps Lock is no reason for Ctrl-W to stop
        // working.
        KeyCode::Char(c) if ctrl => typed(command_char(c, keyboard), true, alt),
        // Alt with a key is a key of its own, and not the character that
        // the key types without it. (Shift is part of which character it
        // is, here as there.)
        KeyCode::Char(c) => typed(c, false, alt),
        _ => return None,
    })
}

/// The character that Ctrl makes a command of.
fn command_char(c: char, keyboard: Keyboard) -> char {
    match (keyboard, c) {
        // Sent as bytes, Ctrl with `\`, `]`, `^` and `_` are the four
        // control characters after Esc, which are also what Ctrl with 4,
        // 5, 6 and 7 send; they are read as the first, as Vim reads them.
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
            // Shift is part of which character it is.
            assert_eq!(
                press(&event(KeyCode::Char('W'), SHIFT), keyboard),
                plain('W')
            );
            assert_eq!(
                press(&event(KeyCode::Char('\u{4e2d}'), NONE), keyboard),
                plain('\u{4e2d}')
            );
            // Ctrl with it is one command, whichever of them it is.
            let ctrl_w = Some(KeyPress::ctrl('w'));
            assert_eq!(press(&event(KeyCode::Char('w'), CTRL), keyboard), ctrl_w);
            assert_eq!(
                press(&event(KeyCode::Char('W'), CTRL | SHIFT), keyboard),
                ctrl_w
            );
            // Ctrl-Space is a key of its own.
            assert_eq!(
                press(&event(KeyCode::Char(' '), CTRL), keyboard),
                Some(KeyPress::ctrl(' '))
            );
            // Alt with a letter is not the letter typed.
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
            // Shift-Tab is said as a key of its own, with or without Shift.
            for held in [NONE, SHIFT] {
                let back = press(&event(KeyCode::BackTab, held), keyboard).unwrap();
                assert_eq!((back.key, back.shift), (Key::Tab, true));
            }
            // A key that is not one of the editor's is nothing.
            assert_eq!(press(&event(KeyCode::F(5), NONE), keyboard), None);
            assert_eq!(press(&event(KeyCode::Insert, NONE), keyboard), None);
        }
    }

    #[test]
    fn each_way_of_sending_keys_is_read_for_what_it_is() {
        // As bytes, Ctrl-\ and Ctrl-4 are one byte, read as the first.
        assert_eq!(
            press(&event(KeyCode::Char('4'), CTRL), Keyboard::Bytes),
            Some(KeyPress::ctrl('\\'))
        );
        assert_eq!(
            press(&event(KeyCode::Char('5'), CTRL), Keyboard::Bytes),
            Some(KeyPress::ctrl(']'))
        );
        // Said in full, Ctrl-4 is Ctrl-4.
        for keyboard in [Keyboard::Kitty, Keyboard::Console] {
            assert_eq!(
                press(&event(KeyCode::Char('4'), CTRL), keyboard),
                Some(KeyPress::ctrl('4'))
            );
        }
        // AltGr on Windows is Ctrl and Alt, and types what it types.
        assert_eq!(
            press(&event(KeyCode::Char('@'), CTRL | ALT), Keyboard::Console),
            Some(KeyPress::plain(Key::Char('@')))
        );
        // Elsewhere Ctrl and Alt with a letter is that chord.
        let chord = press(&event(KeyCode::Char('d'), CTRL | ALT), Keyboard::Kitty).unwrap();
        assert_eq!(
            (chord.key, chord.ctrl, chord.alt),
            (Key::Char('d'), true, true)
        );

        // A key coming up is not a press; one held down is.
        let up = KeyEvent::new_with_kind(KeyCode::Char('a'), NONE, KeyEventKind::Release);
        assert_eq!(press(&up, Keyboard::Kitty), None);
        assert_eq!(press(&up, Keyboard::Console), None);
        let again = KeyEvent::new_with_kind(KeyCode::Char('a'), NONE, KeyEventKind::Repeat);
        assert_eq!(
            press(&again, Keyboard::Kitty),
            Some(KeyPress::plain(Key::Char('a')))
        );
        // With the kitty protocol Esc alone and Ctrl-[ are two keys, and so
        // are Tab and Ctrl-I.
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
