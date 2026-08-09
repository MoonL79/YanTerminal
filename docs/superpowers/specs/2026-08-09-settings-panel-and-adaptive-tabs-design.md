# 设置面板 + 自适应 Tab 设计

> 面向 Windows 的 Yakuake 风格下拉终端 YanTerminal。本设计把三个用户请求合并成一次实现:
> 1. 图形化设置面板(能设置 `config.toml` 里任意字段、按类分 tab、能设置快捷键);
> 2. tab 矩阵按屏幕宽度自适应(当前屏幕每行至少 10 个);
> 3. F12 全局热键可配置(解决"F12 被占用")。

## Goal

- 新增一个**窗口内 D2D 绘制的设置面板**(无新 crate、无 Web 运行时),按类分 tab 编辑 `config.toml` 的任意字段,含快捷键;显式保存(`Ctrl+S` / 保存按钮),`Esc` 取消。
- tab 栏按窗口宽度自适应每行 tab 数(默认每 tab 最大 180 宽,1920 屏 → 每行 10 个),标签多时自动换行。
- 全局热键与全部应用快捷键可配置,面板里逐项点选录入。

## Architecture

- **配置模型扩展**:`Config` / `ConfigFile` 各加 `tab_max_width: f32`(默认 180)与 `keybindings: BTreeMap<String,String>`;新增 `ConfigFileWrite`(derive `Serialize`)把完整配置按文档 schema 写回 TOML。
- **快捷键数据驱动**:新纯模块 `src/input/keymap.rs` 提供 `Combo { vk, ctrl, shift, alt }` 与 `Keymap`(Combo→`AppAction` 查表);`map_key` 保留原签名(委托 `Keymap::default()`),新增 `map_key_with(…, &Keymap)` 供窗口用配置里的 keymap。
- **自适应 tab**:`TabManager` 的 `update_fixed()`(旧:按 tab 数钳到 4)改为 `update_matrix_fixed(client_w, client_h)`(按 dock 与客户端尺寸算 fixed),由 `App::relayout()` 每次调用。
- **设置面板**:新模块 `src/settings/` 持有面板状态机(分类/滚动/焦点/编辑/捕获),`Renderer` 新增 `draw_settings`;wndproc 在面板打开时把键盘/鼠标先路由给面板。
- **App 状态收拢**:`App` 增加 `config: Config` 作为设置的唯一真源,删除散落的 `behavior/display/font_cfg/theme` 四个字段。

## Tech Stack

Rust 2024, windows-rs 0.62, Direct2D/DirectComposition(已有), serde(derive 特性已有), toml 0.8(默认带 `display` 序列化特性,无需改 Cargo.toml/Cargo.lock)。

## Global Constraints

- 所有 cargo 命令一律走 `.\build.ps1`(vswhere 定位 MSVC link.exe);目标 `x86_64-pc-windows-msvc`,绝不用 GNU。
- **Cargo.toml / Cargo.lock 必须保持字节一致**——本设计不新增任何 crate、不新增 feature;serde derive 与 toml `display` 已启用。
- `Ctrl+D` 必须透传给 shell,永不拦截(现有 `ctrl_passthrough` 保持)。
- `unsafe` 仅限 FFI 边界(`window/`、`terminal/pty.rs`、`terminal/renderer.rs`、`tabs/cwd.rs`);新代码(settings、keymap、config 序列化)全部 safe。
- 设置面板用窗口内 D2D 绘制,不引 UI 库、不建独立窗口。
- 所有可编辑字段都可缺省,默认值与现有 `Config::default_config()` 一致。
- 工作目录:本仓库的隔离 worktree `F:\repositories\YanTerminal\.claude\worktrees\yanterminal`。

---

## 现状与根因(已核实的代码事实)

- **tab 太长**:`src/tabs/manager.rs` 的 `update_fixed()`(`fixed = len.max(1).min(TABS_PER_ROW)`, `TABS_PER_ROW = 4`)把每行 tab 数钳到最多 4;标签少时每个 tab 拉满整行宽。`App::relayout()`(`window/mod.rs:342`)是 WM_SIZE/新建/关闭后唯一统一的几何入口。
- **F12 硬编码**:`src/window/hotkey.rs:206` `register_hotkey` 写死 `VK_F12`。
- **快捷键硬编码**:`src/input/mod.rs` 的 `app_action(vk, ctrl, shift)` 是写死的 match 表;`map_key` 是纯函数,被 wndproc 与大量单元测试调用。
- **App 状态分散**:`App` 字段 `behavior/display/font_cfg/theme`(来自 `config`),无完整 `Config` 副本。
- **配置写出**:当前 `ConfigFile` 只 derive `Deserialize`;主题名靠 `[theme] name` 特殊读取(`config/mod.rs:133`)。

---

## 1. 配置模型扩展

### 1.1 新增字段

```toml
tab_max_width = 180            # 顶层;默认 180.0;每个 tab 的最大宽度(窗口 DIP 单位)
[keybindings]                  # 动作名 → 组合键字符串;缺省时使用默认表(见 §3)
toggle_visible = "f12"
new_tab = "ctrl+shift+t"
# ... 完整默认表见 §3.2
```

- `config/model.rs`:
  - `Config` 增加 `pub tab_max_width: f32`(默认 180.0)、`pub keybindings: BTreeMap<String, String>`(默认空表 = 全部走默认)。
  - `ConfigFile`(反序列化结构)同步增加这两个字段,`#[serde(default)]`。
  - `Config::default_config()`、`config/mod.rs::ConfigFile::default()` 补齐默认值。
  - `Shell / Background / Behavior / Display / Font` 增加 `Serialize` derive;`Dock / FocusScope / Fit` 增加 `Serialize` + `#[serde(rename_all = "lowercase")]`(与现有反序列化一致,写出 `"top"`/`"currentmonitor"`/`"cover"`)。
  - `Option` 字段(`Shell.starting_directory`、`Background.image`)增加 `#[serde(skip_serializing_if = "Option::is_none")]`——toml 序列化遇到 `None` 且无此属性会报错;该属性不影响反序列化。
  - `Font` 增加 `PartialEq`(供测试与变更判断)。
- `config/mod.rs`:
  - `load_with_wt` 的 `assemble()` 把 `file.tab_max_width` 与 `file.keybindings` 传入 `Config`。
  - 新增写出模型与函数:

```rust
/// 与 README 文档 schema 一致的写出模型(theme 名嵌套在 [theme] 下)。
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
    colors: BTreeMap<String, String>,  // "background"→"#1e1e1e", "black"…"bright_white"
    tab_bar: BTreeMap<String, String>, // "active_bg"/"active_fg"/"inactive_bg"/"inactive_fg"
}

/// 把运行时 Config 序列化为与加载器 round-trip 的 TOML 文本。
pub fn to_toml_string(cfg: &Config) -> String
```

  - `to_toml_string` 的构造规则:
    - `tab_dock`:`cfg.tab_dock` 的 lowercase 名("top"/"bottom"/"left"/"right")。
    - `theme.name` = `cfg.theme_name`。
    - `theme.colors`:键按固定顺序 `background, foreground, cursor, selection_bg, selection_fg, black..white, bright_black..bright_white`,值 = `format!("#{:02x}{:02x}{:02x}")`。
    - `theme.tab_bar`:`active_bg/active_fg/inactive_bg/inactive_fg` 同样 hex。
    - `keybindings`:照抄 `cfg.keybindings`(BTreeMap 保证稳定顺序)。
  - 加载器已能读回该格式(含 `[theme] name` 特殊读取、`extract_theme_overrides` 合并 colors/tab_bar、`keybindings` 字段),因此**序列化→加载 round-trip 保真**是本模块的测试基准。

## 2. 自适应 Tab 宽度

- `tabs/manager.rs`:
  - `TabManager` 增加字段 `tab_max_width: f32`(来自 `config.tab_max_width`);`new()` 里赋值。
  - 删除旧的 `update_fixed()` 及其在 `new_tab` / `close_tab` 内的调用(改为由 `App::relayout()` 统一驱动;`fixed` 现在只依赖客户端尺寸,不依赖 tab 数)。
  - 新增:

```rust
/// 按客户端尺寸重算 `matrix.fixed`(每行/每列 tab 数)。
/// Top/Bottom:每行 = floor(栏宽 / tab_max_width);Left/Right:每列 = floor(栏高 / 24)。
/// 恒 ≥ 1。调用点:`App::relayout()`。
pub fn update_matrix_fixed(&mut self, client_w: f32, client_h: f32) {
    let fixed = match self.matrix.dock {
        Dock::Top | Dock::Bottom => (client_w / self.tab_max_width.max(1.0)).floor().max(1.0) as usize,
        Dock::Left | Dock::Right => (client_h / crate::tabs::bar::TAB_BAR_ROW_H).floor().max(1.0) as usize,
    };
    self.matrix.fixed = fixed.max(1);
}
```

- `window/mod.rs` `relayout()` 顶部追加:`self.manager.update_matrix_fixed(self.client_width as f32, self.client_height as f32);`
- `tabs/matrix.rs` / `tabs/bar.rs` 不改:`dims()` 与 `tab_cells` 已按 `fixed` 推导网格,自动换行;`cell_rect` 用 `栏宽/fixed` 均分,tab 不再拉宽。

效果核对:1920 宽 / 180 → `fixed = 10`,一行 10 个 ✓;15 个 tab → `dims = (2, 10)`,两行,每格 192 宽 ✓。

## 3. 快捷键数据驱动

### 3.1 `src/input/keymap.rs`(新,纯逻辑,全部 safe)

```rust
/// 一个按键组合。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Combo { pub vk: u16, pub ctrl: bool, pub shift: bool, pub alt: bool }

impl Combo {
    /// 解析 "ctrl+shift+t" / "f12" / "ctrl+="。大小写不敏感。
    /// 修饰符顺序任意;按键名: a-z, 0-9, f1..f12,
    /// enter, tab, esc, space, backspace, delete, insert, home, end,
    /// pgup, pgdn, up, down, left, right,
    /// 以及符号 '=', '-', ',', '.', '/', '[', ']', ';', '\'', '`', '\\'。
    pub fn parse(s: &str) -> Result<Combo, String>;
    /// 规范化格式:修饰符按 ctrl,shift,alt 顺序,如 "ctrl+shift+t"、"f12"。
    pub fn format(&self) -> String;
    /// RegisterHotKey 用的修饰符位 (MOD_CONTROL|MOD_SHIFT|MOD_ALT)。
    pub fn modifiers(&self) -> u32;
}

/// Combo → AppAction 查表,并保留可序列化的"动作名 → 组合串"视图。
pub struct Keymap {
    map: HashMap<Combo, AppAction>,
    named: BTreeMap<String, String>,
}

impl Keymap {
    /// 现 `app_action()` 硬编码表的等价默认表(见 §3.2)。
    pub fn default() -> Keymap;
    /// 在默认表基础上,用传入的动作名→组合串覆盖。
    /// 未知动作名:忽略(log::warn);已知动作名解析失败:返回 Err(错误串)。
    pub fn from_named(&BTreeMap<String, String>) -> Result<Keymap, String>;
    pub fn lookup(&self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<AppAction>;
    pub fn named(&self) -> &BTreeMap<String, String>;
}
```

- 动作名注册表(`ACTION_NAMES: &[(&str, AppAction)]`),含带方向的展开项:`move_tab_up/down/left/right`、`navigate_up/down/left/right`,以及 `toggle_visible`、`open_settings`。`from_named`/面板按此枚举全部动作。
- 符号键的 vk 映射:0xBB=`=`,0xBD=`-`,0xBC=`,`,0xBE=`.`,0xBF=`/`,0xDB=`[`,0xDD=`]`,0xBA=`;`,0xDE=`'`,0xC0=`` ` ``,0xDC=`\`;字母/数字/F 键按标准 vk。

### 3.2 默认快捷键表(与现 `app_action` 完全一致 + 新增两项)

| 动作名 | 默认组合 | AppAction |
| --- | --- | --- |
| `toggle_visible` | `f12` | `ToggleVisible`(仅全局热键) |
| `new_tab` | `ctrl+shift+t` | `NewTab` |
| `close_tab` | `ctrl+shift+w` | `CloseTab` |
| `quit` | `ctrl+shift+q` | `Quit` |
| `copy` | `ctrl+shift+c` | `Copy` |
| `paste` | `ctrl+shift+v` | `Paste` |
| `paste2` | `shift+insert` | `Paste` |
| `toggle_full_height` | `ctrl+shift+f` | `ToggleFullHeight` |
| `move_tab_up/down/left/right` | `ctrl+shift+up/down/left/right` | `MoveTab(dir)` |
| `navigate_up/down/left/right` | `shift+up/down/left/right` | `NavigateTab(dir)` |
| `zoom_in` | `ctrl+=` | `ZoomIn` |
| `zoom_out` | `ctrl+-` | `ZoomOut` |
| `open_settings` | `ctrl+,` | `OpenSettings`(新增) |

### 3.3 `src/input/mod.rs` 改动

- `AppAction` 增加 `OpenSettings`。
- 删除写死的 `app_action` 函数;其逻辑移入 `Keymap::default()`。
- 新增 `pub fn map_key_with(vk, ctrl, shift, alt, focused, km: &Keymap) -> KeyAction`:
  - 第 1 步改 `km.lookup(vk, ctrl, shift, alt)`;其余分支(Shift+PgUp/Ignore、ctrl_passthrough、key_to_char、vt_sequence)逐字不变。
- `map_key(vk, ctrl, shift, alt, focused)` 保留原签名,转发 `map_key_with(…, &*DEFAULT_KEYMAP)`——现有单元测试零改动。`DEFAULT_KEYMAP` 用 `static DEFAULT_KEYMAP: std::sync::LazyLock<Keymap> = LazyLock::new(Keymap::default);`(每次按键不重建 HashMap)。
  - **实现说明(Task 5 偏差)**:`map_key` 与 `DEFAULT_KEYMAP` 实际未保留——wndproc 全部改用 `map_key_with(…, &app.keymap)` 后二者在二进制 crate 中成为死代码被移除;原 `map_key` 测试改用等价的 `map_default()` helper(= `map_key_with(…, &Keymap::default())`),31 条断言 1:1 转换,语义不变。

### 3.4 全局热键

- `window/hotkey.rs`:`register_hotkey(hwnd, id, combo: &Combo) -> io::Result<()>`,modifiers = `combo.modifiers() | MOD_NOREPEAT`;`unregister_hotkey` 不变。
- `window/mod.rs` `run()` 改为注册 `app.hotkey_combo`(由 `config.keybindings["toggle_visible"]` 解析,缺省 `f12`)。
- wndproc `WM_HOTKEY` 分支(只比对 `HOTKEY_ID`)不变。

## 4. 设置面板

### 4.1 模块与状态

`src/settings/mod.rs`(新):`SettingsPanel` 状态机;`src/settings/view.rs`(新):布局/绘制/命中(纯计算,供渲染与 wndproc 用)。二者可合并为一个文件,由实现者按模块边界拆分。

```rust
pub struct SettingsPanel {
    open: bool,
    config: Config,          // 工作副本:打开时克隆,编辑只动它,保存才生效
    category: Category,      // General | Appearance | Behavior | Keybindings
    scroll: usize,           // 首个可见行下标
    focus: usize,            // 聚焦行下标(绝对)
    editing: Option<Edit>,   // 文本/数值/颜色编辑缓冲(目标行 + 缓冲)
    capture: Option<usize>,  // 处于按键捕获的行
    error: Option<String>,   // 上次操作错误(显示在底部)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Category { General, Appearance, Behavior, Keybindings }

/// 一行字段的显示与编辑元信息。
pub struct Field {
    pub label: String,
    pub category: Category,
    pub value: FieldValue,       // 当前值(从 config 读取)
    pub kind: ValueKind,         // 决定 Enter 行为与编辑方式
    pub restart: bool,           // true = 保存后"重启后生效"
    pub action: Option<&'static str>, // Keybindings 类的动作名(写 config.keybindings)
}

pub enum FieldValue {
    Text(String),        // shell.command / starting_directory / font.family / theme.name / image 路径
    Num(f32),            // tab_max_width / scrollback / font.size / font.weight / opacity / default_screen
    Bool(bool),          // auto_hide_on_focus_lost / follow_mouse_screen
    Enum(usize),         // tab_dock / focus_lost_scope / image_fit
    Color(crate::config::model::Rgb),
    Key(String),         // 组合键显示串(面板显示用;捕获模式改写)
}

pub enum ValueKind { Text, Num(f32, f32), Bool, Enum(Vec<String>), Color, Key }
```

- `SettingsPanel::open(&mut self, config: &Config)`:克隆 `config`,重建全部 `Field`(从 config 取值),`category=General, scroll=0, focus=0, editing=None, capture=None, error=None`。
- `cancel()` / `close()`:丢弃副本,`open=false`。
- `is_open()`。
- `take_config(&mut self) -> Config`:校验并返回工作副本(供 App 保存应用)。

### 4.2 分类与字段表

- **常规 General**:`shell.command`(Text)、`shell.args`(Text,空格分隔)、`starting_directory`(Text,可空)、`tab_dock`(Enum `top/bottom/left/right`)、`tab_max_width`(Num 60..1000)、`scrollback`(Num 0..1_000_000)。restart:`shell.*`、`tab_dock`、`scrollback`。
- **外观 Appearance**:`font.family`(Text)、`font.size`(Num 6..32)、`font.weight`(Num 100..900)、`theme.name`(Text)、`background.opacity`(Num 0..100)、`background.image`(Text,可空)、`image_fit`(Enum `cover/stretch/tile`);颜色 ~25 行:`theme.background/foreground/cursor/selection_bg/selection_fg`、`normal[0..8]`、`bright[0..8]`、`tab_bar.active_bg/active_fg/inactive_bg/inactive_fg`(均 Color)。无 restart。
- **行为 Behavior**:`auto_hide_on_focus_lost`(Bool)、`focus_lost_scope`(Enum `currentmonitor/global`)、`follow_mouse_screen`(Bool)、`default_screen`(Num 0..15)。无 restart。
- **快捷键 Keybindings**:对 `ACTION_NAMES` 每一项一行,`action = 动作名`,值 = `config.keybindings.get(name).cloned().unwrap_or(默认串)`(Key)。无 restart。

颜色行标签用可读名(如 "normal.red"/"bright_black"),字段内部映射到 `Config.theme` 的对应槽位。

### 4.3 键盘交互(`handle_key(vk, ctrl, shift, alt) -> PanelKeyResult`)

`PanelKeyResult = Consumed | Close | Save`(App 侧:Consumed → 只重绘;Close → `settings.cancel()`;Save → `app.save_settings()`)。

- **捕获模式**(`capture = Some(row)`):任意键(除 Esc)按下 → 用 `Combo { vk, ctrl, shift, alt }` 格式化,写入 `config.keybindings[动作名]`,退出捕获;Esc → 退出捕获不改。Ctrl+Shift 等修饰键按下且无主键时继续等待(仅主键进入)。
- **编辑模式**(`editing = Some(row)`):
  - 可打印字符(通过 `keys::key_to_char`,美式布局)追加;Backspace(0x08)删末字符。
  - Enter:提交 → 校验(数值钳到 kind 的 min..max;颜色 `Rgb::parse_hex` 非法则报错留驻编辑);退出编辑。
  - Esc:放弃本次编辑,退出编辑。
- **普通模式**:
  - Up/Down:焦点在可见行内移动(`focus` 随 `scroll` 滚动)。
  - Left/Right:循环切换 `category`(无编辑时)。
  - Enter:`Bool` → 翻转;`Enum` → 循环下一项;`Text/Num/Color` → 进入编辑;`Key` → 进入捕获。
  - Esc:`Close`(丢弃)。
  - Ctrl+S:`Save`。
  - Ctrl+D 透传原则:**面板打开时不把按键写进 PTY**,因此 Ctrl+D 在面板里无特殊含义(普通模式忽略)。这符合"设置面板打开时终端不接收输入"的预期。

### 4.4 鼠标交互

- `handle_click(x, y)`:命中分类 tab → 切换;命中行 → 聚焦(并同 Enter 逻辑);命中底部"保存/取消"按钮 → 对应动作。
- `handle_wheel(delta)`:滚动列表。
- wndproc 在面板打开时,`WM_LBUTTONDOWN / WM_MOUSEMOVE / WM_LBUTTONUP / WM_MOUSEWHEEL` 一律先路由给面板并 `return`(不进入 tab 拖拽/选区/滚轮缩放)。

### 4.5 绘制

- `Renderer::draw_settings(&mut self, panel: &SettingsPanel, client_w: f32, client_h: f32)`(renderer.rs,复用 `FillRectangle`/`DrawTextLayout`):
  - 全客户区面板底色(比 `theme.background` 更深一档的纯色,可加 0.5 alpha 的 tab_bar 边框)。
  - 顶栏:标题"设置" + 四个分类 tab(活动 tab 用 `tab_bar.active_bg` 高亮)+ 右侧提示"Ctrl+S 保存 · Esc 取消"。
  - 主体:从 `scroll` 开始画可见行(行高固定常量 `SETTINGS_ROW_H: f32 = 24.0`,与 `TAB_BAR_ROW_H` 一致,不随字体变化),每行左标签右值;聚焦行用 `selection_bg` 高亮;编辑行显示编辑缓冲;捕获行显示"按下组合键…";restart 行值后追加"(重启后生效)"。
  - 底部:保存 / 取消 两个按钮(可命中)+ `error` 红字。
- `WM_PAINT`:面板打开时画 `draw_settings`,跳过 `render_terminal` 与 `draw_tab_bar`(tab 栏隐藏)。面板关闭时恢复原流程。

### 4.6 打开

- `AppAction::OpenSettings` 派发 → `app.settings.open(&app.config)`;默认绑定 `ctrl+,`(可配置,见 §3)。
- 打开后立即 `InvalidateRect`;`SetForegroundWindow` 不必要(窗口已聚焦)。

## 5. 保存与生效(显式保存)

### 5.1 `App::save_settings(&mut self) -> io::Result<()>`

1. `let cfg = self.settings.take_config();`
2. 写文件:`std::fs::write(config_path().ok_or(io::Error::other("no APPDATA"))?, config::to_toml_string(&cfg))`。失败 → 记录 `error` 并保持面板打开(不丢编辑)。
3. `self.apply_config(&cfg);`
4. `self.settings.close();` + `InvalidateRect`。

### 5.2 `App::apply_config(&mut self, cfg: &Config)`

```rust
self.config = cfg.clone();
// 字体:无条件重建(一次性,便宜)
if let Some(f) = FontEngine::new(&cfg.font).ok() {
    if let Some(r) = self.renderer.as_mut() { r.set_font(&f); }
}
// 主题
if let Some(r) = self.renderer.as_mut() { r.update_theme(&cfg.theme); }
// 背景(opacity/image/image_fit → 重建 BackgroundLayer)
if let Some(r) = self.renderer.as_mut() { r.update_background(&cfg.background); }
// 快捷键:重建 keymap + 重注册全局热键
self.keymap = Keymap::from_named(&cfg.keybindings).unwrap_or_else(|_| Keymap::default());
self.hotkey_combo = Combo::parse(cfg.keybindings.get("toggle_visible").map(String::as_str).unwrap_or("f12"))
    .unwrap_or(Combo { vk: 0x7B /* F12 */, ctrl: false, shift: false, alt: false });
hotkey::unregister_hotkey(self.hwnd, hotkey::HOTKEY_ID);
if let Err(e) = hotkey::register_hotkey(self.hwnd, hotkey::HOTKEY_ID, &self.hotkey_combo) {
    log::error!("re-register hotkey failed: {e}");
}
self.relayout();  // tab_max_width 可能变了
```

- `Renderer::update_background(&mut self, bg: &Background)`(新增):用新的 `Background` 重建 `BackgroundLayer`(`BackgroundLayer::load(bg, self.theme.background, &self.d2d_ctx)`),替换 `self.background`。
- `Font` 增加 `PartialEq`;`Config` 保持 `Clone`。

### 5.3 即时生效 / 重启后生效

- **即时生效**:字体、主题、背景、`tab_max_width`(经 relayout)、`keybindings`(keymap+热键)、`behavior`、`display`。
- **重启后生效**(面板行标注 "(重启后生效)",仅写文件、不现场应用):`shell.command/args`、`tab_dock`、`scrollback`。原因:需要重建 PTY / 下拉几何 / 滚动缓冲区。
- `behavior.auto_hide_on_focus_lost` 即时生效:在 `WM_APP_FG_CHANGED` 分支加门控 `if app.config.behavior.auto_hide_on_focus_lost { …原 retract 逻辑… }`(WinEvent 钩子生命周期不变,开关只影响决策)。

## 6. App 状态收拢

`window/mod.rs` `App`:
- 删字段 `behavior / display / font_cfg / theme`;加字段 `config: Config`、`settings: SettingsPanel`、`keymap: Keymap`、`hotkey_combo: Combo`。
- `App::new`:`config` 直接持有入参(Clone),`keymap`/`hotkey_combo` 从 config 构建,`settings` 默认关闭。
- `zoom()` 改读写 `self.config.font.size`。
- `relayout()` 顶部加 `update_matrix_fixed`。
- `run()` 的 `SetWinEventHook` 读 `self.config.behavior.auto_hide_on_focus_lost`;`register_hotkey` 用 `self.hotkey_combo`。
- 引用替换:WM_PAINT 的 `&app.theme` → `&app.config.theme`;WM_HOTKEY 的 `app.display` → `app.config.display`;WM_APP_FG_CHANGED 的 `app.behavior` → `app.config.behavior`(并加门控);zoom 的 `font_cfg` → `config.font`。

## 7. 测试

- **keymap**(新,单元):`Combo::parse`/`format` 往返(含符号键 `ctrl+=`、`f12`、`shift+insert`)、非法串报错、大小写、修饰符任意顺序;`Keymap::default()` 与现有 `app_actions_bindings` 断言一致;`from_named` 覆盖/未知动作忽略/已知动作非法解析报错;`lookup` 命中与 miss。
- **config**(单元):`to_toml_string` → `load_from_str` round-trip 保真(theme 颜色、tab_bar、tab_dock、keybindings、tab_max_width、font、opacity);写出含 `[theme] name`;WT 兜底在写出后不再介入。
- **input**(单元):现有 `map_key` 测试不变全绿;新增 `map_key_with` 用覆盖后的 keymap 验证(如 `[keybindings] new_tab = "ctrl+shift+n"` → `map_key_with('N', ctrl, shift)` 返回 `App(NewTab)` 且原组合不再命中)。
- **matrix/manager**(单元):`update_matrix_fixed(Top, 1920, 1080, tab_max=180)` → `fixed == 10`;`Left` dock 按高度;极小尺寸 → `fixed == 1`。
- **settings**(单元,纯逻辑):字段表构建(数量/分类)、`handle_key` 的文本编辑/数值钳制/颜色校验/布尔翻转/枚举循环/按键捕获写入 `config.keybindings`、Esc 丢弃、取 config 校验。
- **回归**:现有全部单元测试 + 3 个真实会话 ConPTY 测试保持绿。

## 8. 文件清单

- 新增:`src/input/keymap.rs`、`src/settings/mod.rs`(可含 `view.rs`)。
- 修改:`src/config/model.rs`、`src/config/mod.rs`、`src/input/mod.rs`、`src/window/mod.rs`、`src/window/wndproc.rs`、`src/window/hotkey.rs`、`src/tabs/manager.rs`、`src/terminal/renderer.rs`、`README.md`。
- 不改:`src/main.rs`、`src/tabs/matrix.rs`、`src/tabs/bar.rs`、`Cargo.toml`、`Cargo.lock`。

## 9. 明确的非目标(YAGNI)

- 不做原生控件/独立设置窗口(约束:无新 crate)。
- 不做设置导入导出、搜索框、Tab 顺序重排、拖拽。
- 不做主题色"调色盘"拾色器(颜色行用 `#rrggbb` 文本编辑)。
- 不做快捷键冲突检测提示(最后写入者胜)。
- 不做编辑时自动应用(用户已定:显式保存)。
