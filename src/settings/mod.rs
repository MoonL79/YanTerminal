//! Settings panel state machine (pure; no Win32, no rendering).
//!
//! The panel edits a working copy of [`Config`] cloned on open. Nothing is
//! written to disk or applied until the user explicitly saves (Ctrl+S / the
//! Save button), which `App::save_settings` performs via [`SettingsPanel::take_config`].
//! While `is_open()` the wndproc routes keys/mouse here; the renderer paints it
//! with `Renderer::draw_settings`. All geometry helpers in this module are pure
//! so both the renderer and the wndproc hit-test against the same math.

use crate::config::model::{Config, Dock, FocusScope, Fit, Rgb, Shell};
use crate::input::keymap::{ACTION_NAMES, DEFAULT_COMBOS, Combo};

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

/// Panel geometry derived from the terminal font's line height, so the panel
/// scales with the user's `font.size` instead of overflowing its fixed rows
/// (#59).
///
/// The legacy constants above are tuned for a 24-DIP line height. Every
/// dimension grows when the actual line height exceeds that — never shrinks
/// below the tuned value — so the default 12pt font renders exactly as before
/// and only larger fonts expand the rows/header/footer to fit.
#[derive(Debug, Clone, Copy)]
pub struct SettingsUi {
    pub header_h: f32,
    pub footer_h: f32,
    pub row_h: f32,
    pub pad: f32,
    pub button_w: f32,
    /// The text line height this UI was derived from (vertical centering).
    pub line_h: f32,
}

impl SettingsUi {
    /// Derive the panel geometry from the font's line height.
    ///
    /// The constants are the geometry at line height 24 (the reference); every
    /// dimension scales linearly with the ratio `line_h / 24`, floored at 1.0
    /// so a smaller font (e.g. the default 12pt) keeps the tuned look instead
    /// of shrinking the rows.
    pub fn from_line_h(line_h: f32) -> SettingsUi {
        let line_h = line_h.max(6.0);
        let k = (line_h / 24.0).max(1.0);
        SettingsUi {
            header_h: SETTINGS_HEADER_H * k,
            footer_h: SETTINGS_FOOTER_H * k,
            row_h: SETTINGS_ROW_H * k,
            pad: SETTINGS_PAD * k,
            button_w: SETTINGS_BUTTON_W,
            line_h,
        }
    }

    /// The y-offset that centers a line of height [`SettingsUi::line_h`]
    /// vertically within a rect of height `rh`.
    pub fn text_y(&self, top: f32, rh: f32) -> f32 {
        top + (rh - self.line_h) / 2.0
    }
}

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
    /// A filesystem path picked through a native file dialog: Enter opens the
    /// browser instead of a text edit (#58).
    File,
}

/// One row of the current category, reconstructed from the working config.
#[derive(Debug, Clone)]
pub struct Field {
    /// Chinese display label (rendered by the settings UI).
    pub label: String,
    /// Internal config key. `apply_value` / `apply_color` match on THIS, not
    /// the display label, so localizing the label can't break config writes.
    pub key: String,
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
    /// Enter on a `File` row — the App opens the native file browser for `row`.
    PickFile(usize),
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

    pub fn set_error(&mut self, msg: String) {
        self.error = Some(msg);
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
                v.push(field("shell.command", "Shell 命令", FieldValue::Text(c.shell.command.clone()), ValueKind::File, true, None));
                v.push(field("shell.args", "Shell 参数", FieldValue::Text(c.shell.args.join(" ")), ValueKind::Text, true, None));
                v.push(field("starting_directory", "启动目录", FieldValue::Text(c.shell.starting_directory.clone().unwrap_or_default()), ValueKind::Text, true, None));
                v.push(field("tab_dock", "标签页停靠位置", FieldValue::Enum(dock_index(c.tab_dock)), ValueKind::Enum(vec!["顶部".into(), "底部".into(), "左侧".into(), "右侧".into()]), false, None));
                v.push(field("window_dock", "终端隐藏方向", FieldValue::Enum(dock_index(c.window_dock)), ValueKind::Enum(vec!["向上收起".into(), "向下收起".into(), "向左收起".into(), "向右收起".into()]), true, None));
                v.push(field("tab_max_width", "标签页最大宽度", FieldValue::Num(c.tab_max_width), ValueKind::Num(60.0, 1000.0), false, None));
                v.push(field("scrollback", "回滚缓冲行数", FieldValue::Num(c.scrollback as f32), ValueKind::Num(0.0, 1_000_000.0), true, None));
            }
            Category::Appearance => {
                let c = &self.config;
                v.push(field("font.family", "字体", FieldValue::Text(c.font.family.clone()), ValueKind::Text, false, None));
                v.push(field("font.size", "字号", FieldValue::Num(c.font.size), ValueKind::Num(6.0, 32.0), false, None));
                v.push(field("font.weight", "字重", FieldValue::Num(c.font.weight as f32), ValueKind::Num(100.0, 900.0), false, None));
                // The tab bar has its OWN font, independent of the terminal's:
                // changing font.size/zoom never reshapes the tab text.
                v.push(field("tab_font.family", "标签栏字体", FieldValue::Text(c.tab_font.family.clone()), ValueKind::Text, false, None));
                v.push(field("tab_font.size", "标签栏字号", FieldValue::Num(c.tab_font.size), ValueKind::Num(6.0, 32.0), false, None));
                v.push(field("theme.name", "配色主题", FieldValue::Text(c.theme_name.clone()), ValueKind::Text, false, None));
                v.push(field("background.opacity", "背景不透明度", FieldValue::Num(c.background.opacity as f32), ValueKind::Num(0.0, 100.0), false, None));
                v.push(field("background.image", "背景图片", FieldValue::Text(c.background.image.clone().unwrap_or_default()), ValueKind::File, false, None));
                v.push(field("background.image_opacity", "图片不透明度", FieldValue::Num(c.background.image_opacity.unwrap_or(c.background.opacity) as f32), ValueKind::Num(0.0, 100.0), false, None));
                v.push(field("image_fit", "图片适配方式", FieldValue::Enum(fit_index(c.background.image_fit)), ValueKind::Enum(vec!["铺满".into(), "拉伸".into(), "平铺".into()]), false, None));
                v.push(color_field("background", "背景色", c.theme.background));
                v.push(color_field("foreground", "前景色", c.theme.foreground));
                v.push(color_field("cursor", "光标颜色", c.theme.cursor));
                v.push(color_field("selection_bg", "选区背景色", c.theme.selection_bg));
                v.push(color_field("selection_fg", "选区前景色", c.theme.selection_fg));
                for (i, name) in ANSI_NAMES.iter().enumerate() {
                    v.push(color_field(&format!("normal.{name}"), &format!("标准色·{}", CN_COLORS[i]), c.theme.normal[i]));
                }
                for (i, name) in ANSI_NAMES.iter().enumerate() {
                    v.push(color_field(&format!("bright.{name}"), &format!("亮色·{}", CN_COLORS[i]), c.theme.bright[i]));
                }
                v.push(color_field("tab_bar.active_bg", "标签栏·激活背景", c.theme.tab_bar.active_bg));
                v.push(color_field("tab_bar.active_fg", "标签栏·激活前景", c.theme.tab_bar.active_fg));
                v.push(color_field("tab_bar.inactive_bg", "标签栏·未激活背景", c.theme.tab_bar.inactive_bg));
                v.push(color_field("tab_bar.inactive_fg", "标签栏·未激活前景", c.theme.tab_bar.inactive_fg));
            }
            Category::Behavior => {
                let c = &self.config;
                v.push(field("auto_hide_on_focus_lost", "失焦自动隐藏", FieldValue::Bool(c.behavior.auto_hide_on_focus_lost), ValueKind::Bool, false, None));
                v.push(field("focus_lost_scope", "失焦隐藏范围", FieldValue::Enum(scope_index(c.behavior.focus_lost_scope)), ValueKind::Enum(vec!["当前显示器".into(), "全局".into()]), false, None));
                v.push(field("follow_mouse_screen", "跟随鼠标所在显示器", FieldValue::Bool(c.display.follow_mouse_screen), ValueKind::Bool, false, None));
                v.push(field("default_screen", "默认显示器编号", FieldValue::Num(c.display.default_screen as f32), ValueKind::Num(0.0, 15.0), false, None));
                v.push(field("full_height", "占据整个屏幕", FieldValue::Bool(c.full_height), ValueKind::Bool, false, None));
            }
            Category::Keybindings => {
                for &(name, _) in ACTION_NAMES {
                    let combo = self.config.keybindings.get(name).cloned().unwrap_or_else(|| default_combo(name).to_string());
                    v.push(field(name, action_label(name), FieldValue::Key(combo), ValueKind::Key, false, Some(name)));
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
            0x0D => {
                // File rows don't take a text edit — Enter hands the row to the
                // App, which opens the native file browser (#58).
                if self.focused_is_file() {
                    return PanelKeyResult::PickFile(self.focus);
                }
                self.activate_focused()
            }
            0x2E => {
                // Delete clears a File row back to its empty value — the only
                // way to unset a picked file (remove the background image, reset
                // the shell command). Rows with a safe default fall back to it.
                if self.focused_is_file() {
                    self.clear_field(self.focus);
                }
            }
            _ => {}
        }
        PanelKeyResult::Consumed
    }

    /// A click: category tab → switch; footer button → report it; a row → focus
    /// and apply its Enter behavior.
    pub fn handle_click(&mut self, x: f32, y: f32, w: f32, h: f32, ui: &SettingsUi) -> PanelClick {
        if let Some(cat) = hit_category(x, w, ui) {
            self.set_category(cat);
            return PanelClick::None;
        }
        if let Some(btn) = hit_button(x, y, w, h, ui) {
            return PanelClick::Button(btn);
        }
        if let Some(row) = hit_row(y, self.scroll, h, ui) {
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

    /// Whether the focused row is a `File` row (Enter picks, Delete clears).
    pub fn focused_is_file(&self) -> bool {
        self.fields().get(self.focus).is_some_and(|f| matches!(f.kind, ValueKind::File))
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
            ValueKind::File => {
                // Unreachable: `handle_key` short-circuits File rows to
                // `PanelKeyResult::PickFile` before activation. Kept so the
                // match is exhaustive.
            }
            ValueKind::Text | ValueKind::Num(..) | ValueKind::Color => {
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
                        } else {
                            self.error = None;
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
                // Printable keys append; non-printable keys (arrows, F-keys,
                // modifiers) leave the buffer unchanged, but the edit session
                // must persist — dropping it on such a key would cancel the
                // user's in-progress edit.
                if let Some(c) = crate::input::keys::key_to_char(vk) {
                    let c = if shift { crate::input::keys::shift_char(c) } else { c };
                    buffer.push(c);
                }
                self.editing = Some((row, buffer));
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
        match (self.category, field.key.as_str(), value) {
            (Category::General, "shell.command", FieldValue::Text(s)) => {
                // An empty command is a footgun (the tab would fail to spawn);
                // clear_field on this row resets to the built-in default.
                self.config.shell.command = if s.trim().is_empty() { Shell::default().command } else { s };
            }
            (Category::General, "shell.args", FieldValue::Text(s)) => self.config.shell.args = s.split_whitespace().map(str::to_string).collect(),
            (Category::General, "starting_directory", FieldValue::Text(s)) => {
                self.config.shell.starting_directory = if s.trim().is_empty() { None } else { Some(s) };
            }
            (Category::General, "tab_dock", FieldValue::Enum(i)) => {
                self.config.tab_dock = match i { 1 => Dock::Bottom, 2 => Dock::Left, 3 => Dock::Right, _ => Dock::Top };
            }
            (Category::General, "window_dock", FieldValue::Enum(i)) => {
                self.config.window_dock = match i { 1 => Dock::Bottom, 2 => Dock::Left, 3 => Dock::Right, _ => Dock::Top };
            }
            (Category::General, "tab_max_width", FieldValue::Num(n)) => self.config.tab_max_width = n,
            (Category::General, "scrollback", FieldValue::Num(n)) => self.config.scrollback = n as usize,
            (Category::Appearance, "font.family", FieldValue::Text(s)) => self.config.font.family = s,
            (Category::Appearance, "font.size", FieldValue::Num(n)) => self.config.font.size = n,
            (Category::Appearance, "font.weight", FieldValue::Num(n)) => self.config.font.weight = n as u16,
            (Category::Appearance, "tab_font.family", FieldValue::Text(s)) => self.config.tab_font.family = s,
            (Category::Appearance, "tab_font.size", FieldValue::Num(n)) => self.config.tab_font.size = n,
            (Category::Appearance, "theme.name", FieldValue::Text(s)) => self.config.theme_name = s,
            (Category::Appearance, "background.opacity", FieldValue::Num(n)) => self.config.background.opacity = n as u8,
            (Category::Appearance, "background.image", FieldValue::Text(s)) => {
                self.config.background.image = if s.trim().is_empty() { None } else { Some(s) };
            }
            (Category::Appearance, "background.image_opacity", FieldValue::Num(n)) => self.config.background.image_opacity = Some(n as u8),
            (Category::Appearance, "image_fit", FieldValue::Enum(i)) => {
                self.config.background.image_fit = match i { 1 => Fit::Stretch, 2 => Fit::Tile, _ => Fit::Cover };
            }
            (Category::Appearance, key, FieldValue::Color(c)) => self.apply_color(key, c),
            (Category::Behavior, "auto_hide_on_focus_lost", FieldValue::Bool(b)) => self.config.behavior.auto_hide_on_focus_lost = b,
            (Category::Behavior, "focus_lost_scope", FieldValue::Enum(i)) => {
                self.config.behavior.focus_lost_scope = if i == 0 { FocusScope::CurrentMonitor } else { FocusScope::Global };
            }
            (Category::Behavior, "follow_mouse_screen", FieldValue::Bool(b)) => self.config.display.follow_mouse_screen = b,
            (Category::Behavior, "default_screen", FieldValue::Num(n)) => self.config.display.default_screen = n as u8,
            (Category::Behavior, "full_height", FieldValue::Bool(b)) => self.config.full_height = b,
            (_, label, _) => return Err(format!("字段 {label:?} 的值无法应用")),
        }
        Ok(())
    }

    /// Write a plain text value into the working config for `row` — used by
    /// the App after a native file dialog returns a path (#58). Errors (a
    /// non-text row) are swallowed; the row kind decides the dialog anyway.
    pub fn set_field_text(&mut self, row: usize, text: String) {
        let _ = self.apply_value(row, FieldValue::Text(text));
    }

    /// Clear a `File` row back to its empty value — the way to unset a picked
    /// file (remove the background image, reset the shell command). Rows with a
    /// safe default fall back to it; optional values become `None`.
    pub fn clear_field(&mut self, row: usize) {
        let _ = self.apply_value(row, FieldValue::Text(String::new()));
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

const ANSI_NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

/// Chinese names for the eight ANSI colors, indexed like `ANSI_NAMES`.
const CN_COLORS: [&str; 8] = ["黑", "红", "绿", "黄", "蓝", "品红", "青", "白"];

/// Chinese display name for a keybinding action (the Keybindings rows).
fn action_label(name: &str) -> &'static str {
    match name {
        "toggle_visible" => "显示/隐藏窗口",
        "new_tab" => "新建标签页",
        "close_tab" => "关闭标签页",
        "quit" => "退出",
        "copy" => "复制",
        "paste" => "粘贴",
        "paste2" => "粘贴(备用)",
        "toggle_full_height" => "切换全高",
        "move_tab_up" => "标签页上移",
        "move_tab_down" => "标签页下移",
        "move_tab_left" => "标签页左移",
        "move_tab_right" => "标签页右移",
        "navigate_up" => "向上切换标签页",
        "navigate_down" => "向下切换标签页",
        "navigate_left" => "向左切换标签页",
        "navigate_right" => "向右切换标签页",
        "zoom_in" => "放大字号",
        "zoom_out" => "缩小字号",
        "open_settings" => "打开设置",
        _ => "未知操作",
    }
}

fn field(
    key: &str,
    label: &str,
    value: FieldValue,
    kind: ValueKind,
    restart: bool,
    action: Option<&'static str>,
) -> Field {
    Field { label: label.to_string(), key: key.to_string(), value, kind, restart, action }
}

fn color_field(key: &str, label: &str, color: Rgb) -> Field {
    field(key, label, FieldValue::Color(color), ValueKind::Color, false, None)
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

/// The initial edit buffer for a row. The buffer starts EMPTY — the row's
/// current value is shown separately by the renderer and is replaced on commit,
/// so the user types a fresh value. (The brief's tests drive this: appending
/// P-W-S-H to `shell.command` must yield exactly `"PWSH"`, and a typed hex like
/// `"#00ff00"` must not be appended onto the old value.)
fn edit_initial(_value: &FieldValue) -> String {
    String::new()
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
        // File rows are edited through the native dialog, never text input.
        ValueKind::Bool | ValueKind::Enum(_) | ValueKind::Key | ValueKind::File => {
            Err("此字段不能文本编辑".into())
        }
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

/// The four category-tab rects across the header (title zone on the left).
pub fn header_tab_rects(w: f32, ui: &SettingsUi) -> [(f32, f32, f32, f32); 4] {
    let title_w = 72.0;
    let avail = (w - title_w - ui.pad).max(0.0);
    let tw = avail / 4.0;
    let mut out = [(0f32, 0f32, 0f32, 0f32); 4];
    for (i, r) in out.iter_mut().enumerate() {
        *r = (title_w + i as f32 * tw, 0.0, tw, ui.header_h);
    }
    out
}

/// The category tab under `x` (in the header), if any.
pub fn hit_category(x: f32, w: f32, ui: &SettingsUi) -> Option<Category> {
    header_tab_rects(w, ui)
        .iter()
        .position(|r| x >= r.0 && x < r.0 + r.2)
        .map(|i| CATEGORIES[i].1)
}

/// The absolute client rect of field row `i` (accounting for scroll).
pub fn row_rect(i: usize, scroll: usize, w: f32, ui: &SettingsUi) -> (f32, f32, f32, f32) {
    let visible = i.saturating_sub(scroll);
    (0.0, ui.header_h + visible as f32 * ui.row_h, w, ui.row_h)
}

/// The field row under `y` (within the body between header and footer), or `None`.
pub fn hit_row(y: f32, scroll: usize, h: f32, ui: &SettingsUi) -> Option<usize> {
    let body_bottom = h - ui.footer_h;
    if y < ui.header_h || y >= body_bottom {
        return None;
    }
    Some(scroll + ((y - ui.header_h) / ui.row_h) as usize)
}

/// `(cancel_rect, save_rect)` in the footer.
pub fn footer_rects(w: f32, h: f32, ui: &SettingsUi) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let by = h - ui.footer_h;
    let bh = ui.footer_h - ui.pad;
    let cancel = (w - 2.0 * ui.button_w - ui.pad, by, ui.button_w, bh);
    let save = (w - ui.button_w - ui.pad, by, ui.button_w, bh);
    (cancel, save)
}

/// The footer button under `(x, y)`, if any.
pub fn hit_button(x: f32, y: f32, w: f32, h: f32, ui: &SettingsUi) -> Option<PanelButton> {
    let (cancel, save) = footer_rects(w, h, ui);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::{Config, Dock, Rgb};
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
        let p = open_panel(&default_config());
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
        let keys: Vec<&str> = f.iter().map(|x| x.key.as_str()).collect();
        assert_eq!(keys, [
            "shell.command", "shell.args", "starting_directory", "tab_dock",
            "window_dock", "tab_max_width", "scrollback",
        ]);
        // The rows render Chinese display labels, not raw config keys.
        let labels: Vec<&str> = f.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(labels, [
            "Shell 命令", "Shell 参数", "启动目录", "标签页停靠位置",
            "终端隐藏方向", "标签页最大宽度", "回滚缓冲行数",
        ]);
        // restart markers: shell.*, window_dock, scrollback are restart-only;
        // tab_dock applies live now (geometry-only).
        assert_eq!(f[0].restart, true);  // shell.command
        assert_eq!(f[3].restart, false); // tab_dock (live)
        assert_eq!(f[4].restart, true);  // window_dock (restart)
        assert_eq!(f[5].restart, false); // tab_max_width
        assert_eq!(f[6].restart, true);  // scrollback
        assert!(matches!(f[3].kind, ValueKind::Enum(_)));
        assert!(matches!(f[4].kind, ValueKind::Enum(_)));
        // shell.command is a File row: Enter opens a native file browser.
        assert!(matches!(f[0].kind, ValueKind::File));
    }

    #[test]
    fn appearance_contains_all_color_rows() {
        let mut p2 = open_panel(&default_config());
        p2.set_category(Category::Appearance);
        let f = p2.fields();
        let count = f.len();
        // 10 non-color rows (3 terminal font + 2 tab font + theme + 4 bg) +
        // 5 simple colors + 16 ANSI + 4 tab_bar.
        assert_eq!(count, 10 + 5 + 16 + 4);
        let colors: Vec<&str> = f.iter().filter(|x| matches!(x.kind, ValueKind::Color)).map(|x| x.key.as_str()).collect();
        assert_eq!(colors.len(), 25);
        assert!(colors.contains(&"normal.red"));
        assert!(colors.contains(&"bright.black"));
        assert!(colors.contains(&"tab_bar.active_bg"));
        // Color rows render Chinese labels ("标准色·红", "亮色·黑", …).
        let color_labels: Vec<&str> = f.iter().filter(|x| matches!(x.kind, ValueKind::Color)).map(|x| x.label.as_str()).collect();
        assert!(color_labels.contains(&"标准色·红"));
        assert!(color_labels.contains(&"亮色·黑"));
        assert!(color_labels.contains(&"标签栏·激活背景"));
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
    fn full_height_toggles() {
        let mut p = open_panel(&default_config());
        assert!(!p.config().full_height);
        p.set_category(Category::Behavior);
        // Behavior rows: auto_hide, focus_lost_scope, follow_mouse, default_screen, full_height.
        p.set_focus(4);
        p.handle_key(0x0D, false, false, false); // Enter toggles
        assert!(p.config().full_height);
        p.handle_key(0x0D, false, false, false);
        assert!(!p.config().full_height);
    }

    #[test]
    fn file_row_enter_requests_picker() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(0); // shell.command is a File row
        // Enter reports PickFile instead of starting a text edit.
        assert_eq!(p.handle_key(0x0D, false, false, false), PanelKeyResult::PickFile(0));
        assert!(p.editing().is_none());
        // background.image (Appearance) is also a File row (#58).
        p.set_category(Category::Appearance);
        assert!(matches!(p.fields()[7].kind, ValueKind::File));
        p.set_focus(7); // Appearance row 7 == background.image
        assert_eq!(p.handle_key(0x0D, false, false, false), PanelKeyResult::PickFile(7));
        assert!(p.editing().is_none());
    }

    #[test]
    fn set_field_text_writes_file_row() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(0); // shell.command
        p.set_field_text(0, "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe".into());
        assert_eq!(p.config().shell.command, "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    }

    #[test]
    fn delete_key_clears_background_image() {
        // The one File row that must be clearable: background.image.
        let cfg = load_from_str("[background]\nimage = 'C:\\x\\y.jpg'\n");
        let mut p = open_panel(&cfg);
        p.set_category(Category::Appearance);
        p.set_focus(7); // Appearance row 7 == background.image
        assert_eq!(p.config().background.image.as_deref(), Some("C:\\x\\y.jpg"));
        p.handle_key(0x2E, false, false, false);
        assert_eq!(p.config().background.image, None);
        assert!(p.editing().is_none());
    }

    #[test]
    fn delete_key_resets_shell_command_to_default() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(0); // shell.command
        p.handle_key(0x2E, false, false, false);
        assert_eq!(p.config().shell.command, "cmd");
    }

    #[test]
    fn delete_key_is_noop_on_non_file_rows() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::Appearance);
        p.set_focus(0); // font.family (a Text row)
        let before = p.config().font.family.clone();
        p.handle_key(0x2E, false, false, false);
        assert_eq!(p.config().font.family, before);
        // And it must not start a text edit.
        assert!(p.editing().is_none());
    }

    #[test]
    fn image_opacity_row_falls_back_and_edits_independently() {
        // No image_opacity in the config → the row shows the fill opacity (40),
        // preserving the historical "one opacity for both" look.
        let cfg = load_from_str("[background]\nopacity = 40\nimage = 'C:\\x\\y.jpg'\n");
        let mut p = open_panel(&cfg);
        p.set_category(Category::Appearance);
        p.set_focus(8); // Appearance row 8 == background.image_opacity
        assert_eq!(p.fields()[8].value, FieldValue::Num(40.0));
        // Editing the row writes an independent image opacity.
        p.handle_key(0x0D, false, false, false); // start editing
        for vk in ['7' as u16, '5' as u16] {
            p.handle_key(vk, false, false, false);
        }
        p.handle_key(0x0D, false, false, false); // commit "75"
        assert_eq!(p.config().background.image_opacity, Some(75));
        // The fill opacity is untouched.
        assert_eq!(p.config().background.opacity, 40);
    }

    #[test]
    fn tab_font_rows_edit_only_the_tab_font() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::Appearance);
        // Appearance rows 3/4 == tab_font.family / tab_font.size.
        p.set_focus(3);
        p.handle_key(0x0D, false, false, false); // start editing
        for vk in ['S' as u16, 'E' as u16, 'G' as u16, 'O' as u16, 'E' as u16, ' ' as u16, 'U' as u16, 'I' as u16] {
            p.handle_key(vk, false, false, false);
        }
        p.handle_key(0x0D, false, false, false); // commit
        assert_eq!(p.config().tab_font.family, "segoe ui");
        assert_eq!(p.config().font.family, "Consolas"); // terminal font untouched
        // size row: 10
        p.set_focus(4);
        p.handle_key(0x0D, false, false, false);
        for vk in ['1' as u16, '0' as u16] {
            p.handle_key(vk, false, false, false);
        }
        p.handle_key(0x0D, false, false, false);
        assert_eq!(p.config().tab_font.size, 10.0);
        assert_eq!(p.config().font.size, 12.0); // terminal size untouched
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
        // window_dock cycles the same way (row 4).
        p.set_focus(4);
        p.handle_key(0x0D, false, false, false);
        assert_eq!(p.config().window_dock, Dock::Bottom);
        p.handle_key(0x0D, false, false, false);
        assert_eq!(p.config().window_dock, Dock::Left);
        // Enter on a Num row starts editing instead.
        p.set_focus(5); // tab_max_width
        p.handle_key(0x0D, false, false, false);
        assert!(p.editing().is_some());
    }

    #[test]
    fn text_edit_appends_commits_validates() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        // shell.command is a File row (Enter opens a browser), so edit a plain
        // Text row instead: starting_directory.
        p.set_focus(2);
        p.handle_key(0x0D, false, false, false); // start editing
        for (vk, shift) in [('P' as u16, true), ('W' as u16, true), ('S' as u16, true), ('H' as u16, true)] {
            p.handle_key(vk, false, shift, false);
        }
        p.handle_key(0x0D, false, false, false); // commit
        assert_eq!(p.config().shell.starting_directory.as_deref(), Some("PWSH"));
        assert!(p.editing().is_none());
    }

    #[test]
    fn numeric_edit_clamps_to_range() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(5); // tab_max_width (60..1000)
        p.handle_key(0x0D, false, false, false);
        for vk in ['9' as u16, '9' as u16, '9' as u16, '9' as u16] {
            p.handle_key(vk, false, false, false);
        }
        p.handle_key(0x0D, false, false, false); // "9999" → clamps to 1000
        assert_eq!(p.config().tab_max_width, 1000.0);
        // Invalid text leaves the panel in edit mode with an error.
        p.set_focus(5);
        p.handle_key(0x0D, false, false, false);
        p.handle_key('X' as u16, false, false, false);
        p.handle_key(0x0D, false, false, false);
        assert!(p.editing().is_some());
        assert!(p.error().is_some());
    }

    #[test]
    fn successful_commit_clears_stale_error() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::General);
        p.set_focus(5); // tab_max_width (60..1000)
        // Commit an invalid value → error recorded, edit stays open.
        p.handle_key(0x0D, false, false, false); // start editing
        p.handle_key('X' as u16, false, false, false);
        p.handle_key(0x0D, false, false, false); // "X" is not a number
        assert!(p.editing().is_some());
        assert!(p.error().is_some());
        // Esc discards the bad edit; the stale error must persist for now.
        p.handle_key(0x1B, false, false, false);
        assert!(p.editing().is_none());
        assert!(p.error().is_some());
        // Commit a valid value → the stale error must clear.
        p.handle_key(0x0D, false, false, false); // start a fresh edit
        p.handle_key('1' as u16, false, false, false);
        p.handle_key('2' as u16, false, false, false);
        p.handle_key('3' as u16, false, false, false);
        p.handle_key(0x0D, false, false, false); // commit "123"
        assert!(p.editing().is_none());
        assert_eq!(p.error(), None);
        assert_eq!(p.config().tab_max_width, 123.0);
    }

    #[test]
    fn color_edit_parses_hex_and_rejects_bad() {
        let mut p = open_panel(&default_config());
        p.set_category(Category::Appearance);
        p.set_focus(10); // "background" is the 11th row (0-based 10)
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
        p.set_focus(10);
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
        p.set_category(Category::Appearance); // 35 rows
        p.set_viewport(5);
        // Wheel down scrolls.
        assert_eq!(p.scroll(), 0);
        p.handle_wheel(-120);
        assert_eq!(p.scroll(), 1);
        // Wheel up scrolls back.
        p.handle_wheel(120);
        assert_eq!(p.scroll(), 0);
        // The default-font ui reproduces the legacy constants exactly.
        let ui = SettingsUi::from_line_h(24.0);
        // Click on the second category tab switches category.
        assert_eq!(hit_category(80.0 + 1.0, 400.0, &ui), Some(Category::General)); // first tab spans ~[72,154)
        assert!(hit_category(80.0 + 90.0, 400.0, &ui).is_some());
        // Click in the body hits a row.
        assert!(hit_row(SETTINGS_HEADER_H + 5.0, 0, 400.0, &ui).is_some());
        // Click in the footer hits a button.
        assert_eq!(hit_button(390.0, 390.0, 400.0, 400.0, &ui), Some(PanelButton::Save));
        // A larger font scales every dimension up so rows/buttons stay hit-testable.
        let big = SettingsUi::from_line_h(36.0);
        assert!(big.row_h > 24.0 && big.header_h > 32.0 && big.footer_h > 36.0);
        assert!(hit_row(big.header_h + big.row_h * 0.5, 0, big.header_h + big.row_h * 3.0 + big.footer_h, &big).is_some());
    }
}
