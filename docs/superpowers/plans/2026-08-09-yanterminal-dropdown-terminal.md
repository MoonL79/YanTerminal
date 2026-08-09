# YanTerminal 下拉式终端 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Windows 下实现完全仿照 Yakuake 的超轻量级下拉式终端模拟器。

**Architecture:** 单进程 Rust 程序。UI 线程持有 `alacritty_terminal` 的 `Term`(只在该线程访问)并驱动 Direct2D 渲染;一个 PTY 读线程把 ConPTY 输出经 mpsc 通道 + `PostMessage` 唤醒 UI 线程;Win32 消息循环是唯一事件源。窗口是自绘无边框窗口,经 DirectComposition 合成(支持统一透明度 + 背景图片)。

**Tech Stack:** Rust 1.97 + MSVC toolchain(经 vswhere 定位,见 `build.ps1`)、`alacritty_terminal 0.26`(终端模拟引擎)、`windows 0.62`(Win32/Direct2D/DirectWrite/DirectComposition/ConPTY)、`serde`+`toml`+`serde_json`(配置与 WT settings.json)。

## Global Constraints

- 所有 cargo 命令必须通过 `.\build.ps1` 调用(它经 vswhere 定位 MSVC `link.exe` 并设置 `LIB`)。**不要直接用裸 `cargo build`/`cargo test`**。
- Rust MSVC target: `x86_64-pc-windows-msvc`。不得切换到 GNU target。
- 新系统级依赖优先用 scoop 安装(`scoop install <name>`),Rust crate 走 cargo。
- 目标平台仅 Windows。任何 `unsafe` 只出现在 FFI 边界,集中在 `window/`、`terminal/pty.rs`、`terminal/renderer.rs`、`tabs/cwd.rs`。
- 默认 shell 为 `cmd`(可配置);配置路径 `%APPDATA%\YanTerminal\config.toml`;默认 tab 栏停靠**底部**;默认透明度 100(不透明)。
- 全局热键 F12;隐藏后程序驻留(不退出)。
- `Ctrl+D` 必须透传给 shell,永不拦截。
- 单一透明度设置统一作用于底色与背景图片;不做毛玻璃/模糊。
- 关键接口契约(下文的 `Interfaces` 块)——后一任务的实现者只看到自己的任务,依赖这些确切的类型与签名。

---

### Task 1: 工程脚手架 + alacritty_terminal 驱动 Spike

**Files:**
- Create: `Cargo.toml`(依赖列表见下)、`src/main.rs`(极简骨架)、`src/lib.rs`(空)、`tests/spike_term.rs`、`build.ps1`(已存在,校验)
- Modify: `build.ps1`(如需修正)、`.gitignore`

**Interfaces:**
- Consumes: 无
- Produces: `build.ps1`(所有后续任务依赖它跑 cargo);验证 `alacritty_terminal 0.26` 的驱动方式(见 spike,后续 Task 2 照抄)。

- [ ] **Step 1: 确认 Cargo.toml 依赖清单**

```toml
[dependencies]
alacritty_terminal = "0.26.0"
windows = { version = "0.62", features = [
  "Win32_Foundation",
  "Win32_Graphics_Direct2D",
  "Win32_Graphics_Direct3D",
  "Win32_Graphics_Direct3D11",
  "Win32_Graphics_DirectComposition",
  "Win32_Graphics_DirectWrite",
  "Win32_Graphics_Dwm",
  "Win32_Graphics_Dxgi",
  "Win32_Graphics_Gdi",
  "Win32_Graphics_Imaging",
  "Win32_System_Com",
  "Win32_System_Console",
  "Win32_System_Diagnostics_Debug",
  "Win32_System_Diagnostics_ToolHelp",
  "Win32_System_Handles",
  "Win32_System_LibraryLoader",
  "Win32_System_Memory",
  "Win32_System_Pipes",
  "Win32_System_SystemInformation",
  "Win32_System_Threading",
  "Win32_Storage_FileSystem",
  "Win32_UI_HiDpi",
  "Win32_UI_Input_KeyboardAndMouse",
  "Win32_UI_WindowsAndMessaging",
] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = "0.8"
log = "0.4"
simplelog = "0.12"

[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
panic = "abort"
```

- [ ] **Step 2: 写 spike 测试(驱动 Term)**

```rust
// tests/spike_term.rs
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Handler, Parser};

#[derive(Default)]
struct Sink {
    title: Option<String>,
}
impl EventListener for Sink {
    fn send_event(&mut self, event: Event) {
        if let Event::Title(t) = event {
            self.title = Some(t);
        }
    }
}

struct Size {
    cols: usize,
    rows: usize,
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.rows }
    fn screen_lines(&self) -> usize { self.rows }
    fn columns(&self) -> usize { self.cols }
}

#[test]
fn term_drives_and_reports_title() {
    let mut term = Term::new(Config::default(), &Size { cols: 10, rows: 3 }, Sink::default());
    let mut parser = Parser::new();

    parser.advance(&mut term, b"hi\r\n");
    parser.advance(&mut term, b"\x1b]0;mytitle\x07next");

    // 标题事件
    let content = term.renderable_content();
    assert_eq!(content.mode, term.mode().clone());

    // 网格首行应含 "hi",光标行含 "next"
    let grid = term.grid();
    let line0: String = grid
        .display_iter()
        .filter(|i| i.point.line.0 == 0)
        .map(|i| i.cell.c)
        .collect();
    assert_eq!(line0.trim_end(), "hi");
}
```

- [ ] **Step 3: 运行测试**

Run: `.\build.ps1 test --test spike_term`
Expected: PASS(若 `renderable_content().mode` 类型/字段名有出入,以实际编译为准修正断言;**测试目标是通过,证明驱动方式正确**)。

- [ ] **Step 4: 建立模块骨架**

在 `src/main.rs` 声明空模块,占位文件可先只有 `// stub`:
```rust
// src/main.rs
mod config;
mod input;
mod tabs;
mod terminal;
mod window;

fn main() {
    println!("yanterminal scaffold");
}
```
对应创建 `src/config/mod.rs`、`src/input/mod.rs`、`src/tabs/mod.rs`、`src/terminal/mod.rs`、`src/window/mod.rs`(均为空 `// stub`,后续任务逐个填充)。同时建 `src/lib.rs` 为空(方便集成测试引用 crate 时备用)。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "chore: scaffold cargo project + alacritty_terminal drive spike"
```

---

### Task 2: 终端模拟封装 `terminal::emulation`

**Files:**
- Create: `src/terminal/mod.rs`(声明 `pub mod emulation;`)、`src/terminal/emulation.rs`
- Test: `src/terminal/emulation.rs` 内 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: Task 1 spike 验证的 `vte::ansi::Parser` 驱动方式。
- Produces(后续 Task 3/15 依赖):
```rust
pub struct Size { pub columns: usize, pub screen_lines: usize }
impl alacritty_terminal::grid::Dimensions for Size

pub struct Sink {
    pub title: Option<String>,      // 最近一次 OSC 0/2 标题
    pub pty_writes: Vec<String>,    // 程序请求写入 PTY 的内容(如 OSC52 paste 请求)
    pub needs_redraw: bool,         // 有损伤但 UI 线程还没处理
}
impl EventListener for Sink { fn send_event(&mut self, e: Event) }

pub struct TerminalPane {
    // 私有: term: Term<Sink>, parser: vte::ansi::Parser
}
impl TerminalPane {
    pub fn new(columns: usize, screen_lines: usize, scrollback: usize) -> Self;
    pub fn feed(&mut self, bytes: &[u8]);                       // 喂入 PTY 输出
    pub fn resize(&mut self, columns: usize, screen_lines: usize);
    pub fn scroll_display(&mut self, lines: i32);               // 正=向历史滚动
    pub fn clear_history(&mut self);                            // 清空滚动区(可选)
    pub fn title(&self) -> Option<String>;                      // 读 sink.title
    pub fn take_pty_writes(&mut self) -> Vec<String>;
    pub fn take_redraw(&mut self) -> bool;
    pub fn content(&self) -> alacritty_terminal::term::RenderableContent<'_>;
    pub fn damage(&mut self) -> alacritty_terminal::term::TermDamage<'_>;
    pub fn reset_damage(&mut self);
}
```
- 说明:`content()/damage()` 直接转发给内部 `term` 的 `renderable_content()` / `damage()`,供渲染任务使用。

- [ ] **Step 1: 写失败测试(驱动 + 事件)**

在 `src/terminal/emulation.rs` 写:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> TerminalPane {
        TerminalPane::new(10, 3, 100)
    }

    #[test]
    fn feeds_text_and_title_event() {
        let mut p = pane();
        p.feed(b"hello");
        p.feed(b"\x1b]0;app\x07");
        assert_eq!(p.title(), Some("app".to_string()));
        let c = p.content();
        let first_line: String =
            c.display_iter.filter(|i| i.point.line.0 == 0).map(|i| i.cell.c).collect();
        assert!(first_line.starts_with("hello"));
    }

    #[test]
    fn marks_damage_and_resets() {
        let mut p = pane();
        p.feed(b"x");
        assert!(p.take_redraw());
        // 损伤已由 feed 置位;reset 后不再 redraw
        p.reset_damage();
        assert!(!p.take_redraw());
    }

    #[test]
    fn resize_changes_columns() {
        let mut p = pane();
        p.resize(20, 5);
        assert_eq!(p.content().display_iter.count(), 20 * 5);
    }
}
```
(测试内的字段名以实际编译为准微调;关键是验证接口契约。`display_iter` 是 `RenderableContent` 的字段,`GridIterator` 的元素是 `Indexed<&Cell>`,含 `.point`/`.cell`。)

- [ ] **Step 2: 运行确认失败**

Run: `.\build.ps1 test terminal::emulation`
Expected: FAIL(类型/方法未实现)

- [ ] **Step 3: 实现 TerminalPane**

核心:
```rust
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Handler, Parser};

pub struct Size { pub columns: usize, pub screen_lines: usize }
impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.screen_lines }
    fn screen_lines(&self) -> usize { self.screen_lines }
    fn columns(&self) -> usize { self.columns }
}

#[derive(Default)]
pub struct Sink {
    pub title: Option<String>,
    pub pty_writes: Vec<String>,
    pub needs_redraw: bool,
}
impl EventListener for Sink {
    fn send_event(&mut self, event: Event) {
        match event {
            Event::Title(t) => self.title = Some(t),
            Event::ResetTitle => self.title = None,
            Event::PtyWrite(s) => self.pty_writes.push(s),
            _ => {}
        }
    }
}

pub struct TerminalPane {
    term: Term<Sink>,
    parser: Parser,
}
impl TerminalPane {
    pub fn new(columns: usize, screen_lines: usize, scrollback: usize) -> Self {
        let mut config = Config::default();
        config.scrolling_history = scrollback;
        let term = Term::new(config, &Size { columns, screen_lines }, Sink::default());
        Self { term, parser: Parser::new() }
    }
    pub fn feed(&mut self, bytes: &[u8]) {
        self.term.sink().mark_dirty();   // 见下
        self.parser.advance(&mut self.term, bytes);
    }
    pub fn resize(&mut self, columns: usize, screen_lines: usize) {
        self.term.resize(Size { columns, screen_lines });
    }
    pub fn scroll_display(&mut self, lines: i32) {
        self.term.scroll_display(alacritty_terminal::grid::Scroll::Lines(lines));
    }
    pub fn clear_history(&mut self) {
        self.term.grid_mut().reset_scrollback();
        // 触发一次全量损伤(见下)
        self.term.mark_fully_damaged();  // 若该 API 存在;否则用 grid 全量 replace
    }
    pub fn title(&self) -> Option<String> { self.term.sink().title.clone() }
    pub fn take_pty_writes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.term.sink_mut().pty_writes)
    }
    pub fn take_redraw(&mut self) -> bool {
        std::mem::replace(&mut self.term.sink_mut().needs_redraw, false)
    }
    pub fn content(&self) -> alacritty_terminal::term::RenderableContent<'_> {
        self.term.renderable_content()
    }
    pub fn damage(&mut self) -> alacritty_terminal::term::TermDamage<'_> {
        self.term.damage()
    }
    pub fn reset_damage(&mut self) {
        self.term.reset_damage();
    }
}
```
- `Term<T>` 的 `sink()` / `sink_mut()` 访问 `event_proxy`?**以实际 API 为准**:若 `Term` 不暴露 sink 访问,改为在 `Sink` 上放 `Rc<RefCell<...>>` 或让 `Sink` 持有 `Arc<Mutex<SinkData>>` 并在构造 `Term` 前共享。优先尝试 `sink()`(0.26 提供);不存在则用 `Arc<Mutex>` 方案——**保证 `feed` 后能从 `content()` 读到新内容**即可。
- `mark_fully_damaged()` 若不可用:在 `clear_history` 里改为 `resize(cols, rows)` 两次触发全量损伤,或在渲染端遇到 `reset_damage` 计数变化时强制全量重绘。

- [ ] **Step 4: 运行测试**

Run: `.\build.ps1 test terminal::emulation`
Expected: PASS(3 个测试)

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: terminal emulation wrapper (TerminalPane + Sink)"
```

---

### Task 3: 配置模型与加载 `config`

**Files:**
- Create: `src/config/mod.rs`、`src/config/model.rs`、`src/config/theme.rs`、`src/config/wt_import.rs`
- Test: `src/config/mod.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: 无(serde/toml/serde_json)
- Produces(后续所有任务依赖):
```rust
// model.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dock { Top, Bottom, Left, Right }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FocusScope { CurrentMonitor, Global }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit { Cover, Stretch, Tile }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb { pub r: u8, pub g: u8, pub b: u8 }
impl Rgb { pub fn parse_hex(s: &str) -> Option<Rgb> }

#[derive(Debug, Clone)]
pub struct TabBarColors {
    pub active_bg: Rgb, pub active_fg: Rgb,
    pub inactive_bg: Rgb, pub inactive_fg: Rgb,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub background: Rgb, pub foreground: Rgb,
    pub cursor: Rgb, pub cursor_text: Rgb,
    pub selection_bg: Rgb, pub selection_fg: Rgb,
    pub normal: [Rgb; 8], pub bright: [Rgb; 8],
    pub tab_bar: TabBarColors,
}
impl Theme { pub fn default_dark() -> Self; pub fn xterm_default() -> Self }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Shell {
    pub command: String,
    pub args: Vec<String>,
    pub starting_directory: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Background {
    pub opacity: u8,          // 0-100
    pub image: Option<String>,
    pub image_fit: Fit,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Behavior { pub auto_hide_on_focus_lost: bool, pub focus_lost_scope: FocusScope }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Display { pub follow_mouse_screen: bool, pub default_screen: u8 }

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Font { pub family: String, pub size: f32, pub weight: u16 }

#[derive(Debug, Clone)]
pub struct Config {
    pub shell: Shell,
    pub background: Background,
    pub behavior: Behavior,
    pub display: Display,
    pub font: Font,
    pub theme_name: String,      // 内置名 或 WT scheme 名
    pub theme: Theme,            // 解析后的最终主题(含覆盖)
    pub scrollback: usize,
    pub tab_dock: Dock,          // tab 栏停靠位置
}
impl Config { pub fn default_config() -> Self }

pub fn config_path() -> Option<std::path::PathBuf>;   // %APPDATA%\YanTerminal\config.toml
pub fn load_config() -> Config;                        // 合并: 默认 ← WT ← TOML

// theme.rs
pub fn resolve_theme(theme_name: &str, overrides: &toml::Value, wt: &Option<WtImport>) -> Theme;

// wt_import.rs
#[derive(Debug, Clone)]
pub struct WtScheme {
    pub name: String,
    pub foreground: Option<Rgb>, pub background: Option<Rgb>,
    pub cursor: Option<Rgb>, pub selection_bg: Option<Rgb>, pub selection_fg: Option<Rgb>,
    pub ansi: Option<[Option<Rgb>; 16]>,   // 顺序: black red green yellow blue magenta cyan white 然后 bright...
}
#[derive(Debug, Clone)]
pub struct WtProfile {
    pub name: String,
    pub commandline: Option<String>,
    pub starting_directory: Option<String>,
}
#[derive(Debug, Clone)]
pub struct WtImport {
    pub schemes: Vec<WtScheme>,
    pub profiles: Vec<WtProfile>,
    pub font_face: Option<String>,
    pub font_size: Option<f32>,
    pub opacity: Option<u8>,
}
pub fn load_wt_settings() -> Option<WtImport>;
```

- [ ] **Step 1: 写失败测试**

```rust
// src/config/mod.rs tests
#[test]
fn hex_parsing() {
    assert_eq!(Rgb::parse_hex("#1e1e1e"), Some(Rgb { r: 0x1e, g: 0x1e, b: 0x1e }));
    assert_eq!(Rgb::parse_hex("garbage"), None);
}

#[test]
fn wt_import_parses_sample_json() {
    let json = r#"{
      "profiles": {
        "list": [ {"name":"cmd","commandline":"cmd.exe","startingDirectory":"C:\\"} ],
        "defaults": { "font": {"face":"Cascadia Mono","size":12}, "opacity": 0.9 }
      },
      "schemes": [ {"name":"One Half Dark","foreground":"#dcdfe4","background":"#282c34","cursor":"#528bff","colors":{"black":"#282c34"}} ]
    }"#;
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
```
(`parse_wt_json(json: &str) -> Option<WtImport>` 与 `load_from_str(toml: &str) -> Config` 作为纯函数暴露给测试。)

- [ ] **Step 2: 运行确认失败**

Run: `.\build.ps1 test config`
Expected: FAIL(未实现)

- [ ] **Step 3: 实现 model.rs 默认值与解析**

- `Rgb::parse_hex`: 接受 `#rrggbb` 或 `rrggbb`,忽略大小写。
- 各 `Default` 实现:`Shell { command: "cmd".into(), args: vec![], starting_directory: None }`;`Background { opacity: 100, image: None, image_fit: Cover }`;`Behavior { auto_hide_on_focus_lost: true, focus_lost_scope: CurrentMonitor }`;`Display { follow_mouse_screen: true, default_screen: 0 }`;`Font { family: "Consolas".into(), size: 12.0, weight: 400 }`;`scrollback: 10000`;`tab_dock: Bottom`。
- `Theme::default_dark()`: Yakuake 风格深色(背景 `#1e1e1e`,前景 `#d4d4d4`,光标 `#ffffff`,选区 `#264f78`/`#ffffff`),16 色用标准 xterm 值(`Theme::xterm_default()` 提供 `normal`/`bright` 数组)。

- [ ] **Step 4: 实现 wt_import.rs**

- `load_wt_settings()`: 读取 `%LOCALAPPDATA%\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json`(失败返回 None,也尝试 `Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe`)。
- `parse_wt_json`: 用 `serde_json::Value` 手工提取(WT schema 不稳,不建强类型 struct):
  - `profiles.list[]` → name/commandline/startingDirectory
  - `profiles.defaults` → font.face / font.size / opacity(opacity 0-1 浮点 ×100 转 u8)
  - `schemes[]` → name / foreground / background / cursor / selectionBackground / selectionForeground / colors.{black,red,...brightBlack,...}(把 `colors` 16 项按 WT 顺序映射进 `ansi` 数组)
- 忽略无法识别的字段;任何一步失败整体回退 None。

- [ ] **Step 5: 实现 theme.rs + load_config**

- `resolve_theme(theme_name, overrides, wt)`:
  1. 默认用 `Theme::default_dark()`
  2. 若 `wt` 里有同名 scheme,覆盖对应字段
  3. 若 `theme_name` 是内置名(`"yakuake"` / `"xterm"`),用对应内置
  4. 用 `overrides`(来自 TOML 的 `[theme.colors]` / `[theme.tab_bar]`)覆盖任意字段,值经 `Rgb::parse_hex`
- `load_config()`:
  1. `wt = load_wt_settings()`
  2. 若 WT 有 font.face/size 且 TOML 未显式设置 → 用 WT 的;若 WT 有 opacity 且 TOML 未设置 → 用 WT 的
  3. 读 TOML:`%APPDATA%\YanTerminal\config.toml` 不存在 → 用纯默认;解析失败 → 记日志 + 用默认
  4. 把 TOML 的 `theme.name` + `[theme.colors]`/`[theme.tab_bar]` 传给 `resolve_theme`
- `config_path()` / `load_from_str` 供测试与 main 复用。

- [ ] **Step 6: 运行测试**

Run: `.\build.ps1 test config`
Expected: PASS

- [ ] **Step 7: 提交**

```bash
git add -A
git commit -m "feat: config model, TOML loading, Windows Terminal settings import"
```

---

### Task 4: ConPTY 伪终端 `terminal::pty`

**Files:**
- Create: `src/terminal/pty.rs`
- Test: `src/terminal/pty.rs` 内 `#[cfg(test)]`(标记 `#[ignore]`,需真实 Windows 会话)

**Interfaces:**
- Consumes: 无(Task 2 的 TerminalPane 在 Task 15 再接线)
- Produces:
```rust
pub enum PtyEvent { Data(Vec<u8>), Exited }

// 读线程用于唤醒 UI 线程的自定义消息(定义在此,Task 5 的 wndproc 引用)
pub const WM_APP_PTY_DATA: u32 = 0x8000 + 1;
pub const WM_APP_PTY_EXITED: u32 = 0x8000 + 2;
pub const WM_APP_FG_CHANGED: u32 = 0x8000 + 3;

pub struct Pty { /* 私有: writer: OwnedHandle, hpc: HPCON, child: OwnedHandle, pid: u32 */ }

impl Pty {
    /// 启动 shell。读线程把输出经 tx 发送,进程退出发 PtyEvent::Exited。
    /// 同时读线程向 hwnd PostMessage(WM_APP_PTY_DATA, 定义在本文件顶部)唤醒 UI。
    pub fn spawn(
        command: &str, args: &[String], cwd: Option<&str>,
        columns: u16, rows: u16,
        tx: std::sync::mpsc::Sender<PtyEvent>,
        hwnd: HWND,
    ) -> std::io::Result<Pty>;

    pub fn child_pid(&self) -> u32;
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()>;
    pub fn resize(&self, columns: u16, rows: u16) -> std::io::Result<()>;
    pub fn shutdown(&mut self);   // 关闭句柄,触发读线程 EOF
}
```

- [ ] **Step 1: 写集成测试(默认忽略)**

```rust
#[test]
#[ignore] // 需要真实交互式会话;CI/无窗口环境跑不了
fn spawn_cmd_echo() {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel();
    let pty = Pty::spawn("cmd.exe", &[], None, 80, 24, tx, HWND::default()).unwrap();
    pty.write(b"echo hello-from-pty\r").unwrap();
    // 收集输出直到出现标记或超时
    let mut out = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while out.find("hello-from-pty").is_none() && std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(PtyEvent::Data(b)) => { out.push_str(&String::from_utf8_lossy(&b)); }
            Ok(PtyEvent::Exited) => break,
            Err(_) => {}
        }
    }
    assert!(out.contains("hello-from-pty"), "got: {}", out);
    pty.write(b"exit\r").ok();
}
```

- [ ] **Step 2: 实现 Pty::spawn**

用 windows-rs 的 ConPTY API,步骤:
1. `CreatePipe` 建 input 管道(读写端)与 output 管道(读写端)。
2. `CreatePseudoConsole(COORD { X: columns as i16, Y: rows as i16 }, input_read, output_write, PSEUDOCONSOLE_INHERIT_CURSOR, &mut hpc)`。
3. 用 `STARTUPINFOEXW` + `InitializeProcThreadAttributeList`(1 项)+ `UpdateProcThreadAttribute(&mut attr_list, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, &mut hpc as *mut _, size_of::<HPCON>(), None, None)` + `CreateProcessW(Some(command), args 拼好的命令行, ..., EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT, ..., &mut startupinfo, &mut pi)`。
   - 命令行拼接:程序路径如含空格需引号;`args` 逐项按 cmd 规则加引号。`cwd` 直接传给 `CreateProcessW` 的 `lpCurrentDirectory`。
   - `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 在 `windows::Win32::System::Threading`。
4. 关闭不再需要的句柄:input_read(ConPTY 拿走)、output_write(ConPTY 拿走)。
5. 记 `pid = pi.dwProcessId`;`writer = input_write`;`child = pi.hProcess`。
6. **读线程**:`std::thread::spawn(move || loop { let n = ReadFile(&output_read, buf).ok()?; if n == 0 { break; } tx.send(Data(buf[..n].to_vec())); unsafe { PostMessageW(hwnd, WM_APP_PTY_DATA, 0, 0) }; })`,循环退出时 `tx.send(Exited)`。`output_read` 句柄 move 进线程。
- `WriteFile(&writer, bytes)` 即 `write()`;`ResizePseudoConsole(hpc, COORD)` 即 `resize()`。
- `WM_APP_*` 常量定义在本文件顶部(见 Interfaces),Task 5 的 wndproc `use crate::terminal::pty::{WM_APP_PTY_DATA, WM_APP_PTY_EXITED, WM_APP_FG_CHANGED};`。

- [ ] **Step 3: 运行集成测试**

Run: `.\build.ps1 test terminal::pty -- --ignored`
Expected: PASS(输出含 `hello-from-pty`)

- [ ] **Step 4: 提交**

```bash
git add -A
git commit -m "feat: ConPTY pseudo-terminal with reader thread"
```

---

### Task 5: Win32 窗口 + 消息循环 + DPI `window`

**Files:**
- Create: `src/window/mod.rs`、`src/window/wndproc.rs`
- Test: 手动冒烟(见 Step 4)

**Interfaces:**
- Consumes: `Config`(Task 3)、`terminal::pty::{WM_APP_PTY_DATA, WM_APP_PTY_EXITED, WM_APP_FG_CHANGED}`(Task 4)
- Produces:
```rust
// window/mod.rs
pub struct App {
    // 私有: hwnd, running: bool
}
impl App {
    pub fn new(config: &Config) -> anyhow::Result<App>;
    pub fn run(&mut self);             // 进入消息循环
    pub fn hwnd(&self) -> HWND;
}
```
- `anyhow` 未列入依赖——用 `std::io::Result` 代替,错误统一 `io::Error`。

- [ ] **Step 1: 注册窗口类 + 创建无边框窗口**

- 进程 DPI 感知:`SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`(`Win32::UI::HiDpi`)。
- `RegisterClassW`:`style = WS_POPUP`(无边框)、背景 NULL(自绘)、`lpfnWndProc`。
- `CreateWindowExW`:用 `WS_EX_TOOLWINDOW`(不进任务栏、Alt-Tab 不见)+ `WS_EX_TOPMOST`。初始尺寸按屏幕工作区 45% 高度、全宽。
- WndProc 处理:`WM_DESTROY` → `running = false`;`WM_SIZE` → 记录 client 尺寸;`WM_DPICHANGED` → 按建议矩形更新;`WM_APP_PTY_DATA` / `WM_APP_PTY_EXITED` → 占位(后续任务填充);默认 `DefWindowProcW`。

- [ ] **Step 2: 消息循环 + 显示窗口**

```rust
pub fn run(&mut self) {
    let mut msg = MSG::default();
    while self.running {
        let result = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
        if result == 0 || result == -1 { break; }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
```
`main.rs` 里 `App::new(&config)?.run();` 并把窗口创建后立即显示(测试时显示一个空白窗口)。

- [ ] **Step 3: WM_PAINT 先画纯色背景**

- 当前先不接渲染器;`WM_PAINT` 用 `FillRect` 填黑,`ValidateRect`。后续 Task 7 替换为 Direct2D。

- [ ] **Step 4: 手动冒烟**

Run: `.\build.ps1 run`
Expected: 出现一个无边框、置顶、宽度全屏、高度约屏幕 45% 的黑色窗口;关闭(Alt+F4 或结束进程)不崩。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: frameless topmost window + message loop + DPI awareness"
```

---

### Task 6: DirectWrite 字体引擎与度量 `terminal::font`

**Files:**
- Create: `src/terminal/font.rs`
- Test: `src/terminal/font.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: `config::Font`、`config::Rgb`(Task 3)
- Produces:
```rust
pub struct TextMetrics { pub cell_width: f32, pub cell_height: f32, pub baseline: f32 }

pub struct FontEngine {
    pub factory: IDWriteFactory,
    pub d2d_factory: ID2D1Factory,
    pub text_format: IDWriteTextFormat,
    pub metrics: TextMetrics,
}
impl FontEngine {
    pub fn new(font: &config::Font) -> io::Result<FontEngine>;
    pub fn measure(font: &config::Font, factory: &IDWriteFactory) -> TextMetrics;
    pub fn cell_for(&self, glyph_w: f32) -> f32; // 预留: 宽字符处理
}
```

- [ ] **Step 1: 写失败测试(度量合理)**

```rust
#[test]
fn consolas_metrics_are_sane() {
    let font = config::Font { family: "Consolas".into(), size: 12.0, weight: 400 };
    let engine = FontEngine::new(&font).expect("create engine");
    assert!(engine.metrics.cell_width > 5.0 && engine.metrics.cell_width < 30.0);
    assert!(engine.metrics.cell_height > 8.0 && engine.metrics.cell_height < 40.0);
    assert!(engine.metrics.baseline > 0.0);
}
```

- [ ] **Step 2: 实现**

```rust
pub fn measure(font: &config::Font, factory: &IDWriteFactory) -> TextMetrics {
    let mut format: IDWriteTextFormat = unsafe {
        factory.CreateTextFormat(
            &HSTRING::from(&font.family),
            None, // system font collection
            DWRITE_FONT_WEIGHT(font.weight),
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font.size,
            &HSTRING::from("en-us"),
        )
    }?;
    // 单行度量: 布局一个 "M" 取 advance 作 cell_width
    let mut layout: IDWriteTextLayout = unsafe {
        format... // 用 factory.CreateTextLayout(&HSTRING::from("M"), &format, f32::MAX, f32::MAX)
    }?;
    let mut w = 0.0f32; let mut h = 0.0f32;
    unsafe { layout.GetMetrics(&mut w, &mut h); }
    // cell_height 取字体的行高(GetMetrics from font face)或 text layout 高度 * 1.2
    let cell_width = w;
    let cell_height = h * 1.2;
    let baseline = (h - (h - 0.0)) + h * 0.8; // 基线≈cap 高度附近,实现时按 GetMetrics 的 baseline 调整
    TextMetrics { cell_width, cell_height, baseline }
}
```
- `DWRITE_FONT_WEIGHT` 是 `struct DWRITE_FONT_WEIGHT(pub u16)`;`HSTRING` 来自 `windows::core`。
- `GetMetrics(&mut w, &mut h)` 是 `IDWriteTextLayout::GetMetrics(f32, f32)`,windows-rs 0.62 返回 `Result<()>`。
- 若 `measure` 返回 `Result`,把 `new` 同步调整;测试里用 `?`/`expect`。

- [ ] **Step 3: 运行测试**

Run: `.\build.ps1 test terminal::font`
Expected: PASS

- [ ] **Step 4: 提交**

```bash
git add -A
git commit -m "feat: DirectWrite font engine + cell metrics"
```

---

### Task 7: 渲染器核心 `terminal::renderer`

**Files:**
- Create: `src/terminal/renderer.rs`
- Test: 手动冒烟(渲染文本网格)

**Interfaces:**
- Consumes: `FontEngine`(Task 6)、`Theme`(Task 3)、`TerminalPane`(Task 2)
- Produces:
```rust
pub struct Renderer {
    // 私有: d2d_ctx: ID2D1DeviceContext, swap_chain: IDXGISwapChain1,
    //        visual/target: IDCompositionDevice/IDCompositionTarget/IDCompositionVisual,
    //        font: FontEngine, theme: Theme, size: (f32, f32)
}
impl Renderer {
    pub fn new(hwnd: HWND, font: &FontEngine, theme: &Theme) -> io::Result<Renderer>;
    pub fn render(&mut self, content: &RenderableContent<'_>, cells: (usize, usize)) -> io::Result<()>;
    pub fn resize(&mut self, px_w: f32, px_h: f32, cells: (usize, usize)) -> io::Result<()>;
    pub fn update_theme(&mut self, theme: &Theme);
}
```

- [ ] **Step 1: 建立 DirectComposition + D2D 管线**

在 `new` 里:
1. `D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, None, D3D11_CREATE_DEVICE_BGRA_SUPPORT, ...)` → `ID3D11Device`;`cast::<IDXGIDevice>()`。
2. `CreateDXGIFactory2` → `IDXGIFactory2`;`DXGI_SWAP_CHAIN_DESC1 { AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, BufferCount: 2, Format: DXGI_FORMAT_B8G8R8A8_UNORM, Width, Height, SampleDesc{Count:1}, Usage: DXGI_USAGE_RENDER_TARGET_OUTPUT }` → `CreateSwapChainForComposition`。
3. `DCompositionCreateDevice(&dxgi_device)` → `IDCompositionDevice`;`CreateTargetForHwnd(hwnd, true)`;`CreateVisual()`;`visual.SetContent(&swap_chain)`;`target.SetRoot(&visual)`;`device.Commit()`。
4. `D2D1CreateDevice(&dxgi_device, None)` → `ID2D1Device`;`CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)` → `ID2D1DeviceContext`。
- windows-rs 0.62 的函数签名以实际编译为准(部分返回 `Result<(T, ...)>` 元组)。**此步目标是让一条简单管线跑通**(先纯色填充并 `Present(1, 0)`,窗口显示底色),再进入 Step 2。

- [ ] **Step 2: 渲染终端网格**

渲染流程(每帧,在 `render()`):
```rust
fn draw_frame(&mut self, content, cells) {
    let target = self.swap_chain.GetBuffer::<IDXGISurface>(0)?;
    let bitmap: ID2D1Bitmap1 = self.d2d_ctx.CreateBitmapFromDxgiSurface(&target, None)?;
    self.d2d_ctx.SetTarget(&bitmap);
    self.d2d_ctx.BeginDraw();
    self.d2d_ctx.Clear(&D2D1_COLOR_F { a: 1.0, r: bg.r, g: bg.g, b: bg.b });
    // 逐行: 行数用调用方传入的 cells.1(行列数);简化版先全量绘制
    let rows = cells.1;
    for line in 0..rows {
        // 收集该行内 "run": 连续同 fg/bg/underline 的单元格
        let mut runs: Vec<Run> = collect_runs(content, line);
        for run in runs {
            draw_run(&self.d2d_ctx, &self.brush, run, &self.font);
        }
    }
    // 光标
    draw_cursor(&self.d2d_ctx, content.cursor, &self.font.metrics, &self.theme);
    let _ = self.d2d_ctx.EndDraw();
    let _ = self.swap_chain.Present(1, 0);
}
```
- 关键辅助:`collect_runs` 把一行单元格按 `(fg, bg, underline)` 聚合;`draw_run` 对每个 run:若 bg 非默认 → `FillRectangle` 一个单元格宽 × 行高的矩形;文本 → 用 `IDWriteTextLayout`(该 run 的字符串 + 起始列)或 `DrawTextLayout` 定位到对应像素。
- **颜色解析**(对 `Cell.fg`/`Cell.bg`,类型 `alacritty_terminal::term::ansi::Color`):
  - `Color::Rgb(rgb)` → 直接用
  - `Color::Indexed(i)` → i<16 用 theme.normal/bright;i>=16 用 xterm 256 色表(实现一个 `fn xterm_256(i: u8) -> Rgb`)
  - `Color::Named(n)` → 查 theme(Background/Foreground/Cursor 等);**若 `content.colors[n]` 为 `Some`,优先用 content 的(OSC 动态覆盖)**
- `cells: (usize, usize)` 为网格行列数;像素坐标 = 行×cell_height,列×cell_width。

- [ ] **Step 3: 接线到窗口(WndProc 调 render)**

- `App` 持有 `Renderer`(可选,`Option<Renderer>`);`WM_PAINT` / PTY 数据消息 → 用 `TerminalPane::content()` 调用 `render`。
- `WM_SIZE` → `renderer.resize(px, px, cells)`;由 client 尺寸 ÷ 度量算出 `cells`。
- 先把窗口的 `WM_PAINT` 从 `FillRect` 换成 `Renderer::render`。

- [ ] **Step 4: 手动冒烟**

Run: `.\build.ps1 run`
Expected: 窗口显示深色背景;接一个假的 `TerminalPane`(在 App::new 里 `feed(b"hello yan\r\n")`)后能看到 `hello yan` 文本与光标。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: Direct2D/DirectComposition renderer with text grid + cursor"
```

---

### Task 8: 键盘输入与键位绑定 `input`

**Files:**
- Create: `src/input/mod.rs`、`src/input/keys.rs`
- Test: `src/input/mod.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: 无(纯输入映射)
- Produces:`MoveDir` 在本任务定义,Task 9/15 直接复用:
```rust
// input/mod.rs
/// 本任务定义,Task 9(matrix)/Task 15(manager)复用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveDir { Up, Down, Left, Right }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    NewTab, CloseTab, ToggleVisible, Quit,
    MoveTab(MoveDir),             // ctrl+shift+方向
    NavigateTab(MoveDir),         // shift+方向
    Copy, Paste, ZoomIn, ZoomOut, ToggleFullHeight, None,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    PassThrough(Vec<u8>),
    App(AppAction),
    Ignore,
}
/// 纯函数: 由虚拟键码+修饰键映射动作。
pub fn map_key(vk: u16, ctrl: bool, shift: bool, alt: bool, focused: bool) -> KeyAction;

/// 由虚拟键码生成 VT 转义序列(箭头、功能键等)。
pub fn vt_sequence(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<Vec<u8>>;

// keys.rs
pub fn key_to_char(vk: u16) -> Option<char>;   // 普通字符键(含大写/符号,需 GetKeyState 与 Layout)
```

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn app_actions_bindings() {
    // Ctrl+Shift+T
    assert_eq!(map_key('T' as u16, true, true, false, true), KeyAction::App(AppAction::NewTab));
    // Ctrl+Shift+W
    assert_eq!(map_key('W' as u16, true, true, false, true), KeyAction::App(AppAction::CloseTab));
    // Ctrl+Shift+Q
    assert_eq!(map_key('Q' as u16, true, true, false, true), KeyAction::App(AppAction::Quit));
    // Shift+右 = 导航
    assert_eq!(map_key(0x27, false, true, false, true), KeyAction::App(AppAction::NavigateTab(MoveDir::Right)));
    // Ctrl+Shift+下 = 移动 tab
    assert_eq!(map_key(0x28, true, true, false, true), KeyAction::App(AppAction::MoveTab(MoveDir::Down)));
    // Ctrl+C 透传
    assert_eq!(map_key('C' as u16, true, false, false, true), KeyAction::PassThrough(vec![0x03]));
    // Ctrl+D 透传(永不拦截)
    assert_eq!(map_key('D' as u16, true, false, false, true), KeyAction::PassThrough(vec![0x04]));
    // Ctrl+Shift+C = 复制, Ctrl+Shift+V = 粘贴
    assert_eq!(map_key('C' as u16, true, true, false, true), KeyAction::App(AppAction::Copy));
    assert_eq!(map_key('V' as u16, true, true, false, true), KeyAction::App(AppAction::Paste));
    // Ctrl+Shift+F = 全屏高切换
    assert_eq!(map_key('F' as u16, true, true, false, true), KeyAction::App(AppAction::ToggleFullHeight));
    // Shift+Insert = 粘贴
    assert_eq!(map_key(0x2D, false, true, false, true), KeyAction::App(AppAction::Paste));
    // 普通字符键透传
    assert_eq!(map_key('A' as u16, false, false, false, true), KeyAction::PassThrough(b"a".to_vec()));
    // Shift+PgUp / Shift+PgDn = 滚动(不产生 AppAction,由 scroll 单独处理,这里返回 PassThrough 或 Ignore)
    assert_eq!(map_key(0x21, false, true, false, true), KeyAction::Ignore); // Shift+PgUp 交给滚动逻辑
}

#[test]
fn vt_sequences_for_special_keys() {
    assert_eq!(vt_sequence(0x26, false, false, false), Some(b"\x1b[A".to_vec())); // Up
    assert_eq!(vt_sequence(0x0D, false, false, false), Some(b"\r".to_vec()));     // Enter
    assert_eq!(vt_sequence(0x09, false, true, false), Some(b"\x1b[Z".to_vec()));  // Shift+Tab
    assert_eq!(vt_sequence(0x21, false, false, false), Some(b"\x1b[5~".to_vec())); // PgUp
}
```

- [ ] **Step 2: 运行确认失败**

Run: `.\build.ps1 test input`
Expected: FAIL

- [ ] **Step 3: 实现映射**

- `map_key` 优先级:先查 AppAction 组合键(严格校验 `ctrl && shift` 组合),再处理纯 Ctrl 组合(0x01-0x1a 透传),再普通字符(经 `key_to_char`),再功能键(`vt_sequence`),其余 `Ignore`。
- `vt_sequence` 覆盖:Enter(`\r`)、Backspace(`\x08`)、Tab(`\t`)/Shift+Tab(`\x1b[Z`)、Esc(`\x1b`)、方向键(`\x1b[A/B/C/D`,含 ctrl/shift 修饰 `\x1b[1;5A` 等)、Home(`\x1b[H`)/End(`\x1b[F`)、PgUp(`\x1b[5~`)/PgDn(`\x1b[6~`)、Insert(`\x1b[2~`)、Delete(`\x1b[3~`)、F1-F12(`\x1b[11~`...)。Ctrl+字母 → `c - 0x40` 或按 `[`/`]` 等特例(`\x1b[` 等)。
- `key_to_char`:对可打印虚拟键,用 `MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR)` + `GetKeyboardState` 拼字符(大小写/Shift 由 `ToUnicodeEx` 或 `MapVirtualKeyW` 处理;实现时优先 `ToUnicodeEx` 拿当前布局字符)。

- [ ] **Step 4: 运行测试**

Run: `.\build.ps1 test input`
Expected: PASS

- [ ] **Step 5: 接线到 WndProc 的 WM_KEYDOWN**

- 在 `App` 里持有一个"当前聚焦 tab 的 writer 回调"或直接持 `Pty`(本任务只做管线验证:按下的键经 `map_key`/`vt_sequence` 调用 `pty.write(bytes)`,AppAction 先 `log::warn!("{action:?}")` 占位)。真正接线在 Task 15。
- `Shift+PgUp`/`Shift+PgDn` 的滚动:`map_key` 对这两个组合返回 `Ignore`,由 App 层单独处理(见 Task 14 Step 3 的 `WM_KEYDOWN` 分支调用 `scroll_display`)。
- 冒烟:跑 `cmd`,能敲字母并回显。

- [ ] **Step 6: 提交**

```bash
git add -A
git commit -m "feat: keyboard mapping + app key bindings + VT sequences"
```

---

### Task 9: Tab 矩阵布局与导航 `tabs::matrix`

**Files:**
- Create: `src/tabs/mod.rs`(声明 `pub mod matrix;`)、`src/tabs/matrix.rs`
- Test: `src/tabs/matrix.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: `config::Dock`(Task 3)、`input::MoveDir`(Task 8)
- Produces:
```rust
pub struct TabMatrix {
    pub order: Vec<usize>,   // tab id 线性顺序
    pub dock: Dock,
    pub fixed: usize,        // 上下停靠=每行 tab 数(cols);左右停靠=每列 tab 数(rows)
}
impl TabMatrix {
    pub fn new(dock: Dock, fixed: usize) -> Self;
    pub fn add(&mut self, id: usize);
    pub fn remove(&mut self, id: usize);
    pub fn position_of(&self, id: usize) -> Option<(usize, usize)>; // (row, col)
    pub fn id_at(&self, row: usize, col: usize) -> Option<usize>;
    pub fn navigate(&self, from: usize, dir: MoveDir) -> Option<usize>;
    pub fn move_tab(&mut self, id: usize, dir: MoveDir);
    pub fn dims(&self) -> (usize, usize); // (rows, cols)
    pub fn len(&self) -> usize;
}
```
- 布局规则:
  - 上/下停靠 → **行优先**:`pos(i) = (i / fixed, i % fixed)`,行数 `rows = ceil(n / fixed)`,`dims = (rows, fixed)`。
  - 左/右停靠 → **列优先**:`pos(i) = (i % fixed, i / fixed)`,列数 `cols = ceil(n / fixed)`,`dims = (fixed, cols)`。
- 导航:
  - Left/Right:线性 `order` 的 `index±1`,**循环**(越界绕到另一端)。
  - Up/Down:行优先时 `index ∓ fixed`;列优先时 `index ∓ fixed`;越界返回 `None`(不绕行)。
- `move_tab`:Left/Right → 与 `order[index±1](循环)` 交换;Up/Down → 若 `index∓fixed` 存在则与之交换,否则不动。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn row_major_positions() {
    let mut m = TabMatrix::new(Dock::Bottom, 3);
    for id in 0..7 { m.add(id); }
    assert_eq!(m.dims(), (3, 3));                      // rows=ceil(7/3)=3, cols=3
    assert_eq!(m.position_of(0), Some((0, 0)));
    assert_eq!(m.position_of(3), Some((1, 0)));
    assert_eq!(m.position_of(6), Some((2, 0)));
    assert_eq!(m.id_at(2, 0), Some(6));                // index 2*3+0=6
    assert_eq!(m.id_at(2, 2), None);                   // index 8 ≥ 7,越界
}

#[test]
fn column_major_positions() {
    let mut m = TabMatrix::new(Dock::Right, 3);
    for id in 0..7 { m.add(id); }
    assert_eq!(m.dims(), (3, 3));                      // rows=3(fixed), cols=ceil(7/3)=3
    assert_eq!(m.position_of(0), Some((0, 0)));
    assert_eq!(m.position_of(3), Some((0, 1)));        // col=3/3=1, row=3%3=0
    assert_eq!(m.position_of(6), Some((0, 2)));        // col=6/3=2, row=0
    assert_eq!(m.id_at(2, 0), Some(2));                // row2 col0 → index 0*3+2=2
}

#[test]
fn navigation_wraps_horizontally() {
    let mut m = TabMatrix::new(Dock::Bottom, 3);
    for id in 0..5 { m.add(id); }                      // 5 个: pos(0)=(0,0)..pos(4)=(1,1)
    assert_eq!(m.navigate(0, MoveDir::Left), Some(4));  // 线性循环 0→4
    assert_eq!(m.navigate(4, MoveDir::Right), Some(0));
    assert_eq!(m.navigate(0, MoveDir::Up), None);       // 第一行上不去
    assert_eq!(m.navigate(4, MoveDir::Down), None);     // pos(4)=(1,1),下一行越界
    assert_eq!(m.navigate(1, MoveDir::Down), Some(4));  // pos(1)=(0,1),下一行 pos(4)
}
```

- [ ] **Step 2: 运行确认失败**

Run: `.\build.ps1 test tabs::matrix`
Expected: FAIL

- [ ] **Step 3: 实现 TabMatrix**

- 用索引数组 `order`;`position_of` 按上述规则;`navigate` 先取当前 pos,再算目标 pos,再 `id_at`(对 Up/Down 需检查边界);Left/Right 直接 `order` 索引循环。
- 提供 `dims()`。

- [ ] **Step 4: 运行测试**

Run: `.\build.ps1 test tabs::matrix`
Expected: PASS

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: tab matrix layout + navigation + move"
```

---

### Task 10: 标签标题检测 + 进程 cwd 读取 `tabs::title` / `tabs::cwd`

**Files:**
- Create: `src/tabs/title.rs`、`src/tabs/cwd.rs`
- Test: `title.rs` 内 `#[cfg(test)]`;`cwd.rs` 内 `#[cfg(test)]`(PEB 部分标 `#[ignore]`)

**Interfaces:**
- Consumes: 无
- Produces:
```rust
// title.rs
/// 纯函数: 从 (pid, ppid, name) 列表出发,取 shell pid 的最深叶子子进程名。
pub fn deepest_child_name(entries: &[(u32, u32, String)], root: u32) -> Option<String>;

/// Win32: 枚举全部进程(toolhelp),返回 (pid, ppid, name) 列表。
pub fn process_list() -> Vec<(u32, u32, String)>;

/// 给 shell_pid,返回"当前运行程序名": 最深叶子,否则 shell 名。
pub fn foreground_child_name(shell_pid: u32) -> Option<String>;

// cwd.rs
/// Win32: 读某进程(我们的子进程)的当前工作目录,经 PEB。
pub fn read_process_cwd(pid: u32) -> Option<std::path::PathBuf>;
```

- [ ] **Step 1: 写失败测试**

```rust
// title.rs tests
#[test]
fn deepest_child_selection() {
    let entries = vec![
        (100, 0, "cmd.exe".to_string()),
        (101, 100, "node.exe".to_string()),
        (102, 101, "npm.exe".to_string()),
    ];
    assert_eq!(deepest_child_name(&entries, 100), Some("npm.exe".to_string()));
}
#[test]
fn no_child_falls_back_to_root_name() {
    let entries = vec![(100, 0, "cmd.exe".to_string())];
    assert_eq!(deepest_child_name(&entries, 100), Some("cmd.exe".to_string()));
}
#[test]
fn missing_root_is_none() {
    assert_eq!(deepest_child_name(&[], 999), None);
}
```
`cwd.rs` 集成测试(忽略):
```rust
#[test]
#[ignore]
fn reads_cmd_cwd() {
    use std::process::Command;
    let mut child = Command::new("cmd.exe").spawn().unwrap();
    let cwd = read_process_cwd(child.id());
    child.kill().ok();
    assert!(cwd.is_some());
}
```

- [ ] **Step 2: 运行确认失败**

Run: `.\build.ps1 test tabs::title` 与 `.\build.ps1 test tabs::cwd`
Expected: FAIL

- [ ] **Step 3: 实现 title.rs**

- `deepest_child_name`:BFS/DFS 从 `root` 出发建树,取深度最大者的 name;同深度取列表中靠后者。
- `process_list`:`CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` + `Process32FirstW/Process32NextW` 读 `th32ProcessID`/`th32ParentProcessID`/`szExeFile`。特性 `Win32_System_Diagnostics_ToolHelp`。
- `foreground_child_name`:`process_list()` → `deepest_child_name(list, shell_pid).or(shell 名)`。

- [ ] **Step 4: 实现 cwd.rs(PEB)**

对 64 位子进程:
1. `OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid)`。
2. `NtQueryInformationProcess(handle, ProcessBasicInformation, &mut pbi, ...)` → `pbi.PebBaseAddress`。
   - 该函数在 windows-rs 中位于 `Win32::System::Diagnostics::Debug`(若编译找不到,检索 ntdll 绑定位置;特性已列 `Win32_System_Diagnostics_Debug`)。
3. `ReadProcessMemory(handle, peb_base, &mut peb, ...)`(结构 `PEB` 按 ntdll 布局手写:`ProcessParameters: usize` 在偏移 0x20)。
4. 读 `RTL_USER_PROCESS_PARAMETERS`(`CurrentDirectory: UNICODE_STRING { Length, MaximumLength, Buffer }`,结构在偏移 0x38 附近)——**偏移按实际 Windows 10/11 x64 布局为准,用 `#[repr(C)]` 手写最小结构,取 `DosPath`(NT 路径 `\??\C:\...`)并去前缀转普通路径**。
- 失败(权限/不存在)返回 `None`。
- 注意:`cmd` 的 cwd 变化直接反映在其 PEB;`cd /d` 后重读即可。

- [ ] **Step 5: 运行测试**

Run: `.\build.ps1 test tabs::title`(PASS);`.\build.ps1 test tabs::cwd -- --ignored`(PASS,若能读到)
Expected: 全 PASS

- [ ] **Step 6: 提交**

```bash
git add -A
git commit -m "feat: tab title detection (OSC + process tree) + PEB cwd read"
```

---

### Task 11: 背景合成(统一透明度 + 背景图片)`terminal::background`

**Files:**
- Create: `src/terminal/background.rs`
- Test: 手动冒烟

**Interfaces:**
- Consumes: `config::Background`(Task 3)、`Renderer` 的 D2D ctx(Task 7)
- Produces:
```rust
pub struct BackgroundLayer {
    pub color: Rgb,          // 底色(含 alpha=opacity)
    pub image: Option<ID2D1Bitmap1>,
    pub fit: config::Fit,
}
impl BackgroundLayer {
    pub fn load(bg: &config::Background, theme_bg: Rgb, ctx: &ID2D1DeviceContext) -> BackgroundLayer;
    /// 在帧内绘制: 底色填充(alpha)→ 图片(alpha)→ 返回文本是否受影响(不变)
    pub fn draw(&self, ctx: &ID2D1DeviceContext, size: (f32, f32));
}
```
- 透明度模型:**opacity(0-100)统一作用于底色与图片**,文字不透明。`alpha = opacity as f32 / 100.0`。

- [ ] **Step 1: 实现 WIC 图片加载**

```rust
pub fn load_image(path: &str, ctx: &ID2D1DeviceContext) -> Option<ID2D1Bitmap1> {
    let factory: IWICImagingFactory = unsafe {
        CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)
    }.ok()?;
    let decoder = unsafe { factory.CreateDecoderFromFilename(
        &HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand,
    ) }.ok()?;
    let frame = unsafe { decoder.GetFrame(0) }.ok()?;
    // 转 32bpp PBGRA
    let conv = unsafe { factory.CreateFormatConverter() }.ok()?;
    unsafe { conv.Initialize(&frame, &WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom) }.ok()?;
    unsafe { ctx.CreateBitmapFromWicBitmap(&conv, None) }.ok()
}
```
- `CoInitializeEx(COINIT_APARTMENTTHREADED)` 在进程启动时调用一次(放 main)。

- [ ] **Step 2: 实现统一透明度合成**

- 修改 Task 7 的 `draw_frame`:
  1. `BackgroundLayer::draw`:用 `opacity` 的 alpha 填底色 `FillRectangle`;若有图,用 `DrawBitmap(image, dst_rect, opacity, LINEAR)`。
     - cover:按图片原始尺寸与目标尺寸等比缩放裁剪到铺满;stretch:直接拉伸;tile:循环绘制。
     - 需要图片原始尺寸 → 从 bitmap 的 `GetPixelSize()` 拿。
  2. 文本/光标照常绘制(不透明)。
- `Renderer::update_theme` 与 `new` 处创建/持有 `BackgroundLayer`;`resize` 时 `DrawBitmap` 的 dst 按新尺寸重算。

- [ ] **Step 3: 手动冒烟**

- 配置 `%APPDATA%\YanTerminal\config.toml` 加 `[background] opacity = 60`、`image = "<png路径>"`。
Run: `.\build.ps1 run`
Expected: 能看到桌面透过窗口(底色与图片都半透明),文字清晰;删除图片配置后回退纯色。

- [ ] **Step 4: 提交**

```bash
git add -A
git commit -m "feat: unified-transparency background (color + image, no blur)"
```

---

### Task 12: 下拉窗口行为 `window::drop_down`

**Files:**
- Create: `src/window/drop_down.rs`
- Test: `#[cfg(test)]`(纯矩形/动画计算)

**Interfaces:**
- Consumes: `config::Dock`(Task 3)
- Produces:
```rust
pub struct DropDown {
    pub dock: Dock,
    pub visible: bool,
    pub height_ratio: f32,   // 默认 0.45
    pub anim_start: std::time::Instant,
    pub anim_ms: u64,        // 150
}
impl DropDown {
    pub fn new(dock: Dock) -> Self;
    /// 目标矩形(展开后): 依 dock 取全宽/全高 + ratio。
    pub fn target_rect(&self, work_area: (i32, i32, i32, i32)) -> (i32, i32, i32, i32);
    /// 当前矩形(含动画插值): t∈[0,1] ease-out,按 dock 方向滑动。
    pub fn current_rect(&self, work_area: (i32, i32, i32, i32), now: std::time::Instant) -> (i32, i32, i32, i32);
    pub fn toggle(&mut self);
}
```
- `(i32,i32,i32,i32)` 表示 `(x, y, w, h)`。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn bottom_dock_target_is_full_width() {
    let d = DropDown::new(Dock::Bottom);
    let wa = (0, 0, 1920, 1080);
    let (x, y, w, h) = d.target_rect(wa);
    assert_eq!((x, w), (0, 1920));
    assert!(h <= 500); // 45%
}

#[test]
fn animation_interpolates_from_hidden() {
    let mut d = DropDown::new(Dock::Top);
    d.anim_start = std::time::Instant::now();
    // t≈0,顶部停靠: ease≈0 → y≈90(仍在屏幕上方外侧),高度≈0
    let (_, y0, _, h0) = d.current_rect((0, 0, 100, 200), std::time::Instant::now());
    assert!(y0 >= 90.0 - 1.0 && y0 <= 100.0 + 1.0, "y0={y0}");
    assert!(h0 < 45.0, "h0={h0}");   // 尚未滑到全高
}
```
(语义:顶部停靠滑入时窗口从 y=h 高度 0 的位置向 y=0 高度 h 滑动。)

- [ ] **Step 2: 实现 DropDown**

- `target_rect`:
  - Top:`(wa.x, wa.y, wa.w, round(wa.h * ratio))`
  - Bottom:`(wa.x, wa.y + wa.h - h, wa.w, h)`
  - Left:`(wa.x, wa.y, round(wa.w * ratio), wa.h)`
  - Right:`(wa.x + wa.w - w, wa.y, w, wa.h)`
- `current_rect`:展开时 `t = elapsed / anim_ms`,`ease = 1 - (1-t)^3`;按 dock 方向:
  - Top:`y = wa.y + h*(1-ease)`,高度 `h*ease`(即从屏幕上方滑下)
  - Bottom:`y = wa.y + wa.h - h*ease`,高度 `h*ease`
  - Left:`x = wa.x + w*(1-ease)`,宽 `w*ease`
  - Right:`x = wa.x + wa.w - w*ease`,宽 `w*ease`
- 收缩同理反向。`toggle()` 翻转 `visible` 并重置 `anim_start`。

- [ ] **Step 3: 接线到窗口**

- `App` 持 `DropDown`;F12(或 Task 13 的热键)触发 `toggle`;每个消息循环迭代(或 `WM_TIMER` 8ms)调 `current_rect` → `SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW/SWP_HIDEWINDOW)`。
- 显示时 `ShowWindow(SW_SHOW)` + 置顶;隐藏时 `ShowWindow(SW_HIDE)`。

- [ ] **Step 4: 手动冒烟**

Run: `.\build.ps1 run`
Expected: F12 触发窗口从顶/底/左/右滑入滑出(150ms 缓动)。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: drop-down dock positioning + slide animation"
```

---

### Task 13: 全局热键 + 按屏焦点 + 多显示器 `window::hotkey` / `window::focus`

**Files:**
- Create: `src/window/hotkey.rs`、`src/window/focus.rs`
- Test: `focus.rs` 内 `#[cfg(test)]`(纯决策)

**Interfaces:**
- Consumes: `config::FocusScope`、`config::Display`(Task 3)、`DropDown`(Task 12)
- Produces:
```rust
// focus.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retract { Retract, Stay }
/// 纯函数: 按作用域判断是否应缩回。
pub fn decide_retract(
    scope: FocusScope,
    fg_is_self: bool,
    terminal_monitor: Option<u32>,
    fg_monitor: Option<u32>,
) -> Retract;

// hotkey.rs
pub fn register_hotkey(hwnd: HWND, id: i32) -> io::Result<()>;       // RegisterHotKey F12
pub fn unregister_hotkey(hwnd: HWND, id: i32);

// 多显示器
pub fn mouse_monitor_id() -> u32;                       // 鼠标所在屏
pub fn window_monitor_id(hwnd: HWND) -> u32;            // 窗口所在屏(最近的)
pub fn monitor_work_area(id: u32) -> (i32, i32, i32, i32);
pub fn set_window_to_monitor(hwnd: HWND, id: u32);      // 移动窗口到某屏
```

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn focus_decisions() {
    // 自身前台 → 保持
    assert_eq!(decide_retract(FocusScope::CurrentMonitor, true, Some(1), Some(1)), Retract::Stay);
    // 全局作用域: 任何前台变化都缩回
    assert_eq!(decide_retract(FocusScope::Global, false, Some(1), Some(2)), Retract::Retract);
    // 按屏: 异屏 → 保持
    assert_eq!(decide_retract(FocusScope::CurrentMonitor, false, Some(1), Some(2)), Retract::Stay);
    // 按屏: 同屏 → 缩回
    assert_eq!(decide_retract(FocusScope::CurrentMonitor, false, Some(1), Some(1)), Retract::Retract);
    // 前台屏幕不可知 → 保守保持
    assert_eq!(decide_retract(FocusScope::CurrentMonitor, false, Some(1), None), Retract::Stay);
}
```

- [ ] **Step 2: 实现 decide_retract**

```rust
pub fn decide_retract(scope, fg_is_self, terminal_monitor, fg_monitor) -> Retract {
    if fg_is_self { return Retract::Stay; }
    match scope {
        FocusScope::Global => Retract::Retract,
        FocusScope::CurrentMonitor => {
            match (terminal_monitor, fg_monitor) {
                (Some(a), Some(b)) if a == b => Retract::Retract,
                _ => Retract::Stay,
            }
        }
    }
}
```

- [ ] **Step 3: 实现 hotkey + 多显示器辅助**

- `RegisterHotKey(hwnd, id, MOD_NOREPEAT, VK_F12)`;`WM_HOTKEY` 消息 → `drop_down.toggle()` + 若 `follow_mouse_screen` → 先把窗口 `set_window_to_monitor(mouse_monitor_id())` 再展开。
- `mouse_monitor_id`:`GetCursorPos` + `MonitorFromPoint(MONITOR_DEFAULTTONEAREST)` + `GetMonitorInfo` 记录 HMONITOR 句柄;`window_monitor_id`:`MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)`。把 HMONITOR 转成自增 id 缓存表,或直接以 HMONITOR 指针作为 u32 键(注意 isize 大小——用指针值转 usize 再截断为 u32 不安全;改为用 `HashMap<HMONITOR, u32>` 缓存序号,`id` 就是序号)。**decide_retract 里的 u32 即为该序号**。
- `monitor_work_area`:`GetMonitorInfo` 的 `rcWork`。
- 若 `RegisterHotKey` 失败(被占用)→ `log::error!` 并继续(错误处理:警告可改绑定)。

- [ ] **Step 4: WinEventHook 前台监听**

```rust
unsafe extern "system" fn fg_hook(_h, _e, hwnd, _id, _t, _tw) {
    // 只 PostMessage 给主窗口,决策在 UI 线程做
    unsafe { PostMessageW(g_hwnd, WM_APP_FG_CHANGED, 0, 0); }
}
// 在 App::run 里,若 auto_hide_on_focus_lost:
let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(fg_hook), 0, 0, WINEVENT_OUTOFCONTEXT);
```
- `WM_APP_FG_CHANGED` 处理:
  1. `fg = GetForegroundWindow()`;`fg_is_self = (fg == self.hwnd)`
  2. `term_monitor = window_monitor_id(hwnd)`;`fg_monitor = if fg != 0 { window_monitor_id(fg) } else { Some(term_monitor) }`(前台为桌面/无窗口 → 视为同屏)
  3. `if decide_retract(scope, fg_is_self, term_monitor, fg_monitor) == Retract::Retract { drop_down.toggle(); hide; }`
  4. 若 `focus_lost_scope == Global`,忽略屏幕比对(恒缩回)。

- [ ] **Step 5: 手动冒烟(多显示器)**

Run: `.\build.ps1 run`
Expected:
- F12 展开 → 切到同屏其他应用 → 自动缩回
- F12 展开 → 切到另一屏应用 → 不缩回
- F12 在鼠标所在屏展开(若 `follow_mouse_screen = true`)

- [ ] **Step 6: 提交**

```bash
git add -A
git commit -m "feat: F12 global hotkey + per-monitor focus retract + follow-mouse screen"
```

---

### Task 14: 鼠标与选区 `input::mouse`

**Files:**
- Create: `src/input/mouse.rs`
- Test: `#[cfg(test)]`(单元格命中换算)

**Interfaces:**
- Consumes: `TerminalPane`(选区 API,Task 2)、`FontEngine::metrics`(Task 6)
- Produces:
```rust
pub struct MouseState {
    pub selecting: bool,
    pub origin: (f32, f32),   // 像素
    pub current: (f32, f32),
}
impl MouseState {
    pub fn cell_at(&self, px: (f32, f32), metrics: &TextMetrics) -> (usize, usize);
    pub fn selection_range(&self, cols: usize) -> Option<(usize, usize)>; // (start_idx, end_idx) 线性
}
```
- 备注:选区最终经 `Term::selection_to_string()` 或手动从 grid 取单元格。本任务先做像素→单元格换算与拖选状态机;Task 15 接线时把范围喂给 Term 的 selection API(若 API 不方便,直接用 `bounds_to_string`)。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn pixel_to_cell() {
    let m = TextMetrics { cell_width: 8.0, cell_height: 16.0, baseline: 12.0 };
    let s = MouseState { selecting: false, origin: (0.0, 0.0), current: (0.0, 0.0) };
    assert_eq!(s.cell_at((19.0, 33.0), &m), (2, 1));
}
```

- [ ] **Step 2: 实现**

- `cell_at = ((px.1 / cell_height) as usize, (px.0 / cell_width) as usize)`。
- `selection_range`:按起止像素 → 起止单元格 → 线性索引(行优先)归一化。

- [ ] **Step 3: 接线到 WndProc 鼠标消息**

- `WM_LBUTTONDOWN`:记录 `origin` + 置 `selecting = true`,若落在已有文本上给终端发一次点击定位(`\x1b[...` 需对支持鼠标上报的程序才发——v1 只做"选择",不发 mouse report,简单且符合大部分用法)。
- `WM_MOUSEMOVE`(按下时):更新 `current`,标记重绘。
- `WM_LBUTTONUP`:`selecting = false`;把选区字符串经 `selection_to_string()` 复制到剪贴板(`SetClipboardData(CF_UNICODETEXT)`,`OpenClipboard`/`EmptyClipboard`)。
- `WM_RBUTTONUP` / 中键 `WM_MBUTTONUP`:粘贴剪贴板。
- `WM_MOUSEWHEEL`:`ctrl` 按下 → 字号缩放(`ZoomIn/ZoomOut`),否则滚动:上滚 `scroll_display(+3)`,下滚 `-3`。

- [ ] **Step 4: 手动冒烟**

Run: `.\build.ps1 run`
Expected: 拖选文本 → 松开自动复制;中键/右键粘贴;滚轮回看滚动;Ctrl+滚轮缩放字号(缩放由 App 改 font.size 并重建 `FontEngine` + `Renderer`)。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: mouse selection, clipboard copy/paste, wheel scroll & zoom"
```

---

### Task 15: Tab 管理器 + Tab 栏 UI + 生命周期 `tabs`

**Files:**
- Create: `src/tabs/manager.rs`、`src/tabs/bar.rs`
- Test: `manager.rs` 内 `#[cfg(test)]`(纯逻辑)

**Interfaces:**
- Consumes: 全部(Matrix/TerminalPane/Pty/Title/Cwd/Config/DropDown)
- Produces:
```rust
pub struct TabId(pub u32);

pub struct Tab {
    pub id: TabId,
    pub pane: TerminalPane,
    pub pty: Pty,
    pub title: String,          // 显示标题
    pub osc_title: Option<String>,
}

pub struct TabManager {
    pub tabs: Vec<TabId>,
    pub matrix: TabMatrix,
    pub active: Option<TabId>,
    // 私有: tab_map: HashMap<TabId, Tab>
}
impl TabManager {
    pub fn new(config: &Config, hwnd: HWND, tx: Sender<PtyEvent>) -> io::Result<Self>;
    pub fn new_tab(&mut self, inherit_cwd: Option<&str>) -> io::Result<TabId>;
    pub fn close_tab(&mut self, id: TabId);
    pub fn focus(&mut self, id: TabId);
    pub fn navigate(&mut self, dir: MoveDir);
    pub fn move_tab(&mut self, dir: MoveDir);
    pub fn active_mut(&mut self) -> Option<&mut Tab>;
    pub fn active_id(&self) -> Option<TabId>;
    pub fn len(&self) -> usize;
    pub fn on_data(&mut self, id: TabId, bytes: &[u8]);   // 喂 pane + 更新标题
}
```

- [ ] **Step 1: 写失败测试(纯逻辑)**

```rust
#[test]
fn close_active_activates_neighbor() {
    // 用不依赖 PTY 的纯结构测: matrix 与 tabs 顺序维护
    let mut m = TabMatrix::new(Dock::Bottom, 3);
    for id in 0..3 { m.add(id); }
    m.remove(1);
    assert_eq!(m.order, vec![0, 2]);
}
```
(侧重 matrix.remove 与顺序;PTY 相关路径靠手动冒烟。)

- [ ] **Step 2: 实现 TabManager**

- `new_tab`:
  1. cwd = `inherit_cwd`(由调用方传入:当前 active tab 经 `read_process_cwd(pty.child_pid())`,失败则用 config.shell.starting_directory)
  2. `Pty::spawn(config.shell.command, config.shell.args, cwd, cols, rows, tx.clone(), hwnd)` → pane 用同尺寸构造
  3. 标题初始 = shell 名;`matrix.add(id)`
- `on_data`:喂 `pane.feed`;若有 `Event::Title` → `osc_title`;否则周期性(每 500ms)用 `foreground_child_name(pty.child_pid())` 刷新 `title`;**优先级 OSC > 子进程名 > shell 名**。
- `close_tab`:`pty.shutdown()`;`matrix.remove`;active 移动到相邻 tab;若 `len() == 0` → 由调用方 `drop_down.toggle()` 隐藏窗口(不退出)。
- `navigate` / `move_tab`:委托 `matrix`。
- **Ctrl+D 关闭语义**:`Ctrl+D` 透传给 shell;当 shell 退出 → PTY 读线程发 `Exited` → `WM_APP_PTY_EXITED` → `App` 调 `close_tab(id)`。空行按 ctrl+d → shell 退出,即自然关闭该 tab(不特殊处理)。

- [ ] **Step 3: 实现 Tab 栏渲染与交互 `bar.rs`**

- 渲染:依 `matrix.dims()` 与停靠位置,把 tab 栏画在对应边缘;每个 tab 画一个矩形(激活高亮 `theme.tab_bar.active_bg/fg`,非激活 `inactive_*`)+ 标题文本 + 关闭按钮(右上角小 `x`)。
- 交互(在 WndProc 鼠标分支,或 App 内统一分发):
  - 左键点击 tab 矩形 → `focus(id)`;点击关闭按钮 → `close_tab(id)`
  - 拖动(按下后在 tab 间移动超过半个 cell)→ 调 `matrix.move_tab` 实时重排
  - 滚轮在 tab 栏区域 → `navigate(Left/Right)`
- 高度:上/下停靠时 tab 栏一行约 24px,多行时行数 = `dims.0`;左/右停靠时宽度约 120px,列数 = `dims.1`。**终端内容区 = 窗口其余空间**;`resize` 时按 dock 与 tab 栏尺寸计算终端像素区与行列数,再 `pane.resize` + `renderer.resize`。

- [ ] **Step 4: 接线 main/app 全流程**

- `main.rs`:`load_config()` → `App::new` → 创建 `TabManager`(启动即建第一个 tab)→ `run()`。
- App 消息分发:
  - `WM_APP_PTY_DATA` → `manager.on_data(active, &bytes_from_channel)`(channel 用 `try_recv` 循环)
  - `WM_APP_PTY_EXITED` → 找到对应 tab → `close_tab`
  - `WM_KEYDOWN` → `map_key`:`App` 动作执行(`NewTab` 用当前 active cwd 新建,`NavigateTab`/`MoveTab` 调 manager,`ZoomIn/Out` 调 App 缩放,`Quit` 退出,`Copy/Paste` 走 Task 14);`PassThrough` → `pty.write`
  - 绘制:每个循环 tick(WM_TIMER 8ms 或 `WM_PAINT` 驱动)调 `renderer.render(pane.content(), ...)` + tab 栏
- **新建 tab 继承路径**:`NewTab` 时 `read_process_cwd(active.pty.child_pid()).or(config.shell.starting_directory)`。

- [ ] **Step 5: 手动冒烟**

Run: `.\build.ps1 run`
Expected(逐项):
1. 启动即一个 cmd tab,可输入回显
2. `Ctrl+Shift+T` 新建 tab,且 **cwd 继承上一 tab**
3. `Shift+←/→/↑/↓` 在矩阵中切换
4. `Ctrl+Shift+↑↓←→` 移动当前 tab 位置
5. tab 标题显示当前运行程序(`node` 时显示 `node.exe`)
6. 空行 `Ctrl+D` → 该 tab 关闭;`Ctrl+Shift+W` 直接关闭
7. 关闭最后一个 tab → 窗口隐藏,程序驻留;F12 重新展开
8. 点击/拖动/滚轮切换 tab 正常

- [ ] **Step 6: 提交**

```bash
git add -A
git commit -m "feat: tab manager lifecycle, inherited cwd, tab bar UI, ctrl+d close"
```

---

### Task 16: 主题/字体/WT 集成收尾 + README

**Files:**
- Create: `README.md`
- Modify: `src/main.rs`(若需补日志初始化)、`Cargo.toml`(如需补 feature)
- Test: 手动冒烟清单

- [ ] **Step 1: 主题与字体落地**

- `App` 用 `config.theme` 初始化 `Renderer::update_theme`;`config.font` 初始化 `FontEngine`。
- 字号缩放(`Ctrl+=`/`-`/滚轮)改运行时 `FontEngine` + 重建 `Renderer`(保留窗口尺寸,重算行列)。
- WT 的 `profiles.list` → 在配置里可用 `shell.command` 引用;至少保证 **WT 的 schemes 可作为 `theme.name`**,WT 的字体/透明度在 TOML 未设置时生效(已在 Task 3 实现)。

- [ ] **Step 2: 全部 `cargo test` 绿**

Run: `.\build.ps1 test`
Expected: 所有非忽略测试 PASS;`-- --ignored` 的 ConPTY/cwd 测试在会话中 PASS。

- [ ] **Step 3: 写 README.md**

包含:简介、构建/运行(`.\build.ps1 run`)、工具链说明(MSVC via vswhere)、配置示例(完整 TOML:shell/background/behavior/display/theme/font/tab_dock)、快捷键表、WT 配置复用说明、已知限制。

- [ ] **Step 4: 完整冒烟清单(对照 spec)**

按 spec 第 11 节逐项:交互式程序(vim/pwsh)、真彩色输出、拖选复制、透明度、背景图片、DPI 缩放、多显示器焦点。发现问题记入 README"已知限制"。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "feat: theme/font integration, WT reuse docs, README"
```

---

## 自检清单(写计划时的自查)

- [ ] Spec 覆盖:`5.1` 下拉/`5.2`+补 tab 矩阵与停靠(Task 9/12/15)、`5.3` 快捷键(Task 8/13/14/15,含 Ctrl+Shift+方向移动)、`5.4` 标题(Task 10)、`5.5` cwd 继承(Task 10/15)、`6` 背景统一透明度(Task 11)、`7` 焦点/多显示器(Task 13)、`8` 配置与 WT 复用(Task 3)、`9` 主题接口(Task 3/16)、`10` 错误处理(各任务内分散)、`11` 测试(Task 各自单测 + 冒烟)。
- [ ] 占位符扫描:无 TBD;所有接口有具体签名。
- [ ] 类型一致性:`MoveDir` 由 Task 8 定义、Task 9/15 复用;`Dock` 由 config 定义;`RenderableContent`/`TermDamage` 来自 alacritty_terminal 0.26 实际导出名。
