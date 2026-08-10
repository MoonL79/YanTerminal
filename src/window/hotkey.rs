//! Global F12 hotkey and multi-monitor helpers.
//!
//! Task 13: turns F12 into a true global hotkey (delivered to the app even
//! while the window is hidden) and adds the per-monitor plumbing the
//! drop-down needs to expand on the mouse's screen (`follow_mouse_screen`) or
//! a configured default screen (`default_screen`).
//!
//! # Monitor ids
//!
//! Monitors are identified by an opaque `u32` id assigned by the thread-local
//! cache in insertion order (id = insertion index). Every id the drop-down
//! logic consumes comes from [`get_or_insert`], so [`monitor_work_area`] and
//! [`set_window_to_monitor`] can resolve it back to an `HMONITOR`. The cache
//! is `thread_local!` because every consumer (`App::new`, `App::run`,
//! `wndproc`) runs on the UI thread.
//!
//! `default_screen` is an index into `EnumDisplayMonitors` enumeration order
//! (see [`monitor_by_index`]); when `follow_mouse_screen` is true it is
//! ignored, per the user spec.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HDC, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Accessibility::HWINEVENTHOOK;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, PostMessageW, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
};

use super::to_io;
use crate::input::keymap::Combo;
use crate::terminal::pty::WM_APP_FG_CHANGED;

/// Identifier for the F12 global hotkey.
///
/// Hotkey ids and timer ids are separate namespaces, so this can share the
/// value `1` with the 8 ms drop-down slide timer without conflict.
pub const HOTKEY_ID: i32 = 1;

/// Identifier for the settings shortcut (default Ctrl+,).
///
/// Unlike [`HOTKEY_ID`] this is registered only while the window has keyboard
/// focus (see `App::sync_settings_hotkey`): the MS Pinyin IME swallows the
/// Ctrl+, WM_KEYDOWN entirely, so the only way to receive it is a hotkey —
/// but a *global* registration would steal the combo from other apps.
pub const SETTINGS_HOTKEY_ID: i32 = 2;

/// [`MONITOR_CACHE`]'s contents.
#[derive(Default)]
struct MonitorCache {
    /// `HMONITOR` raw pointer (`mon.0` as `isize`) → monitor id.
    ids: HashMap<isize, u32>,
    /// Monitor id → `HMONITOR` (id is the insertion index).
    handles: Vec<HMONITOR>,
}

// Per-thread cache mapping `HMONITOR` → opaque id and id → `HMONITOR`.
// Keyed on the raw pointer (`HMONITOR.0`) because windows-rs handle types do
// not implement `Hash` (and truncating the pointer to `u32` would be unsound
// on 64-bit).
thread_local! {
    static MONITOR_CACHE: RefCell<MonitorCache> = RefCell::new(MonitorCache::default());
}

/// The monitor id for `monitor`, assigning a fresh one if this is the first
/// time the cache has seen the handle.
fn get_or_insert(monitor: HMONITOR) -> u32 {
    MONITOR_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(&id) = cache.ids.get(&(monitor.0 as isize)) {
            return id;
        }
        let id = cache.handles.len() as u32;
        cache.handles.push(monitor);
        cache.ids.insert(monitor.0 as isize, id);
        id
    })
}

/// Resolve a monitor id back to its `HMONITOR`.
fn lookup(id: u32) -> Option<HMONITOR> {
    MONITOR_CACHE.with(|cache| cache.borrow().handles.get(id as usize).copied())
}

/// The id of the monitor the window is currently on (the nearest one).
pub fn window_monitor_id(hwnd: HWND) -> u32 {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    get_or_insert(monitor)
}

/// The id of the monitor the mouse cursor is currently on.
///
/// Falls back to [`monitor_by_index`]`(0)` if `GetCursorPos` fails (rare).
pub fn mouse_monitor_id() -> u32 {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        get_or_insert(monitor)
    } else {
        log::warn!("GetCursorPos failed; falling back to default monitor");
        monitor_by_index(0)
    }
}

/// The id of the `i`-th monitor in `EnumDisplayMonitors` enumeration order,
/// clamped to the last monitor.
///
/// This is what `default_screen` selects when `follow_mouse_screen` is false.
pub fn monitor_by_index(i: u8) -> u32 {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut handles as *mut Vec<HMONITOR> as isize),
        )
    };
    if !ok.as_bool() || handles.is_empty() {
        log::error!("EnumDisplayMonitors found no monitors; using id 0");
        return 0;
    }
    let idx = (i as usize).min(handles.len() - 1);
    get_or_insert(handles[idx])
}

/// `EnumDisplayMonitors` callback collecting every monitor handle in order.
unsafe extern "system" fn enum_monitor_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let handles = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
    handles.push(monitor);
    BOOL(1) // TRUE — keep enumerating.
}

/// The monitor's work area `(left, top, width, height)` — the area excluding
/// taskbars / docked toolbars.
pub fn monitor_work_area(id: u32) -> (i32, i32, i32, i32) {
    let Some(monitor) = lookup(id) else {
        log::error!("monitor_work_area: no cached monitor for id {id}");
        return (0, 0, 1920, 1080);
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT::default(),
        rcWork: RECT::default(),
        dwFlags: 0,
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        log::error!("monitor_work_area: GetMonitorInfoW failed for id {id}");
        return (0, 0, 1920, 1080);
    }
    (
        info.rcWork.left,
        info.rcWork.top,
        info.rcWork.right - info.rcWork.left,
        info.rcWork.bottom - info.rcWork.top,
    )
}

/// Move `hwnd` to the work-area origin of monitor `id`, keeping its current
/// size. The drop-down's WM_TIMER slide then animates within that monitor;
/// pre-placing at the expanded target would flash, so this deliberately does
/// not.
pub fn set_window_to_monitor(hwnd: HWND, id: u32) {
    let Some(monitor) = lookup(id) else {
        log::error!("set_window_to_monitor: no cached monitor for id {id}");
        return;
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT::default(),
        rcWork: RECT::default(),
        dwFlags: 0,
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        log::error!("set_window_to_monitor: GetMonitorInfoW failed for id {id}");
        return;
    }
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rc) }.is_err() {
        return;
    }
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            info.rcWork.left,
            info.rcWork.top,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// Register `combo` as a global hotkey delivered to `hwnd`, which works even
/// when the window is hidden. On failure (e.g. the key is already owned by
/// another app) the caller logs and continues — the user can rebind.
pub fn register_hotkey(hwnd: HWND, id: i32, combo: &Combo) -> io::Result<()> {
    let mods = HOT_KEY_MODIFIERS(MOD_NOREPEAT.0 | combo.modifiers());
    unsafe {
        RegisterHotKey(Some(hwnd), id, mods, combo.vk as u32).map_err(to_io)?;
    }
    Ok(())
}

/// Unregister a global hotkey. A no-op if it was never registered.
pub fn unregister_hotkey(hwnd: HWND, id: i32) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
}

/// HWND the WinEvent foreground hook posts `WM_APP_FG_CHANGED` to.
///
/// `WINEVENT_OUTOFCONTEXT` callbacks run on a system thread with no user-data
/// parameter, so the target hwnd is stashed here as a raw isize (the same
/// pointer↔isize idiom as `GWLP_USERDATA`). Set once at the top of `App::run`.
static HOOK_HWND: AtomicIsize = AtomicIsize::new(0);

/// Foreground-window event callback. Runs on a system thread, so it must not
/// touch the UI thread's monitor cache — it only posts a wake-up message and
/// lets the UI thread make the retract decision.
pub(crate) unsafe extern "system" fn fg_hook(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    let target = HOOK_HWND.load(Ordering::Relaxed);
    if target != 0 {
        let _ =
            unsafe { PostMessageW(Some(HWND(target as *mut core::ffi::c_void)), WM_APP_FG_CHANGED, WPARAM(0), LPARAM(0)) };
    }
}

/// Point the foreground hook at the main window. Called once from `App::run`.
pub(crate) fn set_hook_hwnd(hwnd: HWND) {
    HOOK_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
}
