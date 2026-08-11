# YanTerminal

一个 Yakuake 风格的下拉式终端模拟器,面向 Windows。基于原生 Win32 + Direct2D 实现,不依赖任何 Web 运行时(Electron / WebView 等),没有浏览器内核带来的启动与内存开销。

## 简介

YanTerminal 是一根"永远在后台待命"的终端:

- 按 **F12**(全局热键)即可从屏幕边缘(默认顶部)下拉展开 / 收起,行为与 Linux 上的 Yakuake / Guake 一致。
- 原生体验:ConPTY 伪终端、DirectWrite 字体测量、Direct2D 渲染,启动快、无 WebView 的进程开销。
- 多标签页:支持矩阵布局、拖拽排序、方向键导航、工作目录继承。
- 焦点感知:点击其他窗口(或桌面)后自动收起(可按显示器范围 / 全局配置)。
- 与 Windows Terminal 打通:可直接复用它的配色方案(schemes)、字体与透明度设置。

## 构建 / 运行

### 依赖

1. 安装 Rust 工具链(MSVC)。推荐用 [scoop](https://scoop.sh/) 安装:

   ```powershell
   scoop install rustup
   rustup default stable-msvc
   ```

   `stable-msvc` 是 `x86_64-pc-windows-msvc` 目标,这是本项目的唯一受支持目标(见"工具链说明")。

2. 安装 Visual Studio **Build Tools**(或完整 VS),需要包含 *使用 C++ 的桌面开发* 工作负载中的 **MSVC v143 x64 工具集**。`build.ps1` 会用 vswhere 自动定位它。

### 运行

```powershell
.\build.ps1 run
```

首次运行会自动执行配置合并(默认配置 ← Windows Terminal settings.json ← `%APPDATA%\YanTerminal\config.toml`),并启动终端窗口。

### 为什么所有 cargo 命令都必须走 `build.ps1`

直接使用裸 `cargo build` / `cargo run` 通常会失败或链接出错的二进制,原因有二:

1. **link.exe 被遮蔽**:Git for Windows 会把 `C:\Program Files\Git\usr\bin\link.exe`(一个 GNU coreutils 链接工具)放进 `PATH`,它会在 MSVC 的 `link.exe` 之前被找到。`build.ps1` 通过 vswhere 精确解析出 MSVC 的 `bin\Hostx64\x64\link.exe`,并设置为 `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER`,绕开 Git 的假 `link.exe`。
2. **LIB 环境变量**:MSVC 链接需要 `ucrt` / `um` 等 SDK 库路径。`build.ps1` 会根据 vswhere 找到的工具集和最新 Windows SDK 拼好 `LIB` 路径,裸 `cargo` 不会替你配置这些。

所以:**所有 cargo 操作(构建、测试、检查)一律通过 `.\build.ps1 <cargo子命令>` 执行**,例如 `.\build.ps1 check`、`.\build.ps1 test`。

## 工具链说明

- 目标三元组固定为 **`x86_64-pc-windows-msvc`**,不要使用 GNU 工具链(`x86_64-pc-windows-gnu`):本项目的 Windows API 绑定、链接方式均按 MSVC ABI 编写,且不保证 GNU 目标可用。
- 新增第三方依赖请通过 **scoop**(或其它包管理器)安装系统级组件;Rust crate 依赖统一在 `Cargo.toml` 中声明,不建议直接改 `Cargo.lock`。
- 本仓库自带 `build.ps1`,所有构建入口都从这里走,不要在其它 shell 里裸调 cargo。

## 配置

配置文件位于 **`%APPDATA%\YanTerminal\config.toml`**(不存在则使用默认值)。加载优先级为 **内置默认值 ← Windows Terminal settings.json(仅补缺)← config.toml(最高)**。

下面是一份**完整**的配置示例,右侧注释标出了每一项的默认值:

```toml
# 配置示例(所有键均可省略;省略时使用默认值)

# 顶层键必须先于任何 [表] 声明(TOML 中表头之后无法回到根级,
# 写在 [font] 之后的键会变成 font.xxx 而被静默忽略)
tab_dock = "top"                # 默认 "top";标签栏停靠边,取值 top | bottom | left | right
tab_max_width = 180             # 默认 180;单个 tab 的最大宽度(窗口 DIP 单位),按栏宽自适应每行 tab 数
window_dock = "top"             # 默认 "top";窗口下拉展开/收起的屏幕边缘,取值 top | bottom | left | right(与 tab_dock 相互独立)
full_height = false             # 默认 false;展开时占满整个停靠边工作区高度;false 时约为工作区的 45%
# scrollback = 10000            # 默认 10000;每个标签页的滚动回看行数

[shell]
command = "pwsh.exe"            # 默认 "cmd";shell 可执行文件名或完整路径
args = ["-NoLogo"]              # 默认 [] ;附加命令行参数
starting_directory = "C:\\Users\\me"   # 默认不设置;新标签页的起始目录

[background]
opacity = 90                    # 默认 100(0-100)。纯色背景的透明度
image = "C:\\wallpapers\\term.png"     # 默认不设置;背景图片路径(可选)
image_opacity = 90              # 默认不设置(0-100);图片的独立透明度,不设置时跟随 opacity
image_fit = "cover"             # 默认 "cover";取值 cover | stretch | tile

[behavior]
auto_hide_on_focus_lost = true  # 默认 true;失焦时自动收起
focus_lost_scope = "currentmonitor"    # 默认 "currentmonitor";取值 currentmonitor | global

[display]
follow_mouse_screen = true      # 默认 true;F12 展开到鼠标所在的屏幕
default_screen = 0              # 默认 0;follow_mouse_screen=false 时使用的屏幕编号
                                # 注意:follow_mouse_screen = true 时本键无效

[theme]
name = "yakuake"                # 默认 "yakuake";内置 yakuake / xterm,或任意 WT scheme 名

  [theme.tab_bar]               # 标签栏配色(全部可选)
  active_bg = "#007acc"
  active_fg = "#ffffff"
  inactive_bg = "#2d2d2d"
  inactive_fg = "#9d9d9d"

  [theme.colors]                # 终端 16 色与前景/背景/光标(全部可选)
  background = "#1e1e1e"
  foreground = "#d4d4d4"
  cursor = "#ffffff"
  selection_bg = "#264f78"
  selection_fg = "#ffffff"
  black = "#000000"
  red = "#cd0000"
  green = "#00cd00"
  yellow = "#cdcd00"
  blue = "#0000ee"
  magenta = "#cd00cd"
  cyan = "#00cdcd"
  white = "#e5e5e5"
  # 亮色系同理:bright_black, bright_red, ..., bright_white
  # 也支持嵌套写法:[theme.colors.normal] / [theme.colors.bright]

[font]
family = "Cascadia Mono"        # 默认 "Consolas"
size = 13.0                     # 默认 12.0(磅)
weight = 400                    # 默认 400;常规 400,粗体 700

[tab_font]                      # 标签栏自己的字体,与终端字体相互独立(默认同 [font])
family = "Consolas"             # 默认 "Consolas"
size = 12.0                     # 默认 12.0(磅)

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

关于 **背景透明度**:`background.opacity` 只作用于纯色背景;`background.image_opacity` 独立作用于背景图片,未设置时图片跟随 `opacity`(保留旧的"一个透明度管两者"的默认行为)。两者都不会叠加两层 alpha,文字与光标始终完全不透明,因此不会出现"图片叠在透明色上"的双重叠加。

关于 **`display`**:`follow_mouse_screen = true` 时,F12 展开总是跑到鼠标当前所在屏幕;此时 `default_screen` 被忽略。把它设为 `false` 后,F12 才展开到 `default_screen` 指定的屏幕。

## 快捷键表

> 以下按键绑定逐条对照 `src/input/mod.rs`(按键映射)与 `src/window/wndproc.rs`(窗口/鼠标处理)验证。`Ctrl+字母` 一律**透传**给 shell(如 `Ctrl+C` 中断、`Ctrl+D` EOF),应用层从不拦截。

> 以下快捷键**全部可配置**:在设置面板(快捷键分类)里点选录入,或直接编辑 `[keybindings]`(见配置示例)。默认绑定见下表。

### 应用层快捷键

| 按键 | 动作 | 说明 |
| --- | --- | --- |
| `F12`(可配置) | 展开 / 收起下拉终端 | 注册为**全局热键**,窗口隐藏时也有效;展开前会先移动到目标屏幕 |
| `Ctrl+,` | 打开设置面板 | 显式保存 `Ctrl+S`、`Esc` 取消 |
| `Ctrl+Shift+T` | 新建标签页 | 继承当前标签页的工作目录(`cd` 之后新开页会留在原目录) |
| `Ctrl+Shift+W` | 关闭当前标签页 | 关闭最后一个标签页会收起窗口 |
| `Ctrl+Shift+Q` | 退出程序 | |
| `Ctrl+Shift+C` | 复制 | 复制当前选区 |
| `Ctrl+Shift+V` | 粘贴 | 粘贴剪贴板内容到 shell |
| `Shift+Insert` | 粘贴 | 等价于 `Ctrl+Shift+V` |
| `Ctrl+Shift+F` | 切换全高 | 在默认高度(工作区约 45%)与全工作区高度之间切换 |
| `Shift+↑` | 导航到上方标签页 | 矩阵布局相邻标签 |
| `Shift+↓` | 导航到下方标签页 | |
| `Shift+←` | 导航到左侧标签页 | |
| `Shift+→` | 导航到右侧标签页 | |
| `Ctrl+Shift+↑` | 上移当前标签页 | 在矩阵中移动(重排) |
| `Ctrl+Shift+↓` | 下移当前标签页 | |
| `Ctrl+Shift+←` | 左移当前标签页 | |
| `Ctrl+Shift+→` | 右移当前标签页 | |
| `Ctrl+=` | 放大字号 | 美式键盘上 `=` 与 `+` 同一键;范围 6..32 磅 |
| `Ctrl+-` | 缩小字号 | |
| `Ctrl+滚轮` | 放大 / 缩小字号 | 终端区滚轮 + Ctrl(用异步键状态检测,窗口未聚焦也生效) |

### 窗口 / 鼠标行为

| 操作 | 动作 | 说明 |
| --- | --- | --- |
| 左键拖选 | 选中文本,松开自动复制 | 纯点击(无位移)只清除选区,**不会**覆盖剪贴板 |
| 右键 / 中键 | 粘贴 | 粘贴剪贴板内容到 shell |
| 滚轮(终端区) | 滚动显示 | 每格滚动 3 行 |
| 滚轮(标签栏) | 切换标签页 | 向上 = 左一个,向下 = 右一个 |
| `Shift+PgUp` | 向上滚动一屏 | |
| `Shift+PgDn` | 向下滚动一屏 | |
| 左键点标签栏 | 聚焦 / 拖拽排序标签页 | 点标签切换,拖到目标位置松手重排;点关闭按钮(`×`)关闭 |

### 透传给 shell 的按键

应用层不拦截、原样写入 PTY 的按键:

- **`Ctrl+A`…`Ctrl+Z`** → 控制字节 `0x01`…`0x1A`(即 `Ctrl+C` = 0x03 中断、`Ctrl+D` = 0x04 EOF)。
- **`Ctrl+D`**:在空行按下会让 shell 收到 EOF 并退出 → 对应标签页关闭;若是最后一个标签页,窗口收起。
- **`Ctrl+Space`** → NUL;`Ctrl+[` → ESC;`Ctrl+\` → FS;`Ctrl+]` → GS;`Ctrl+_` → US;`Ctrl+^` → RS。
- 普通字符 / `Shift` 字母:直接写入(注意:目前按**美式布局**映射,见"已知限制")。
- `Alt+字母`:前缀 `ESC` 再写字符(Meta 组合)。
- 特殊键 → VT 转义序列:`Enter`→`\r`;`Backspace`→`\x7f`(DEL,单字符删除;`\x08` 会被 ConPTY 当成 Ctrl+H 而整词删除)、`Ctrl+Backspace`→`\x08`(cmd 中为删词);`Esc`→`\x1b`;`Tab`→`\t`、`Shift+Tab`→`\x1b[Z`;方向键→`\x1b[A/B/C/D`(带 Ctrl/Shift/Alt 时带修饰参数);`Home`/`End`→`\x1b[H`/`\x1b[F`;`PgUp`/`PgDn`/`Insert`/`Delete`→`\x1b[5~`/`\x1b[6~`/`\x1b[2~`/`\x1b[3~`;`F1`–`F12`→`\x1b[11~`…`\x1b[24~`。

## 设置面板

按 **`Ctrl+,`**(可配置)打开窗口内绘制的设置面板,按类分 tab 编辑 `config.toml` 的任意字段:

- **常规**:shell 命令 / 参数 / 起始目录、`tab_dock`(标签页停靠边)、`window_dock`(窗口隐藏方向)、`tab_max_width`、`scrollback`。
- **外观**:终端字体(族 / 字号 / 字重)、标签栏字体(族 / 字号)、主题名、背景透明度 / 图片 / 图片不透明度 / 适配方式,以及全部主题颜色(十六进制 `#rrggbb` 文本编辑)。
- **行为**:失焦自动收起、失焦隐藏范围、跟随鼠标屏幕、默认显示器编号、占据整个屏幕(`full_height`)。
- **快捷键**:逐项进入"捕获"模式,按下目标组合键即绑定(纯修饰键不触发;`Esc` 取消捕获)。

操作:`↑/↓` 移动焦点,`Enter` 进入编辑 / 翻转布尔 / 循环枚举 / 进入按键捕获,`←/→` 切换分类,滚轮滚动列表。编辑文本/数值/颜色时,`Enter` 提交(数值自动钳制到合法范围,颜色要求 `#rrggbb`),`Esc` 放弃。

**显式保存**:修改只在内存中的工作副本进行,**`Ctrl+S` 或点"保存"按钮**才写入 `%APPDATA%\YanTerminal\config.toml` 并即时生效;`Esc` 或"取消"丢弃本次改动。

标有 **"(重启后生效)"** 的字段(`shell.*`、`window_dock`、`scrollback`)只写入文件,需要重启程序后生效;其余字段(`tab_dock`、`tab_max_width`、终端/标签栏字体、主题、背景、快捷键、行为、`full_height`、显示)保存后立即生效。

## Windows Terminal 配置复用

YanTerminal 会自动读取 Windows Terminal 的 `settings.json` 作为兜底(仅在 `config.toml` **没有显式设置**对应键时生效)。查找路径依次为:

- `%LOCALAPPDATA%\Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json`
- `%LOCALAPPDATA%\Packages\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\LocalState\settings.json`

可复用的部分:

1. **配色方案 → `theme.name`**:settings.json 中 `schemes[]` 的任意 `name`,可直接写进 `[theme] name = "One Half Dark"`。主题解析时会用该 scheme 的 `foreground` / `background` / `cursor` / `selectionBackground` / `selectionForeground` 以及 16 色覆盖默认主题。内置名 `yakuake`、`xterm` 依然可用。
2. **默认字体**:`profiles.defaults.font.face` → 字体族;`profiles.defaults.font.size` → 字号。
3. **默认透明度**:`profiles.defaults.opacity`(0.0–1.0 小数)会被换算成 0–100 的整数透明度。

配置优先级(低 → 高):**内置默认值 → Windows Terminal settings.json(仅补缺)→ `%APPDATA%\YanTerminal\config.toml`**。也就是说:只要在 config.toml 里显式写了 `[font] family` 或 `[background] opacity`,就覆盖 WT 的对应值。

> 说明:settings.json 里的 `profiles.list`(每个 profile 的 `name` / `commandline` / `startingDirectory`)目前会被**解析但尚未接入 `shell.command`**——即还不能用 "选择某个 profile 来启动"。这是已知限制(见下),而非配置错误。

## 已知限制

以下为当前版本已知、且暂时不打算修复(或需手动环境验证)的行为,按对用户可见程度列出:

1. **输入法(IME)与部分键盘布局**:字符输入按**美式布局**的虚拟键映射(`key_to_char`)生成,未接入 `ToUnicodeEx` / IME。因此**中文、日文等输入法无法直接输入**,`AltGr`(许多国际布局的 `Ctrl+Alt`)组合键也会被忽略。对美式布局 + 纯英文输入无影响。
2. **全局热键与其它程序冲突**:默认 `F12` 可能已被占用。现在可在设置面板(快捷键 → `toggle_visible`)或 `[keybindings]` 里改绑任意组合键;若改绑后注册仍失败(如组合键也被占用),启动时在 stderr 打印错误,该热键不生效,重启占用的程序或换绑即可。
3. **拖拽选中超出窗口边缘**:未使用 `SetCapture`/`ReleaseCapture`,按住鼠标拖出窗口边缘后选区会冻结;在窗口外松开不会结束选中 / 触发复制。
4. **高 DPI 缩放不精确**:渲染坐标按 96 DPI 的 DIP 计算(设备上下文未按显示器 DPI 重设),仅在 100% 缩放时与物理像素 1:1。在 125% / 150% 等高 DPI 屏幕上,网格行列数与文字实际显示会偏大(行/列数偏多)。
5. **背景图片在非 100% 缩放下裁切有偏差**:`cover` 模式裁剪用的源矩形取自 `GetPixelSize()`(物理像素),而 D2D 源矩形是 DIP,高 DPI 屏幕或非 96 DPI 图片下两者会错位。
6. **`default_screen` 编号依赖枚举顺序**:`default_screen = N` 按 `EnumDisplayMonitors` 的枚举顺序取屏幕,该顺序 Windows 未定义,可能与系统设置里的"屏幕 N"编号不一致。
7. **显示器热插拔**:使用中的显示器被拔出后,缓存的显示器句柄失效,回退到硬编码 `(0,0,1920,1080)`,窗口可能出现在错误位置;重新插回 / 重启后恢复。
8. **Windows Terminal 导入"全有或全无"**:settings.json 中只要**任一** scheme/profile 缺 `name` 或颜色值非法,整个导入会返回 `None`,字体/透明度兜底也随之失效。
9. **透明度 >100 静默钳制**:`background.opacity` 在 101–255 之间时不会报错,alpha 会被钳到 1.0(完全不透明);但**超过 255**(如 300)会导致整个 `ConfigFile` 反序列化失败,`config.toml` 里的其它配置一并回退到默认值(启动时 stderr 会打印 `config.toml field error`)。
10. **光标为实心方块**:块状光标直接覆盖在字形上,而非反色显示(未使用 `cursor_text` 做反色)。
11. **宽字符(CJK)选区边缘**:选区边界落在宽字符与其占位格之间时,占位格只有半格被高亮(纯视觉子像素级瑕疵)。
12. **标签标题短暂回退**:shell 用 OSC 清空标题后,到下一次标题轮询(500ms 节流)之前,标签栏会短暂显示进程名。
13. **最小化瞬间网格退化**:已修复——`WM_SIZE` 收到 0×0 尺寸(最小化)时会跳过重排,不再把网格与 PTY resize 到 1×1(见 `commit 34b5a0e`);恢复时按实际尺寸正常重排。
14. **动画中途切换会"瞬移"**:在展开 / 收起动画进行中再次按 F12,窗口会跳到另一端重新开始动画(不崩溃,但视觉突兀)。
15. **新建标签页时同步读 cwd**:`Ctrl+Shift+T` 会同步读取前台子进程的工作目录,极端情况下可能造成瞬时卡顿;读取失败则回退到 `starting_directory`。

### 需要手动验证的项目

自动化冒烟测试已覆盖:无启动崩溃、进程驻留、`WM_CLOSE` 干净退出、全部单元/集成测试绿。以下交互项**需在真实桌面手动验证**(当前 CI/无头环境无法执行):交互式程序(vim / pwsh)下的按键与渲染、真彩色输出、拖选复制、透明度与背景图片的实际视觉、多显示器下的焦点与 F12、高 DPI 缩放观感。

---

## 开发者

- 构建/测试:**`.\build.ps1 test`**(全部非忽略测试)、`.\build.ps1 test '--' '--ignored'`(ConPTY / cwd 集成测试)、`.\build.ps1 check`。
- 项目结构:`src/config`(配置与 WT 导入)、`src/terminal`(ConPTY + 模拟 + 渲染)、`src/window`(窗口 / 下拉 / 焦点 / 热键)、`src/input`(按键与鼠标)、`src/tabs`(标签管理器 / 矩阵 / 标签栏)。
