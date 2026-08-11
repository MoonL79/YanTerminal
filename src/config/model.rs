//! Config data model: defaults, hex color parsing, and the resolved runtime
//! configuration.
//!
//! The TOML-visible structs ([`Shell`], [`Background`], [`Behavior`],
//! [`Display`], [`Font`]) derive [`serde::Deserialize`] with `#[serde(default)]`
//! so that any subset of fields can appear in `config.toml`. The fully-resolved
//! [`Config`] is assembled by the loader in [`super::load_config`] /
//! [`super::load_from_str`], which computes the final [`Theme`] after merging
//! Windows Terminal import and TOML overrides.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Tab bar dock location within the screen edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Dock {
    Top,
    Bottom,
    Left,
    Right,
}

impl Default for Dock {
    fn default() -> Self {
        Dock::Top
    }
}

/// Which monitor scope focus-lost behavior applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FocusScope {
    CurrentMonitor,
    Global,
}

impl Default for FocusScope {
    fn default() -> Self {
        FocusScope::CurrentMonitor
    }
}

/// How a background image is fit into the terminal surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    Cover,
    Stretch,
    Tile,
}

impl Default for Fit {
    fn default() -> Self {
        Fit::Cover
    }
}

/// An 8-bit-per-channel RGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Rgb { r, g, b }
    }

    /// Parse a `#rrggbb` or `rrggbb` hex string (case-insensitive).
    ///
    /// Returns `None` for anything that is not exactly six hex digits.
    pub fn parse_hex(s: &str) -> Option<Rgb> {
        let s = s.strip_prefix('#').unwrap_or(s);
        if s.len() != 6 {
            return None;
        }
        let b = s.as_bytes();
        let nibble = |i: usize| -> Option<u8> { (b[i] as char).to_digit(16).map(|d| d as u8) };
        Some(Rgb {
            r: nibble(0)? * 16 + nibble(1)?,
            g: nibble(2)? * 16 + nibble(3)?,
            b: nibble(4)? * 16 + nibble(5)?,
        })
    }
}

/// Colors used by the tab bar.
#[derive(Debug, Clone)]
pub struct TabBarColors {
    pub active_bg: Rgb,
    pub active_fg: Rgb,
    pub inactive_bg: Rgb,
    pub inactive_fg: Rgb,
}

impl Default for TabBarColors {
    fn default() -> Self {
        TabBarColors {
            active_bg: Rgb::new(0x00, 0x7a, 0xcc),
            active_fg: Rgb::new(0xff, 0xff, 0xff),
            inactive_bg: Rgb::new(0x2d, 0x2d, 0x2d),
            inactive_fg: Rgb::new(0x9d, 0x9d, 0x9d),
        }
    }
}

/// A fully-resolved color theme.
#[derive(Debug, Clone)]
pub struct Theme {
    pub background: Rgb,
    pub foreground: Rgb,
    pub cursor: Rgb,
    pub cursor_text: Rgb,
    pub selection_bg: Rgb,
    pub selection_fg: Rgb,
    pub normal: [Rgb; 8],
    pub bright: [Rgb; 8],
    pub tab_bar: TabBarColors,
}

impl Theme {
    /// Yakuake-style dark theme; the default when nothing else matches.
    ///
    /// The 16 ANSI colors come from [`Theme::xterm_default`].
    pub fn default_dark() -> Self {
        let x = Theme::xterm_default();
        Theme {
            background: Rgb::new(0x1e, 0x1e, 0x1e),
            foreground: Rgb::new(0xd4, 0xd4, 0xd4),
            cursor: Rgb::new(0xff, 0xff, 0xff),
            cursor_text: Rgb::new(0x1e, 0x1e, 0x1e),
            selection_bg: Rgb::new(0x26, 0x4f, 0x78),
            selection_fg: Rgb::new(0xff, 0xff, 0xff),
            normal: x.normal,
            bright: x.bright,
            tab_bar: TabBarColors::default(),
        }
    }

    /// Classic xterm palette; also supplies the 16-color arrays used by
    /// [`Theme::default_dark`].
    pub fn xterm_default() -> Self {
        Theme {
            background: Rgb::new(0x00, 0x00, 0x00),
            foreground: Rgb::new(0xe5, 0xe5, 0xe5),
            cursor: Rgb::new(0xe5, 0xe5, 0xe5),
            cursor_text: Rgb::new(0x00, 0x00, 0x00),
            selection_bg: Rgb::new(0x33, 0x33, 0x33),
            selection_fg: Rgb::new(0xff, 0xff, 0xff),
            normal: [
                Rgb::new(0x00, 0x00, 0x00),
                Rgb::new(0xcd, 0x00, 0x00),
                Rgb::new(0x00, 0xcd, 0x00),
                Rgb::new(0xcd, 0xcd, 0x00),
                Rgb::new(0x00, 0x00, 0xee),
                Rgb::new(0xcd, 0x00, 0xcd),
                Rgb::new(0x00, 0xcd, 0xcd),
                Rgb::new(0xe5, 0xe5, 0xe5),
            ],
            bright: [
                Rgb::new(0x7f, 0x7f, 0x7f),
                Rgb::new(0xff, 0x00, 0x00),
                Rgb::new(0x00, 0xff, 0x00),
                Rgb::new(0xff, 0xff, 0x00),
                Rgb::new(0x5c, 0x5c, 0xff),
                Rgb::new(0xff, 0x00, 0xff),
                Rgb::new(0x00, 0xff, 0xff),
                Rgb::new(0xff, 0xff, 0xff),
            ],
            tab_bar: TabBarColors::default(),
        }
    }
}

/// Shell process launch settings.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Shell {
    pub command: String,
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting_directory: Option<String>,
}

impl Default for Shell {
    fn default() -> Self {
        Shell {
            command: "cmd".into(),
            args: vec![],
            starting_directory: None,
        }
    }
}

/// Background rendering settings.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Background {
    /// 0-100 opacity percentage for the solid background fill.
    pub opacity: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Independent 0-100 opacity percentage for the image. `None` falls back to
    /// [`Self::opacity`], preserving the historical "one opacity for both"
    /// behavior until the user tunes the image separately.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_opacity: Option<u8>,
    pub image_fit: Fit,
}

impl Default for Background {
    fn default() -> Self {
        Background {
            opacity: 100,
            image: None,
            image_opacity: None,
            image_fit: Fit::Cover,
        }
    }
}

/// Focus-lost behavior.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Behavior {
    pub auto_hide_on_focus_lost: bool,
    pub focus_lost_scope: FocusScope,
}

impl Default for Behavior {
    fn default() -> Self {
        Behavior {
            auto_hide_on_focus_lost: true,
            focus_lost_scope: FocusScope::CurrentMonitor,
        }
    }
}

/// Display / monitor selection.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Display {
    pub follow_mouse_screen: bool,
    pub default_screen: u8,
}

impl Default for Display {
    fn default() -> Self {
        Display {
            follow_mouse_screen: true,
            default_screen: 0,
        }
    }
}

/// Font settings.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Font {
    pub family: String,
    pub size: f32,
    pub weight: u16,
}

impl Default for Font {
    fn default() -> Self {
        Font {
            family: "Consolas".into(),
            size: 12.0,
            weight: 400,
        }
    }
}

/// The fully-resolved runtime configuration.
///
/// This is what every later task consumes. `theme` is already resolved
/// (default <- Windows Terminal scheme <- builtin <- TOML overrides).
#[derive(Debug, Clone)]
pub struct Config {
    pub shell: Shell,
    pub background: Background,
    pub behavior: Behavior,
    pub display: Display,
    pub font: Font,
    /// The tab bar's own font, independent of [`Config::font`]: resizing the
    /// terminal font never reshapes the tab bar text (and vice versa).
    pub tab_font: Font,
    /// Builtin name (`"yakuake"` / `"xterm"`) or a Windows Terminal scheme name.
    pub theme_name: String,
    /// The resolved final theme (overrides already applied).
    pub theme: Theme,
    pub scrollback: usize,
    /// Tab bar dock location. Decoupled from [`Config::window_dock`]: the tab
    /// bar can sit on any side while the terminal window still drops from its
    /// own configured edge.
    pub tab_dock: Dock,
    /// Screen edge the drop-down terminal window expands from / collapses
    /// toward (`TabDock` ≠ this: moving the tab bar never moves the window).
    /// Default `Top`.
    pub window_dock: Dock,
    /// Whether the expanded window covers the full docked work-area dimension
    /// (Ctrl+Shift+F). Default `false` (the 45% `height_ratio`).
    pub full_height: bool,
    /// Maximum width of one tab cell (DIPs) for Top/Bottom docks; the grid
    /// column count is `floor(bar width / tab_max_width)`. Default 180.0.
    pub tab_max_width: f32,
    /// Action name → combo string (`"new_tab" → "ctrl+shift+t"`). Empty means
    /// "use the built-in defaults" (see `crate::input::keymap`).
    pub keybindings: BTreeMap<String, String>,
}

impl Config {
    /// The built-in default configuration (no TOML, no Windows Terminal import).
    pub fn default_config() -> Self {
        Config {
            shell: Shell::default(),
            background: Background::default(),
            behavior: Behavior::default(),
            display: Display::default(),
            font: Font::default(),
            tab_font: Font::default(),
            theme_name: "yakuake".to_string(),
            theme: Theme::default_dark(),
            scrollback: 10000,
            tab_dock: Dock::Top,
            window_dock: Dock::Top,
            full_height: false,
            tab_max_width: 180.0,
            keybindings: BTreeMap::new(),
        }
    }
}
