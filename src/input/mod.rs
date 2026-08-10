//! Keyboard input mapping: virtual-key + modifier → action vs. shell
//! passthrough, plus VT escape-sequence generation.
//!
//! Task 8 produces the pure mapping layer that Task 15's tab manager consumes:
//! [`map_key_with`] decides whether a `WM_KEYDOWN` is an application action
//! (new tab, close tab, …), a pass-through byte stream for the shell (typed
//! characters, Ctrl+C, arrow keys, …), or should be ignored. [`vt_sequence`]
//! turns special keys into the VT escape sequences a shell expects.
//!
//! All functions here are **pure** — no `GetKeyState`, no `ToUnicodeEx`, no
//! keyboard-layout queries — so the mapping is unit-testable without a real
//! keyboard. [`key_to_char`] in [`keys`] supplies the unshifted base character
//! for a virtual key; a runtime path that wants shift/CapsLock/IME-accurate
//! characters layers `ToUnicodeEx` on top (Task 8 Step 3 note), but the pure
//! function is the contract the tests exercise.

pub mod keys;
pub mod keymap;
pub mod mouse;

pub use keymap::Keymap;

/// A direction used for tab navigation / tab-matrix moves. Defined here so
/// Task 9 (matrix) and Task 15 (manager) reuse it directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveDir {
    Up,
    Down,
    Left,
    Right,
}

/// An application-level action bound to a key combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    NewTab,
    CloseTab,
    ToggleVisible,
    Quit,
    /// Ctrl+Shift+arrow — move the current tab within the tab matrix.
    MoveTab(MoveDir),
    /// Shift+arrow — navigate to the neighboring tab.
    NavigateTab(MoveDir),
    Copy,
    Paste,
    ZoomIn,
    ZoomOut,
    ToggleFullHeight,
    /// Ctrl+, — open the settings panel.
    OpenSettings,
    None,
}

/// The result of mapping one `WM_KEYDOWN`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    /// Bytes to write into the PTY (typed characters, control bytes, VT
    /// sequences).
    PassThrough(Vec<u8>),
    /// An application action for the window / tab manager to execute.
    App(AppAction),
    /// Nothing to do (e.g. Shift+PgUp — the App layer scrolls instead).
    Ignore,
}

/// Map a virtual-key code + modifier state to a [`KeyAction`], resolved
/// against an explicit [`Keymap`] (the window passes the one rebuilt from
/// `config.keybindings`).
///
/// Priority (Task 8 Step 3): strict `Ctrl+Shift` application bindings first,
/// then plain `Ctrl+letter` → control byte (0x01–0x1a) passthrough, then
/// printable characters via [`key_to_char`] (with the US-layout Shift/CapsLock
/// transform applied), then special keys via [`vt_sequence`], otherwise
/// [`KeyAction::Ignore`].
///
/// `caps` is the CapsLock toggle state (`GetKeyState(VK_CAPITAL) & 1`): it
/// uppercases letters when engaged but never shifts symbols and does not
/// invert Shift.
///
/// `focused == false` suppresses application actions — a minimal sensible
/// default; full focus semantics are Task 13's job — while leaving the
/// passthrough paths unchanged.
pub fn map_key_with(
    vk: u16,
    ctrl: bool,
    shift: bool,
    alt: bool,
    focused: bool,
    km: &Keymap,
    caps: bool,
) -> KeyAction {
    // 1. Application bindings — only while the window is the keyboard target.
    if focused {
        if let Some(action) = km.lookup(vk, ctrl, shift, alt) {
            return KeyAction::App(action);
        }
    }

    // Shift+PgUp / Shift+PgDn are scroll gestures the App layer handles
    // (Task 14); never emit a VT sequence for them.
    if shift && !ctrl && !alt && (vk == 0x21 || vk == 0x22) {
        return KeyAction::Ignore;
    }

    // 2. Plain Ctrl combinations → ASCII control bytes (0x01–0x1a plus the
    //    Ctrl+[ \ ] _ ^ space specials).
    if ctrl && !alt {
        if let Some(bytes) = ctrl_passthrough(vk, shift) {
            return KeyAction::PassThrough(bytes);
        }
    }

    // 3. Printable characters (unshifted base char, Shift/CapsLock transform).
    if !ctrl && !alt {
        if let Some(c) = keys::key_to_char(vk) {
            let c = transform_char(c, shift, caps);
            return KeyAction::PassThrough(encode_char(c));
        }
    }

    // 3b. Alt+printable → ESC prefix + char (Meta sends ESC, e.g. Alt+B).
    if !ctrl && alt {
        if let Some(c) = keys::key_to_char(vk) {
            let c = transform_char(c, shift, caps);
            let mut bytes = vec![0x1b];
            bytes.extend(encode_char(c));
            return KeyAction::PassThrough(bytes);
        }
    }

    // 4. Special keys → VT escape sequences (Enter, arrows, F-keys, …).
    if let Some(seq) = vt_sequence(vk, ctrl, shift, alt) {
        return KeyAction::PassThrough(seq);
    }

    // 5. Everything else is ignored.
    KeyAction::Ignore
}

/// The final character for a printable key. Shift applies the full US-layout
/// transform (uppercase letters plus shifted symbols); CapsLock alone only
/// uppercases letters — it never shifts symbols and, unlike a real Shift
/// toggle, does not invert Shift (Shift+letter stays uppercase).
fn transform_char(c: char, shift: bool, caps: bool) -> char {
    if shift {
        keys::shift_char(c)
    } else if caps && c.is_ascii_lowercase() {
        c.to_ascii_uppercase()
    } else {
        c
    }
}

/// Generate the VT escape sequence for a special key, or `None` when `vk` is
/// not a key with a dedicated sequence.
///
/// Covers Enter (`\r`), Backspace (`\x08`), Tab / Shift+Tab (`\t` /
/// `\x1b[Z`), Esc (`\x1b`), arrow keys (with the xterm modifier parameter
/// `\x1b[1;{mod}{letter}` when Ctrl/Shift/Alt is held), Home/End
/// (`\x1b[H`/`\x1b[F`), PgUp/PgDn/Insert/Delete (`\x1b[5~`/`\x1b[6~`/
/// `\x1b[2~`/`\x1b[3~`) and F1–F12 (`\x1b[11~`…`\x1b[24~`).
pub fn vt_sequence(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<Vec<u8>> {
    let mod_code = modifier_code(ctrl, shift, alt);

    // Single-control-character keys.
    match vk {
        0x0D => return Some(b"\r".to_vec()), // Enter → CR
        // Backspace → DEL (`\x7f`), not BS (`\x08`). ConPTY converts the raw
        // byte to a key event and reads `\x08` as Ctrl+H, whose console
        // binding is *delete word* — so a plain `\x08` backspace eats the whole
        // preceding word, or the entire line when there is no space. `\x7f`
        // maps to a plain Backspace key event (single-char delete). This is the
        // same convention Windows Terminal / alacritty write to the ConPTY
        // input. Ctrl+Backspace keeps `\x08`, which cmd binds to delete-word.
        0x08 => {
            return Some(if ctrl { b"\x08".to_vec() } else { b"\x7f".to_vec() });
        }
        0x1B => return Some(b"\x1b".to_vec()), // Esc → ESC
        // Tab → HT; Shift+Tab → back-tab.
        0x09 => return Some(if shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() }),
        _ => {}
    }

    // Arrow keys → CSI A/B/C/D with optional modifier parameter.
    let arrow = match vk {
        0x26 => Some('A'), // Up
        0x28 => Some('B'), // Down
        0x27 => Some('C'), // Right
        0x25 => Some('D'), // Left
        _ => None,
    };
    if let Some(code) = arrow {
        return Some(if mod_code == 1 {
            format!("\x1b[{code}").into_bytes()
        } else {
            format!("\x1b[1;{mod_code}{code}").into_bytes()
        });
    }

    // Home / End.
    match vk {
        0x24 => {
            return Some(if mod_code == 1 {
                b"\x1b[H".to_vec()
            } else {
                format!("\x1b[1;{mod_code}H").into_bytes()
            });
        }
        0x23 => {
            return Some(if mod_code == 1 {
                b"\x1b[F".to_vec()
            } else {
                format!("\x1b[1;{mod_code}F").into_bytes()
            });
        }
        _ => {}
    }

    // PgUp / PgDn / Insert / Delete → CSI {n}~.
    let tilde = match vk {
        0x21 => Some('5'), // PgUp
        0x22 => Some('6'), // PgDn
        0x2D => Some('2'), // Insert
        0x2E => Some('3'), // Delete
        _ => None,
    };
    if let Some(code) = tilde {
        return Some(if mod_code == 1 {
            format!("\x1b[{code}~").into_bytes()
        } else {
            format!("\x1b[{code};{mod_code}~").into_bytes()
        });
    }

    // Function keys F1–F12 (the standard xterm indices skip 16 and 22).
    if (0x70..=0x7B).contains(&vk) {
        const FKEY_CODES: [u8; 12] = [11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 23, 24];
        let code = FKEY_CODES[(vk - 0x70) as usize];
        return Some(if mod_code == 1 {
            format!("\x1b[{code}~").into_bytes()
        } else {
            format!("\x1b[{code};{mod_code}~").into_bytes()
        });
    }

    None
}

/// Plain `Ctrl` combinations → the ASCII control byte a shell expects.
///
/// `Ctrl+letter` is `letter - 0x40` (0x01–0x1a). The bracket keys are the
/// specials that do not follow the formula: `Ctrl+[` → ESC (0x1b),
/// `Ctrl+\` → FS (0x1c), `Ctrl+]` → GS (0x1d); `Ctrl+_` (Shift+-) → US (0x1f)
/// and `Ctrl+^` (Shift+6) → RS (0x1e). `Ctrl+D` intentionally passes through
/// (0x04) so the shell can interpret EOF — it is never intercepted.
fn ctrl_passthrough(vk: u16, shift: bool) -> Option<Vec<u8>> {
    if (0x41..=0x5A).contains(&vk) {
        return Some(vec![(vk - 0x40) as u8]);
    }
    match vk {
        0x20 => Some(vec![0x00]),          // Ctrl+Space → NUL
        0xDB => Some(vec![0x1b]),          // Ctrl+[ → ESC
        0xDC => Some(vec![0x1c]),          // Ctrl+\ → FS
        0xDD => Some(vec![0x1d]),          // Ctrl+] → GS
        0xBD if shift => Some(vec![0x1f]), // Ctrl+_ → US
        0x36 if shift => Some(vec![0x1e]), // Ctrl+^ → RS
        _ => None,
    }
}

/// xterm modifier parameter: 1 + Shift(1) + Alt(2) + Ctrl(4).
fn modifier_code(ctrl: bool, shift: bool, alt: bool) -> u8 {
    1 + (shift as u8) + (alt as u8 * 2) + (ctrl as u8 * 4)
}

/// Encode a character as UTF-8 bytes.
fn encode_char(c: char) -> Vec<u8> {
    let mut buf = [0u8; 4];
    c.encode_utf8(&mut buf).as_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Map through the built-in default keymap, mirroring what `map_key`
    /// provided before it was folded into [`map_key_with`].
    fn map_default(vk: u16, ctrl: bool, shift: bool, alt: bool, focused: bool) -> KeyAction {
        map_key_with(vk, ctrl, shift, alt, focused, &Keymap::default(), false)
    }

    /// Map with the CapsLock toggle engaged.
    fn map_default_caps(vk: u16, shift: bool) -> KeyAction {
        map_key_with(vk, false, shift, false, true, &Keymap::default(), true)
    }

    #[test]
    fn app_actions_bindings() {
        // Ctrl+Shift+T
        assert_eq!(map_default('T' as u16, true, true, false, true), KeyAction::App(AppAction::NewTab));
        // Ctrl+Shift+W
        assert_eq!(map_default('W' as u16, true, true, false, true), KeyAction::App(AppAction::CloseTab));
        // Ctrl+Shift+Q
        assert_eq!(map_default('Q' as u16, true, true, false, true), KeyAction::App(AppAction::Quit));
        // Shift+右 = 导航
        assert_eq!(
            map_default(0x27, false, true, false, true),
            KeyAction::App(AppAction::NavigateTab(MoveDir::Right))
        );
        // Ctrl+Shift+下 = 移动 tab
        assert_eq!(
            map_default(0x28, true, true, false, true),
            KeyAction::App(AppAction::MoveTab(MoveDir::Down))
        );
        // Ctrl+C 透传
        assert_eq!(map_default('C' as u16, true, false, false, true), KeyAction::PassThrough(vec![0x03]));
        // Ctrl+D 透传(永不拦截)
        assert_eq!(map_default('D' as u16, true, false, false, true), KeyAction::PassThrough(vec![0x04]));
        // Ctrl+Shift+C = 复制, Ctrl+Shift+V = 粘贴
        assert_eq!(map_default('C' as u16, true, true, false, true), KeyAction::App(AppAction::Copy));
        assert_eq!(map_default('V' as u16, true, true, false, true), KeyAction::App(AppAction::Paste));
        // Ctrl+Shift+F = 全屏高切换
        assert_eq!(
            map_default('F' as u16, true, true, false, true),
            KeyAction::App(AppAction::ToggleFullHeight)
        );
        // Shift+Insert = 粘贴
        assert_eq!(map_default(0x2D, false, true, false, true), KeyAction::App(AppAction::Paste));
        // 普通字符键透传
        assert_eq!(map_default('A' as u16, false, false, false, true), KeyAction::PassThrough(b"a".to_vec()));
        // Shift+PgUp / Shift+PgDn = 滚动(不产生 AppAction,由 scroll 单独处理,这里返回 Ignore)
        assert_eq!(map_default(0x21, false, true, false, true), KeyAction::Ignore); // Shift+PgUp 交给滚动逻辑
    }

    #[test]
    fn ctrl_zoom_bindings() {
        // Ctrl+= → ZoomIn (0xBB is '=' on the US layout).
        assert_eq!(map_default(0xBB, true, false, false, true), KeyAction::App(AppAction::ZoomIn));
        // Ctrl+- → ZoomOut (0xBD is '-').
        assert_eq!(map_default(0xBD, true, false, false, true), KeyAction::App(AppAction::ZoomOut));
        // Ctrl+Shift+- must stay the Ctrl+_ → US control byte, not ZoomOut.
        assert_eq!(map_default(0xBD, true, true, false, true), KeyAction::PassThrough(vec![0x1f]));
    }

    #[test]
    fn vt_sequences_for_special_keys() {
        assert_eq!(vt_sequence(0x26, false, false, false), Some(b"\x1b[A".to_vec()));  // Up
        assert_eq!(vt_sequence(0x0D, false, false, false), Some(b"\r".to_vec()));      // Enter
        assert_eq!(vt_sequence(0x09, false, true, false), Some(b"\x1b[Z".to_vec()));   // Shift+Tab
        assert_eq!(vt_sequence(0x21, false, false, false), Some(b"\x1b[5~".to_vec())); // PgUp
    }

    #[test]
    fn backspace_sends_del_not_bs() {
        // Plain Backspace must be `\x7f` (DEL): ConPTY converts the raw byte to
        // a key event, and `\x08` reads as Ctrl+H — which cmd binds to delete
        // word, the reported bug (deletes everything before a space, or the
        // whole line). Ctrl+Backspace keeps `\x08` (cmd's delete-word binding).
        assert_eq!(
            map_default(0x08, false, false, false, true),
            KeyAction::PassThrough(vec![0x7f])
        );
        assert_eq!(
            map_default(0x08, true, false, false, true),
            KeyAction::PassThrough(vec![0x08])
        );
    }

    #[test]
    fn ctrl_letter_control_bytes() {
        // Every Ctrl+letter maps to c - 0x40.
        for (letter, ctl) in [
            ('A', 0x01), ('B', 0x02), ('C', 0x03), ('D', 0x04), ('E', 0x05), ('Z', 0x1a),
        ] {
            assert_eq!(
                map_default(letter as u16, true, false, false, true),
                KeyAction::PassThrough(vec![ctl]),
                "Ctrl+{letter}"
            );
        }
    }

    #[test]
    fn ctrl_special_bracket_keys() {
        // Ctrl+[ → ESC, Ctrl+\ → FS, Ctrl+] → GS.
        assert_eq!(map_default(0xDB, true, false, false, true), KeyAction::PassThrough(vec![0x1b]));
        assert_eq!(map_default(0xDC, true, false, false, true), KeyAction::PassThrough(vec![0x1c]));
        assert_eq!(map_default(0xDD, true, false, false, true), KeyAction::PassThrough(vec![0x1d]));
        // Ctrl+_ (Ctrl+Shift+-) → US.
        assert_eq!(map_default(0xBD, true, true, false, true), KeyAction::PassThrough(vec![0x1f]));
    }

    #[test]
    fn shifted_letters_and_symbols_pass_through_uppercased() {
        // Pure Shift transform: base char 'a' → 'A', '1' → '!', ';' → ':'.
        assert_eq!(map_default('A' as u16, false, true, false, true), KeyAction::PassThrough(b"A".to_vec()));
        assert_eq!(map_default(0x31, false, true, false, true), KeyAction::PassThrough(b"!".to_vec()));
        assert_eq!(map_default(0xBA, false, true, false, true), KeyAction::PassThrough(b":".to_vec()));
    }

    #[test]
    fn unfocused_suppresses_app_actions_only() {
        // App bindings are suppressed when not focused...
        assert_eq!(map_default('T' as u16, true, true, false, false), KeyAction::PassThrough(vec![0x14]));
        // ...while plain passthrough is unchanged.
        assert_eq!(map_default('A' as u16, false, false, false, false), KeyAction::PassThrough(b"a".to_vec()));
        assert_eq!(map_default(0x0D, false, false, false, false), KeyAction::PassThrough(b"\r".to_vec()));
    }

    #[test]
    fn alt_letter_prefixes_escape() {
        assert_eq!(map_default('B' as u16, false, false, true, true), KeyAction::PassThrough(b"\x1bb".to_vec()));
    }

    #[test]
    fn map_key_with_honors_overridden_keymap() {
        use crate::input::keymap::Keymap;
        let mut over = std::collections::BTreeMap::new();
        over.insert("new_tab".into(), "ctrl+shift+n".into());
        let km = Keymap::from_named(&over).unwrap();
        // New combo hits…
        assert_eq!(
            map_key_with('N' as u16, true, true, false, true, &km, false),
            KeyAction::App(AppAction::NewTab)
        );
        // …and the old combo no longer does.
        assert_eq!(
            map_key_with('T' as u16, true, true, false, true, &km, false),
            KeyAction::PassThrough(vec![0x14]) // ctrl+shift+t → falls through to control byte
        );
    }

    #[test]
    fn caps_lock_uppercases_letters_only_and_keeps_shift() {
        // CapsLock alone uppercases letters…
        assert_eq!(map_default_caps('A' as u16, false), KeyAction::PassThrough(b"A".to_vec()));
        assert_eq!(map_default_caps('Z' as u16, false), KeyAction::PassThrough(b"Z".to_vec()));
        // …but never shifts symbols (CapsLock+1 stays '1', not '!').
        assert_eq!(map_default_caps('1' as u16, false), KeyAction::PassThrough(b"1".to_vec()));
        // Shift is not inverted by CapsLock: Shift+letter stays uppercase, and
        // a real Shift still produces the shifted symbol.
        assert_eq!(map_default_caps('A' as u16, true), KeyAction::PassThrough(b"A".to_vec()));
        assert_eq!(map_default_caps('1' as u16, true), KeyAction::PassThrough(b"!".to_vec()));
        // Non-letter printable (space) is unaffected.
        assert_eq!(map_default_caps(' ' as u16, false), KeyAction::PassThrough(b" ".to_vec()));
    }
}
