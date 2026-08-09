//! The application's main window: a frameless, topmost, per-monitor-V2 DPI
//! aware Win32 window plus its message loop.
//!
//! Task 5 builds the window shell that later tasks attach to: the renderer
//! (Task 7) replaces the flat black `WM_PAINT` fill, and the dropdown / tab
//! behavior drives this window.

pub mod clipboard;
pub mod drop_down;
pub mod focus;
pub mod hotkey;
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
    CreateWindowExW, DispatchMessageW, GetClientRect, GetMessageW, RegisterClassW, SetTimer,
    SetWindowLongPtrW, TranslateMessage, EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT,
    GWLP_USERDATA, MSG, WNDCLASS_STYLES, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::PCWSTR;

use self::drop_down::DropDown;
use crate::config::model::{Behavior, Config, Display, Font};
use crate::input::mouse::MouseState;
use crate::terminal::emulation::TerminalPane;
use crate::terminal::font::{FontEngine, TextMetrics};
use crate::terminal::pty::{Pty, PtyEvent};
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
    /// Terminal emulation pane driving the renderer.
    pane: Option<TerminalPane>,
    /// ConPTY child running the configured shell (spawned in [`App::new`]).
    ///
    /// `WM_KEYDOWN` writes mapped bytes into it; `WM_APP_PTY_DATA` reads its
    /// output back through `pty_rx` and into `pane`.
    pty: Option<Pty>,
    /// Receiver side of the PTY reader-thread channel, drained on every
    /// `WM_APP_PTY_DATA` wake-up.
    pty_rx: Option<mpsc::Receiver<PtyEvent>>,
    /// Drop-down dock / slide-animation state (Task 12). A plain value: it
    /// holds no Win32 handles, so it moves with the `App` freely.
    dropdown: DropDown,
    /// Focus-lost behavior (Task 13): whether to auto-retract and the scope.
    behavior: Behavior,
    /// Display / monitor selection (Task 13): follow-mouse vs default screen.
    display: Display,
    /// The live font config; `font.size` is mutated by zoom (Ctrl+wheel).
    font_cfg: Font,
    /// Mouse drag state for text selection (Task 14).
    mouse: MouseState,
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
        // is drawn by the DirectComposition swap chain, never by GDI.
        let class_name = to_wide(CLASS_NAME);
        let wndclass = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(wndproc::wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Default::default(),
            hCursor: Default::default(),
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
        let dropdown = DropDown::new(config.tab_dock);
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

        let mut app = App {
            hwnd,
            running: true,
            client_width: 0,
            client_height: 0,
            renderer: None,
            pane: None,
            pty: None,
            pty_rx: None,
            dropdown,
            behavior: config.behavior.clone(),
            display: config.display.clone(),
            font_cfg: config.font.clone(),
            mouse: MouseState::default(),
        };

        // The synchronous WM_SIZE sent during CreateWindowExW arrives before
        // GWLP_USERDATA is set, so record the client size directly here.
        let mut cr = RECT::default();
        unsafe { GetClientRect(hwnd, &mut cr).map_err(to_io)? };
        app.client_width = cr.right - cr.left;
        app.client_height = cr.bottom - cr.top;

        // Build the renderer, spawn the configured shell inside a ConPTY, and
        // push the first frame.
        //
        // DirectComposition does not auto-invalidate, so the explicit render
        // here is what makes the text visible before any WM_PAINT arrives.
        // The pane starts empty; the shell's prompt arrives asynchronously via
        // WM_APP_PTY_DATA → feed → take_pty_writes → write (the loop wired in
        // the wndproc below).
        let font = FontEngine::new(&config.font)?;
        let mut renderer = Renderer::new(hwnd, &font, &config.theme, &config.background)?;
        let cells = grid_cells(app.client_width, app.client_height, &font.metrics);
        let (pty_tx, pty_rx) = mpsc::channel();
        let pty = Pty::spawn(
            &config.shell.command,
            &config.shell.args,
            config.shell.starting_directory.as_deref(),
            cells.0 as u16,
            cells.1 as u16,
            pty_tx,
            hwnd,
        )?;
        let pane = TerminalPane::new(cells.0, cells.1, config.scrollback);
        // RenderableContent is consumed by value (its display iterator is not
        // Clone), so build it fresh from the pane each frame.
        renderer.render(pane.content(), cells)?;
        app.renderer = Some(renderer);
        app.pane = Some(pane);
        app.pty = Some(pty);
        app.pty_rx = Some(pty_rx);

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
        // Register the global F12 hotkey. Failure (e.g. F12 already owned by
        // another app) is non-fatal: log and continue, the user can rebind.
        if let Err(e) = hotkey::register_hotkey(self.hwnd, hotkey::HOTKEY_ID) {
            log::error!("failed to register F12 global hotkey: {e}");
        }
        // Listen for foreground changes so the drop-down auto-retracts when
        // focus moves to another window on the same monitor (or anywhere, for
        // Global scope). WINEVENT_OUTOFCONTEXT runs the callback on a system
        // thread; the retract decision is made in the wndproc on this thread.
        let fg_hook = if self.behavior.auto_hide_on_focus_lost {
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
        if self.behavior.auto_hide_on_focus_lost && fg_hook.0.is_null() {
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
    /// engine, renderer, grid and ConPTY size when the size actually changes.
    ///
    /// Shared with Task 15's Ctrl+= / Ctrl+- app actions. Mouse wheel zoom
    /// (Ctrl+wheel, Task 14) calls [`Self::zoom_in`] / [`Self::zoom_out`].
    fn zoom(&mut self, step: f32) {
        let old = self.font_cfg.size;
        self.font_cfg.size = (old + step).clamp(6.0, 32.0);
        if self.font_cfg.size == old {
            return;
        }
        let Some(font) = FontEngine::new(&self.font_cfg).ok() else { return };
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_font(&font);
            let metrics = renderer.metrics();
            let cells = grid_cells(self.client_width, self.client_height, &metrics);
            let _ = renderer.resize(self.client_width as f32, self.client_height as f32, cells);
            if let Some(pane) = self.pane.as_mut() {
                pane.resize(cells.0, cells.1);
            }
            if let Some(pty) = self.pty.as_ref() {
                let _ = pty.resize(cells.0 as u16, cells.1 as u16);
            }
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, true);
            }
        }
    }

    /// Zoom in one point (Ctrl+wheel up / Task 15 Ctrl+=).
    pub fn zoom_in(&mut self) {
        self.zoom(1.0);
    }

    /// Zoom out one point (Ctrl+wheel down / Task 15 Ctrl+-).
    pub fn zoom_out(&mut self) {
        self.zoom(-1.0);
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
