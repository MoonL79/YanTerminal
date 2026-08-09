# 设置面板 + 自适应 Tab + 可配置热键 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a window-drawn D2D settings panel (tabbed by category, editing any `config.toml` field including keybindings, explicit save), make the tab matrix adapt to screen width (≥10 tabs per row on a 1920px screen), and make the F12 global hotkey plus every app keybinding configurable.

**Architecture:** Extend the config model (`tab_max_width`, `keybindings`, `Serialize` for write-back) and add a `to_toml_string` writer that round-trips with the existing loader. Make keybindings data-driven via a new pure module `src/input/keymap.rs` (`Combo`/`Keymap`), with `map_key` delegating to a LazyLock default and a new `map_key_with(…, &Keymap)` for the window. Replace the tab manager's count-clamped `update_fixed` with a client-size-driven `update_matrix_fixed` called from `App::relayout()`. Add `src/settings/mod.rs` (pure panel state machine), render it with a new `Renderer::draw_settings`, route keys/mouse to it in the wndproc, and consolidate `App`'s scattered config fields into a single `config: Config`.

**Tech Stack:** Rust 2024, windows-rs 0.62, Direct2D/DirectComposition (already present), serde (derive feature already on), toml 0.8 (default `display` serialization feature — no Cargo.toml/Cargo.lock change).

## Global Constraints

(Every task inherits these verbatim; the spec is the single source of truth: `docs/superpowers/specs/2026-08-09-settings-panel-and-adaptive-tabs-design.md`.)

- All cargo commands MUST go through `.\build.ps1` (it resolves the MSVC `link.exe` via vswhere). Target is `x86_64-pc-windows-msvc` — never GNU.
- **Cargo.toml / Cargo.lock must stay byte-identical.** No new crates, no new features. serde `derive` and toml `display` are already enabled.
- `Ctrl+D` must pass through to the shell, never intercepted (the existing `ctrl_passthrough` path is untouched).
- `unsafe` only at FFI boundaries (`window/`, `terminal/pty.rs`, `terminal/renderer.rs`, `tabs/cwd.rs`). All new code (keymap, settings, config serialization) is pure safe code.
- The settings panel is drawn inside the existing window via Direct2D; no UI library, no separate window.
- Every editable field is optional; defaults match `Config::default_config()`.
- Work tree: `F:\repositories\YanTerminal\.claude\worktrees\yanterminal` (branch `worktree-yanterminal`). Never bare `git stash`/`git stash pop`.
- Tabs lay out row-major for Top/Bottom docks, column-major for Left/Right. `TAB_BAR_ROW_H = 24.0` (`src/tabs/bar.rs`) is a read-only constant.
- Exact default keybindings (§3.2 of spec): `toggle_visible=f12`, `new_tab=ctrl+shift+t`, `close_tab=ctrl+shift+w`, `quit=ctrl+shift+q`, `copy=ctrl+shift+c`, `paste=ctrl+shift+v`, `paste2=shift+insert`, `toggle_full_height=ctrl+shift+f`, `move_tab_up/down/left/right=ctrl+shift+up/down/left/right`, `navigate_up/down/left/right=shift+up/down/left/right`, `zoom_in=ctrl+=`, `zoom_out=ctrl+-`, `open_settings=ctrl+,`.
- `to_toml_string` must write exactly these color keys: `background, foreground, cursor, selection_bg, selection_fg, black..white, bright_black..bright_white`; tab bar keys: `active_bg, active_fg, inactive_bg, inactive_fg`. Hex format `#rrggbb`. Literal output order is NOT load-bearing (TOML tables are unordered and the loader reads by name — `theme_colors_map` uses a `BTreeMap`, so the file order is alphabetical).
- Symbol-key vk map (parse + format must agree): `=`→0xBB, `-`→0xBD, `,`→0xBC, `.`→0xBE, `/`→0xBF, `[`→0xDB, `]`→0xDD, `;`→0xBA, `'`→0xDE, `` ` ``→0xC0, `\`→0xDC. `f1..f12`→0x70..0x7B.
- RegisterHotKey modifier bits: MOD_ALT=0x0001, MOD_CONTROL=0x0002, MOD_SHIFT=0x0004; MOD_NOREPEAT is OR'd on top by `hotkey.rs`, not inside `Combo::modifiers()`.

---

## File Map

| File | Change | Responsibility |
| --- | --- | --- |
| `src/config/model.rs` | modify | `tab_max_width`/`keybindings` fields; `Serialize` derives; `Font: PartialEq` |
| `src/config/mod.rs` | modify | `ConfigFile` new fields; `ConfigFileWrite`/`ThemeWrite`; `to_toml_string` |
| `src/input/keymap.rs` | **create** | pure `Combo`/`Keymap`/`ACTION_NAMES`/`DEFAULT_COMBOS` |
| `src/input/mod.rs` | modify | `OpenSettings`; `map_key_with`; LazyLock default; delete `app_action` |
| `src/tabs/manager.rs` | modify | `tab_max_width` field; `fixed_for` + `update_matrix_fixed`; remove `update_fixed`/`TABS_PER_ROW` |
| `src/window/mod.rs` | modify | `relayout` calls `update_matrix_fixed`; App fields; `apply_config`/`save_settings`; hotkey registration |
| `src/window/hotkey.rs` | modify | `register_hotkey(hwnd, id, &Combo)` |
| `src/window/wndproc.rs` | modify | keymap wiring; panel routing (key/mouse/paint); `OpenSettings` dispatch; `auto_hide` gate |
| `src/settings/mod.rs` | **create** | pure panel state machine + geometry helpers |
| `src/terminal/renderer.rs` | modify | `draw_settings`; `update_background`; `draw_text` helper |
| `src/main.rs` | modify (1 line) | `mod settings;` (see Task 6 note) |
| `README.md` | modify | config example, keybinding table, settings-panel section |

**Interfaces across tasks (implementers must match these exactly):**

```rust
// crate::input::keymap (Task 2)
pub struct Combo { pub vk: u16, pub ctrl: bool, pub shift: bool, pub alt: bool } // Copy+Eq+Hash
impl Combo { pub fn parse(s: &str) -> Result<Combo, String>;
             pub fn format(&self) -> String; pub fn modifiers(&self) -> u32; }
pub struct Keymap { /* private */ }
impl Keymap { pub fn default() -> Keymap;
              pub fn from_named(&BTreeMap<String, String>) -> Result<Keymap, String>;
              pub fn lookup(&self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<AppAction>;
              pub fn named(&self) -> &BTreeMap<String, String>; }
pub const ACTION_NAMES: &[(&str, AppAction)];
pub const DEFAULT_COMBOS: &[(&str, &str)];

// crate::input (Task 2)
pub enum AppAction { /* …existing…, OpenSettings, None }  // OpenSettings added
pub fn map_key_with(vk: u16, ctrl: bool, shift: bool, alt: bool, focused: bool, km: &Keymap) -> KeyAction;
pub fn map_key(vk: u16, ctrl: bool, shift: bool, alt: bool, focused: bool) -> KeyAction; // unchanged signature

// crate::config (Task 1)
pub fn to_toml_string(cfg: &Config) -> String;

// crate::tabs::manager (Task 3)
pub fn fixed_for(dock: Dock, client_w: f32, client_h: f32, tab_max_width: f32) -> usize;
pub fn update_matrix_fixed(&mut self, client_w: f32, client_h: f32);

// crate::window::hotkey (Task 4)
pub fn register_hotkey(hwnd: HWND, id: i32, combo: &Combo) -> io::Result<()>;

// crate::settings (Task 6)
pub struct SettingsPanel { /* private */ }
impl SettingsPanel {
    pub fn new() -> Self;
    pub fn is_open(&self) -> bool;
    pub fn open(&mut self, config: &Config);
    pub fn cancel(&mut self);
    pub fn close(&mut self);
    pub fn take_config(&mut self) -> Config;
    pub fn set_viewport(&mut self, rows: usize);
    pub fn handle_key(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> PanelKeyResult;
    pub fn handle_click(&mut self, x: f32, y: f32, w: f32, h: f32) -> PanelClick;
    pub fn handle_wheel(&mut self, delta: i32);
    pub fn category(&self) -> Category;
    pub fn focus(&self) -> usize;
    pub fn scroll(&self) -> usize;
    pub fn fields(&self) -> Vec<Field>;
    pub fn editing(&self) -> Option<(usize, &str)>;
    pub fn capture(&self) -> Option<usize>;
    pub fn error(&self) -> Option<&str>;
}
pub enum PanelKeyResult { Consumed, Close, Save }
pub enum PanelClick { Button(PanelButton), Row, None }
pub enum PanelButton { Save, Cancel }
pub enum Category { General, Appearance, Behavior, Keybindings }
pub const CATEGORIES: [(&str, Category); 4];
pub struct Field { pub label: String, pub value: FieldValue, pub kind: ValueKind,
                   pub restart: bool, pub action: Option<&'static str> }
pub enum FieldValue { Text(String), Num(f32), Bool(bool), Enum(usize), Color(Rgb), Key(String) }
pub enum ValueKind { Text, Num(f32, f32), Bool, Enum(Vec<String>), Color, Key }
// geometry (pure, same module)
pub const SETTINGS_HEADER_H: f32 = 32.0;
pub const SETTINGS_FOOTER_H: f32 = 36.0;
pub const SETTINGS_ROW_H: f32 = 24.0;
pub const SETTINGS_PAD: f32 = 8.0;
pub const SETTINGS_BUTTON_W: f32 = 96.0;
pub fn hit_category(x: f32, w: f32) -> Option<Category>;
pub fn hit_row(y: f32, scroll: usize, h: f32) -> Option<usize>;
pub fn hit_button(x: f32, y: f32, w: f32, h: f32) -> Option<PanelButton>;
pub fn row_rect(i: usize, scroll: usize, w: f32) -> (f32, f32, f32, f32);

// crate::terminal::renderer (Task 7 + 8)
pub fn draw_settings(&mut self, panel: &crate::settings::SettingsPanel, client_w: f32, client_h: f32) -> io::Result<()>;
pub fn update_background(&mut self, bg: &Background);
```

---

## Task 1: 配置模型扩展与序列化写出

**Files:**
- Modify: `src/config/model.rs`
- Modify: `src/config/mod.rs`
- Test: inline `#[cfg(test)]` in `src/config/mod.rs`

**Interfaces:**
- Consumes: `Config`, `Shell`, `Background`, `Behavior`, `Display`, `Font`, `Dock`, `FocusScope`, `Fit`, `Rgb`, `Theme` — all already in `src/config/model.rs`.
- Produces: `Config.tab_max_width: f32`, `Config.keybindings: BTreeMap<String,String>`, `Config::default_config()` values, `pub fn to_toml_string(cfg: &Config) -> String` (used by Task 8 save). `Font` becomes `PartialEq`.

The TOML-visible structs (`Shell`/`Background`/`Behavior`/`Display`/`Font`) are deserialized with `#[serde(default)]`; writing back needs `Serialize` on the same shapes. `toml::to_string` will error on `Option::None` fields unless they carry `#[serde(skip_serializing_if = "Option::is_none")]` — this does NOT affect deserialization. The final `Theme`/`TabBarColors` are computed at load and are NOT TOML-visible; the writer converts them into the `[theme.colors]`/`[theme.tab_bar]` tables via helper maps.

- [ ] **Step 1: Add failing round-trip tests to `src/config/mod.rs`**

```rust
#[test]
fn toml_round_trip_preserves_config() {
    let toml_str = r##"
tab_dock = "bottom"
tab_max_width = 220.0
[shell]
command = "pwsh.exe"
[background]
opacity = 50
[behavior]
auto_hide_on_focus_lost = false
[display]
follow_mouse_screen = false
default_screen = 1
[font]
family = "Cascadia Mono"
size = 13.0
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
    assert_eq!(cfg.shell.command, "pwsh.exe");
    assert_eq!(cfg.background.opacity, 50);
    assert!(!cfg.behavior.auto_hide_on_focus_lost);
    assert_eq!(cfg.display.default_screen, 1);
    assert_eq!(cfg.font.size, 13.0);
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
    assert_eq!(cfg2.shell.command, "pwsh.exe");
    assert_eq!(cfg2.background.opacity, 50);
    assert_eq!(cfg2.display.default_screen, 1);
    assert_eq!(cfg2.font.family, "Cascadia Mono");
    assert_eq!(cfg2.font.size, 13.0);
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `.\build.ps1 test '--' 'toml_round_trip_preserves_config'`
Expected: FAIL to compile — `tab_max_width`/`keybindings`/`to_toml_string` don't exist yet.

- [ ] **Step 3: Extend `src/config/model.rs`**

Add at the top, after the existing `use serde::{Deserialize, Serialize};`:
```rust
use std::collections::BTreeMap;
```

Change the three enums to derive `Serialize` too (keep the existing `#[serde(rename_all = "lowercase")]`):
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]  // Dock
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]  // FocusScope
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]  // Fit
```

Change the struct derives and add the skip attributes (only the derive line and the two Option fields change):
```rust
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Shell {
    pub command: String,
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting_directory: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Background {
    /// 0-100 opacity percentage.
    pub opacity: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub image_fit: Fit,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Behavior { pub auto_hide_on_focus_lost: bool, pub focus_lost_scope: FocusScope }

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Display { pub follow_mouse_screen: bool, pub default_screen: u8 }

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Font { pub family: String, pub size: f32, pub weight: u16 }
```
(Do not change the struct bodies or the `Default` impls.)

Add two fields to `Config`:
```rust
    /// Tab bar dock location.
    pub tab_dock: Dock,
    /// Maximum width of one tab cell (DIPs) for Top/Bottom docks; the grid
    /// column count is `floor(bar width / tab_max_width)`. Default 180.0.
    pub tab_max_width: f32,
    /// Action name → combo string (`"new_tab" → "ctrl+shift+t"`). Empty means
    /// "use the built-in defaults" (see `crate::input::keymap`).
    pub keybindings: BTreeMap<String, String>,
```
and in `Config::default_config()`:
```rust
            scrollback: 10000,
            tab_dock: Dock::Top,
            tab_max_width: 180.0,
            keybindings: BTreeMap::new(),
```

- [ ] **Step 4: Extend `src/config/mod.rs` — loader fields + write model**

Add at the top (next to the existing imports):
```rust
use std::collections::BTreeMap;
```

In `ConfigFile` (the `#[serde(default)]` deserialization struct) add two fields:
```rust
    tab_dock: Dock,
    tab_max_width: f32,
    keybindings: BTreeMap<String, String>,
```
and in its `Default` impl:
```rust
            scrollback: 10000,
            tab_dock: Dock::Top,
            tab_max_width: 180.0,
            keybindings: BTreeMap::new(),
```

In `assemble(...)`, after `tab_dock: file.tab_dock,` add:
```rust
        tab_max_width: file.tab_max_width,
        keybindings: file.keybindings,
```

Append the write model + writer at the end of `src/config/mod.rs` (before the `#[cfg(test)] mod tests` block). Field order matters — top-level scalars must precede any `[table]` header for the TOML to parse back correctly:

```rust
/// The serialization mirror of [`ConfigFile`], matching the documented schema
/// (theme name nested under `[theme]`, top-level `tab_dock`/`tab_max_width`/
/// `scrollback` before any table). Struct-field order is the TOML key order,
/// so the top-level scalars come first.
#[derive(serde::Serialize)]
struct ConfigFileWrite {
    tab_dock: String,
    tab_max_width: f32,
    scrollback: usize,
    shell: Shell,
    background: Background,
    behavior: Behavior,
    display: Display,
    font: Font,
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
pub fn to_toml_string(cfg: &Config) -> String {
    let write = ConfigFileWrite {
        tab_dock: match cfg.tab_dock {
            Dock::Top => "top",
            Dock::Bottom => "bottom",
            Dock::Left => "left",
            Dock::Right => "right",
        }
        .to_string(),
        tab_max_width: cfg.tab_max_width,
        scrollback: cfg.scrollback,
        shell: cfg.shell.clone(),
        background: cfg.background.clone(),
        behavior: cfg.behavior.clone(),
        display: cfg.display.clone(),
        font: cfg.font.clone(),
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
```

Note: the loader already reads `[theme] name` (the raw-value special case in `load_with_wt`) and merges `[theme.colors]` + `[theme.tab_bar]` via `extract_theme_overrides`, so writing this schema round-trips through the existing loader with no loader changes.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `.\build.ps1 test '--' 'toml_round_trip_preserves_config'` then `.\build.ps1 test '--' 'default_config_round_trips'` then `.\build.ps1 test '--' 'serialized_output_puts_theme_name_under_theme_table'`
Expected: all three PASS.

- [ ] **Step 6: Run the full test suite (regression)**

Run: `.\build.ps1 test`
Expected: all existing tests green (the new fields default, so `toml_load_merges_over_defaults` and the WT-reuse tests are unchanged).

- [ ] **Step 7: Commit**

```bash
git add src/config/model.rs src/config/mod.rs
git commit -m "feat(config): add tab_max_width/keybindings fields and toml write-back"
```

---

## Task 2: 快捷键数据驱动层 (keymap)

**Files:**
- Create: `src/input/keymap.rs`
- Modify: `src/input/mod.rs`
- Test: `src/input/keymap.rs` inline; one new test in `src/input/mod.rs`

**Interfaces:**
- Consumes: `crate::input::{AppAction, MoveDir}` (already exist), `std::collections::{BTreeMap, HashMap}`, `std::sync::LazyLock`.
- Produces: `Combo`, `Keymap`, `ACTION_NAMES`, `DEFAULT_COMBOS`, `map_key_with`, and the new `AppAction::OpenSettings`. `map_key` keeps its exact signature and behavior so every existing test passes untouched. (Task 5 deviation: `map_key`/`DEFAULT_KEYMAP` were removed as dead code after wndproc switched to `map_key_with(…, &app.keymap)`; tests converted 1:1 to a `map_default()` helper.)

The existing `app_action` table (in `src/input/mod.rs`) moves into `Keymap::default()` verbatim as combos. `map_key` must keep returning the same results for every input the existing tests exercise — they all pass `alt=false` for app combos, so they are the regression net. NOTE (Task 2 review ruling): alt-modified app combos intentionally change — old `app_action` ignored `alt`; new `Keymap::lookup(vk, ctrl, shift, alt)` distinguishes it (exact-tuple semantics: `ctrl+shift+t` means alt released). Intended; covered by the `default_lookup_matches_legacy_table` test.

- [ ] **Step 1: Add `OpenSettings` to `AppAction` in `src/input/mod.rs`**

In the enum, after `ToggleFullHeight,` add:
```rust
    /// Ctrl+, — open the settings panel.
    OpenSettings,
```

- [ ] **Step 2: Write the failing keymap tests in `src/input/keymap.rs`**

```rust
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
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.alt {
            parts.push("alt");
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
        0x30..=0x39 => ((vk - 0x30) as u8 + b'0') as char .to_string(),
        0x41..=0x5A => ((vk - 0x41) as u8 + b'a') as char .to_string(),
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
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `.\build.ps1 test '--' 'parse_format_round_trip'`
Expected: FAIL to compile — `src/input/keymap.rs` doesn't exist yet.

- [ ] **Step 4: Refactor `src/input/mod.rs` — delegate to the keymap**

At the top, add the module + re-exports:
```rust
pub mod keymap;
pub use keymap::{Combo, Keymap};
```

Add `use std::sync::LazyLock;` to the imports, then after the `KeyAction` enum (or anywhere at module scope):
```rust
/// The built-in default keymap, built once (not per keystroke).
static DEFAULT_KEYMAP: LazyLock<Keymap> = LazyLock::new(Keymap::default);
```

Replace the body of `map_key` with a thin forwarder and add `map_key_with` with the old body — the ONLY change is step 1, which now calls `km.lookup(vk, ctrl, shift, alt)`:
```rust
pub fn map_key(vk: u16, ctrl: bool, shift: bool, alt: bool, focused: bool) -> KeyAction {
    map_key_with(vk, ctrl, shift, alt, focused, &DEFAULT_KEYMAP)
}

/// Like [`map_key`], but resolved against an explicit [`Keymap`] (the window
/// passes the one rebuilt from `config.keybindings`). The priority order and
/// every passthrough branch are identical to [`map_key`].
pub fn map_key_with(
    vk: u16,
    ctrl: bool,
    shift: bool,
    alt: bool,
    focused: bool,
    km: &Keymap,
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

    // 3. Printable characters (unshifted base char, Shift transform applied).
    if !ctrl && !alt {
        if let Some(c) = keys::key_to_char(vk) {
            let c = if shift { keys::shift_char(c) } else { c };
            return KeyAction::PassThrough(encode_char(c));
        }
    }

    // 3b. Alt+printable → ESC prefix + char (Meta sends ESC, e.g. Alt+B).
    if !ctrl && alt {
        if let Some(c) = keys::key_to_char(vk) {
            let c = if shift { keys::shift_char(c) } else { c };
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
```

Delete the old `fn app_action(...)` entirely (its logic now lives in `Keymap::default()`).

- [ ] **Step 5: Add the override test to `src/input/mod.rs` tests**

```rust
#[test]
fn map_key_with_honors_overridden_keymap() {
    use crate::input::keymap::Keymap;
    let mut over = std::collections::BTreeMap::new();
    over.insert("new_tab".into(), "ctrl+shift+n".into());
    let km = Keymap::from_named(&over).unwrap();
    // New combo hits…
    assert_eq!(
        map_key_with('N' as u16, true, true, false, true, &km),
        KeyAction::App(AppAction::NewTab)
    );
    // …and the old combo no longer does.
    assert_eq!(
        map_key_with('T' as u16, true, true, false, true, &km),
        KeyAction::PassThrough(vec![0x14]) // ctrl+shift+t → falls through to control byte
    );
}
```

- [ ] **Step 6: Run the tests to verify they pass**

Run: `.\build.ps1 test`
Expected: ALL tests pass — the existing `map_key` tests (unchanged) prove the default behavior is preserved; the new keymap tests prove the parser/table/override logic.

- [ ] **Step 7: Commit**

```bash
git add src/input/keymap.rs src/input/mod.rs
git commit -m "feat(input): data-driven keymap with configurable keybindings"
```

---

## Task 3: 自适应 Tab 宽度

**Files:**
- Modify: `src/tabs/manager.rs`
- Modify: `src/window/mod.rs` (`relayout`)
- Test: inline in `src/tabs/manager.rs`

**Interfaces:**
- Consumes: `Config.tab_max_width` (Task 1), `crate::tabs::bar::TAB_BAR_ROW_H`, `crate::config::model::Dock`, `TabMatrix.fixed`.
- Produces: `pub fn fixed_for(...)` (pure) and `pub fn update_matrix_fixed(&mut self, client_w, client_h)`; `TabManager` no longer reads the tab count to set `fixed`.

`App::relayout()` (`src/window/mod.rs`) is the single unified geometry entry (WM_SIZE + after new/close), so driving `fixed` from there covers every case. The pure `fixed_for` is unit-testable without spawning a PTY.

- [ ] **Step 1: Add the failing `fixed_for` test in `src/tabs/manager.rs`**

```rust
#[test]
fn fixed_for_adapts_to_client_size() {
    use crate::config::model::Dock;
    // Top/Bottom: per row = floor(bar width / tab_max_width).
    assert_eq!(fixed_for(Dock::Top, 1920.0, 1080.0, 180.0), 10);
    assert_eq!(fixed_for(Dock::Bottom, 1920.0, 1080.0, 180.0), 10);
    assert_eq!(fixed_for(Dock::Top, 1280.0, 720.0, 180.0), 7);
    assert_eq!(fixed_for(Dock::Top, 400.0, 300.0, 180.0), 2);
    assert_eq!(fixed_for(Dock::Top, 100.0, 100.0, 180.0), 1);  // minimum 1
    // Left/Right: per column = floor(bar height / TAB_BAR_ROW_H).
    assert_eq!(fixed_for(Dock::Left, 1920.0, 1080.0, 180.0), 45);
    assert_eq!(fixed_for(Dock::Left, 1920.0, 20.0, 180.0), 1); // minimum 1
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `.\build.ps1 test '--' 'fixed_for_adapts_to_client_size'`
Expected: FAIL to compile — `fixed_for` doesn't exist.

- [ ] **Step 3: Implement in `src/tabs/manager.rs`**

Add `use crate::config::model::{Config, Dock};` (Dock is needed by `fixed_for`).

Delete the `TABS_PER_ROW` constant (line ~29) and the whole `update_fixed` method (line ~314).

Add a field to `TabManager`:
```rust
    /// Maximum width of one tab cell (Top/Bottom docks); the grid column count
    /// is `floor(bar width / this)`.
    tab_max_width: f32,
```
and set it in `TabManager::new` (next to `scrollback: config.scrollback,`):
```rust
            tab_max_width: config.tab_max_width,
```

Remove the `self.update_fixed();` call in `new_tab` (line ~159) and the one in `close_tab` (line ~182).

Add `fixed_for` and `update_matrix_fixed` (in place of the removed `update_fixed`):
```rust
/// Pure: the `matrix.fixed` count (tabs per row / per column) for a dock +
/// client size + max tab width. Top/Bottom: per row = `floor(bar width /
/// tab_max_width)`; Left/Right: per column = `floor(bar height /
/// TAB_BAR_ROW_H)`. Always at least 1.
pub fn fixed_for(dock: Dock, client_w: f32, client_h: f32, tab_max_width: f32) -> usize {
    match dock {
        Dock::Top | Dock::Bottom => (client_w / tab_max_width.max(1.0)).floor().max(1.0) as usize,
        Dock::Left | Dock::Right => (client_h / crate::tabs::bar::TAB_BAR_ROW_H).floor().max(1.0) as usize,
    }
}

/// Recompute `matrix.fixed` from the client size. Driven by `App::relayout()`
/// — no longer by the tab count, so tabs never stretch to fill a row.
pub fn update_matrix_fixed(&mut self, client_w: f32, client_h: f32) {
    self.matrix.fixed = fixed_for(self.matrix.dock, client_w, client_h, self.tab_max_width).max(1);
}
```

- [ ] **Step 4: Call it from `App::relayout()` in `src/window/mod.rs`**

At the top of `relayout()` (before `terminal_cells`), add:
```rust
        self.manager.update_matrix_fixed(self.client_width as f32, self.client_height as f32);
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `.\build.ps1 test '--' 'fixed_for_adapts_to_client_size'`
Expected: PASS. Then `.\build.ps1 test` — all existing tests green (`relayout` is only compiled, not exercised by unit tests).

- [ ] **Step 6: Commit**

```bash
git add src/tabs/manager.rs src/window/mod.rs
git commit -m "feat(tabs): client-size-driven tab matrix fixed count"
```

---

## Task 4: 全局热键可配置

**Files:**
- Modify: `src/window/hotkey.rs`
- Modify: `src/window/mod.rs` (App field + `App::new` + `run`)
- Test: none new (the pure modifier math is already tested in Task 2); verified by build + full suite.

**Interfaces:**
- Consumes: `crate::input::keymap::Combo` (Task 2).
- Produces: `hotkey::register_hotkey(hwnd, id, &Combo) -> io::Result<()>`; `App.hotkey_combo: Combo` (consumed by Task 5's `apply_config` and by `App::run`).

- [ ] **Step 1: Change the hotkey import and signature in `src/window/hotkey.rs`**

Replace the windows import line:
```rust
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MODIFIERKEYS_FLAGS,
    MOD_SHIFT,
};
```
(remove `VK_F12`), and add:
```rust
use crate::input::keymap::Combo;
```

Replace `register_hotkey`:
```rust
/// Register `combo` as a global hotkey delivered to `hwnd`, which works even
/// when the window is hidden. On failure (e.g. the key is already owned by
/// another app) the caller logs and continues — the user can rebind.
pub fn register_hotkey(hwnd: HWND, id: i32, combo: &Combo) -> io::Result<()> {
    let mods = MODIFIERKEYS_FLAGS(MOD_NOREPEAT.0 | combo.modifiers());
    unsafe {
        RegisterHotKey(Some(hwnd), id, mods, combo.vk as u32).map_err(to_io)?;
    }
    Ok(())
}
```
(`unregister_hotkey` is unchanged. If `MODIFIERKEYS_FLAGS` is not the exact wrapper type the compiler wants for the third argument, adjust the constructor to the flag type the existing `RegisterHotKey(...)` call already compiles with — the existing call passes `MOD_NOREPEAT` directly, so the parameter type is whatever `MOD_NOREPEAT`'s type is; build the OR'd `u32` and wrap it in that type.)

- [ ] **Step 2: Store the combo on `App` and register it in `run`**

In `src/window/mod.rs` imports, add `use crate::input::keymap::Combo;`.

Add a field to the `App` struct (near `theme:`):
```rust
    /// The configured global hotkey combo (default F12), parsed from
    /// `config.keybindings["toggle_visible"]`.
    hotkey_combo: Combo,
```

In `App::new`, after `theme: config.theme.clone(),` in the struct literal, add:
```rust
            hotkey_combo: hotkey_combo_from(config),
```
and define the helper at the bottom of the file (next to `to_io`):
```rust
/// The `toggle_visible` combo from the config's keybindings (default F12).
fn hotkey_combo_from(config: &Config) -> Combo {
    Combo::parse(config.keybindings.get("toggle_visible").map(String::as_str).unwrap_or("f12"))
        .unwrap_or(Combo { vk: 0x7B, ctrl: false, shift: false, alt: false })
}
```

In `App::run`, replace the registration:
```rust
        if let Err(e) = hotkey::register_hotkey(self.hwnd, hotkey::HOTKEY_ID, &self.hotkey_combo) {
            log::error!("failed to register global hotkey {}: {e}", self.hotkey_combo.format());
        }
```

- [ ] **Step 3: Build and run the full suite**

Run: `.\build.ps1 test`
Expected: compiles; all tests green. (RegisterHotKey behavior is not unit-testable without a real window; the configuration plumbing is covered by Task 2's `Combo` tests.)

- [ ] **Step 4: Commit**

```bash
git add src/window/hotkey.rs src/window/mod.rs
git commit -m "feat(hotkey): configurable global hotkey combo"
```

---

## Task 5: App 状态收拢

**Files:**
- Modify: `src/window/mod.rs`
- Modify: `src/window/wndproc.rs`
- Test: none new (pure refactor — behavior preserved); verified by build + full suite.

**Interfaces:**
- Consumes: `Config` (Task 1), `Combo`/`Keymap`/`map_key_with` (Tasks 2, 4), `update_matrix_fixed` (Task 3).
- Produces: `App.config: Config`, `App.keymap: Keymap`, `App.hotkey_combo: Combo`; the fields `behavior`/`display`/`font_cfg`/`theme` are gone. `WM_APP_FG_CHANGED` retract logic gated on `config.behavior.auto_hide_on_focus_lost` (the hook stays registered for the app lifetime; the toggle only affects the decision).

- [ ] **Step 1: Consolidate the `App` struct in `src/window/mod.rs`**

Change the config import:
```rust
use crate::config::model::{Config, Font};
```
(keep `Font` — `zoom()` still names it) and add:
```rust
use crate::input::keymap::Combo;
use crate::input::Keymap;
```
(`Behavior`/`Display`/`Theme` are no longer imported.)

Remove the fields:
```rust
    behavior: Behavior,
    display: Display,
    font_cfg: Font,
    theme: Theme,
```
Add (in their place):
```rust
    /// The single source of truth for every setting (replaces the scattered
    /// behavior/display/font_cfg/theme fields).
    config: Config,
    /// The live keymap, rebuilt when settings are saved.
    keymap: Keymap,
    /// The live global hotkey combo.
    hotkey_combo: Combo,
```

In `App::new`, replace the four removed assignments:
```rust
            behavior: config.behavior.clone(),
            display: config.display.clone(),
            font_cfg: config.font.clone(),
            ...
            theme: config.theme.clone(),
            hotkey_combo: hotkey_combo_from(config),
```
with:
```rust
            config: config.clone(),
            keymap: Keymap::from_named(&config.keybindings).unwrap_or_else(|_| Keymap::default()),
            hotkey_combo: hotkey_combo_from(config),
```

In the initial render block inside `App::new`, change `&app.theme` to `&app.config.theme` (the `draw_tab_bar` call).

- [ ] **Step 2: Rewrite `zoom()` to use `config.font`**

```rust
    fn zoom(&mut self, step: f32) {
        let old = self.config.font.size;
        self.config.font.size = (old + step).clamp(6.0, 32.0);
        if self.config.font.size == old {
            return;
        }
        let Some(font) = FontEngine::new(&self.config.font).ok() else { return };
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_font(&font);
        }
        self.relayout();
    }
```

- [ ] **Step 3: Update `run()`**

Replace both `self.behavior.auto_hide_on_focus_lost` reads (the `SetWinEventHook` condition and the failure log condition) with `self.config.behavior.auto_hide_on_focus_lost`. The `register_hotkey` call already uses `self.hotkey_combo` from Task 4.

- [ ] **Step 4: Update `src/window/wndproc.rs` reference sites**

Change the import:
```rust
use crate::input::{map_key_with, AppAction, KeyAction, MoveDir};
```

- `WM_KEYDOWN`: `match map_key(vk, ctrl, shift, alt, true)` → `match map_key_with(vk, ctrl, shift, alt, true, &app.keymap)`.
- `WM_PAINT`: `renderer.draw_tab_bar(tab_rect, &app.theme, &bar_cells)` → `&app.config.theme`.
- `WM_HOTKEY`: `app.display.follow_mouse_screen` → `app.config.display.follow_mouse_screen`; `app.display.default_screen` → `app.config.display.default_screen`.
- `WM_APP_FG_CHANGED`: wrap the retract decision in the auto-hide gate:

```rust
                WM_APP_FG_CHANGED => {
                    // Live toggle: the WinEvent hook stays registered for the
                    // app lifetime, but the retract decision honors the current
                    // setting, so disabling auto-hide in the settings panel
                    // takes effect immediately.
                    if app.config.behavior.auto_hide_on_focus_lost {
                        let fg = GetForegroundWindow();
                        let fg_is_self = fg == app.hwnd;
                        let term_mon = super::hotkey::window_monitor_id(app.hwnd);
                        let fg_mon = if fg.0.is_null() {
                            Some(term_mon)
                        } else {
                            Some(super::hotkey::window_monitor_id(fg))
                        };
                        let decision = crate::window::focus::decide_retract(
                            app.config.behavior.focus_lost_scope,
                            fg_is_self,
                            Some(term_mon),
                            fg_mon,
                        );
                        if decision == crate::window::focus::Retract::Retract && app.dropdown.visible {
                            app.dropdown.toggle();
                        }
                    }
                    return LRESULT(0);
                }
```

- [ ] **Step 5: Build and run the full suite**

Run: `.\build.ps1 test`
Expected: compiles; all tests green. There is no behavior change yet (the panel opens nothing), so regression is the verification.

- [ ] **Step 6: Commit**

```bash
git add src/window/mod.rs src/window/wndproc.rs
git commit -m "refactor(window): consolidate app config state into Config"
```

---

## Task 6: 设置面板状态机

**Files:**
- Create: `src/settings/mod.rs`
- Modify: `src/main.rs` (one line — see note)
- Modify: `src/window/mod.rs` (App `settings` field, `OpenSettings` dispatch helper)
- Modify: `src/window/wndproc.rs` (key routing while open)
- Test: inline in `src/settings/mod.rs`

**Interfaces:**
- Consumes: `Config`/`Rgb`/`Dock`/`FocusScope`/`Fit` (Task 1), `crate::input::keymap::{ACTION_NAMES, DEFAULT_COMBOS, Combo}` (Task 2), `crate::input::keys::{key_to_char, shift_char}` (existing).
- Produces: the full `crate::settings` API from the plan header; `App.settings: SettingsPanel`; `AppAction::OpenSettings` → `app.settings.open(&app.config)`.

**NOTE — `src/main.rs` (deviates from the spec's "不改 main.rs"):** a new top-level module must be declared. The spec's §8 list omits main.rs because no *logic* changes there; declaring `mod settings;` is the unavoidable one-line registration. Add it:

```rust
mod config;
mod input;
mod settings;
mod tabs;
mod terminal;
mod window;
```

This is the only change to main.rs in the whole plan.

- [ ] **Step 1: Write the failing state-machine tests in `src/settings/mod.rs`**

Write the module with `#![cfg(test)]`-style tests at the bottom. The tests drive the pure logic; the implementation is Steps 3–5. The full module source (types + fields + state machine + geometry) is specified below; write the tests FIRST, then implement.

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::{Config, Dock, FocusScope, Rgb};
    use crate::config::load_from_str;

    fn open_panel(cfg: &Config) -> SettingsPanel {
        let mut p = SettingsPanel::new();
        p.open(cfg);
        p.set_viewport(10);
        p
    }

    fn default_config() -> Config {
        load_from_str("")
    }

    #[test]
    fn open_resets_state_and_clones_config() {
        let mut p = open_panel(&default_config());
        assert!(p.is_open());
        assert_eq!(p.category(), Category::General);
        assert_eq!(p.scroll(), 0);
        assert_eq!(p.focus(), 0);
        // Editing the panel must not touch the source config.
        let src = default_config();
        let mut p = SettingsPanel::new();
        p.open(&src);
        p.take_config().shell.command = "changed".into();
        assert_eq!(src.shell.command, "cmd");
    }

    #[test]
    fn general_fields_have_expected_shape() {
        let p = open_panel(&default_config());
        let f = p.fields();
        let labels: Vec<&str> = f.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(labels, [
            "shell.command", "shell.args", "starting_directory", "tab_dock",
            "tab_max_width", "scrollback",
        ]);
        // restart markers: shell.*, tab_dock, scrollback are restart-only.
        assert_eq!(f[0].restart, true);  // shell.command
        assert_eq!(f[3].restart, true);  // tab_dock
        assert_eq!(f[4].restart, false); // tab_max_width
        assert_eq!(f[5].restart, true);  // scrollback
        assert!(matches!(f[3].kind, ValueKind::Enum(_)));
    }

    #[test]
    fn appearance_contains_all_color_rows() {
        let p = open_panel(&default_config());
        let mut p2 = p;
        p2 = { let mut q = SettingsPanel::new(); q.open(&default_config()); q.set_viewport(10); q };
        p2.set_category(Category::Appearance);
        let f = p2.fields();
        let count = f.len();
        // 7 non-color rows + 5 simple colors + 16 ANSI + 4 tab_bar.
        assert_eq!(count, 7 + 5 + 16 + 4);
        let colors: Vec<&str> = f.iter().filter(|x| matches!(x.kind, ValueKind::Color)).map(|x| x.label.as_str()).collect();
        assert_eq!(colors.len(), 25);
        assert!(colors.contains(&"normal.red"));
        assert!(colors.contains(&"bright.black"));
        assert!(colors.contains(&"tab_bar.active_bg"));
        assert!(f.iter().all(|x| !x.restart), "appearance has no restart rows");
    }

    #[test]
    fn boolean_field_toggles() {
        let mut p = open_panel(&default_config());
        assert!(p.config().behavior.auto_hide_on_focus_lost);
        p.set_focus(0); // auto_hide_on_focus_lost is the first Behavior row
        p.set_category(Category::Behavior);
        p.set_focus(0);
        p.handle_key(0x0D, false, false, false); // Enter
        assert!(!p.config().behavior.auto_hide_on_focus_lost);
    }

    #[test]
    fn enum_field_cycles() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        // tab_dock is row index 3 (after command/args/starting_directory).
        p.set_focus(3);
        assert!(matches!(p.fields()[3].kind, ValueKind::Enum(_)));
        p.handle_key(0x0D, false, false, false);
        assert_eq!(p.config().tab_dock, Dock::Bottom);
        p.handle_key(0x0D, false, false, false);
        assert_eq!(p.config().tab_dock, Dock::Left);
        // Enter on a Num row starts editing instead.
        p.set_focus(4); // tab_max_width
        p.handle_key(0x0D, false, false, false);
        assert!(p.editing().is_some());
    }

    #[test]
    fn text_edit_appends_commits_validates() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(0); // shell.command
        p.handle_key(0x0D, false, false, false); // start editing
        for (vk, shift) in [('P' as u16, true), ('W' as u16, true), ('S' as u16, true), ('H' as u16, true)] {
            p.handle_key(vk, false, shift, false);
        }
        p.handle_key(0x0D, false, false, false); // commit
        assert_eq!(p.config().shell.command, "PWSH");
        assert!(p.editing().is_none());
    }

    #[test]
    fn numeric_edit_clamps_to_range() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(4); // tab_max_width (60..1000)
        p.handle_key(0x0D, false, false, false);
        for vk in ['9' as u16, '9' as u16, '9' as u16, '9' as u16] {
            p.handle_key(vk, false, false, false);
        }
        p.handle_key(0x0D, false, false, false); // "9999" → clamps to 1000
        assert_eq!(p.config().tab_max_width, 1000.0);
        // Invalid text leaves the panel in edit mode with an error.
        p.set_focus(4);
        p.handle_key(0x0D, false, false, false);
        p.handle_key('X' as u16, false, false, false);
        p.handle_key(0x0D, false, false, false);
        assert!(p.editing().is_some());
        assert!(p.error().is_some());
    }

    #[test]
    fn color_edit_parses_hex_and_rejects_bad() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::Appearance);
        p.set_focus(7); // "background" is the 8th row (0-based 7)
        p.handle_key(0x0D, false, false, false);
        for c in "#00ff00".chars() {
            let vk = match c {
                '#' => 0x33u16, '0' => 0x30, 'f' => 0x46, 'F' => 0x46,
                _ => panic!("unhandled {c}"),
            };
            let shift = matches!(c, '#');
            p.handle_key(vk, false, shift, false);
        }
        p.handle_key(0x0D, false, false, false);
        assert_eq!(p.config().theme.background, Rgb::new(0x00, 0xff, 0x00));
        // Bad hex stays in edit mode with an error.
        p.set_focus(7);
        p.handle_key(0x0D, false, false, false);
        for c in "xyz".chars() {
            p.handle_key(c as u16, false, false, false);
        }
        p.handle_key(0x0D, false, false, false);
        assert!(p.editing().is_some());
        assert!(p.error().is_some());
    }

    #[test]
    fn capture_writes_keybinding_and_formats_combo() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::Keybindings);
        p.set_focus(0); // toggle_visible
        p.handle_key(0x0D, false, false, false); // enter capture
        assert!(p.capture().is_some());
        // A pure modifier press does not complete the capture.
        p.handle_key(0x11, true, false, false); // Ctrl alone
        assert!(p.capture().is_some());
        p.handle_key(0x4E, true, true, false); // Ctrl+Shift+N
        assert!(p.capture().is_none());
        assert_eq!(p.config().keybindings.get("toggle_visible").map(String::as_str), Some("ctrl+shift+n"));
        // Esc cancels capture without writing.
        p.set_focus(0);
        p.handle_key(0x0D, false, false, false);
        p.handle_key(0x1B, false, false, false);
        assert_eq!(p.config().keybindings.get("toggle_visible").map(String::as_str), Some("ctrl+shift+n"));
    }

    #[test]
    fn esc_closes_ctrl_s_saves() {
        let mut p = open_panel(&default_config());
        assert_eq!(p.handle_key(0x1B, false, false, false), PanelKeyResult::Close);
        let mut p = open_panel(&default_config());
        assert_eq!(p.handle_key(0x53, true, false, false), PanelKeyResult::Save);
        assert_eq!(p.handle_key('A' as u16, false, false, false), PanelKeyResult::Consumed);
    }

    #[test]
    fn wheel_and_click_hit_testing() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::Appearance); // 32 rows
        p.set_viewport(5);
        // Wheel down scrolls.
        assert_eq!(p.scroll(), 0);
        p.handle_wheel(-120);
        assert_eq!(p.scroll(), 1);
        // Wheel up scrolls back.
        p.handle_wheel(120);
        assert_eq!(p.scroll(), 0);
        // Click on the second category tab switches category.
        assert_eq!(hit_category(80.0 + 1.0, 400.0), Some(Category::General)); // first tab spans ~[72,154)
        assert!(hit_category(80.0 + 90.0, 400.0).is_some());
        // Click in the body hits a row.
        assert!(hit_row(SETTINGS_HEADER_H + 5.0, 0, 400.0).is_some());
        // Click in the footer hits a button.
        assert_eq!(hit_button(390.0, 390.0, 400.0, 400.0), Some(PanelButton::Save));
    }
}
```

(Note: `wheel_and_click_hit_testing` asserts `hit_category(80.0+1.0, 400.0) == Some(General)`. With the layout below — header tabs start at x=72 (title width) and `400-72` splits into 4 × 82 — x=81 lands in tab 0 → General. If you change the header geometry, keep the assertions consistent with it.)

- [ ] **Step 2: Run the tests to verify they fail**

Run: `.\build.ps1 test '--' 'open_resets_state_and_clones_config'`
Expected: FAIL to compile — module doesn't exist.

- [ ] **Step 3: Implement the module header + types in `src/settings/mod.rs`**

```rust
//! Settings panel state machine (pure; no Win32, no rendering).
//!
//! The panel edits a working copy of [`Config`] cloned on open. Nothing is
//! written to disk or applied until the user explicitly saves (Ctrl+S / the
//! Save button), which `App::save_settings` performs via [`SettingsPanel::take_config`].
//! While `is_open()` the wndproc routes keys/mouse here; the renderer paints it
//! with `Renderer::draw_settings`. All geometry helpers in this module are pure
//! so both the renderer and the wndproc hit-test against the same math.

use std::collections::BTreeMap;

use crate::config::model::{Config, Dock, FocusScope, Fit, Rgb, Theme};

/// Header strip height (category tabs + title).
pub const SETTINGS_HEADER_H: f32 = 32.0;
/// Footer strip height (Save / Cancel buttons + error line).
pub const SETTINGS_FOOTER_H: f32 = 36.0;
/// Height of one field row (fixed, independent of the terminal font).
pub const SETTINGS_ROW_H: f32 = 24.0;
/// Side padding used across the panel.
pub const SETTINGS_PAD: f32 = 8.0;
/// Save / Cancel button width.
pub const SETTINGS_BUTTON_W: f32 = 96.0;

/// The four settings categories, in tab order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    General,
    Appearance,
    Behavior,
    Keybindings,
}

/// `(tab label, category)` in header order.
pub const CATEGORIES: [(&str, Category); 4] = [
    ("常规", Category::General),
    ("外观", Category::Appearance),
    ("行为", Category::Behavior),
    ("快捷键", Category::Keybindings),
];

/// One editable row's value, read from the working [`Config`].
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Text(String),
    Num(f32),
    Bool(bool),
    /// Index into the `Enum`'s option list.
    Enum(usize),
    Color(Rgb),
    /// A key-combo display string (Keybindings rows).
    Key(String),
}

/// What kind of editing a row supports (decides Enter behavior + edit input).
#[derive(Debug, Clone)]
pub enum ValueKind {
    Text,
    /// Numeric with an inclusive `(min, max)` clamp.
    Num(f32, f32),
    Bool,
    Enum(Vec<String>),
    Color,
    Key,
}

/// One row of the current category, reconstructed from the working config.
#[derive(Debug, Clone)]
pub struct Field {
    pub label: String,
    pub value: FieldValue,
    pub kind: ValueKind,
    /// `true` = saving marks this "(重启后生效)" (written to TOML, not applied live).
    pub restart: bool,
    /// Keybindings rows: the action name this row edits.
    pub action: Option<&'static str>,
}

/// What the panel did with one key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKeyResult {
    /// Consumed — repaint only.
    Consumed,
    /// Esc — discard and close.
    Close,
    /// Ctrl+S — the App saves the working config.
    Save,
}

/// What a click hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelClick {
    Button(PanelButton),
    Row,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelButton {
    Save,
    Cancel,
}

/// The panel state machine.
pub struct SettingsPanel {
    open: bool,
    config: Config,
    category: Category,
    /// Index of the first visible row.
    scroll: usize,
    /// Focused row index (absolute in the current category's field list).
    focus: usize,
    /// Active text/num/color edit: (row, buffer).
    editing: Option<(usize, String)>,
    /// Row waiting for a key to bind (Keybindings).
    capture: Option<usize>,
    /// How many rows fit in the body (set by the window via [`Self::set_viewport`]).
    viewport_rows: usize,
    /// Last operation error (shown in the footer).
    error: Option<String>,
}
```

- [ ] **Step 4: Implement the panel core in `src/settings/mod.rs`**

```rust
impl SettingsPanel {
    pub fn new() -> Self {
        SettingsPanel {
            open: false,
            config: Config::default_config(),
            category: Category::General,
            scroll: 0,
            focus: 0,
            editing: None,
            capture: None,
            viewport_rows: 10,
            error: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Open on a fresh clone of `config`; reset every transient state.
    pub fn open(&mut self, config: &Config) {
        self.config = config.clone();
        self.open = true;
        self.category = Category::General;
        self.scroll = 0;
        self.focus = 0;
        self.editing = None;
        self.capture = None;
        self.error = None;
    }

    /// Discard the working copy and close.
    pub fn cancel(&mut self) {
        self.open = false;
        self.editing = None;
        self.capture = None;
    }

    pub fn close(&mut self) {
        self.cancel();
    }

    /// The validated working config for the save path.
    pub fn take_config(&mut self) -> Config {
        self.editing = None;
        self.capture = None;
        self.config.clone()
    }

    /// The number of visible body rows (from the client size). Keeps the scroll
    /// position inside the new window.
    pub fn set_viewport(&mut self, rows: usize) {
        self.viewport_rows = rows.max(1);
        self.ensure_visible();
    }

    pub fn category(&self) -> Category {
        self.category
    }
    pub fn focus(&self) -> usize {
        self.focus
    }
    pub fn scroll(&self) -> usize {
        self.scroll
    }
    pub fn editing(&self) -> Option<(usize, &str)> {
        self.editing.as_ref().map(|(r, b)| (*r, b.as_str()))
    }
    pub fn capture(&self) -> Option<usize> {
        self.capture
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_category(&mut self, category: Category) {
        self.category = category;
        self.scroll = 0;
        self.focus = 0;
        self.editing = None;
        self.capture = None;
    }

    pub fn set_focus(&mut self, row: usize) {
        let count = self.fields().len();
        self.focus = row.min(count.saturating_sub(1));
        self.ensure_visible();
    }

    /// The current category's field list, rebuilt from the working config.
    pub fn fields(&self) -> Vec<Field> {
        let mut v = Vec::new();
        match self.category {
            Category::General => {
                let c = &self.config;
                v.push(field("shell.command", FieldValue::Text(c.shell.command.clone()), ValueKind::Text, true, None));
                v.push(field("shell.args", FieldValue::Text(c.shell.args.join(" ")), ValueKind::Text, true, None));
                v.push(field("starting_directory", FieldValue::Text(c.shell.starting_directory.clone().unwrap_or_default()), ValueKind::Text, true, None));
                v.push(field("tab_dock", FieldValue::Enum(dock_index(c.tab_dock)), ValueKind::Enum(vec!["top".into(), "bottom".into(), "left".into(), "right".into()]), true, None));
                v.push(field("tab_max_width", FieldValue::Num(c.tab_max_width), ValueKind::Num(60.0, 1000.0), false, None));
                v.push(field("scrollback", FieldValue::Num(c.scrollback as f32), ValueKind::Num(0.0, 1_000_000.0), true, None));
            }
            Category::Appearance => {
                let c = &self.config;
                v.push(field("font.family", FieldValue::Text(c.font.family.clone()), ValueKind::Text, false, None));
                v.push(field("font.size", FieldValue::Num(c.font.size), ValueKind::Num(6.0, 32.0), false, None));
                v.push(field("font.weight", FieldValue::Num(c.font.weight as f32), ValueKind::Num(100.0, 900.0), false, None));
                v.push(field("theme.name", FieldValue::Text(c.theme_name.clone()), ValueKind::Text, false, None));
                v.push(field("background.opacity", FieldValue::Num(c.background.opacity as f32), ValueKind::Num(0.0, 100.0), false, None));
                v.push(field("background.image", FieldValue::Text(c.background.image.clone().unwrap_or_default()), ValueKind::Text, false, None));
                v.push(field("image_fit", FieldValue::Enum(fit_index(c.background.image_fit)), ValueKind::Enum(vec!["cover".into(), "stretch".into(), "tile".into()]), false, None));
                v.push(color_field("background", c.theme.background));
                v.push(color_field("foreground", c.theme.foreground));
                v.push(color_field("cursor", c.theme.cursor));
                v.push(color_field("selection_bg", c.theme.selection_bg));
                v.push(color_field("selection_fg", c.theme.selection_fg));
                for (i, name) in ANSI_NAMES.iter().enumerate() {
                    v.push(color_field(&format!("normal.{name}"), c.theme.normal[i]));
                }
                for (i, name) in ANSI_NAMES.iter().enumerate() {
                    v.push(color_field(&format!("bright.{name}"), c.theme.bright[i]));
                }
                v.push(color_field("tab_bar.active_bg", c.theme.tab_bar.active_bg));
                v.push(color_field("tab_bar.active_fg", c.theme.tab_bar.active_fg));
                v.push(color_field("tab_bar.inactive_bg", c.theme.tab_bar.inactive_bg));
                v.push(color_field("tab_bar.inactive_fg", c.theme.tab_bar.inactive_fg));
            }
            Category::Behavior => {
                let c = &self.config;
                v.push(field("auto_hide_on_focus_lost", FieldValue::Bool(c.behavior.auto_hide_on_focus_lost), ValueKind::Bool, false, None));
                v.push(field("focus_lost_scope", FieldValue::Enum(scope_index(c.behavior.focus_lost_scope)), ValueKind::Enum(vec!["currentmonitor".into(), "global".into()]), false, None));
                v.push(field("follow_mouse_screen", FieldValue::Bool(c.display.follow_mouse_screen), ValueKind::Bool, false, None));
                v.push(field("default_screen", FieldValue::Num(c.display.default_screen as f32), ValueKind::Num(0.0, 15.0), false, None));
            }
            Category::Keybindings => {
                for &(name, _) in ACTION_NAMES {
                    let combo = self.config.keybindings.get(name).cloned().unwrap_or_else(|| default_combo(name).to_string());
                    v.push(field(name, FieldValue::Key(combo), ValueKind::Key, false, Some(name)));
                }
            }
        }
        v
    }

    /// One key event → what the App should do.
    pub fn handle_key(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> PanelKeyResult {
        // Capture mode: wait for a real main key (pure modifiers keep waiting).
        if let Some(row) = self.capture {
            if matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5) {
                return PanelKeyResult::Consumed;
            }
            self.capture = None;
            if vk == 0x1B {
                self.error = None;
                return PanelKeyResult::Consumed; // Esc cancels capture
            }
            if let Some(name) = self.fields().get(row).and_then(|f| f.action) {
                let combo = Combo { vk, ctrl, shift, alt };
                self.config.keybindings.insert(name.to_string(), combo.format());
            }
            self.error = None;
            return PanelKeyResult::Consumed;
        }

        // Edit mode.
        if let Some((row, buffer)) = self.editing.take() {
            return self.handle_edit(row, buffer, vk, shift);
        }

        // Normal mode.
        if ctrl && !shift && !alt && vk == 0x53 {
            return PanelKeyResult::Save; // Ctrl+S
        }
        match vk {
            0x1B => return PanelKeyResult::Close, // Esc
            0x26 => self.move_focus(-1),
            0x28 => self.move_focus(1),
            0x25 => self.cycle_category(-1),
            0x27 => self.cycle_category(1),
            0x0D => self.activate_focused(),
            _ => {}
        }
        PanelKeyResult::Consumed
    }

    /// A click: category tab → switch; footer button → report it; a row → focus
    /// and apply its Enter behavior.
    pub fn handle_click(&mut self, x: f32, y: f32, w: f32, h: f32) -> PanelClick {
        if let Some(cat) = hit_category(x, w) {
            self.set_category(cat);
            return PanelClick::None;
        }
        if let Some(btn) = hit_button(x, y, w, h) {
            return PanelClick::Button(btn);
        }
        if let Some(row) = hit_row(y, self.scroll, h) {
            self.set_focus(row);
            self.activate_focused();
            return PanelClick::Row;
        }
        PanelClick::None
    }

    /// Wheel: `delta` is the sign-scaled wheel delta (`-120` / `+120` per notch).
    pub fn handle_wheel(&mut self, delta: i32) {
        if delta > 0 && self.scroll > 0 {
            self.scroll -= 1;
        } else if delta < 0 {
            self.scroll = (self.scroll + 1).min(self.max_scroll());
        }
    }

    fn max_scroll(&self) -> usize {
        self.fields().len().saturating_sub(self.viewport_rows)
    }

    fn ensure_visible(&mut self) {
        let max = self.max_scroll();
        if self.scroll > max {
            self.scroll = max;
        }
        if self.focus < self.scroll {
            self.scroll = self.focus;
        }
        if self.focus >= self.scroll + self.viewport_rows {
            self.scroll = self.focus + 1 - self.viewport_rows;
        }
    }

    fn move_focus(&mut self, delta: i32) {
        let count = self.fields().len();
        if count == 0 {
            return;
        }
        let next = (self.focus as i64 + delta as i64).clamp(0, count as i64 - 1) as usize;
        self.focus = next;
        self.ensure_visible();
    }

    fn cycle_category(&mut self, delta: i32) {
        let len = CATEGORIES.len() as i32;
        let idx = ((self.category as i32 + delta).rem_euclid(len)) as usize;
        self.set_category(CATEGORIES[idx].1);
    }

    fn activate_focused(&mut self) {
        let row = self.focus;
        let field = match self.fields().into_iter().nth(row) {
            Some(f) => f,
            None => return,
        };
        match field.kind {
            ValueKind::Bool => {
                let next = !matches!(field.value, FieldValue::Bool(true));
                let _ = self.apply_value(row, FieldValue::Bool(next));
            }
            ValueKind::Enum(options) => {
                let len = options.len();
                let next = (if let FieldValue::Enum(i) = field.value { i + 1 } else { 0 }) % len;
                let _ = self.apply_value(row, FieldValue::Enum(next));
            }
            ValueKind::Key => {
                self.capture = Some(row);
            }
            ValueKind::Text | ValueKind::Num(_) | ValueKind::Color => {
                self.editing = Some((row, edit_initial(&field.value)));
            }
        }
    }

    fn handle_edit(&mut self, row: usize, mut buffer: String, vk: u16, shift: bool) -> PanelKeyResult {
        match vk {
            0x1B => {} // Esc: discard
            0x0D => {
                // Enter: commit; validation failure keeps the edit open.
                let field = match self.fields().into_iter().nth(row) {
                    Some(f) => f,
                    None => return PanelKeyResult::Consumed,
                };
                match parse_value(&field.kind, &buffer) {
                    Ok(value) => {
                        if let Err(e) = self.apply_value(row, value) {
                            self.error = Some(e);
                            self.editing = Some((row, buffer));
                        }
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.editing = Some((row, buffer));
                    }
                }
            }
            0x08 => {
                buffer.pop();
                self.editing = Some((row, buffer));
            }
            _ => {
                if let Some(c) = crate::input::keys::key_to_char(vk) {
                    let c = if shift { crate::input::keys::shift_char(c) } else { c };
                    buffer.push(c);
                    self.editing = Some((row, buffer));
                }
            }
        }
        PanelKeyResult::Consumed
    }

    /// Write a parsed [`FieldValue`] back into the working config by matching
    /// the row's label + category. Returns an error string on a bad value.
    fn apply_value(&mut self, row: usize, value: FieldValue) -> Result<(), String> {
        let field = match self.fields().into_iter().nth(row) {
            Some(f) => f,
            None => return Ok(()),
        };
        if let Some(name) = field.action {
            let s = match value {
                FieldValue::Key(s) => s,
                _ => return Err("快捷键行只能通过按键捕获修改".into()),
            };
            self.config.keybindings.insert(name.to_string(), s);
            return Ok(());
        }
        match (self.category, field.label.as_str(), value) {
            (Category::General, "shell.command", FieldValue::Text(s)) => self.config.shell.command = s,
            (Category::General, "shell.args", FieldValue::Text(s)) => self.config.shell.args = s.split_whitespace().map(str::to_string).collect(),
            (Category::General, "starting_directory", FieldValue::Text(s)) => {
                self.config.shell.starting_directory = if s.trim().is_empty() { None } else { Some(s) };
            }
            (Category::General, "tab_dock", FieldValue::Enum(i)) => {
                self.config.tab_dock = match i { 1 => Dock::Bottom, 2 => Dock::Left, 3 => Dock::Right, _ => Dock::Top };
            }
            (Category::General, "tab_max_width", FieldValue::Num(n)) => self.config.tab_max_width = n,
            (Category::General, "scrollback", FieldValue::Num(n)) => self.config.scrollback = n as usize,
            (Category::Appearance, "font.family", FieldValue::Text(s)) => self.config.font.family = s,
            (Category::Appearance, "font.size", FieldValue::Num(n)) => self.config.font.size = n,
            (Category::Appearance, "font.weight", FieldValue::Num(n)) => self.config.font.weight = n as u16,
            (Category::Appearance, "theme.name", FieldValue::Text(s)) => self.config.theme_name = s,
            (Category::Appearance, "background.opacity", FieldValue::Num(n)) => self.config.background.opacity = n as u8,
            (Category::Appearance, "background.image", FieldValue::Text(s)) => {
                self.config.background.image = if s.trim().is_empty() { None } else { Some(s) };
            }
            (Category::Appearance, "image_fit", FieldValue::Enum(i)) => {
                self.config.background.image_fit = match i { 1 => Fit::Stretch, 2 => Fit::Tile, _ => Fit::Cover };
            }
            (Category::Appearance, label, FieldValue::Color(c)) => self.apply_color(label, c),
            (Category::Behavior, "auto_hide_on_focus_lost", FieldValue::Bool(b)) => self.config.behavior.auto_hide_on_focus_lost = b,
            (Category::Behavior, "focus_lost_scope", FieldValue::Enum(i)) => {
                self.config.behavior.focus_lost_scope = if i == 0 { FocusScope::CurrentMonitor } else { FocusScope::Global };
            }
            (Category::Behavior, "follow_mouse_screen", FieldValue::Bool(b)) => self.config.display.follow_mouse_screen = b,
            (Category::Behavior, "default_screen", FieldValue::Num(n)) => self.config.display.default_screen = n as u8,
            _ => return Err(format!("字段 {label:?} 的值无法应用")),
        }
        Ok(())
    }

    /// Color rows map by label prefix to `theme` slots.
    fn apply_color(&mut self, label: &str, c: Rgb) {
        let theme = &mut self.config.theme;
        match label {
            "background" => theme.background = c,
            "foreground" => theme.foreground = c,
            "cursor" => theme.cursor = c,
            "selection_bg" => theme.selection_bg = c,
            "selection_fg" => theme.selection_fg = c,
            _ => {
                if let Some(rest) = label.strip_prefix("normal.") {
                    if let Some(i) = ANSI_NAMES.iter().position(|n| *n == rest) {
                        theme.normal[i] = c;
                    }
                } else if let Some(rest) = label.strip_prefix("bright.") {
                    if let Some(i) = ANSI_NAMES.iter().position(|n| *n == rest) {
                        theme.bright[i] = c;
                    }
                } else {
                    match label {
                        "tab_bar.active_bg" => theme.tab_bar.active_bg = c,
                        "tab_bar.active_fg" => theme.tab_bar.active_fg = c,
                        "tab_bar.inactive_bg" => theme.tab_bar.inactive_bg = c,
                        "tab_bar.inactive_fg" => theme.tab_bar.inactive_fg = c,
                        _ => {}
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn config(&self) -> &Config {
        &self.config
    }
}
```

Module-level helpers (same file):

```rust
const ANSI_NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

fn field(
    label: &str,
    value: FieldValue,
    kind: ValueKind,
    restart: bool,
    action: Option<&'static str>,
) -> Field {
    Field { label: label.to_string(), value, kind, restart, action }
}

fn color_field(label: &str, color: Rgb) -> Field {
    field(label, FieldValue::Color(color), ValueKind::Color, false, None)
}

fn dock_index(dock: Dock) -> usize {
    match dock {
        Dock::Top => 0,
        Dock::Bottom => 1,
        Dock::Left => 2,
        Dock::Right => 3,
    }
}

fn fit_index(fit: Fit) -> usize {
    match fit {
        Fit::Cover => 0,
        Fit::Stretch => 1,
        Fit::Tile => 2,
    }
}

fn scope_index(scope: FocusScope) -> usize {
    match scope {
        FocusScope::CurrentMonitor => 0,
        FocusScope::Global => 1,
    }
}

/// The default combo string for an action name (from `DEFAULT_COMBOS`).
fn default_combo(name: &str) -> &str {
    DEFAULT_COMBOS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c).unwrap_or("")
}

/// The initial edit buffer for a row's current value.
fn edit_initial(value: &FieldValue) -> String {
    match value {
        FieldValue::Text(s) => s.clone(),
        FieldValue::Num(n) => format!("{n}"),
        FieldValue::Color(c) => format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b),
        _ => String::new(),
    }
}

/// Parse a text buffer into a [`FieldValue`], validating against the kind.
fn parse_value(kind: &ValueKind, s: &str) -> Result<FieldValue, String> {
    match kind {
        ValueKind::Text => Ok(FieldValue::Text(s.to_string())),
        ValueKind::Num(min, max) => {
            let n: f32 = s.trim().parse().map_err(|_| format!("无效数值: {s:?}"))?;
            Ok(FieldValue::Num(n.clamp(*min, *max)))
        }
        ValueKind::Color => Rgb::parse_hex(s.trim())
            .map(FieldValue::Color)
            .ok_or_else(|| format!("无效颜色: {s:?}(需要 #rrggbb)")),
        ValueKind::Bool | ValueKind::Enum(_) | ValueKind::Key => Err("此字段不能文本编辑".into()),
    }
}

/// The display string for a row (used by the renderer).
pub fn value_display(value: &FieldValue, kind: &ValueKind) -> String {
    match (value, kind) {
        (FieldValue::Enum(i), ValueKind::Enum(options)) => options.get(*i).cloned().unwrap_or_default(),
        (FieldValue::Num(n), _) => format!("{n}"),
        (FieldValue::Bool(b), _) => if *b { "开".into() } else { "关".into() },
        (FieldValue::Text(s), _) => s.clone(),
        (FieldValue::Color(c), _) => format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b),
        (FieldValue::Key(k), _) => k.clone(),
        _ => String::new(),
    }
}
```

Geometry helpers (same file, pure — the renderer and wndproc share them):

```rust
/// The four category-tab rects across the header (title zone on the left).
pub fn header_tab_rects(w: f32) -> [(f32, f32, f32, f32); 4] {
    let title_w = 72.0;
    let avail = (w - title_w - SETTINGS_PAD).max(0.0);
    let tw = avail / 4.0;
    let mut out = [(0f32, 0f32, 0f32, 0f32); 4];
    for (i, r) in out.iter_mut().enumerate() {
        *r = (title_w + i as f32 * tw, 0.0, tw, SETTINGS_HEADER_H);
    }
    out
}

/// The category tab under `x` (in the header), if any.
pub fn hit_category(x: f32, w: f32) -> Option<Category> {
    header_tab_rects(w)
        .iter()
        .position(|r| x >= r.0 && x < r.0 + r.2)
        .map(|i| CATEGORIES[i].1)
}

/// The absolute client rect of field row `i` (accounting for scroll).
pub fn row_rect(i: usize, scroll: usize, w: f32) -> (f32, f32, f32, f32) {
    let visible = i.saturating_sub(scroll);
    (0.0, SETTINGS_HEADER_H + visible as f32 * SETTINGS_ROW_H, w, SETTINGS_ROW_H)
}

/// The field row under `y` (within the body between header and footer), or `None`.
pub fn hit_row(y: f32, scroll: usize, h: f32) -> Option<usize> {
    let body_bottom = h - SETTINGS_FOOTER_H;
    if y < SETTINGS_HEADER_H || y >= body_bottom {
        return None;
    }
    Some(scroll + ((y - SETTINGS_HEADER_H) / SETTINGS_ROW_H) as usize)
}

/// `(cancel_rect, save_rect)` in the footer.
pub fn footer_rects(w: f32, h: f32) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let by = h - SETTINGS_FOOTER_H;
    let bh = SETTINGS_FOOTER_H - SETTINGS_PAD;
    let cancel = (w - 2.0 * SETTINGS_BUTTON_W - SETTINGS_PAD, by, SETTINGS_BUTTON_W, bh);
    let save = (w - SETTINGS_BUTTON_W - SETTINGS_PAD, by, SETTINGS_BUTTON_W, bh);
    (cancel, save)
}

/// The footer button under `(x, y)`, if any.
pub fn hit_button(x: f32, y: f32, w: f32, h: f32) -> Option<PanelButton> {
    let (cancel, save) = footer_rects(w, h);
    let in_rect = |px: f32, py: f32, r: (f32, f32, f32, f32)| -> bool {
        px >= r.0 && px < r.0 + r.2 && py >= r.1 && py < r.1 + r.3
    };
    if in_rect(x, y, save) {
        Some(PanelButton::Save)
    } else if in_rect(x, y, cancel) {
        Some(PanelButton::Cancel)
    } else {
        None
    }
}
```

Note the `wheel_and_click_hit_testing` assertion `hit_category(80.0 + 1.0, 400.0) == Some(General)`: with `header_tab_rects(400)`, tab 0 spans `[72, 72+82)`, so `x=81` → General. Keep the two consistent.

- [ ] **Step 5: Wire the panel into the App**

In `src/main.rs`, add `mod settings;` (module declaration; see the NOTE above).

In `src/window/mod.rs`:
- Add import: `use crate::settings::SettingsPanel;`
- Add field: `settings: SettingsPanel,`
- In `App::new` struct literal, add `settings: SettingsPanel::new(),`
- In `dispatch_app_action` (in `src/window/wndproc.rs`), add the `OpenSettings` arm:

```rust
        AppAction::OpenSettings => {
            app.settings.open(&app.config);
            let rows = ((app.client_height as f32 - crate::settings::SETTINGS_HEADER_H
                - crate::settings::SETTINGS_FOOTER_H) / crate::settings::SETTINGS_ROW_H)
                .max(1.0) as usize;
            app.settings.set_viewport(rows);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
```

- [ ] **Step 6: Route WM_KEYDOWN to the panel in `src/window/wndproc.rs`**

At the very top of the `WM_KEYDOWN => {` arm (before reading `vk`), add:

```rust
                WM_KEYDOWN => {
                    // While the settings panel is open it owns every key: the
                    // shell must not receive input (including Ctrl+D — the
                    // panel context has no EOF meaning, matching the spec).
                    if app.settings.is_open() {
                        let vk = wparam.0 as u16;
                        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                        let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                        match app.settings.handle_key(vk, ctrl, shift, alt) {
                            crate::settings::PanelKeyResult::Save => app.save_settings(),
                            crate::settings::PanelKeyResult::Close => app.settings.cancel(),
                            crate::settings::PanelKeyResult::Consumed => {}
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    let vk = wparam.0 as u16;
                    // …existing body unchanged…
```

(`app.save_settings` doesn't exist until Task 8 — add it as a stub in this task so it compiles, and Task 8 fills it in. See Step 7.)

- [ ] **Step 7: Add the `save_settings` stub in `src/window/mod.rs`**

```rust
    /// Persist the settings panel's working config and apply it live.
    /// (Fully implemented in Task 8; a stub keeps the wndproc routing compiling.)
    pub(crate) fn save_settings(&mut self) {
        let cfg = self.settings.take_config();
        self.apply_config(&cfg);
        self.settings.close();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }
```
and the `apply_config` stub:
```rust
    /// Apply `cfg` as the live config (font/theme/background/keymap/hotkey/
    /// layout). Filled in by Task 8; the stub keeps Task 6 self-contained.
    fn apply_config(&mut self, cfg: &Config) {
        self.config = cfg.clone();
    }
```
(A `#[allow(dead_code)]`-free design: these are called from wndproc in this task, so no dead-code warnings.)

- [ ] **Step 8: Run the tests to verify they pass**

Run: `.\build.ps1 test`
Expected: all new settings tests + existing tests green.

- [ ] **Step 9: Commit**

```bash
git add src/settings/mod.rs src/main.rs src/window/mod.rs src/window/wndproc.rs
git commit -m "feat(settings): settings panel state machine with keybinding capture"
```

---

## Task 7: 设置面板绘制与鼠标

**Files:**
- Modify: `src/terminal/renderer.rs` (`draw_settings`, `draw_text`, `darken`)
- Modify: `src/window/wndproc.rs` (WM_PAINT + mouse routing)
- Test: none new (rendering is verified by build + manual); the pure geometry helpers are already tested in Task 6.

**Interfaces:**
- Consumes: `crate::settings::{SettingsPanel, SETTINGS_HEADER_H, SETTINGS_FOOTER_H, SETTINGS_ROW_H, SETTINGS_PAD, SETTINGS_BUTTON_W, Category, CATEGORIES, PanelButton, hit_button, header_tab_rects, row_rect, value_display}` and `crate::settings::Field`.
- Produces: `Renderer::draw_settings(&mut self, panel, client_w, client_h) -> io::Result<()>`; wndproc routes `WM_PAINT` and the four mouse messages to the panel while open.

- [ ] **Step 1: Add the draw helpers to `src/terminal/renderer.rs`**

Add a private free function near the other free helpers (e.g. after `color_f`):

```rust
/// Draw a single-line text at `(x, y)` sized `(w, h)` in `color`.
fn draw_text(
    rt: &ID2D1RenderTarget,
    font: &FontEngine,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Rgb,
) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout: IDWriteTextLayout =
        unsafe { font.factory.CreateTextLayout(&wide, &font.text_format, w.max(1.0), h.max(1.0)) }
            .map_err(to_io)?;
    let brush: ID2D1SolidColorBrush =
        unsafe { rt.CreateSolidColorBrush(&color_f(color, 1.0), None) }.map_err(to_io)?;
    unsafe {
        rt.DrawTextLayout(
            windows_numerics::Vector2 { X: x, Y: y },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
    Ok(())
}

/// A panel background tone: a fixed fraction of the theme background.
fn darken(c: Rgb) -> Rgb {
    Rgb::new((c.r as f32 * 0.4) as u8, (c.g as f32 * 0.4) as u8, (c.b as f32 * 0.4) as u8)
}
```

- [ ] **Step 2: Implement `draw_settings` on `Renderer`**

Add the method after `draw_tab_bar`:

```rust
    /// Draw the settings panel over the full client area. Called between
    /// [`Self::begin_frame`] and [`Self::end_frame`] INSTEAD of the terminal +
    /// tab bar while the panel is open.
    pub fn draw_settings(
        &mut self,
        panel: &crate::settings::SettingsPanel,
        client_w: f32,
        client_h: f32,
    ) -> io::Result<()> {
        if !self.frame_begun {
            return Ok(());
        }
        use crate::settings::{
            header_tab_rects, row_rect, value_display, CATEGORIES, SETTINGS_FOOTER_H,
            SETTINGS_HEADER_H, SETTINGS_PAD, SETTINGS_ROW_H, FieldValue, ValueKind,
        };
        let theme = &self.theme;
        let ft = &self.font;
        let rt = &self.render_target;

        // Panel body: a darker shade of the theme background.
        let body_brush: ID2D1SolidColorBrush =
            unsafe { rt.CreateSolidColorBrush(&color_f(darken(theme.background), 1.0), None) }
                .map_err(to_io)?;
        let body = D2D_RECT_F { left: 0.0, top: 0.0, right: client_w, bottom: client_h };
        unsafe { rt.FillRectangle(&body, &body_brush) };

        // Header strip.
        let head_brush: ID2D1SolidColorBrush =
            unsafe { rt.CreateSolidColorBrush(&color_f(theme.tab_bar.inactive_bg, 1.0), None) }
                .map_err(to_io)?;
        let head = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: client_w,
            bottom: SETTINGS_HEADER_H,
        };
        unsafe { rt.FillRectangle(&head, &head_brush) };

        // Title.
        draw_text(rt, ft, "设置", SETTINGS_PAD, 4.0, 64.0, SETTINGS_HEADER_H - 8.0, theme.tab_bar.active_fg)?;

        // Category tabs.
        let tabs = header_tab_rects(client_w);
        for (i, (label, cat)) in CATEGORIES.iter().enumerate() {
            let (tx, ty, tw, th) = tabs[i];
            let active = *cat == panel.category();
            let fill = if active { theme.tab_bar.active_bg } else { theme.tab_bar.inactive_bg };
            let text = if active { theme.tab_bar.active_fg } else { theme.tab_bar.inactive_fg };
            let tab_brush: ID2D1SolidColorBrush =
                unsafe { rt.CreateSolidColorBrush(&color_f(fill, 1.0), None) }.map_err(to_io)?;
            let r = D2D_RECT_F { left: tx, top: ty, right: tx + tw, bottom: ty + th };
            unsafe { rt.FillRectangle(&r, &tab_brush) };
            draw_text(rt, ft, label, tx + SETTINGS_PAD, ty + 4.0, tw - 2.0 * SETTINGS_PAD, th - 8.0, text)?;
        }

        // Rows.
        let fields = panel.fields();
        let scroll = panel.scroll();
        let editing = panel.editing();
        let capture = panel.capture();
        let visible = ((client_h - SETTINGS_HEADER_H - SETTINGS_FOOTER_H) / SETTINGS_ROW_H) as usize;
        for (i, field) in fields.iter().enumerate().skip(scroll).take(visible.max(1)) {
            let (rx, ry, rw, rh) = row_rect(i, scroll, client_w);
            let focused = i == panel.focus();
            if focused {
                let sel_brush: ID2D1SolidColorBrush =
                    unsafe { rt.CreateSolidColorBrush(&color_f(theme.selection_bg, 1.0), None) }
                        .map_err(to_io)?;
                let r = D2D_RECT_F { left: rx, top: ry, right: rx + rw, bottom: ry + rh };
                unsafe { rt.FillRectangle(&r, &sel_brush) };
            }
            let label_color = if focused { theme.selection_fg } else { theme.foreground };
            draw_text(rt, ft, &field.label, rx + SETTINGS_PAD, ry + 4.0, rw * 0.5, rh - 8.0, label_color)?;

            // Right side: the current value, the edit buffer, or the capture prompt.
            let value_x = rx + rw * 0.5;
            let value_w = rw * 0.5 - SETTINGS_PAD;
            if capture == Some(i) {
                draw_text(rt, ft, "按下组合键…", value_x, ry + 4.0, value_w, rh - 8.0, theme.tab_bar.active_fg)?;
            } else if let Some((er, buf)) = editing {
                if er == i {
                    draw_text(rt, ft, &format!("{buf}▏"), value_x, ry + 4.0, value_w, rh - 8.0, theme.selection_fg)?;
                    continue;
                }
            }
            let mut text = value_display(&field.value, &field.kind);
            if field.restart {
                text.push_str(" (重启后生效)");
            }
            draw_text(rt, ft, &text, value_x, ry + 4.0, value_w, rh - 8.0, label_color)?;
        }

        // Footer: error line + Save / Cancel buttons.
        if let Some(err) = panel.error() {
            draw_text(rt, ft, err, SETTINGS_PAD, client_h - SETTINGS_FOOTER_H + 4.0, client_w * 0.6, SETTINGS_FOOTER_H - 8.0, Rgb::new(0xff, 0x55, 0x55))?;
        }
        let (cancel_rect, save_rect) = crate::settings::footer_rects(client_w, client_h);
        for (label, rect) in [("取消", cancel_rect), ("保存", save_rect)] {
            let fill = if label == "保存" { theme.tab_bar.active_bg } else { theme.tab_bar.inactive_fg };
            let (bx, by, bw, bh) = rect;
            let btn_brush: ID2D1SolidColorBrush =
                unsafe { rt.CreateSolidColorBrush(&color_f(fill, 1.0), None) }.map_err(to_io)?;
            let r = D2D_RECT_F { left: bx, top: by, right: bx + bw, bottom: by + bh };
            unsafe { rt.FillRectangle(&r, &btn_brush) };
            draw_text(rt, ft, label, bx + SETTINGS_PAD, by + 4.0, bw - 2.0 * SETTINGS_PAD, bh - 8.0, theme.foreground)?;
        }

        Ok(())
    }

- [ ] **Step 3: Route WM_PAINT to the panel in `src/window/wndproc.rs`**

Replace the `WM_PAINT` body's frame-draw section so that when the panel is open it replaces the terminal + tab bar:

```rust
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if !hdc.is_invalid() {
                        let _ = EndPaint(hwnd, &ps);
                    }
                    if let Some(renderer) = app.renderer.as_mut() {
                        let _ = renderer.begin_frame();
                        if app.settings.is_open() {
                            let _ = renderer.draw_settings(
                                &app.settings,
                                app.client_width as f32,
                                app.client_height as f32,
                            );
                        } else {
                            let (tab_rect, terminal_rect) = app.terminal_layout();
                            let cells = app.terminal_cells();
                            match app.manager.active_pane() {
                                Some(pane) => {
                                    let _ = renderer.render_terminal(pane.content(), cells, terminal_rect);
                                }
                                None => {
                                    let blank = TerminalPane::new(cells.0, cells.1, 0);
                                    let _ = renderer.render_terminal(blank.content(), cells, terminal_rect);
                                }
                            }
                            let items = app.manager.tab_bar_items();
                            let bar_cells = tab_cells(
                                &items,
                                app.manager.matrix.dock,
                                app.manager.matrix.dims(),
                                app.manager.matrix.fixed,
                                tab_rect,
                            );
                            let _ = renderer.draw_tab_bar(tab_rect, &app.config.theme, &bar_cells);
                        }
                        let _ = renderer.end_frame();
                    }
                    return LRESULT(0);
                }
```

- [ ] **Step 4: Route mouse messages to the panel**

At the top of each of the `WM_LBUTTONDOWN`, `WM_MOUSEMOVE`, `WM_LBUTTONUP`, `WM_MOUSEWHEEL` arms, add the panel short-circuit (the panel owns all mouse input while open):

`WM_LBUTTONDOWN` (before the existing `let x = …` lines):
```rust
                WM_LBUTTONDOWN => {
                    if app.settings.is_open() {
                        let x = (lparam.0 & 0xFFFF) as i32 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                        match app.settings.handle_click(x, y, app.client_width as f32, app.client_height as f32) {
                            crate::settings::PanelClick::Button(crate::settings::PanelButton::Save) => app.save_settings(),
                            crate::settings::PanelClick::Button(crate::settings::PanelButton::Cancel) => app.settings.cancel(),
                            _ => {}
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    let x = (lparam.0 & 0xFFFF) as i32 as f32;
                    // …existing body unchanged…
```

`WM_MOUSEMOVE` and `WM_LBUTTONUP` (both, at the top of the arm):
```rust
                    if app.settings.is_open() {
                        return LRESULT(0);
                    }
```

`WM_MOUSEWHEEL` (at the top of the arm):
```rust
                WM_MOUSEWHEEL => {
                    if app.settings.is_open() {
                        let delta = (((wparam.0 >> 16) & 0xFFFF) as u16) as i16;
                        app.settings.handle_wheel(delta.signum() as i32);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    // …existing body unchanged…
```

- [ ] **Step 5: Build and run the full suite**

Run: `.\build.ps1 test`
Expected: compiles; all tests green.

- [ ] **Step 6: Commit**

```bash
git add src/terminal/renderer.rs src/window/wndproc.rs
git commit -m "feat(settings): draw the settings panel and route mouse input"
```

---

## Task 8: 保存与即时生效

**Files:**
- Modify: `src/window/mod.rs` (`save_settings`, `apply_config`)
- Modify: `src/terminal/renderer.rs` (`update_background`)
- Test: none new (the file write + hotkey re-registration need a live window; the round-trip serialization is covered in Task 1).

**Interfaces:**
- Consumes: `crate::config::config_path`, `crate::config::to_toml_string` (Task 1), `Keymap::from_named`, `Combo::parse` (Task 2), `hotkey::unregister_hotkey`/`register_hotkey` (Task 4), `SettingsPanel::take_config`/`close` (Task 6), `Renderer::update_theme`/`set_font`/`update_background`, `BackgroundLayer::load` (existing).
- Produces: `App::save_settings` writes `%APPDATA%\YanTerminal\config.toml`, applies live, closes the panel; `Renderer::update_background`; the full `apply_config`.

- [ ] **Step 1: Add `Renderer::update_background` in `src/terminal/renderer.rs`**

Next to `update_theme`:
```rust
    /// Rebuild the background layer from a new background config (opacity,
    /// image, image_fit). Called when settings are saved — the base color is
    /// refreshed by [`Self::update_theme`], which the App calls first.
    pub fn update_background(&mut self, bg: &Background) {
        self.background = BackgroundLayer::load(bg, self.theme.background, &self.d2d_ctx);
    }
```

- [ ] **Step 2: Implement the full `save_settings` and `apply_config` in `src/window/mod.rs`**

Replace the Task 6 stubs:

```rust
    /// Persist the settings panel's working config to `config.toml` and apply
    /// it live. On a write failure the panel stays open (the edit is not lost)
    /// and the error line shows the cause.
    pub(crate) fn save_settings(&mut self) {
        let cfg = self.settings.take_config();
        let path = match crate::config::config_path() {
            Some(p) => p,
            None => {
                self.settings.set_error("无法定位 %APPDATA%".to_string());
                return;
            }
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = crate::config::to_toml_string(&cfg);
        if let Err(e) = std::fs::write(&path, text) {
            log::error!("save settings: write config.toml failed: {e}");
            self.settings.set_error(format!("写入失败: {e}"));
            return;
        }
        log::info!("settings saved to {}", path.display());
        self.apply_config(&cfg);
        self.settings.close();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    /// Apply `cfg` as the live configuration: font (rebuild), theme,
    /// background (rebuild the layer), keymap + global hotkey (re-register),
    /// and relayout (tab_max_width may have changed). Restart-only fields
    /// (shell.*, tab_dock, scrollback) are written to disk but NOT applied here.
    fn apply_config(&mut self, cfg: &Config) {
        self.config = cfg.clone();
        if let Some(f) = FontEngine::new(&cfg.font).ok() {
            if let Some(r) = self.renderer.as_mut() {
                r.set_font(&f);
            }
        }
        if let Some(r) = self.renderer.as_mut() {
            r.update_theme(&cfg.theme);
        }
        if let Some(r) = self.renderer.as_mut() {
            r.update_background(&cfg.background);
        }
        self.keymap = Keymap::from_named(&cfg.keybindings).unwrap_or_else(|_| Keymap::default());
        self.hotkey_combo = hotkey_combo_from(cfg);
        hotkey::unregister_hotkey(self.hwnd, hotkey::HOTKEY_ID);
        if let Err(e) = hotkey::register_hotkey(self.hwnd, hotkey::HOTKEY_ID, &self.hotkey_combo) {
            log::error!("re-register hotkey {} failed: {e}", self.hotkey_combo.format());
        }
        self.relayout();
    }
```

Add `set_error` to `SettingsPanel` (in `src/settings/mod.rs`, next to `error()`):
```rust
    pub fn set_error(&mut self, msg: String) {
        self.error = Some(msg);
    }
```

- [ ] **Step 3: Keep the viewport fresh when the panel is resized**

In `src/window/wndproc.rs` `WM_SIZE`, after `app.client_height = …` and inside the `> 0` guard, before `app.relayout();`:
```rust
                    if app.settings.is_open() {
                        let rows = ((app.client_height as f32 - crate::settings::SETTINGS_HEADER_H
                            - crate::settings::SETTINGS_FOOTER_H) / crate::settings::SETTINGS_ROW_H)
                            .max(1.0) as usize;
                        app.settings.set_viewport(rows);
                    }
```

- [ ] **Step 4: Build and run the full suite**

Run: `.\build.ps1 test`
Expected: compiles; all tests green.

- [ ] **Step 5: Commit**

```bash
git add src/window/mod.rs src/window/wndproc.rs src/terminal/renderer.rs src/settings/mod.rs
git commit -m "feat(settings): explicit save to config.toml with live apply"
```

---

## Task 9: README 更新

**Files:**
- Modify: `README.md`
- Test: none (documentation).

- [ ] **Step 1: Update the config example**

In the `## 配置` section's example, add the two new top-level keys (must stay before any `[table]` header — the file already warns about this):

```toml
tab_dock = "top"                # 默认 "top";取值 top | bottom | left | right
tab_max_width = 180             # 默认 180;单个 tab 的最大宽度(窗口 DIP 单位),按栏宽自适应每行 tab 数
# scrollback = 10000            # 默认 10000;每个标签页的滚动回看行数
```

and add a `[keybindings]` block at the END of the example (after `[font]`):

```toml
[keybindings]                   # 快捷键:动作名 → 组合键;缺省时使用默认表(见"快捷键表")
# toggle_visible = "f12"        # 全局热键
# new_tab = "ctrl+shift+t"
# close_tab = "ctrl+shift+w"
# quit = "ctrl+shift+q"
# copy = "ctrl+shift+c"
# paste = "ctrl+shift+v"
# paste2 = "shift+insert"
# toggle_full_height = "ctrl+shift+f"
# move_tab_up = "ctrl+shift+up" / move_tab_down / move_tab_left / move_tab_right
# navigate_up = "shift+up" / navigate_down / navigate_left / navigate_right
# zoom_in = "ctrl+=" / zoom_out = "ctrl+-"
# open_settings = "ctrl+,"
```

- [ ] **Step 2: Update the 快捷键表 section**

Add a lead-in paragraph above the table:

> 以下快捷键**全部可配置**:在设置面板(快捷键分类)里点选录入,或直接编辑 `[keybindings]`(见配置示例)。默认绑定见下表。

Add one row to the application table and mark the first row's binding as configurable:

| `F12`(可配置) | 展开 / 收起下拉终端 | 注册为**全局热键**,窗口隐藏时也有效;展开前会先移动到目标屏幕 |
| `Ctrl+,` | 打开设置面板 | 显式保存 `Ctrl+S`、`Esc` 取消 |

(Replace the existing `F12` row's first column with `F12`(可配置).)

- [ ] **Step 3: Add a "设置面板" section** (after the 快捷键表 section):

```markdown
## 设置面板

按 **`Ctrl+,`**(可配置)打开窗口内绘制的设置面板,按类分 tab 编辑 `config.toml` 的任意字段:

- **常规**:shell 命令 / 参数 / 起始目录、`tab_dock`、`tab_max_width`、`scrollback`。
- **外观**:字体族 / 字号 / 字重、主题名、背景透明度 / 图片 / 适配,以及全部主题颜色(十六进制 `#rrggbb` 文本编辑)。
- **行为**:失焦自动收起、作用域、跟随鼠标屏幕、默认屏幕。
- **快捷键**:逐项进入"捕获"模式,按下目标组合键即绑定(纯修饰键不触发;`Esc` 取消捕获)。

操作:`↑/↓` 移动焦点,`Enter` 进入编辑 / 翻转布尔 / 循环枚举 / 进入按键捕获,`←/→` 切换分类,滚轮滚动列表。编辑文本/数值/颜色时,`Enter` 提交(数值自动钳制到合法范围,颜色要求 `#rrggbb`),`Esc` 放弃。

**显式保存**:修改只在内存中的工作副本进行,**`Ctrl+S` 或点"保存"按钮**才写入 `%APPDATA%\YanTerminal\config.toml` 并即时生效;`Esc` 或"取消"丢弃本次改动。

标有 **"(重启后生效)"** 的字段(`shell.*`、`tab_dock`、`scrollback`)只写入文件,需要重启程序后生效;其余字段(字体、主题、背景、`tab_max_width`、快捷键、行为、显示)保存后立即生效。
```

- [ ] **Step 4: Update 已知限制 #2**

Replace the F12-occupied limitation with:

2. **全局热键与其它程序冲突**:默认 `F12` 可能已被占用。现在可在设置面板(快捷键 → `toggle_visible`)或 `[keybindings]` 里改绑任意组合键;若改绑后注册仍失败(如组合键也被占用),启动时在 stderr 打印错误,该热键不生效,重启占用的程序或换绑即可。

- [ ] **Step 5: Commit**

```bash
git add README.md
git commit -m "docs: settings panel, adaptive tabs, configurable keybindings"
```

---

## Self-Review (run once against the spec before starting)

- **Spec §1 (config fields + write-back)** → Task 1. `to_toml_string` round-trips; `[theme] name` nested; skip_serializing_if on the two Options; enums lowercase.
- **Spec §2 (adaptive tabs)** → Task 3. `fixed_for`/`update_matrix_fixed` driven by `relayout`; `TABS_PER_ROW` removed; bar.rs/matrix.rs untouched.
- **Spec §3 (data-driven keybindings)** → Tasks 2 + 4. `Combo`/`Keymap`/`ACTION_NAMES`/`DEFAULT_COMBOS`; `map_key` forwards to LazyLock default (existing tests unchanged); `map_key_with`; `OpenSettings`; configurable global hotkey with `modifiers() | MOD_NOREPEAT`.
- **Spec §4 (settings panel)** → Tasks 6 + 7. State machine (category/scroll/focus/editing/capture/error); field table per category incl. ~25 color rows; key interactions (capture ignores pure modifiers, edit validates/clamps, Bool toggle, Enum cycle, Esc discard, Ctrl+S save); mouse (category tab / row / footer buttons / wheel); `draw_settings` replaces terminal+tab bar in WM_PAINT; mouse messages short-circuit while open.
- **Spec §5 (save/apply)** → Task 8. Write file → apply live → close; restart-only fields marked and not applied; `Renderer::update_background`; hotkey re-register; `WM_APP_FG_CHANGED` gated on `auto_hide_on_focus_lost` (Task 5).
- **Spec §6 (App state)** → Task 5. `config` sole source; the four scattered fields gone; zoom/run/wndproc reference updates.
- **Spec §7 (tests)** → each task's tests; existing `map_key` suite unchanged; round-trip; `fixed_for`; panel state machine.
- **Spec §8 (file list)** → matches; the only deviation is the one-line `mod settings;` declaration in main.rs (a new top-level module cannot exist without it — documented in Task 6).
- **Spec §9 (YAGNI)** → no color picker, no conflict detection, no auto-apply, no import/export, no native controls.

**Cross-check the exact values:** `SETTINGS_ROW_H = 24.0` (≠ `TAB_BAR_ROW_H` only by coincidence — the spec fixes it independently); `tab_max_width` default `180.0`; `open_settings = ctrl+,`; color key order in `theme_colors_map`; modifier bits in `Combo::modifiers`. All match the spec verbatim.
