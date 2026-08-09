//! Window procedure for the application's single top-level window.
//!
//! The [`App`] instance is reached through `GWLP_USERDATA`, which
//! [`super::App::new`] registers right after window creation and which
//! [`super::App::run`] re-registers at the start of the message loop. Messages
//! sent synchronously during `CreateWindowExW` (before the user data is set)
//! fall through to [`DefWindowProcW`].

use std::sync::mpsc::TryRecvError;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetForegroundWindow, GetWindowLongPtrW, KillTimer, SetWindowPos,
    SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, GWLP_USERDATA, WM_CHAR,
    WM_DESTROY, WM_DPICHANGED, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SIZE, WM_TIMER,
};

use super::clipboard::{copy_to_clipboard, paste_from_clipboard};
use super::{grid_cells, App};
use crate::input::{map_key, KeyAction};
use crate::terminal::pty::{PtyEvent, WM_APP_FG_CHANGED, WM_APP_PTY_DATA, WM_APP_PTY_EXITED};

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
                    // Stop the drop-down slide timer and release the global
                    // F12 hotkey before tearing down.
                    let _ = KillTimer(Some(hwnd), 1);
                    super::hotkey::unregister_hotkey(hwnd, super::hotkey::HOTKEY_ID);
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
                        // Keep the emulation pane and the ConPTY in step with
                        // the window (Task 7 left the pane at 80x24).
                        if let Some(pane) = app.pane.as_mut() {
                            pane.resize(cells.0, cells.1);
                        }
                        if let Some(pty) = app.pty.as_ref() {
                            let _ = pty.resize(cells.0 as u16, cells.1 as u16);
                        }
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
                // 8 ms drop-down slide tick (timer ID 1, set in App::new).
                // Interpolate the window rectangle within the work area of the
                // monitor the window is currently on, and move the window.
                // SWP_HIDEWINDOW hides it once a collapse finishes; during the
                // slide it stays shown (SWP_SHOWWINDOW).
                WM_TIMER => {
                    if wparam.0 == 1 {
                        let wa = super::hotkey::monitor_work_area(
                            super::hotkey::window_monitor_id(app.hwnd),
                        );
                        let now = Instant::now();
                        let r = app.dropdown.current_rect(wa, now);
                        let flags = if app.dropdown.collapsed(now) {
                            SWP_HIDEWINDOW
                        } else {
                            SWP_SHOWWINDOW
                        };
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.0,
                            r.1,
                            r.2,
                            r.3,
                            SWP_NOZORDER | SWP_NOACTIVATE | flags,
                        );
                    }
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
                // Key down: map the virtual key + modifier state to bytes to
                // write into the PTY, or to an app action. `focused = true` is
                // a minimal default — the key event was targeted at this
                // window. F12 no longer appears here: it is a registered
                // global hotkey (Task 13) delivered as WM_HOTKEY, so the
                // system never sends us WM_KEYDOWN for it.
                WM_KEYDOWN => {
                    let vk = wparam.0 as u16;
                    // GetKeyState returns i16; the high bit (pressed) is set iff
                    // the value is negative.
                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                    match map_key(vk, ctrl, shift, alt, true) {
                        KeyAction::PassThrough(bytes) => {
                            if let Some(pty) = app.pty.as_ref() {
                                let _ = pty.write(&bytes);
                            }
                        }
                        // Task 15 wires these into the tab manager; log for now.
                        KeyAction::App(action) => log::warn!("app action placeholder: {action:?}"),
                        KeyAction::Ignore => {}
                    }
                    return LRESULT(0);
                }
                // TranslateMessage synthesizes WM_CHAR from the WM_KEYDOWN we
                // already handled; swallow it so characters are not doubled.
                WM_CHAR => return LRESULT(0),
                // Left-button press: anchor the selection drag at the pointer
                // and clear any previous selection. No xterm mouse-report
                // sequence is sent — v1 does drag-to-select only.
                WM_LBUTTONDOWN => {
                    let x = (lparam.0 & 0xFFFF) as i32 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                    if let Some(renderer) = app.renderer.as_ref() {
                        app.mouse.metrics = renderer.metrics();
                    }
                    app.mouse.origin = (x, y);
                    app.mouse.current = (x, y);
                    app.mouse.selecting = true;
                    if let Some(pane) = app.pane.as_mut() {
                        pane.clear_selection();
                    }
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    return LRESULT(0);
                }
                // Left-button drag: track the pointer and extend the selection
                // over the linear cell range spanned by origin..current.
                WM_MOUSEMOVE => {
                    if app.mouse.selecting {
                        let x = (lparam.0 & 0xFFFF) as i32 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                        app.mouse.current = (x, y);
                        if let Some(renderer) = app.renderer.as_ref() {
                            let cols =
                                grid_cells(app.client_width, app.client_height, &renderer.metrics()).0;
                            if let Some((start, end)) = app.mouse.selection_range(cols) {
                                if let Some(pane) = app.pane.as_mut() {
                                    pane.set_selection_linear(start, end, cols);
                                }
                            }
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // Left-button release: finalize the selection (the pointer may
                // have moved since the last MOUSEMOVE). Only a real drag — the
                // pointer physically moved while pressed, or the range spans
                // more than one cell — copies the selected text; a plain click
                // clears the selection without touching the clipboard (an
                // accidental click-to-focus must not clobber it, R10). The
                // selection stays visible after a drag.
                WM_LBUTTONUP => {
                    let x = (lparam.0 & 0xFFFF) as i32 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                    app.mouse.current = (x, y);
                    let cols = app
                        .renderer
                        .as_ref()
                        .map(|r| grid_cells(app.client_width, app.client_height, &r.metrics()).0);
                    if let Some(cols) = cols {
                        if app.mouse.is_drag(cols) {
                            if let Some((start, end)) = app.mouse.selection_range(cols) {
                                if let Some(pane) = app.pane.as_mut() {
                                    pane.set_selection_linear(start, end, cols);
                                }
                            }
                            if let Some(pane) = app.pane.as_ref() {
                                if let Some(text) = pane.selection_to_string() {
                                    if !text.is_empty() {
                                        copy_to_clipboard(hwnd, &text);
                                    }
                                }
                            }
                        } else {
                            // Plain click: no copy, and don't leave a stale
                            // one-cell highlight behind.
                            if let Some(pane) = app.pane.as_mut() {
                                pane.clear_selection();
                            }
                        }
                    }
                    app.mouse.selecting = false;
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    return LRESULT(0);
                }
                // Right / middle button: paste the clipboard into the shell.
                WM_RBUTTONUP | WM_MBUTTONUP => {
                    if let Some(text) = paste_from_clipboard() {
                        if let Some(pty) = app.pty.as_ref() {
                            let _ = pty.write(text.as_bytes());
                        }
                    }
                    return LRESULT(0);
                }
                // Mouse wheel: Ctrl → zoom font size; otherwise scroll the
                // display 3 lines per wheel notch.
                WM_MOUSEWHEEL => {
                    let delta = (((wparam.0 >> 16) & 0xFFFF) as u16) as i16;
                    // WM_MOUSEWHEEL is delivered to the window under the cursor
                    // regardless of focus, so GetKeyState (thread message-queue
                    // keyboard state) may not have seen the Ctrl press — focus
                    // on expand is deferred to Task 15 (R10). GetAsyncKeyState
                    // reads the physical key state, focus-independent.
                    let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;
                    if ctrl {
                        if delta > 0 {
                            app.zoom_in();
                        } else if delta < 0 {
                            app.zoom_out();
                        }
                    } else {
                        let dir = delta.signum() as i32;
                        if dir != 0 {
                            if let Some(pane) = app.pane.as_mut() {
                                pane.scroll_display(dir * 3);
                            }
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // Global F12 hotkey (registered in App::run). When about to
                // EXPAND (window currently hidden), teleport to the target
                // monitor first — the mouse's screen (follow_mouse_screen) or
                // the configured default_screen — then toggle. A collapse
                // stays in place on its current monitor.
                WM_HOTKEY => {
                    if wparam.0 as i32 == super::hotkey::HOTKEY_ID {
                        if !app.dropdown.visible {
                            let id = if app.display.follow_mouse_screen {
                                super::hotkey::mouse_monitor_id()
                            } else {
                                super::hotkey::monitor_by_index(app.display.default_screen)
                            };
                            super::hotkey::set_window_to_monitor(hwnd, id);
                        }
                        app.dropdown.toggle();
                    }
                    return LRESULT(0);
                }
                // PTY reader-thread wake-up: drain every chunk queued on the
                // channel, feed it to the emulation pane, then write back any
                // requests the emulation made to the PTY (e.g. the CPR reply
                // `ESC[1;1R` answering cmd.exe's DSR query `ESC[6n`). Skipping
                // the write-back hangs the shell at a blank prompt.
                WM_APP_PTY_DATA => {
                    if app.pane.is_some() && app.pty.is_some() {
                        if let Some(rx) = app.pty_rx.as_ref() {
                            loop {
                                match rx.try_recv() {
                                    Ok(PtyEvent::Data(chunk)) => {
                                        if let Some(pane) = app.pane.as_mut() {
                                            pane.feed(&chunk);
                                        }
                                    }
                                    Ok(PtyEvent::Exited) => {
                                        log::warn!("PTY child exited");
                                        break;
                                    }
                                    Err(TryRecvError::Empty) => break,
                                    Err(TryRecvError::Disconnected) => break,
                                }
                            }
                        }
                        if let (Some(pane), Some(pty)) = (app.pane.as_mut(), app.pty.as_ref()) {
                            for text in pane.take_pty_writes() {
                                let _ = pty.write(text.as_bytes());
                            }
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // The child process exited (EOF on the output pipe). Task 15
                // wires real tab-close semantics; drain the channel for now.
                WM_APP_PTY_EXITED => {
                    log::warn!("PTY exited (WM_APP_PTY_EXITED)");
                    if let Some(rx) = app.pty_rx.as_ref() {
                        while let Ok(_) = rx.try_recv() {}
                    }
                    return LRESULT(0);
                }
                // Focus-lost wake-up (WinEvent hook → PostMessage). Retract
                // per the configured scope. The `&& app.dropdown.visible`
                // guard is essential: FG_CHANGED fires even when the window is
                // already hidden, and toggling a hidden window would re-expand
                // it. A null foreground (desktop / no window) is treated as
                // same-monitor, which under CurrentMonitor scope is a no-op
                // when the window is on the same monitor.
                WM_APP_FG_CHANGED => {
                    let fg = GetForegroundWindow();
                    let fg_is_self = fg == app.hwnd;
                    let term_mon = super::hotkey::window_monitor_id(app.hwnd);
                    let fg_mon = if fg.0.is_null() {
                        Some(term_mon)
                    } else {
                        Some(super::hotkey::window_monitor_id(fg))
                    };
                    let decision = crate::window::focus::decide_retract(
                        app.behavior.focus_lost_scope,
                        fg_is_self,
                        Some(term_mon),
                        fg_mon,
                    );
                    if decision == crate::window::focus::Retract::Retract && app.dropdown.visible {
                        app.dropdown.toggle();
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
