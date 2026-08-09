//! Theme resolution: merge Windows Terminal schemes, built-in themes, and TOML
//! overrides into the final [`Theme`].

use crate::config::model::{Rgb, Theme};
use crate::config::wt_import::{WtImport, WtScheme};

/// Resolve the final [`Theme`].
///
/// Precedence, lowest to highest:
/// 1. [`Theme::default_dark`]
/// 2. a Windows Terminal scheme whose `name` equals `theme_name`, if present
/// 3. a built-in theme named by `theme_name` (`"yakuake"` / `"xterm"`)
/// 4. explicit TOML overrides (`overrides`) — these always win
///
/// `overrides` is a TOML table value holding the merged contents of the user's
/// `[theme.colors]` and `[theme.tab_bar]` sections (possibly empty). Color
/// values are `#rrggbb` hex strings parsed with [`Rgb::parse_hex`].
pub fn resolve_theme(theme_name: &str, overrides: &toml::Value, wt: &Option<WtImport>) -> Theme {
    let mut theme = Theme::default_dark();

    let builtin = match theme_name {
        "yakuake" => Some(Theme::default_dark()),
        "xterm" => Some(Theme::xterm_default()),
        _ => None,
    };

    let wt_scheme = wt.as_ref().and_then(|w| w.schemes.iter().find(|s| s.name == theme_name));

    if let Some(scheme) = wt_scheme {
        apply_wt_scheme(&mut theme, scheme);
    } else if let Some(builtin) = builtin {
        theme = builtin;
    }

    apply_overrides(&mut theme, overrides);
    theme
}

fn apply_wt_scheme(theme: &mut Theme, scheme: &WtScheme) {
    if let Some(c) = scheme.foreground {
        theme.foreground = c;
    }
    if let Some(c) = scheme.background {
        theme.background = c;
    }
    if let Some(c) = scheme.cursor {
        theme.cursor = c;
    }
    if let Some(c) = scheme.selection_bg {
        theme.selection_bg = c;
    }
    if let Some(c) = scheme.selection_fg {
        theme.selection_fg = c;
    }
    if let Some(ansi) = scheme.ansi {
        for (i, c) in ansi.iter().enumerate() {
            if let Some(rgb) = c {
                if i < 8 {
                    theme.normal[i] = *rgb;
                } else {
                    theme.bright[i - 8] = *rgb;
                }
            }
        }
    }
}

/// Simple one-key-to-one-field theme colors, override-keyed by the same name.
const SIMPLE_FIELDS: [&str; 6] =
    ["background", "foreground", "cursor", "cursor_text", "selection_bg", "selection_fg"];

/// Flat override names for the 16 ANSI colors (index into normal/bright).
const ANSI_FLAT: [(&str, usize); 16] = [
    ("black", 0),
    ("red", 1),
    ("green", 2),
    ("yellow", 3),
    ("blue", 4),
    ("magenta", 5),
    ("cyan", 6),
    ("white", 7),
    ("bright_black", 8),
    ("bright_red", 9),
    ("bright_green", 10),
    ("bright_yellow", 11),
    ("bright_blue", 12),
    ("bright_magenta", 13),
    ("bright_cyan", 14),
    ("bright_white", 15),
];

/// Color names inside a nested `normal` / `bright` override table.
const ANSI_NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

/// Apply the merged `[theme.colors]` / `[theme.tab_bar]` overrides on top of a
/// theme. Recognizes simple fields, flat and nested 16-color names, and the
/// four tab-bar color slots.
fn apply_overrides(theme: &mut Theme, overrides: &toml::Value) {
    let table = match overrides.as_table() {
        Some(t) => t,
        None => return,
    };

    for key in SIMPLE_FIELDS {
        if let Some(rgb) = table.get(key).and_then(|v| v.as_str()).and_then(Rgb::parse_hex) {
            match key {
                "background" => theme.background = rgb,
                "foreground" => theme.foreground = rgb,
                "cursor" => theme.cursor = rgb,
                "cursor_text" => theme.cursor_text = rgb,
                "selection_bg" => theme.selection_bg = rgb,
                "selection_fg" => theme.selection_fg = rgb,
                _ => unreachable!("SIMPLE_FIELDS covered"),
            }
        }
    }

    for (name, idx) in ANSI_FLAT {
        if let Some(rgb) = table.get(name).and_then(|v| v.as_str()).and_then(Rgb::parse_hex) {
            if idx < 8 {
                theme.normal[idx] = rgb;
            } else {
                theme.bright[idx - 8] = rgb;
            }
        }
    }

    // Nested `normal = { black = "...", ... }` / `bright = { ... }` tables.
    for (table_name, is_bright) in [("normal", false), ("bright", true)] {
        if let Some(t) = table.get(table_name).and_then(|v| v.as_table()) {
            for (i, name) in ANSI_NAMES.iter().enumerate() {
                if let Some(rgb) = t.get(*name).and_then(|v| v.as_str()).and_then(Rgb::parse_hex) {
                    if is_bright {
                        theme.bright[i] = rgb;
                    } else {
                        theme.normal[i] = rgb;
                    }
                }
            }
        }
    }

    let tab = &mut theme.tab_bar;
    let tab_slots = [
        ("active_bg", &mut tab.active_bg),
        ("active_fg", &mut tab.active_fg),
        ("inactive_bg", &mut tab.inactive_bg),
        ("inactive_fg", &mut tab.inactive_fg),
    ];
    for (key, slot) in tab_slots {
        if let Some(rgb) = table.get(key).and_then(|v| v.as_str()).and_then(Rgb::parse_hex) {
            *slot = rgb;
        }
    }
}
