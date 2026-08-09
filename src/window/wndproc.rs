//! Window procedure for the application's single top-level window.
//!
//! The [`App`] instance is reached through `GWLP_USERDATA`, which
//! [`super::App::new`] registers right after window creation and which
//! [`super::App::run`] re-registers at the start of the message loop. Messages
//! sent synchronously during `CreateWindowExW` (before the user data is set)
//! fall through to [`DefWindowProcW`].

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowLongPtrW, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER, GWLP_USERDATA,
    WM_DESTROY, WM_DPICHANGED, WM_PAINT, WM_SIZE,
};

use super::{grid_cells, App};
use crate::terminal::pty::{WM_APP_FG_CHANGED, WM_APP_PTY_DATA, WM_APP_PTY_EXITED};

/// The window procedure: forwards messages to the [`App`] via `GWLP_USERDATA`.
pub unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if app_ptr != 0 {
            let app = &mut *(app_ptr as *mut App);
            match msg {
                // The user (or the system) closed the window: exit the loop.
                WM_DESTROY => {
                    app.running = false;
                    return LRESULT(0);
                }
                // Record the client size (low word = width, high word = height)
                // and resize the swap chain. DirectComposition does not
                // auto-invalidate, so force a repaint to push the new frame.
                WM_SIZE => {
                    let size = lparam.0 as u32;
                    app.client_width = (size & 0xFFFF) as i32;
                    app.client_height = ((size >> 16) & 0xFFFF) as i32;
                    if let Some(renderer) = app.renderer.as_mut() {
                        let metrics = renderer.metrics();
                        let cells = grid_cells(app.client_width, app.client_height, &metrics);
                        let _ = renderer.resize(app.client_width as f32, app.client_height as f32, cells);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // Per-monitor V2: lParam holds a pointer to the suggested RECT.
                WM_DPICHANGED => {
                    let rect = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    return LRESULT(0);
                }
                // Validate the client area (the swap chain owns the pixels),
                // then re-render the pane into the DirectComposition surface.
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if !hdc.is_invalid() {
                        let _ = EndPaint(hwnd, &ps);
                    }
                    if let (Some(renderer), Some(pane)) = (app.renderer.as_mut(), app.pane.as_ref())
                    {
                        let metrics = renderer.metrics();
                        let cells = grid_cells(app.client_width, app.client_height, &metrics);
                        // RenderableContent is consumed by value (its display
                        // iterator is not Clone), so build it fresh from the pane.
                        let _ = renderer.render(pane.content(), cells);
                    }
                    return LRESULT(0);
                }
                // PTY reader-thread wake-ups: no-op placeholders (Task 15).
                WM_APP_PTY_DATA | WM_APP_PTY_EXITED | WM_APP_FG_CHANGED => return LRESULT(0),
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
