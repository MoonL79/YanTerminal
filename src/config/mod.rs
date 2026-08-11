//! Configuration: data model, TOML loading, and Windows Terminal import.
//!
//! Loading merges three layers, lowest priority first:
//! 1. built-in defaults ([`model::Config::default_config`])
//! 2. Windows Terminal settings ([`wt_import::load_wt_settings`]) — only for
//!    font face/size and background opacity, and only when the TOML does NOT
//!    set those keys explicitly
//! 3. `%APPDATA%\YanTerminal\config.toml` (parsed by [`load_config`])
//!
//! The final [`model::Theme`] is resolved by [`theme::resolve_theme`] from the
//! requested theme name plus the TOML `[theme.colors]` / `[theme.tab_bar]`
//! overrides.

pub mod model;
pub mod theme;
pub mod wt_import;

use std::collections::BTreeMap;
use std::path::PathBuf;

use model::*;
use serde::Deserialize;
use theme::resolve_theme;
use wt_import::{load_wt_settings, WtImport};

/// Path to the user configuration file: `%APPDATA%\YanTerminal\config.toml`.
pub fn config_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|d| PathBuf::from(d).join("YanTerminal").join("config.toml"))
}

/// Load the configuration by merging defaults <- Windows Terminal <- TOML.
///
/// A missing or unreadable `config.toml` is not an error; the loader falls
/// back to defaults (with Windows Terminal reuse where applicable).
pub fn load_config() -> Config {
    let wt = load_wt_settings();

    match config_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(text) => load_with_wt(&text, &wt),
        None => {
            log::debug!("No config.toml found; using defaults");
            assemble(
                ConfigFile::default(),
                &wt,
                &Presence::default(),
                &toml::Value::Table(toml::Table::new()),
            )
        }
    }
}

/// Parse TOML from a string into a [`Config`].
///
/// Pure function (no Windows Terminal import, no filesystem) so tests and other
/// callers can build a configuration deterministically.
pub fn load_from_str(toml: &str) -> Config {
    load_with_wt(toml, &None)
}

/// Which keys the TOML explicitly set, so Windows Terminal reuse only fills in
/// the gaps (spec: WT is a fallback, not an override).
#[derive(Debug, Clone, Copy, Default)]
struct Presence {
    font_family: bool,
    font_size: bool,
    opacity: bool,
}

/// The deserializable subset of [`Config`]. The final [`Theme`] is computed
/// afterwards by [`resolve_theme`], so it is intentionally absent here.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct ConfigFile {
    shell: Shell,
    background: Background,
    behavior: Behavior,
    display: Display,
    font: Font,
    tab_font: Font,
    theme_name: String,
    scrollback: usize,
    tab_dock: Dock,
    tab_max_width: f32,
    window_dock: Dock,
    full_height: bool,
    keybindings: BTreeMap<String, String>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        ConfigFile {
            shell: Shell::default(),
            background: Background::default(),
            behavior: Behavior::default(),
            display: Display::default(),
            font: Font::default(),
            tab_font: Font::default(),
            theme_name: "yakuake".to_string(),
            scrollback: 10000,
            tab_dock: Dock::Top,
            tab_max_width: 180.0,
            window_dock: Dock::Top,
            full_height: false,
            keybindings: BTreeMap::new(),
        }
    }
}

fn load_with_wt(toml: &str, wt: &Option<WtImport>) -> Config {
    let root: toml::Value = match toml.parse() {
        Ok(v) => v,
        Err(e) => {
            log::warn!("config.toml parse error: {}", e);
            return assemble(
                ConfigFile::default(),
                wt,
                &Presence::default(),
                &toml::Value::Table(toml::Table::new()),
            );
        }
    };

    // Detect explicit presence BEFORE deserializing; with `#[serde(default)]`
    // an omitted key and an explicit default are indistinguishable afterwards.
    let presence = Presence {
        font_family: root.get("font").and_then(|f| f.get("family")).is_some(),
        font_size: root.get("font").and_then(|f| f.get("size")).is_some(),
        opacity: root.get("background").and_then(|b| b.get("opacity")).is_some(),
    };

    let mut file: ConfigFile = match root.clone().try_into() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("config.toml field error: {}", e);
            ConfigFile::default()
        }
    };

    // The documented schema puts the theme name under `[theme] name`, but
    // `ConfigFile` deserializes a top-level `theme_name` field. Read it from
    // the raw value so `[theme] name = "xterm"` (or any WT scheme name)
    // actually selects the theme instead of being silently dropped.
    if let Some(name) = root.get("theme").and_then(|t| t.get("name")).and_then(|v| v.as_str()) {
        file.theme_name = name.to_string();
    }

    let overrides = extract_theme_overrides(&root);
    assemble(file, wt, &presence, &overrides)
}

fn assemble(
    file: ConfigFile,
    wt: &Option<WtImport>,
    presence: &Presence,
    overrides: &toml::Value,
) -> Config {
    let mut file = file;

    // Windows Terminal fallbacks only fill keys the TOML did not set.
    if let Some(wt) = wt {
        if !presence.font_family {
            if let Some(face) = &wt.font_face {
                file.font.family = face.clone();
            }
        }
        if !presence.font_size {
            if let Some(size) = wt.font_size {
                file.font.size = size;
            }
        }
        if !presence.opacity {
            if let Some(opacity) = wt.opacity {
                file.background.opacity = opacity;
            }
        }
    }

    let theme = resolve_theme(&file.theme_name, overrides, wt);

    Config {
        shell: file.shell,
        background: file.background,
        behavior: file.behavior,
        display: file.display,
        font: file.font,
        tab_font: file.tab_font,
        theme_name: file.theme_name,
        theme,
        scrollback: file.scrollback,
        tab_dock: file.tab_dock,
        tab_max_width: file.tab_max_width,
        window_dock: file.window_dock,
        full_height: file.full_height,
        keybindings: file.keybindings,
    }
}

/// Merge the `[theme.colors]` and `[theme.tab_bar]` tables into one override
/// table value. The sections cannot collide on key names, so a simple merge is
/// safe; unknown keys are ignored downstream.
fn extract_theme_overrides(root: &toml::Value) -> toml::Value {
    let mut merged = toml::Table::new();
    if let Some(theme) = root.get("theme") {
        if let Some(colors) = theme.get("colors").and_then(|c| c.as_table()) {
            for (k, v) in colors {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(tab_bar) = theme.get("tab_bar").and_then(|t| t.as_table()) {
            for (k, v) in tab_bar {
                merged.insert(k.clone(), v.clone());
            }
        }
    }
    toml::Value::Table(merged)
}

/// The serialization mirror of [`ConfigFile`], matching the documented schema
/// (theme name nested under `[theme]`, top-level `tab_dock`/`tab_max_width`/
/// `scrollback` before any table). Struct-field order is the TOML key order,
/// so the top-level scalars come first.
#[derive(serde::Serialize)]
struct ConfigFileWrite {
    tab_dock: String,
    tab_max_width: f32,
    scrollback: usize,
    window_dock: String,
    full_height: bool,
    shell: Shell,
    background: Background,
    behavior: Behavior,
    display: Display,
    font: Font,
    tab_font: Font,
    theme: ThemeWrite,
    keybindings: BTreeMap<String, String>,
}

#[derive(serde::Serialize)]
struct ThemeWrite {
    name: String,
    colors: BTreeMap<String, String>,
    tab_bar: BTreeMap<String, String>,
}

/// Serialize a runtime [`Config`] back to TOML that [`load_from_str`] loads
/// back to an equivalent [`Config`] (the round-trip is this module's contract).
/// The TOML token for a [`Dock`] value (`"top"` / `"bottom"` / `"left"` /
/// `"right"`).
fn dock_str(dock: Dock) -> &'static str {
    match dock {
        Dock::Top => "top",
        Dock::Bottom => "bottom",
        Dock::Left => "left",
        Dock::Right => "right",
    }
}

pub fn to_toml_string(cfg: &Config) -> String {
    let write = ConfigFileWrite {
        tab_dock: dock_str(cfg.tab_dock).to_string(),
        tab_max_width: cfg.tab_max_width,
        scrollback: cfg.scrollback,
        window_dock: dock_str(cfg.window_dock).to_string(),
        full_height: cfg.full_height,
        shell: cfg.shell.clone(),
        background: cfg.background.clone(),
        behavior: cfg.behavior.clone(),
        display: cfg.display.clone(),
        font: cfg.font.clone(),
        tab_font: cfg.tab_font.clone(),
        theme: ThemeWrite {
            name: cfg.theme_name.clone(),
            colors: theme_colors_map(&cfg.theme),
            tab_bar: theme_tab_bar_map(&cfg.theme),
        },
        keybindings: cfg.keybindings.clone(),
    };
    toml::to_string(&write).expect("serializing a complete config cannot fail")
}

/// `[theme.colors]`: simple slots then the 16 ANSI colors, in the loader's
/// flat-name order (it re-keys them into normal/bright via `ANSI_FLAT`).
fn theme_colors_map(theme: &Theme) -> BTreeMap<String, String> {
    let hex = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    let mut m = BTreeMap::new();
    m.insert("background".into(), hex(theme.background));
    m.insert("foreground".into(), hex(theme.foreground));
    m.insert("cursor".into(), hex(theme.cursor));
    m.insert("selection_bg".into(), hex(theme.selection_bg));
    m.insert("selection_fg".into(), hex(theme.selection_fg));
    const ANSI_FLAT: [(&str, usize); 16] = [
        ("black", 0), ("red", 1), ("green", 2), ("yellow", 3), ("blue", 4),
        ("magenta", 5), ("cyan", 6), ("white", 7), ("bright_black", 8),
        ("bright_red", 9), ("bright_green", 10), ("bright_yellow", 11),
        ("bright_blue", 12), ("bright_magenta", 13), ("bright_cyan", 14),
        ("bright_white", 15),
    ];
    for (name, i) in ANSI_FLAT {
        let c = if i < 8 { theme.normal[i] } else { theme.bright[i - 8] };
        m.insert(name.to_string(), hex(c));
    }
    m
}

/// `[theme.tab_bar]`: the four slots, hex values.
fn theme_tab_bar_map(theme: &Theme) -> BTreeMap<String, String> {
    let hex = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    let mut m = BTreeMap::new();
    m.insert("active_bg".into(), hex(theme.tab_bar.active_bg));
    m.insert("active_fg".into(), hex(theme.tab_bar.active_fg));
    m.insert("inactive_bg".into(), hex(theme.tab_bar.inactive_bg));
    m.insert("inactive_fg".into(), hex(theme.tab_bar.inactive_fg));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert_eq!(Rgb::parse_hex("#1e1e1e"), Some(Rgb { r: 0x1e, g: 0x1e, b: 0x1e }));
        assert_eq!(Rgb::parse_hex("garbage"), None);
    }

    #[test]
    fn wt_import_parses_sample_json() {
        let json = r##"{
          "profiles": {
            "list": [ {"name":"cmd","commandline":"cmd.exe","startingDirectory":"C:\\"} ],
            "defaults": { "font": {"face":"Cascadia Mono","size":12}, "opacity": 0.9 }
          },
          "schemes": [ {"name":"One Half Dark","foreground":"#dcdfe4","background":"#282c34","cursor":"#528bff","colors":{"black":"#282c34"}} ]
        }"##;
        let wt = crate::config::wt_import::parse_wt_json(json).expect("parse");
        assert_eq!(wt.profiles.len(), 1);
        assert_eq!(wt.font_face.as_deref(), Some("Cascadia Mono"));
        assert_eq!(wt.schemes[0].name, "One Half Dark");
    }

    #[test]
    fn toml_load_merges_over_defaults() {
        let toml_str = r#"
[shell]
command = "pwsh.exe"
[background]
opacity = 50
[behavior]
auto_hide_on_focus_lost = false
[display]
follow_mouse_screen = false
default_screen = 1
"#;
        let cfg = crate::config::load_from_str(toml_str);
        assert_eq!(cfg.shell.command, "pwsh.exe");
        assert_eq!(cfg.background.opacity, 50);
        assert!(!cfg.behavior.auto_hide_on_focus_lost);
        assert_eq!(cfg.display.default_screen, 1);
    }

    #[test]
    fn wt_fallbacks_only_fill_keys_toml_omits() {
        // No [font] / no background.opacity in TOML -> WT values are reused.
        let cfg = crate::config::load_from_str(
            "[shell]\ncommand = \"pwsh.exe\"\n",
        );
        assert_eq!(cfg.font.family, "Consolas"); // defaults unchanged, no WT here
        assert_eq!(cfg.background.opacity, 100);
        assert_eq!(cfg.theme_name, "yakuake");
        assert_eq!(cfg.theme.background, Theme::default_dark().background);
    }

    #[test]
    fn wt_reuse_only_fills_omitted_keys() {
        let wt = Some(WtImport {
            schemes: vec![],
            profiles: vec![],
            font_face: Some("Cascadia Mono".to_string()),
            font_size: Some(13.0),
            opacity: Some(75),
        });

        // TOML sets font.family and background.opacity explicitly; font.size omitted.
        let cfg = load_with_wt("[font]\nfamily = \"Consolas\"\n[background]\nopacity = 50\n", &wt);
        // Explicit TOML keys must win over WT reuse...
        assert_eq!(cfg.font.family, "Consolas");
        assert_eq!(cfg.background.opacity, 50);
        // ...while the omitted key is filled from WT.
        assert_eq!(cfg.font.size, 13.0);
    }

    #[test]
    fn theme_overrides_win_over_defaults() {
        let toml_str = r##"
[theme]
name = "yakuake"
[theme.colors]
background = "#000000"
foreground = "#ffffff"
black = "#010101"
[theme.tab_bar]
active_bg = "#123456"
"##;
        let cfg = crate::config::load_from_str(toml_str);
        assert_eq!(cfg.theme.background, Rgb::new(0x00, 0x00, 0x00));
        assert_eq!(cfg.theme.foreground, Rgb::new(0xff, 0xff, 0xff));
        assert_eq!(cfg.theme.normal[0], Rgb::new(0x01, 0x01, 0x01));
        assert_eq!(cfg.theme.tab_bar.active_bg, Rgb::new(0x12, 0x34, 0x56));
    }

    #[test]
    fn theme_name_from_toml_is_honored() {
        let cfg = crate::config::load_from_str("[theme]\nname = \"xterm\"\n");
        assert_eq!(cfg.theme_name, "xterm");
        // xterm default background, not default_dark's #1e1e1e.
        assert_eq!(cfg.theme.background, Rgb::new(0x00, 0x00, 0x00));
    }

    #[test]
    fn xterm_builtin_theme_resolves() {
        let overrides = toml::Value::Table(toml::Table::new());
        let theme = resolve_theme("xterm", &overrides, &None);
        assert_eq!(theme.background, Rgb::new(0x00, 0x00, 0x00));
        assert_eq!(theme.normal[1], Rgb::new(0xcd, 0x00, 0x00));
    }

    #[test]
    fn toml_round_trip_preserves_config() {
        let toml_str = r##"
tab_dock = "bottom"
tab_max_width = 220.0
window_dock = "left"
full_height = true
[shell]
command = "pwsh.exe"
[background]
opacity = 50
image_opacity = 75
[behavior]
auto_hide_on_focus_lost = false
[display]
follow_mouse_screen = false
default_screen = 1
[font]
family = "Cascadia Mono"
size = 13.0
[tab_font]
family = "Segoe UI"
size = 10.0
[theme]
name = "xterm"
[theme.colors]
background = "#010203"
red = "#040506"
bright_black = "#0a0b0c"
[theme.tab_bar]
active_bg = "#123456"
[keybindings]
new_tab = "ctrl+shift+n"
"##;
        let cfg = crate::config::load_from_str(toml_str);
        assert_eq!(cfg.tab_dock, Dock::Bottom);
        assert_eq!(cfg.tab_max_width, 220.0);
        assert_eq!(cfg.window_dock, Dock::Left);
        assert!(cfg.full_height);
        assert_eq!(cfg.shell.command, "pwsh.exe");
        assert_eq!(cfg.background.opacity, 50);
        assert_eq!(cfg.background.image_opacity, Some(75));
        assert!(!cfg.behavior.auto_hide_on_focus_lost);
        assert_eq!(cfg.display.default_screen, 1);
        assert_eq!(cfg.font.size, 13.0);
        assert_eq!(cfg.tab_font.family, "Segoe UI");
        assert_eq!(cfg.tab_font.size, 10.0);
        assert_eq!(cfg.theme_name, "xterm");
        assert_eq!(cfg.theme.background, Rgb::new(0x01, 0x02, 0x03));
        assert_eq!(cfg.theme.normal[1], Rgb::new(0x04, 0x05, 0x06));
        assert_eq!(cfg.theme.bright[0], Rgb::new(0x0a, 0x0b, 0x0c));
        assert_eq!(cfg.theme.tab_bar.active_bg, Rgb::new(0x12, 0x34, 0x56));
        assert_eq!(cfg.keybindings.get("new_tab").map(String::as_str), Some("ctrl+shift+n"));

        // Round-trip: write then reload; every visible field must survive.
        let out = to_toml_string(&cfg);
        let cfg2 = crate::config::load_from_str(&out);
        assert_eq!(cfg2.tab_dock, Dock::Bottom);
        assert_eq!(cfg2.tab_max_width, 220.0);
        assert_eq!(cfg2.window_dock, Dock::Left);
        assert!(cfg2.full_height);
        assert_eq!(cfg2.shell.command, "pwsh.exe");
        assert_eq!(cfg2.background.opacity, 50);
        assert_eq!(cfg2.background.image_opacity, Some(75));
        assert_eq!(cfg2.display.default_screen, 1);
        assert_eq!(cfg2.font.family, "Cascadia Mono");
        assert_eq!(cfg2.font.size, 13.0);
        assert_eq!(cfg2.tab_font.family, "Segoe UI");
        assert_eq!(cfg2.tab_font.size, 10.0);
        assert_eq!(cfg2.theme_name, "xterm");
        assert_eq!(cfg2.theme.background, Rgb::new(0x01, 0x02, 0x03));
        assert_eq!(cfg2.theme.normal[1], Rgb::new(0x04, 0x05, 0x06));
        assert_eq!(cfg2.theme.bright[0], Rgb::new(0x0a, 0x0b, 0x0c));
        assert_eq!(cfg2.theme.tab_bar.active_bg, Rgb::new(0x12, 0x34, 0x56));
        assert_eq!(cfg2.keybindings.get("new_tab").map(String::as_str), Some("ctrl+shift+n"));
    }

    #[test]
    fn default_config_round_trips() {
        let cfg = Config::default_config();
        let out = to_toml_string(&cfg);
        let cfg2 = crate::config::load_from_str(&out);
        assert_eq!(cfg2.tab_max_width, 180.0);
        assert_eq!(cfg2.tab_dock, Dock::Top);
        assert_eq!(cfg2.window_dock, Dock::Top);
        assert!(!cfg2.full_height);
        assert_eq!(cfg2.tab_font.family, "Consolas");
        assert_eq!(cfg2.tab_font.size, 12.0);
        assert_eq!(cfg2.scrollback, 10000);
        assert!(cfg2.keybindings.is_empty());
        assert_eq!(cfg2.theme_name, "yakuake");
        assert_eq!(cfg2.theme.background, Theme::default_dark().background);
        assert_eq!(cfg2.theme.foreground, Theme::default_dark().foreground);
        assert_eq!(cfg2.theme.normal[2], Theme::default_dark().normal[2]);
        assert_eq!(cfg2.theme.tab_bar.active_bg, Theme::default_dark().tab_bar.active_bg);
    }

    #[test]
    fn serialized_output_puts_theme_name_under_theme_table() {
        let cfg = crate::config::load_from_str("[theme]\nname = \"One Half Dark\"\n");
        let out = to_toml_string(&cfg);
        // The documented schema nests the name: `[theme] name = "…"` — the loader's
        // special `[theme] name` read (config/mod.rs) is what picks it up again.
        assert!(out.contains("[theme]"), "output was:\n{out}");
        assert!(out.contains("name = \"One Half Dark\""), "output was:\n{out}");
    }
}
