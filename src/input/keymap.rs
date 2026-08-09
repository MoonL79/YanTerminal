//! Configurable keybindings: a `Combo` (virtual key + modifiers) parser and
//! the `Keymap` lookup table (Combo → AppAction), built from a default table
//! overlaid with the user's `[keybindings]` TOML entries. Pure and safe —
//! no Win32, no I/O — so the whole mapping is unit-testable.

use std::collections::{BTreeMap, HashMap};

use super::{AppAction, MoveDir};

/// A key combination: a virtual-key code plus optional modifier state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Combo {
    pub vk: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Combo {
    /// Parse `"ctrl+shift+t"`, `"f12"`, `"ctrl+="`. Case-insensitive; modifier
    /// order is arbitrary. Key names: `a-z`, `0-9`, `f1..f12`, `enter`, `tab`,
    /// `esc`, `space`, `backspace`, `delete`/`del`, `insert`, `home`, `end`,
    /// `pgup`/`pageup`, `pgdn`/`pagedown`, `up`, `down`, `left`, `right`, and
    /// the symbols `= - , . / [ ] ; ' \`` `\` ``\``. Errors on anything else.
    pub fn parse(s: &str) -> Result<Combo, String> {
        let mut vk: Option<u16> = None;
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        for part in s.split('+') {
            let p = part.trim().to_ascii_lowercase();
            match p.as_str() {
                "ctrl" => ctrl = true,
                "shift" => shift = true,
                "alt" => alt = true,
                "up" => vk = Some(0x26),
                "down" => vk = Some(0x28),
                "left" => vk = Some(0x25),
                "right" => vk = Some(0x27),
                "enter" | "return" => vk = Some(0x0D),
                "tab" => vk = Some(0x09),
                "esc" | "escape" => vk = Some(0x1B),
                "space" => vk = Some(0x20),
                "backspace" => vk = Some(0x08),
                "delete" | "del" => vk = Some(0x2E),
                "insert" => vk = Some(0x2D),
                "home" => vk = Some(0x24),
                "end" => vk = Some(0x23),
                "pgup" | "pageup" => vk = Some(0x21),
                "pgdn" | "pagedown" => vk = Some(0x22),
                _ => {
                    if p.len() == 1 {
                        let c = p.chars().next().unwrap();
                        if ('a'..='z').contains(&c) {
                            vk = Some(c as u16 - 0x20); // uppercase letter vk
                        } else if ('0'..='9').contains(&c) {
                            vk = Some(0x30 + (c as u16 - '0' as u16));
                        } else if let Some(sym) = symbol_vk(c) {
                            vk = Some(sym);
                        } else {
                            return Err(format!("unknown key name in combo: {s}"));
                        }
                    } else if let Some(f) = parse_fkey(&p) {
                        vk = Some(f);
                    } else {
                        return Err(format!("unknown key name in combo: {s}"));
                    }
                }
            }
        }
        let vk = vk.ok_or_else(|| format!("combo has no key: {s}"))?;
        Ok(Combo { vk, ctrl, shift, alt })
    }

    /// Canonical form: modifiers in `ctrl,shift,alt` order, then the key —
    /// `"ctrl+shift+t"`, `"f12"`, `"ctrl+="`.
    pub fn format(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("ctrl".into());
        }
        if self.shift {
            parts.push("shift".into());
        }
        if self.alt {
            parts.push("alt".into());
        }
        parts.push(vk_name(self.vk));
        parts.join("+")
    }

    /// RegisterHotKey modifier bits: MOD_ALT=0x0001, MOD_CONTROL=0x0002,
    /// MOD_SHIFT=0x0004. MOD_NOREPEAT is OR'd in by the caller (`hotkey.rs`).
    pub fn modifiers(&self) -> u32 {
        let mut m = 0u32;
        if self.alt {
            m |= 0x0001;
        }
        if self.ctrl {
            m |= 0x0002;
        }
        if self.shift {
            m |= 0x0004;
        }
        m
    }
}

/// Symbol → virtual-key on the US layout.
fn symbol_vk(c: char) -> Option<u16> {
    Some(match c {
        '=' => 0xBB, '-' => 0xBD, ',' => 0xBC, '.' => 0xBE, '/' => 0xBF,
        '[' => 0xDB, ']' => 0xDD, ';' => 0xBA, '\'' => 0xDE, '`' => 0xC0,
        '\\' => 0xDC,
        _ => return None,
    })
}

/// `"f1".."f12"` → 0x70..0x7B.
fn parse_fkey(s: &str) -> Option<u16> {
    let rest = s.strip_prefix('f')?;
    let n: u16 = rest.parse().ok()?;
    (1..=12).contains(&n).then_some(0x70 + n - 1)
}

/// Inverse of the parse key names (used by [`Combo::format`]).
fn vk_name(vk: u16) -> String {
    match vk {
        0x20 => "space".into(), 0x0D => "enter".into(), 0x09 => "tab".into(),
        0x1B => "esc".into(), 0x08 => "backspace".into(), 0x2E => "delete".into(),
        0x2D => "insert".into(), 0x24 => "home".into(), 0x23 => "end".into(),
        0x21 => "pgup".into(), 0x22 => "pgdn".into(),
        0x26 => "up".into(), 0x28 => "down".into(), 0x25 => "left".into(), 0x27 => "right".into(),
        0x30..=0x39 => (((vk - 0x30) as u8 + b'0') as char).to_string(),
        0x41..=0x5A => (((vk - 0x41) as u8 + b'a') as char).to_string(),
        0x70..=0x7B => format!("f{}", vk - 0x70 + 1),
        0xBA => ";".into(), 0xBB => "=".into(), 0xBC => ",".into(), 0xBD => "-".into(),
        0xBE => ".".into(), 0xBF => "/".into(), 0xC0 => "`".into(), 0xDB => "[".into(),
        0xDC => "\\".into(), 0xDD => "]".into(), 0xDE => "'".into(),
        _ => format!("vk_{vk:x}"),
    }
}

/// Combo → AppAction lookup, plus the serializable "action name → combo string"
/// view the settings panel edits.
pub struct Keymap {
    map: HashMap<Combo, AppAction>,
    named: BTreeMap<String, String>,
}

/// Every bindable action name → its `AppAction`. The settings panel and
/// `from_named` enumerate actions through this.
pub const ACTION_NAMES: &[(&str, AppAction)] = &[
    ("toggle_visible", AppAction::ToggleVisible),
    ("new_tab", AppAction::NewTab),
    ("close_tab", AppAction::CloseTab),
    ("quit", AppAction::Quit),
    ("copy", AppAction::Copy),
    ("paste", AppAction::Paste),
    ("paste2", AppAction::Paste),
    ("toggle_full_height", AppAction::ToggleFullHeight),
    ("move_tab_up", AppAction::MoveTab(MoveDir::Up)),
    ("move_tab_down", AppAction::MoveTab(MoveDir::Down)),
    ("move_tab_left", AppAction::MoveTab(MoveDir::Left)),
    ("move_tab_right", AppAction::MoveTab(MoveDir::Right)),
    ("navigate_up", AppAction::NavigateTab(MoveDir::Up)),
    ("navigate_down", AppAction::NavigateTab(MoveDir::Down)),
    ("navigate_left", AppAction::NavigateTab(MoveDir::Left)),
    ("navigate_right", AppAction::NavigateTab(MoveDir::Right)),
    ("zoom_in", AppAction::ZoomIn),
    ("zoom_out", AppAction::ZoomOut),
    ("open_settings", AppAction::OpenSettings),
];

/// The default combos — exactly the pre-refactor `app_action` table plus
/// `open_settings` (the spec §3.2 table).
pub const DEFAULT_COMBOS: &[(&str, &str)] = &[
    ("toggle_visible", "f12"),
    ("new_tab", "ctrl+shift+t"),
    ("close_tab", "ctrl+shift+w"),
    ("quit", "ctrl+shift+q"),
    ("copy", "ctrl+shift+c"),
    ("paste", "ctrl+shift+v"),
    ("paste2", "shift+insert"),
    ("toggle_full_height", "ctrl+shift+f"),
    ("move_tab_up", "ctrl+shift+up"),
    ("move_tab_down", "ctrl+shift+down"),
    ("move_tab_left", "ctrl+shift+left"),
    ("move_tab_right", "ctrl+shift+right"),
    ("navigate_up", "shift+up"),
    ("navigate_down", "shift+down"),
    ("navigate_left", "shift+left"),
    ("navigate_right", "shift+right"),
    ("zoom_in", "ctrl+="),
    ("zoom_out", "ctrl+-"),
    ("open_settings", "ctrl+,"),
];

impl Keymap {
    /// The built-in default bindings.
    pub fn default() -> Keymap {
        let named: BTreeMap<String, String> =
            DEFAULT_COMBOS.iter().map(|(n, c)| (n.to_string(), c.to_string())).collect();
        Keymap::from_named(&named).expect("default combos are valid")
    }

    /// Defaults overlaid with `overrides` (the `[keybindings]` table). Unknown
    /// action names are warned and ignored; a known name whose combo fails to
    /// parse returns `Err` with the parse message.
    pub fn from_named(overrides: &BTreeMap<String, String>) -> Result<Keymap, String> {
        let mut named: BTreeMap<String, String> =
            DEFAULT_COMBOS.iter().map(|(n, c)| (n.to_string(), c.to_string())).collect();
        for (name, combo) in overrides {
            if !ACTION_NAMES.iter().any(|(n, _)| *n == name) {
                log::warn!("keybindings: unknown action name ignored: {name}");
                continue;
            }
            Combo::parse(combo)?; // validate before mutating
            named.insert(name.clone(), combo.clone());
        }
        let mut map = HashMap::new();
        for (name, combo) in &named {
            let action = ACTION_NAMES
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, a)| *a)
                .expect("only known names reach here");
            let c = Combo::parse(combo).expect("validated above");
            map.insert(c, action);
        }
        Ok(Keymap { map, named })
    }

    /// The action bound to `(vk, ctrl, shift, alt)`, if any.
    pub fn lookup(&self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<AppAction> {
        self.map.get(&Combo { vk, ctrl, shift, alt }).copied()
    }

    /// The `action name → combo string` view (used by the settings panel).
    pub fn named(&self) -> &BTreeMap<String, String> {
        &self.named
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_format_round_trip() {
        for s in ["f12", "ctrl+shift+t", "shift+insert", "ctrl+=", "ctrl+-", "ctrl+,", "shift+up", "ctrl+shift+left"] {
            let c = Combo::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"));
            assert_eq!(c.format(), s, "format must round-trip {s}");
        }
    }

    #[test]
    fn parse_case_and_order_insensitive() {
        assert_eq!(Combo::parse("CTRL+SHIFT+T").unwrap(), Combo { vk: 0x54, ctrl: true, shift: true, alt: false });
        assert_eq!(Combo::parse("shift+ctrl+t").unwrap(), Combo { vk: 0x54, ctrl: true, shift: true, alt: false });
        assert_eq!(Combo::parse("F12").unwrap(), Combo { vk: 0x7B, ctrl: false, shift: false, alt: false });
    }

    #[test]
    fn parse_symbol_keys() {
        assert_eq!(Combo::parse("ctrl+=").unwrap(), Combo { vk: 0xBB, ctrl: true, shift: false, alt: false });
        assert_eq!(Combo::parse("ctrl+-").unwrap(), Combo { vk: 0xBD, ctrl: true, shift: false, alt: false });
        assert_eq!(Combo::parse("ctrl+,").unwrap(), Combo { vk: 0xBC, ctrl: true, shift: false, alt: false });
    }

    #[test]
    fn parse_errors() {
        assert!(Combo::parse("").is_err());
        assert!(Combo::parse("ctrl+shift").is_err()); // no main key
        assert!(Combo::parse("ctrl+notakey").is_err());
        assert!(Combo::parse("f13").is_err());
    }

    #[test]
    fn modifiers_bits() {
        let c = Combo { vk: 0x54, ctrl: true, shift: true, alt: true };
        assert_eq!(c.modifiers(), 0x0001 | 0x0002 | 0x0004);
        assert_eq!(Combo::parse("f12").unwrap().modifiers(), 0);
    }

    #[test]
    fn default_lookup_matches_legacy_table() {
        let km = Keymap::default();
        assert_eq!(km.lookup(0x54, true, true, false), Some(AppAction::NewTab));      // ctrl+shift+t
        assert_eq!(km.lookup(0x57, true, true, false), Some(AppAction::CloseTab));    // ctrl+shift+w
        assert_eq!(km.lookup(0x27, false, true, false), Some(AppAction::NavigateTab(MoveDir::Right)));
        assert_eq!(km.lookup(0x28, true, true, false), Some(AppAction::MoveTab(MoveDir::Down)));
        assert_eq!(km.lookup(0x2D, false, true, false), Some(AppAction::Paste));      // shift+insert
        assert_eq!(km.lookup(0xBB, true, false, false), Some(AppAction::ZoomIn));     // ctrl+=
        assert_eq!(km.lookup(0xBC, true, false, false), Some(AppAction::OpenSettings)); // ctrl+,
        assert_eq!(km.lookup(0x7B, false, false, false), Some(AppAction::ToggleVisible)); // f12
        // Unbound combos miss.
        assert_eq!(km.lookup(0x54, true, true, true), None); // with alt → different combo
        assert_eq!(km.lookup(0x41, false, false, false), None);
    }

    #[test]
    fn from_named_overrides_ignores_unknown_errors_on_bad() {
        let mut over = BTreeMap::new();
        over.insert("new_tab".into(), "ctrl+shift+n".into());
        over.insert("nonsense_action".into(), "ctrl+shift+x".into()); // ignored
        let km = Keymap::from_named(&over).unwrap();
        assert_eq!(km.lookup(0x4E, true, true, false), Some(AppAction::NewTab)); // 'N'
        assert_eq!(km.lookup(0x54, true, true, false), None); // old ctrl+shift+t unbound
        // Named view reflects the override.
        assert_eq!(km.named().get("new_tab").map(String::as_str), Some("ctrl+shift+n"));

        // A known action with an unparseable combo is an error.
        let mut bad = BTreeMap::new();
        bad.insert("new_tab".into(), "not+a+real+key".into());
        assert!(Keymap::from_named(&bad).is_err());
    }

    #[test]
    fn action_names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (n, _) in ACTION_NAMES {
            assert!(seen.insert(*n), "duplicate action name: {n}");
        }
    }
}
