//! The application's main window: a frameless, topmost, per-monitor-V2 DPI
//! aware Win32 window plus its message loop.
//!
//! Task 5 builds the window shell that later tasks attach to: the renderer
//! (Task 7) replaces the flat black `WM_PAINT` fill, and the dropdown / tab
//! behavior drives this window.

pub mod clipboard;
pub mod drop_down;
pub mod file_dialog;
pub mod focus;
pub mod hotkey;
pub mod ime;
pub mod wndproc;

use std::io;
use std::sync::mpsc;
use std::time::Instant;

use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetClientRect, GetForegroundWindow, GetMessageW, IDC_ARROW,
    LoadCursorW, RegisterClassW, SetTimer, SetWindowLongPtrW, TranslateMessage,
    EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT, GWLP_USERDATA, MSG, WNDCLASS_STYLES, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::PCWSTR;

use self::drop_down::DropDown;
use crate::config::model::Config;
use crate::input::keymap::Combo;
use crate::input::Keymap;
use crate::input::mouse::MouseState;
use crate::settings::SettingsPanel;
use crate::tabs::bar::{layout_rects, tab_cells};
use crate::tabs::manager::{TabId, TabManager};
use crate::terminal::font::{FontEngine, TextMetrics};
use crate::terminal::pty::PtyEvent;
use crate::terminal::renderer::Renderer;

/// Window class name for the application's single top-level window.
const CLASS_NAME: &str = "YanTerminalWindow";

/// The application's frameless topmost window and message loop.
pub struct App {
    /// Handle to the top-level window (created in [`App::new`]).
    hwnd: HWND,
    /// Message-loop guard; `WM_DESTROY` clears it to exit [`App::run`].
    running: bool,
    /// Client-area width in physical pixels, refreshed on `WM_SIZE`.
    pub(crate) client_width: i32,
    /// Client-area height in physical pixels, refreshed on `WM_SIZE`.
    pub(crate) client_height: i32,
    /// Direct2D/DirectComposition renderer (created in [`App::new`]).
    renderer: Option<Renderer>,
    /// Tab manager owning every tab's pane + PTY and the pid→tab routing
    /// (Task 15). Replaces the single-pane/single-PTY fields of earlier tasks.
    manager: TabManager,
    /// Receiver side of the PTY reader-thread channel, drained on every
    /// `WM_APP_PTY_DATA` / `WM_APP_PTY_EXITED` wake-up.
    pty_rx: mpsc::Receiver<PtyEvent>,
    /// Drop-down dock / slide-animation state (Task 12). A plain value: it
    /// holds no Win32 handles, so it moves with the `App` freely.
    dropdown: DropDown,
    /// The single source of truth for every setting (replaces the scattered
    /// behavior/display/font_cfg/theme fields).
    config: Config,
    /// The live keymap, rebuilt when settings are saved.
    keymap: Keymap,
    /// The live global hotkey combo.
    hotkey_combo: Combo,
    /// The `open_settings` combo (default Ctrl+,), registered as a hotkey only
    /// while the window has focus (see [`App::sync_settings_hotkey`]). Kept
    /// separate from `hotkey_combo` because its lifetime is focus-gated.
    settings_combo: Combo,
    /// The settings panel state machine; opened via `AppAction::OpenSettings`
    /// (Ctrl+,) and painted by `Renderer::draw_settings` (Task 7).
    settings: SettingsPanel,
    /// The drop-down's non-full-height ratio, restored when `ToggleFullHeight`
    /// switches back off.
    base_height_ratio: f32,
    /// The tab being drag-reordered in the tab bar (set on `WM_LBUTTONDOWN`
    /// over a tab cell, cleared on `WM_LBUTTONUP`).
    tab_drag: Option<TabId>,
    /// Mouse drag state for text selection (Task 14).
    mouse: MouseState,
    /// Win32 IME composition state (see [`ime`]). `None` before the first
    /// composition; the wndproc tracks it across WM_IME_* messages.
    ime: ime::Ime,
    /// True while a native file dialog is open (`App::pick_setting_file`). The
    /// dialog is modal and pumps messages, so the focus-lost auto-hide must not
    /// collapse the terminal behind it (the dialog owns foreground focus).
    file_dialog_open: bool,
}

impl App {
    /// Set per-monitor-V2 DPI awareness, register the window class, and create
    /// the frameless topmost window sized to ~45% of the primary work area.
    pub fn new(config: &Config) -> io::Result<App> {
        // Must be called before any window handle exists. Failure is ignored:
        // the context may already be set (e.g. via an app manifest), in which
        // case the OS returns ERROR_ACCESS_DENIED.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        // The config is not consumed yet; trace it so later tasks have a hook.
        log::debug!("App::new theme background: {:?}", config.theme.background);

        let hinstance = HINSTANCE(unsafe { GetModuleHandleW(None) }.map_err(to_io)?.0);

        // Register the window class. hbrBackground stays null: the client area
        // is drawn by the DirectComposition swap chain, never by GDI. The class
        // is intentionally NOT CS_IME: for a plain class the system runs the
        // default IME window, so composition and candidate selection work out
        // of the box (verified against a CS_IME build where the IME went dead)
        // and committed text reaches the app as WM_CHAR (TSF IMEs) or
        // WM_IME_CHAR (legacy IMM). The wndproc still handles WM_IME_* when an
        // IMM IME delivers them, and VK_PROCESSKEY still routes to DefWindowProc.
        let class_name = to_wide(CLASS_NAME);
        let wndclass = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(wndproc::wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Default::default(),
            // A NULL class cursor leaves the mouse pointer stuck on whatever
            // was showing when it entered the window (a busy IDC_WAIT from app
            // startup, since the wndproc never handles WM_SETCURSOR). Give the
            // class an arrow so DefWindowProc's default WM_SETCURSOR shows the
            // normal pointer over the terminal (#65).
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
        };
        if unsafe { RegisterClassW(&wndclass) } == 0 {
            return Err(io::Error::last_os_error());
        }

        // Initial geometry: the drop-down's fully-expanded rectangle on the
        // launch monitor's work area (full width for Top/Bottom docks at ~45%
        // height, full height for Left/Right docks at ~45% width). The window
        // is created visible at this target; the WM_TIMER slide (8 ms)
        // animates it in from the dock edge. Task 13 selects the monitor by
        // the same rule WM_HOTKEY uses: the mouse's screen when
        // follow_mouse_screen, else the configured default_screen. All of
        // these Win32 calls work before any window exists.
        let mut dropdown = DropDown::new(config.window_dock);
        let start_id = if config.display.follow_mouse_screen {
            hotkey::mouse_monitor_id()
        } else {
            hotkey::monitor_by_index(config.display.default_screen)
        };
        let wa = hotkey::monitor_work_area(start_id);
        let (x, y, width, height) = dropdown.target_rect(wa);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(to_io)?;

        // Drop-down slide timer: 8 ms ticks drive the in/out animation
        // (WM_TIMER below). The message loop blocks on GetMessageW when idle,
        // so the animation must run on the timer, not on loop-iteration work.
        unsafe {
            let _ = SetTimer(Some(hwnd), 1, 8, None);
        }

        // Terminal / tab-manager wiring. The renderer needs the window handle
        // (it owns the swap chain); the tab manager needs the renderer's font
        // metrics — via [`App::relayout`] — plus the PTY channel it clones into
        // every tab's reader thread. Everything is created before the `App`
        // struct so construction can fail cleanly with `?`.
        let font = FontEngine::new(&config.font)?;
        let renderer = Renderer::new(hwnd, &font, &config.tab_font, &config.theme, &config.background)?;
        let (pty_tx, pty_rx) = mpsc::channel();
        let manager = TabManager::new(config, hwnd, pty_tx)?;

        let base_height_ratio = dropdown.height_ratio;
        // `full_height` starts the window at the whole docked work-area
        // dimension instead of the 45% default. `base_height_ratio` keeps the
        // 45% so Ctrl+Shift+F can toggle back to it later.
        if config.full_height {
            dropdown.height_ratio = 1.0;
        }
        let mut app = App {
            hwnd,
            running: true,
            client_width: 0,
            client_height: 0,
            renderer: Some(renderer),
            manager,
            pty_rx,
            dropdown,
            config: config.clone(),
            keymap: Keymap::from_named(&config.keybindings).unwrap_or_else(|_| Keymap::default()),
            base_height_ratio,
            tab_drag: None,
            mouse: MouseState::default(),
            hotkey_combo: hotkey_combo_from(config),
            settings_combo: settings_combo_from(config),
            settings: SettingsPanel::new(),
            ime: ime::Ime::new(),
            file_dialog_open: false,
        };

        // The synchronous WM_SIZE sent during CreateWindowExW arrives before
        // GWLP_USERDATA is set, so record the client size directly here.
        let mut cr = RECT::default();
        unsafe { GetClientRect(hwnd, &mut cr).map_err(to_io)? };
        app.client_width = cr.right - cr.left;
        app.client_height = cr.bottom - cr.top;

        // Size the first tab's grid to the terminal area (client minus the tab
        // bar), resize the swap chain to the full client, and push the first
        // frame. DirectComposition does not auto-invalidate, so the explicit
        // render here is what makes the text visible before any WM_PAINT
        // arrives. The pane starts empty; the shell's prompt arrives
        // asynchronously via WM_APP_PTY_DATA → on_data (the loop wired in the
        // wndproc below).
        app.relayout();
        let (tab_rect, terminal_rect) = app.terminal_layout();
        let cells = app.terminal_cells();
        // One frame carries both the terminal text and the tab bar, exactly as
        // WM_PAINT does (begin_frame / render_terminal / draw_tab_bar /
        // end_frame). The pane starts empty; the shell's prompt arrives
        // asynchronously via WM_APP_PTY_DATA → on_data.
        if let Some(renderer) = app.renderer.as_mut() {
            let _ = renderer.begin_frame();
            if let Some(pane) = app.manager.active_pane() {
                let _ = renderer.render_terminal(pane.content(), cells, terminal_rect);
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
            let _ = renderer.end_frame();
        }

        // WndProc -> App wiring. The pointer registered here stays valid for
        // the synchronous WM_PAINT forced below; `run()` re-registers the live
        // pointer to the `App` on the caller's stack before dispatching any
        // queued message.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut app as *mut App as isize);
            let _ = InvalidateRect(Some(hwnd), None, true);
            let _ = UpdateWindow(hwnd);
        }

        Ok(app)
    }

    /// Enter the message loop until the window is destroyed (`WM_DESTROY`).
    pub fn run(&mut self) {
        // Point the wndproc at this exact stack frame for the whole loop.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, self as *mut App as isize);
        }
        // Make the main hwnd reachable from the WinEvent hook, which runs on a
        // system thread with no user-data parameter.
        hotkey::set_hook_hwnd(self.hwnd);
        // Register the global hotkey combo. Failure (e.g. the combo already
        // owned by another app) is non-fatal: log and continue, the user can
        // rebind.
        if let Err(e) = hotkey::register_hotkey(self.hwnd, hotkey::HOTKEY_ID, &self.hotkey_combo) {
            log::error!("failed to register global hotkey {}: {e}", self.hotkey_combo.format());
        }
        // Register the settings shortcut if this window starts with focus
        // (WM_SETFOCUS / WM_KILLFOCUS keep it in sync afterwards).
        self.sync_settings_hotkey();
        // Listen for foreground changes so the drop-down auto-retracts when
        // focus moves to another window on the same monitor (or anywhere, for
        // Global scope). WINEVENT_OUTOFCONTEXT runs the callback on a system
        // thread; the retract decision is made in the wndproc on this thread.
        let fg_hook = if self.config.behavior.auto_hide_on_focus_lost {
            unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(hotkey::fg_hook),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            }
        } else {
            HWINEVENTHOOK::default()
        };
        if self.config.behavior.auto_hide_on_focus_lost && fg_hook.0.is_null() {
            log::error!("SetWinEventHook failed: focus-lost auto-retract disabled");
        }
        // Restart the launch slide: App::new's renderer/PTY setup consumed a
        // chunk of anim_ms, so without this the drop-down would start its
        // first animation mid-way.
        self.dropdown.anim_start = Instant::now();
        let mut msg = MSG::default();
        while self.running {
            let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            // 0: WM_QUIT posted; -1: error. Either way the loop ends.
            if result.0 == 0 || result.0 == -1 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // Tear down the WinEvent hook. The hotkey is already released by the
        // WM_DESTROY handler inside the loop.
        if !fg_hook.0.is_null() {
            unsafe {
                let _ = UnhookWinEvent(fg_hook);
            }
        }
    }

    /// The native window handle.
    ///
    /// Part of the Task 5 interface contract; consumed by later tasks (renderer,
    /// dropdown), so the `dead_code` lint is suppressed until then.
    #[allow(dead_code)]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Zoom the font by `step` points (clamped to 6..32), rebuilding the font
    /// engine and relaying out when the size actually changes.
    ///
    /// Shared with Task 15's Ctrl+= / Ctrl+- app actions. Mouse wheel zoom
    /// (Ctrl+wheel, Task 14) calls [`Self::zoom_in`] / [`Self::zoom_out`].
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
        // Recompute the grid from the (now smaller/larger) cell metrics and
        // resize the swap chain + active pane + active PTY.
        self.relayout();
    }

    /// Zoom in one point (Ctrl+wheel up / Task 15 Ctrl+=).
    pub fn zoom_in(&mut self) {
        self.zoom(1.0);
    }

    /// Zoom out one point (Ctrl+wheel down / Task 15 Ctrl+-).
    pub fn zoom_out(&mut self) {
        self.zoom(-1.0);
    }

    /// The tab bar's measured text line height — the thickness driver for the
    /// bar (each Top/Bottom row is `tab_line_h` tall; each Left/Right column's
    /// cell is that tall too). Independent of the terminal font: only the tab
    /// font (and thus [`crate::terminal::renderer::Renderer::tab_metrics`])
    /// moves it. Falls back to the reference constant before the renderer
    /// exists.
    fn tab_line_height(&self) -> f32 {
        self.renderer
            .as_ref()
            .map(|r| r.tab_metrics().cell_height)
            .unwrap_or(crate::tabs::bar::REF_TAB_LINE_H)
    }

    /// Recompute the terminal grid size from the current client area, resize
    /// the swap chain / active pane / active PTY to match, and repaint.
    fn relayout(&mut self) {
        let tab_line_h = self.tab_line_height();
        self.manager
            .update_matrix_fixed(self.client_width as f32, self.client_height as f32, tab_line_h);
        let (cols, rows) = self.terminal_cells();
        if let Some(renderer) = self.renderer.as_mut() {
            let _ = renderer.resize(
                self.client_width as f32,
                self.client_height as f32,
                (cols, rows),
            );
        }
        // During a drop-down slide the WM_SIZE that drives relayout is the
        // window at a transient height, down to a single row. Resizing the
        // ConPTY to those snapshots makes a TUI shell full-redraw on each one
        // and erase the visible history; the emulation grid still follows the
        // window (its resize preserves content), but the shell's size is held
        // until the slide lands, then synced once at the final size.
        let resize_pty = !self.dropdown.animating(Instant::now());
        self.manager.set_cells(cols, rows, resize_pty);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    /// The tab-bar and terminal rectangles `(tab, terminal)` for the current
    /// client size, given the manager's dock and matrix dims.
    fn terminal_layout(&self) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
        layout_rects(
            self.manager.matrix.dock,
            self.manager.matrix.dims(),
            self.client_width as f32,
            self.client_height as f32,
            self.tab_line_height(),
        )
    }

    /// The terminal grid `(cols, rows)` that fits the current client size
    /// minus the tab bar.
    fn terminal_cells(&self) -> (usize, usize) {
        let metrics = self.renderer.as_ref().map(|r| r.metrics());
        let (_, terminal_rect) = self.terminal_layout();
        match metrics {
            Some(m) => grid_cells(terminal_rect.2 as i32, terminal_rect.3 as i32, &m),
            None => (80, 24),
        }
    }

    /// The grid the drop-down will have once its slide settles — the target
    /// rectangle of the docked window, laid out and measured the same way
    /// [`Self::terminal_cells`] measures the current client size.
    ///
    /// Used when a tab must be spawned mid-slide (F12 expand with zero tabs,
    /// #67): `manager.cells` at that moment is the transient, ~1-row grid of
    /// the still-collapsed window, and spawning a shell into a 1-row ConPTY
    /// makes elvish exit immediately. Spawning at the settled size keeps the
    /// new PTY at the final dimensions — the slide's `resize_pty=false` then
    /// holds it there, exactly like an existing tab.
    fn expanded_cells(&self) -> (usize, usize) {
        let wa = hotkey::monitor_work_area(hotkey::window_monitor_id(self.hwnd));
        let (_, _, w, h) = self.dropdown.target_rect(wa);
        let (_, terminal_rect) = layout_rects(
            self.manager.matrix.dock,
            self.manager.matrix.dims(),
            w as f32,
            h as f32,
            self.tab_line_height(),
        );
        match self.renderer.as_ref().map(|r| r.metrics()) {
            Some(m) => grid_cells(terminal_rect.2 as i32, terminal_rect.3 as i32, &m),
            None => (80, 24),
        }
    }

    /// The active terminal cursor's cell rectangle in client DIPs (== physical
    /// pixels under per-monitor-V2 DPI awareness), for positioning the IME's
    /// composition and candidate windows. `None` when the renderer, an active
    /// pane, or the cursor's screen row are unavailable.
    ///
    /// The row uses the same `line + display_offset` mapping the renderer's
    /// `visible_row` applies, so the IME windows track the drawn cursor (and
    /// are clipped like it when scrollback pushes it off the viewport).
    fn ime_cursor_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let metrics = self.renderer.as_ref()?.metrics();
        let (_, terminal_rect) = self.terminal_layout();
        let (rx, ry, _, _) = terminal_rect;
        let content = self.manager.active_pane()?.content();
        let row = content.cursor.point.line.0 as i32 + content.display_offset as i32;
        if row < 0 {
            return None;
        }
        let row = row as usize;
        let (_, rows) = self.terminal_cells();
        if row >= rows {
            return None;
        }
        let col = content.cursor.point.column.0;
        Some((
            rx + col as f32 * metrics.cell_width,
            ry + row as f32 * metrics.cell_height,
            metrics.cell_width,
            metrics.cell_height,
        ))
    }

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

    /// Persist the live [`App::config`] to `config.toml` — the path for
    /// changes made OUTSIDE the settings panel (e.g. the Ctrl+Shift+F
    /// full-height toggle). A write failure is logged; the change stays in
    /// memory either way.
    pub(crate) fn persist_config(&mut self) {
        let path = match crate::config::config_path() {
            Some(p) => p,
            None => {
                log::error!("persist_config: no %APPDATA%");
                return;
            }
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = crate::config::to_toml_string(&self.config);
        if let Err(e) = std::fs::write(&path, text) {
            log::error!("persist config: write config.toml failed: {e}");
        } else {
            log::info!("config persisted to {}", path.display());
        }
    }

    /// Open the native file browser for a settings file field and write the
    /// chosen path back into the working config (#58). `shell.command` filters
    /// to executables; `background.image` to images; any other row is a no-op.
    ///
    /// The dialog is modal (it pumps messages internally), so the
    /// `file_dialog_open` guard keeps the focus-lost auto-hide from collapsing
    /// the terminal behind it.
    pub(crate) fn pick_setting_file(&mut self, row: usize) {
        let kind = match self.settings.fields().get(row).map(|f| f.key.as_str()) {
            Some("background.image") => file_dialog::FileKind::Image,
            Some(_) => file_dialog::FileKind::Executable,
            None => return,
        };
        self.file_dialog_open = true;
        let picked = file_dialog::pick_file(self.hwnd, kind);
        self.file_dialog_open = false;
        if let Some(path) = picked {
            self.settings.set_field_text(row, path);
        }
    }

    /// The settings panel geometry for the current font — the panel scales
    /// with `font.size` so text never overflows its rows (#59).
    fn settings_ui(&self) -> crate::settings::SettingsUi {
        let line_h = self
            .renderer
            .as_ref()
            .map(|r| r.metrics().cell_height)
            .unwrap_or(24.0);
        crate::settings::SettingsUi::from_line_h(line_h)
    }

    /// How many field rows fit between the panel's header and footer at the
    /// current client height (drives scroll/viewport, shared by the wndproc's
    /// open paths and WM_SIZE).
    fn settings_viewport_rows(&self) -> usize {
        let ui = self.settings_ui();
        ((self.client_height as f32 - ui.header_h - ui.footer_h) / ui.row_h)
            .max(1.0) as usize
    }

    /// Register the settings shortcut (default Ctrl+,) as a hotkey while this
    /// window has keyboard focus, unregistering it otherwise.
    ///
    /// The MS Pinyin IME swallows the Ctrl+, combo entirely when Chinese input
    /// is active — no WM_KEYDOWN for the comma ever reaches the app — so the
    /// only way to receive it is a hotkey, which the system resolves before
    /// TranslateMessage/IME. Registering it globally would steal Ctrl+, from
    /// other apps (Edge uses it for its own settings), hence the focus gating:
    /// WM_SETFOCUS / WM_KILLFOCUS call this, as do `run` (startup) and
    /// `apply_config` (a rebind in the settings panel).
    pub(crate) fn sync_settings_hotkey(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }
        if unsafe { GetForegroundWindow() } == self.hwnd {
            self.register_settings_hotkey();
        } else {
            hotkey::unregister_hotkey(self.hwnd, hotkey::SETTINGS_HOTKEY_ID);
        }
    }

    /// Register the settings shortcut as a hotkey, tolerating a
    /// re-registration (ERROR_HOTKEY_ALREADY_REGISTERED) which just means it is
    /// already armed — reachable because `run` arms it on startup and the
    /// initial WM_SETFOCUS fires right after.
    fn register_settings_hotkey(&self) {
        match hotkey::register_hotkey(self.hwnd, hotkey::SETTINGS_HOTKEY_ID, &self.settings_combo)
        {
            Ok(()) => {}
            // ERROR_HOTKEY_ALREADY_REGISTERED (1409): already armed, the
            // desired end state rather than a failure.
            Err(e) if e.raw_os_error() == Some(1409) => {}
            Err(e) => {
                log::warn!("register settings hotkey {} failed: {e}", self.settings_combo.format());
            }
        }
    }

    /// Apply `cfg` as the live configuration: font (rebuild), theme,
    /// background (rebuild the layer), keymap + global hotkey (re-register),
    /// and relayout (tab_max_width may have changed). Restart-only fields
    /// (shell.*, window_dock, scrollback) are written to disk but NOT applied
    /// here — except `tab_dock`, which is geometry-only and applies live.
    fn apply_config(&mut self, cfg: &Config) {
        self.config = cfg.clone();
        if let Some(f) = FontEngine::new(&cfg.font).ok() {
            if let Some(r) = self.renderer.as_mut() {
                r.set_font(&f);
            }
        }
        if let Some(r) = self.renderer.as_mut() {
            // The tab bar has its OWN font, decoupled from the terminal font.
            r.set_tab_font(&cfg.tab_font);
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
        // The settings shortcut may have been rebound; re-sync (re-registers if
        // focused, unregisters if not).
        self.settings_combo = settings_combo_from(cfg);
        // The tab bar dock applies live (geometry-only): updating the matrix
        // dock before relayout recomputes `fixed` and re-splits the client
        // area into tab bar + terminal without touching the shell.
        self.manager.matrix.dock = cfg.tab_dock;
        // Full-height / normal height apply live too. The window animates to
        // the new size on the next WM_TIMER tick (the slide timer always runs),
        // so no anim_start reset is needed. `window_dock` (the drop-down's
        // screen edge) stays restart-only: reshaping which edge the window
        // slides from mid-run is riskier than a height change.
        self.dropdown.height_ratio = if cfg.full_height {
            1.0
        } else {
            self.base_height_ratio
        };
        self.relayout();
    }
}

/// Encode a Rust string as a null-terminated UTF-16 buffer for Win32 calls.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Number of grid cells that fit into a client area of `px_w` x `px_h` pixels,
/// given the font's cell metrics (floored, at least one of each).
///
/// Both quantities are in the same 96-DPI unit the renderer draws with, so a
/// plain division is correct.
pub(crate) fn grid_cells(px_w: i32, px_h: i32, metrics: &TextMetrics) -> (usize, usize) {
    let cols = (px_w.max(0) as f32 / metrics.cell_width).floor().max(1.0) as usize;
    let rows = (px_h.max(0) as f32 / metrics.cell_height).floor().max(1.0) as usize;
    (cols, rows)
}

/// Map a windows-rs error to a `std::io::Error`, extracting the Win32 error
/// code from the low 16 bits of the HRESULT (all APIs used here report
/// `HRESULT_FROM_WIN32`-encoded system errors).
pub(crate) fn to_io(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

/// The `toggle_visible` combo from the config's keybindings (default F12).
fn hotkey_combo_from(config: &Config) -> Combo {
    Combo::parse(config.keybindings.get("toggle_visible").map(String::as_str).unwrap_or("f12"))
        .unwrap_or(Combo { vk: 0x7B, ctrl: false, shift: false, alt: false })
}

/// The `open_settings` combo from the config's keybindings (default Ctrl+,).
fn settings_combo_from(config: &Config) -> Combo {
    Combo::parse(config.keybindings.get("open_settings").map(String::as_str).unwrap_or("ctrl+,"))
        .unwrap_or(Combo { vk: 0xBC, ctrl: true, shift: false, alt: false })
}
