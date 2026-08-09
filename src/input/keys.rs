//! Pure virtual-key → character mapping.
//!
//! [`key_to_char`] maps a Windows virtual-key code to the **unshifted base
//! character** it produces on a US layout (e.g. `VK_A` → `'a'`, `VK_OEM_1`
//! → `';'`). It is deliberately pure and layout-independent so it is
//! unit-testable without a real keyboard; a runtime path that wants
//! shift/CapsLock/IME-accurate characters uses `ToUnicodeEx` in the wndproc
//! instead (Task 8 Step 3 note). [`shift_char`] applies the US-layout Shift
//! transform on top of a base character for the pure pass-through path.

/// The unshifted base character for a printable US-layout virtual key.
///
/// Returns `None` for keys that do not produce a printable character on their
/// own (Enter, arrows, F-keys, modifiers, …).
pub fn key_to_char(vk: u16) -> Option<char> {
    match vk {
        // Space.
        0x20 => Some(' '),
        // Digits '0'..='9'.
        0x30..=0x39 => Some(vk as u8 as char),
        // Letters: the VK code is the uppercase letter, so the unshifted
        // base character is its lowercase form.
        0x41..=0x5A => Some((vk as u8 - 0x41 + b'a') as char),
        // OEM punctuation (US-layout unshifted).
        0xBA => Some(';'),
        0xBB => Some('='),
        0xBC => Some(','),
        0xBD => Some('-'),
        0xBE => Some('.'),
        0xBF => Some('/'),
        0xC0 => Some('`'),
        0xDB => Some('['),
        0xDC => Some('\\'),
        0xDD => Some(']'),
        0xDE => Some('\''),
        _ => None,
    }
}

/// Apply the US-layout Shift transform to a base character.
///
/// Letters are uppercased; the number-row and punctuation keys take their
/// shifted symbols. Any other character is returned unchanged.
pub(crate) fn shift_char(c: char) -> char {
    match c {
        'a'..='z' => c.to_ascii_uppercase(),
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '`' => '~',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_map_to_unshifted_lowercase() {
        assert_eq!(key_to_char(0x41), Some('a')); // VK_A
        assert_eq!(key_to_char(0x5A), Some('z')); // VK_Z
    }

    #[test]
    fn digits_and_space_map_directly() {
        assert_eq!(key_to_char(0x30), Some('0'));
        assert_eq!(key_to_char(0x39), Some('9'));
        assert_eq!(key_to_char(0x20), Some(' '));
    }

    #[test]
    fn oem_keys_map_to_us_symbols() {
        assert_eq!(key_to_char(0xBA), Some(';'));
        assert_eq!(key_to_char(0xDC), Some('\\'));
        assert_eq!(key_to_char(0xDE), Some('\''));
    }

    #[test]
    fn non_printable_keys_are_none() {
        assert_eq!(key_to_char(0x0D), None); // Enter
        assert_eq!(key_to_char(0x26), None); // Up arrow
        assert_eq!(key_to_char(0x70), None); // F1
    }

    #[test]
    fn shift_transform_uppercases_and_symbols() {
        assert_eq!(shift_char('a'), 'A');
        assert_eq!(shift_char('1'), '!');
        assert_eq!(shift_char(';'), ':');
        assert_eq!(shift_char('-'), '_');
    }
}
