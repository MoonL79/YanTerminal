# YanTerminal 下拉式终端设计文档

日期:2026-08-09
状态:已确认

## 1. 概述

在 Windows 下实现一个完全仿照 Yakuake 的**下拉式超轻量级终端模拟器**。追求极致性能与最小的资源占用,行为上复刻 Yakuake 的交互习惯,并针对 Windows 生态(ConPTY、Windows Terminal 配置复用)做原生适配。

## 2. 目标与约束

- **极致性能**:DirectWrite 硬件加速文本渲染 + 脏区域重绘,不卡输入,低延迟
- **超轻量级**:原生 Win32 自绘窗口,二进制目标 ~2-4MB,依赖极少
- **行为完全仿照 Yakuake**:下拉动画、底部 tab 栏(默认)、快捷键体系
- **Windows 原生**:ConPTY 伪终端、全局热键、Per-Monitor V2 DPI、DirectComposition 合成
- **复用 Windows Terminal 配置**:读取其 settings.json,复用 profiles / schemes / 字体 / 光标

## 3. 技术栈

| 组件 | 选型 |
|---|---|
| 语言 | Rust(1.97+) |
| 窗口 | 原生 Win32 无边框自绘窗口,消息循环 |
| 渲染 | Direct2D + DirectWrite,DirectComposition 合成(预乘 alpha swap chain) |
| 伪终端 | ConPTY(通过 windows-rs 直接绑定) |
| 终端模拟引擎 | `alacritty_terminal`(转义解析、网格、滚动、损伤标记) |
| 全局热键 | `RegisterHotKey` |
| 前台监听 | `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` |
| 图像 | WIC 解码 → D2D 位图 |
| 配置 | TOML + WT settings.json 合并 |
| 日志 | 可选,`%APPDATA%\YanTerminal\yanterminal.log`,仅调试写 |

## 4. 架构

单进程 Rust 程序,模块划分:

```
main.rs              // 入口、全局热键注册、消息循环
window/
  drop_down.rs       // 下拉动画(按停靠方向滑动)、置顶、全屏高
  message_loop.rs    // WndProc、输入分发、DPI
terminal/
  pty.rs             // ConPTY 封装,IO 读写线程
  emulation.rs       // alacritty_terminal 引擎封装
  renderer/
    d2d.rs           // 渲染目标、图层、DXGI/DirectComposition 资源
    text.rs          // DirectWrite 文本布局、字体图集缓存
    background.rs    // 底色 + 背景图片合成(统一透明度)
    theme.rs         // 配色(内置 / WT scheme / TOML 覆盖)
  cursor.rs          // 块 / 下划线 / I-Beam,闪烁
tabs/
  tab_bar.rs         // 多层堆叠 tab 栏,停靠位置上下左右
  title.rs           // 标题检测(OSC 0/2 + 前台子进程名)
config/
  mod.rs             // TOML 解析、默认值
  wt_import.rs       // Windows Terminal settings.json 读取与合并
input/
  mod.rs             // 键位绑定、复制粘贴、滚动
```

### 数据流

1. 全局热键 F12 → 显示/隐藏 + 滑入/滑出动画
2. ConPTY 输出 → 读线程 → `alacritty_terminal` 解析进网格 → 标记脏区 → 渲染线程重绘
3. 键盘/鼠标输入 → 转义序列写入 ConPTY(按键透明转发)
4. 渲染线程每帧:背景 → 单元格文本 → 光标 → tab 栏

### 线程模型

- **IO 线程**:读写 ConPTY
- **渲染线程**:画图,与 IO 线程通过脏区标记同步
- **UI 线程**:Win32 消息循环、全局热键、WinEvent hook

### 性能要点

- 只重绘脏区域(`alacritty_terminal` 提供 damage 标记)
- DirectWrite 字形位图缓存在字体图集,复用
- 背景图片解码一次,缓存,resize 时重适配
- 全屏高度切换不重排,仅缩放

## 5. 功能行为

### 5.1 下拉窗口

- F12 全局热键切换显示/隐藏(系统级,任意应用前台时可用)
- 从停靠边缘滑入滑出,约 150ms 缓动
- 默认高度屏幕 45%、宽度全屏;停靠左/右时反之。均可配置
- 显示时置顶;隐藏后驻留内存,继续监听热键
- `Ctrl+Shift+F` 切换全屏高 / 普通高

### 5.2 Tab 栏

- 默认停靠**底部**(与 Yakuake 一致),配置可改为 上/下/左/右
- tab 溢出时自动**堆叠成多行**(上下停靠)或多列(左右停靠)
- 点击切换、拖动排序、每 tab 关闭按钮、滚轮在 tab 间切换
- `Ctrl+Shift+↑↓←→` 移动当前 tab 在矩阵中的位置(重新排序,自动换行/换列)
- 关闭最后一个 tab → **隐藏窗口**,程序驻留

### 5.3 快捷键

| 按键 | 功能 |
|---|---|
| `F12`(全局) | 下拉/收起 |
| `Ctrl+Shift+T` | 新建 tab |
| `Shift+↑↓←→` | 在 tab 矩阵中导航 |
| `Ctrl+Shift+↑↓←→` | 移动当前 tab 在矩阵中的位置(重新排序,自动换行/换列) |
| `Ctrl+D` | 透传给 shell;shell 退出(空行时 ctrl+d 固有行为)→ 关闭该 tab |
| `Ctrl+Shift+W` | 直接关闭 tab |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | 复制 / 粘贴 |
| `Shift+Insert` | 粘贴 |
| `Ctrl+Shift+Q` | 退出程序 |
| `Ctrl+Shift+F` | 全屏高切换 |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+滚轮` | 字号缩放 |
| 鼠标滚轮 / `Shift+PgUp/PgDn` | 回看滚动 |
| 左键拖选 → 松开自动复制 | 选择 |

### 5.4 标题 = 当前运行程序名

优先级:
1. 程序经 OSC 0/2 转义序列设置的标题(ConPTY 转发 `SetConsoleTitle` 为 OSC 标题)
2. 遍历 shell 子进程树,取最深的子进程名(如运行 `node` 时显示 `node.exe`)
3. 兜底:shell 名(`cmd` / `powershell.exe` / `pwsh.exe`)

### 5.5 工作目录继承

- 新建 tab 读取**上一个 tab 当前所在目录**:读取子进程 shell 的 PEB 获取实时 cwd,不注入命令、不污染滚动区
- TOML 可设置默认工作目录,设置后新 tab 以它为准
- WT 的 `startingDirectory` 也可作为来源

## 6. 背景处理(统一透明度,无毛玻璃)

- 单个设置 `opacity`(0-100%),**同时**作用于终端底色与背景图片,不分开
- 渲染顺序:DirectComposition 预乘 alpha 合成 → 底色填充(带 alpha)→ 背景图片(带相同 alpha)→ 文本/光标(保持不透明)
- 不做毛玻璃 / 模糊效果

### 配置示例

```toml
[background]
opacity = 90           # 0-100,统一作用于底色和图片
image = "C:\\bg.png"   # 留空则为纯色
image_fit = "cover"    # cover | stretch | tile
```

## 7. 焦点 / 多显示器

### 失去焦点自动缩回(可配置,默认开启)

```toml
[behavior]
auto_hide_on_focus_lost = true    # 失去焦点时自动缩回
focus_lost_scope = "current_monitor"  # current_monitor | global
```

### 多显示器

```toml
[display]
follow_mouse_screen = true    # 展开时跟随鼠标所在屏幕
default_screen = 0            # 仅当 follow_mouse_screen=false 时生效(禁用)
```

- `follow_mouse_screen = true` 时 `default_screen` 不可设置(相互排斥)

### 按屏焦点判断

- 安装 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` 监听前台窗口变化
- 前台切换时,比较新前台窗口所在屏幕与终端所在屏幕:
  - **同屏** → 判定"在本屏失去焦点" → 自动缩回(若开启)
  - **异屏** → 保持展开(如:1 屏展开、焦点切到 2 屏应用 → 不缩回)
- 终端自身成为前台时不触发
- 桌面/任务栏前台在**同屏**时视为同屏 → 缩回

### 默认行为说明

终端判断"在显示的屏幕上是否失去焦点":1 屏展开后焦点切到 2 屏应用 → 不缩回;焦点切到 1 屏其他应用 → 自动缩回。

## 8. 配置与 WT 复用

### WT settings.json 读取

- 路径:`%LOCALAPPDATA%\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json`
- 检测不到/损坏时静默跳过;也兼容未打包版路径
- 提取:
  - `profiles.list` → 可选 shell 配置列表(名称/命令行/起始目录/图标)
  - `schemes` → 命名配色方案(供 `color_scheme` / `theme.name` 引用)
  - `profiles.defaults` → 字体、字号、光标形状、透明度
- **不复用**:WT 键位绑定、布局、启动行为(与 Yakuake 风格冲突)

### Shell

```toml
[shell]
command = "cmd"              # 默认 cmd,可自定义(powershell.exe / pwsh.exe / git-bash 等)
args = []                    # 附加参数
starting_directory = ""      # 默认工作目录;留空则新 tab 继承上一 tab 的 cwd
```

### 配置优先级(低 → 高)

1. 内置默认(深色主题、Consolas、不透明)
2. WT settings.json(配置文件列表、配色、字体、光标)
3. YanTerminal TOML(`%APPDATA%\YanTerminal\config.toml`)
4. 运行时临时修改(字号缩放等,不写盘)

## 9. 主题接口

`Theme` 结构为唯一扩展点,字段覆盖:

- 底色 / 前景色
- 16 色 ANSI 调色板
- 光标色、选区色
- tab 栏:激活/非激活底色与前景
- 边框色

```toml
[theme]
name = "yakuake"          # 内置 或 WT 的 scheme 名
[theme.colors]            # 可选,覆盖任意字段
background = "#1e1e1e"
foreground = "#d4d4d4"
[theme.tab_bar]           # tab 栏专属颜色
active_bg = "#2d2d2d"
inactive_bg = "#252526"
```

扩展新主题字段只需扩展结构体 + 解析,不破坏现有配置。

## 10. 错误处理

| 场景 | 处理 |
|---|---|
| ConPTY 创建失败 | 弹提示框,退出 |
| shell 启动失败 | 该 tab 显示错误信息,程序不崩 |
| TOML 解析失败 | 默认值启动 + 日志警告 |
| DXGI 设备丢失 | 重建渲染资源 |
| F12 热键被占用 | 警告,可改绑定 |
| 背景图加载失败 | 回退纯色 |
| WT settings.json 损坏 | 忽略,走默认 |

## 11. 测试策略

- **单元测试**:配置合并优先级、tab 矩阵导航、标题优先级、主题解析
- **集成测试**:启动 → 新建 tab 继承 cwd → ctrl+d 关闭 tab
- **手动冒烟清单**:交互式程序(vim / top)、真彩色输出、拖选复制、透明度、背景图片、DPI 缩放、多显示器焦点行为
- 日志仅调试时写,默认关闭

## 12. 明确不做(当前范围外)

- 不支持分屏布局(tmux 风格 pane)
- 不实现 WT 的标签页活动状态 / 键位绑定体系
- 不做毛玻璃 / 模糊背景
- 不追求跨平台(仅 Windows)
