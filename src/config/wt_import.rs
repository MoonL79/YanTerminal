//! Windows Terminal `settings.json` import.
//!
//! WT's schema is user-edited and not round-trip stable, so instead of strong
//! types we hand-extract the fields we care about from `serde_json::Value`.
//! Unrecognized keys are ignored. A structural failure (unreadable file,
//! invalid JSON, a scheme/profile missing its `name`, or a present-but-invalid
//! color value) makes the whole import return `None`, per the task spec.

use std::path::PathBuf;

use crate::config::model::Rgb;

/// A single Windows Terminal color scheme.
#[derive(Debug, Clone)]
pub struct WtScheme {
    pub name: String,
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub selection_bg: Option<Rgb>,
    pub selection_fg: Option<Rgb>,
    /// 16 colors in WT order: black red green yellow blue magenta cyan white,
    /// then the `bright*` variants. `None` slots mean the scheme did not set
    /// that color.
    pub ansi: Option<[Option<Rgb>; 16]>,
}

/// A single Windows Terminal profile.
#[derive(Debug, Clone)]
pub struct WtProfile {
    pub name: String,
    pub commandline: Option<String>,
    pub starting_directory: Option<String>,
}

/// Imported, interesting pieces of a Windows Terminal settings.json.
#[derive(Debug, Clone)]
pub struct WtImport {
    pub schemes: Vec<WtScheme>,
    pub profiles: Vec<WtProfile>,
    pub font_face: Option<String>,
    pub font_size: Option<f32>,
    /// `settings.json` stores opacity as a 0..1 float; converted to 0-100 u8.
    pub opacity: Option<u8>,
}

/// Load Windows Terminal settings from the two known package locations.
///
/// Returns `None` silently on any failure (missing file, corrupt JSON, or a
/// structure we cannot parse).
pub fn load_wt_settings() -> Option<WtImport> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let base = PathBuf::from(&local).join("Packages");
    let candidates = [
        base.join("Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState/settings.json"),
        base.join("Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe/LocalState/settings.json"),
    ];
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(import) = parse_wt_json(&text) {
                return Some(import);
            }
        }
    }
    None
}

/// Parse a Windows Terminal `settings.json` string.
///
/// Exposed as a pure function so tests can feed it a fixture without touching
/// the filesystem.
pub fn parse_wt_json(json: &str) -> Option<WtImport> {
    let root: serde_json::Value = serde_json::from_str(json).ok()?;

    let mut schemes = Vec::new();
    if let Some(arr) = root.get("schemes").and_then(|v| v.as_array()) {
        for s in arr {
            schemes.push(parse_scheme(s)?);
        }
    }

    let profiles_obj = root.get("profiles");

    let mut profiles = Vec::new();
    if let Some(list) = profiles_obj.and_then(|p| p.get("list")).and_then(|v| v.as_array()) {
        for p in list {
            profiles.push(parse_profile(p)?);
        }
    }

    let defaults = profiles_obj.and_then(|p| p.get("defaults"));
    let font_face = defaults
        .and_then(|d| d.get("font"))
        .and_then(|f| f.get("face"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let font_size = defaults
        .and_then(|d| d.get("font"))
        .and_then(|f| f.get("size"))
        .and_then(|v| v.as_f64())
        .map(|v| v as f32);
    let opacity = defaults
        .and_then(|d| d.get("opacity"))
        .and_then(|v| v.as_f64())
        .map(|v| (v.clamp(0.0, 1.0) * 100.0).round() as u8);

    Some(WtImport { schemes, profiles, font_face, font_size, opacity })
}

fn parse_scheme(s: &serde_json::Value) -> Option<WtScheme> {
    let name = s.get("name")?.as_str()?.to_string();
    let foreground = opt_hex(s.get("foreground"))?;
    let background = opt_hex(s.get("background"))?;
    let cursor = opt_hex(s.get("cursor"))?;
    let selection_bg = opt_hex(s.get("selectionBackground"))?;
    let selection_fg = opt_hex(s.get("selectionForeground"))?;
    let ansi = parse_ansi_colors(s.get("colors"))?;
    Some(WtScheme { name, foreground, background, cursor, selection_bg, selection_fg, ansi })
}

fn parse_profile(p: &serde_json::Value) -> Option<WtProfile> {
    let name = p.get("name")?.as_str()?.to_string();
    let commandline = p.get("commandline").and_then(|v| v.as_str()).map(str::to_string);
    let starting_directory = p.get("startingDirectory").and_then(|v| v.as_str()).map(str::to_string);
    Some(WtProfile { name, commandline, starting_directory })
}

/// WT `colors` key order: black red green yellow blue magenta cyan white,
/// then the bright variants.
const WT_ANSI_KEYS: [&str; 16] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    "brightBlack", "brightRed", "brightGreen", "brightYellow",
    "brightBlue", "brightMagenta", "brightCyan", "brightWhite",
];

/// Parse a scheme's `colors` object into the 16-slot ansi array.
///
/// Returns `Ok(None)` when the scheme has no `colors` object, `Ok(Some(...))`
/// when it does (unset slots stay `None`), and `Err`/`None` when a present
/// color value is not valid hex.
fn parse_ansi_colors(colors: Option<&serde_json::Value>) -> Option<Option<[Option<Rgb>; 16]>> {
    let colors = match colors {
        Some(c) => c,
        None => return Some(None),
    };
    let obj = colors.as_object()?;
    let mut ansi: [Option<Rgb>; 16] = [None; 16];
    for (i, key) in WT_ANSI_KEYS.iter().enumerate() {
        if let Some(v) = obj.get(*key) {
            ansi[i] = Some(parse_hex_value(v)?);
        }
    }
    Some(Some(ansi))
}

/// Parse an optional color: absent -> `Ok(None)`, present+valid -> `Ok(Some)`,
/// present+invalid -> `Err` (propagates as a whole-import failure).
fn opt_hex(v: Option<&serde_json::Value>) -> Option<Option<Rgb>> {
    match v {
        None => Some(None),
        Some(val) => parse_hex_value(val).map(Some),
    }
}

fn parse_hex_value(v: &serde_json::Value) -> Option<Rgb> {
    let s = v.as_str()?;
    Rgb::parse_hex(s)
}
