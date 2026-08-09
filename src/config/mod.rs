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
    theme_name: String,
    scrollback: usize,
    tab_dock: Dock,
}

impl Default for ConfigFile {
    fn default() -> Self {
        ConfigFile {
            shell: Shell::default(),
            background: Background::default(),
            behavior: Behavior::default(),
            display: Display::default(),
            font: Font::default(),
            theme_name: "yakuake".to_string(),
            scrollback: 10000,
            tab_dock: Dock::Bottom,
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
        theme_name: file.theme_name,
        theme,
        scrollback: file.scrollback,
        tab_dock: file.tab_dock,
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
}
