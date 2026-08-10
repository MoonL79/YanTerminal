//! Window procedure for the application's single top-level window.
//!
//! The [`App`] instance is reached through `GWLP_USERDATA`, which
//! [`super::App::new`] registers right after window creation and which
//! [`super::App::run`] re-registers at the start of the message loop. Messages
//! sent synchronously during `CreateWindowExW` (before the user data is set)
//! fall through to [`DefWindowProcW`].

use std::sync::mpsc::TryRecvError;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, ScreenToClient, PAINTSTRUCT,
};
use windows::Win32::UI::Input::Ime::GCS_RESULTSTR;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VK_CAPITAL, VK_CONTROL, VK_MENU, VK_PROCESSKEY, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetForegroundWindow, GetWindowLongPtrW, KillTimer, PostMessageW,
    SetForegroundWindow, SetWindowPos, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOZORDER,
    SWP_SHOWWINDOW, GWLP_USERDATA, WM_CHAR, WM_DESTROY, WM_DPICHANGED, WM_HOTKEY, WM_IME_CHAR,
    WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_SETFOCUS, WM_SIZE, WM_TIMER,
};

use super::clipboard::{copy_to_clipboard, paste_from_clipboard};
use super::ime;
use super::App;
use crate::input::{map_key_with, AppAction, KeyAction, MoveDir};
use crate::tabs::bar::{close_button_at, tab_cells, tab_index_at};
use crate::tabs::cwd::read_process_cwd;
use crate::tabs::manager::TabId;
use crate::terminal::emulation::TerminalPane;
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
                    // F12 hotkey before tearing down. The settings shortcut is
                    // normally focus-gated, but it may still be registered if
                    // the window was destroyed while focused.
                    let _ = KillTimer(Some(hwnd), 1);
                    super::hotkey::unregister_hotkey(hwnd, super::hotkey::HOTKEY_ID);
                    super::hotkey::unregister_hotkey(hwnd, super::hotkey::SETTINGS_HOTKEY_ID);
                    app.running = false;
                    return LRESULT(0);
                }
                // Record the client size (low word = width, high word = height)
                // and re-lay-out: the swap chain is full-client, the terminal
                // grid is client-minus-tab-bar, and the active pane/PTY are
                // resized in step. DirectComposition does not auto-invalidate,
                // so relayout forces a repaint.
                //
                // On minimize, WM_SIZE fires with a 0x0 client area. The stored
                // client size is still updated (it drives the next real
                // relayout), but the resize path is skipped: relayout would
                // floor the grid to 1x1 and resize every pane/PTY to 1x1,
                // corrupting shell/scrollback state, only to be recomputed on
                // restore.
                WM_SIZE => {
                    let size = lparam.0 as u32;
                    app.client_width = (size & 0xFFFF) as i32;
                    app.client_height = ((size >> 16) & 0xFFFF) as i32;
                    if app.client_width > 0 && app.client_height > 0 {
                        if app.settings.is_open() {
                            let rows = app.settings_viewport_rows();
                            app.settings.set_viewport(rows);
                        }
                        app.relayout();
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
                // slide it stays shown (SWP_SHOWWINDOW). Titles are polled on
                // the same tick (throttled inside the manager).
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
                        if app.manager.poll_titles() {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                    }
                    return LRESULT(0);
                }
                // Validate the client area (the swap chain owns the pixels),
                // then render ONE frame carrying the active pane (or a blank
                // pane when every tab is closed — the last one hides the
                // window, which is mid-collapse) and the tab bar into the
                // DirectComposition surface.
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if !hdc.is_invalid() {
                        let _ = EndPaint(hwnd, &ps);
                    }
                    // The grid + tab-bar geometry is computed before the renderer
                    // borrow below: `App::terminal_layout` / `App::terminal_cells`
                    // take `&self` (a whole-struct borrow), which cannot overlap
                    // the mutable `renderer` borrow they feed. Hoisting them here
                    // (as the original WM_PAINT did) keeps the panel-open path a
                    // pair of cheap pure computations whose results go unused.
                    let (tab_rect, terminal_rect) = app.terminal_layout();
                    let cells = app.terminal_cells();
                    if let Some(renderer) = app.renderer.as_mut() {
                        let _ = renderer.begin_frame();
                        if app.settings.is_open() {
                            let _ = renderer.draw_settings(
                                &app.settings,
                                app.client_width as f32,
                                app.client_height as f32,
                            );
                        } else {
                            match app.manager.active_pane() {
                                Some(pane) => {
                                    let _ = renderer.render_terminal(pane.content(), cells, terminal_rect);
                                }
                                None => {
                                    let blank = TerminalPane::new(cells.0, cells.1, 0);
                                    let _ = renderer.render_terminal(blank.content(), cells, terminal_rect);
                                }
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
                        }
                        let _ = renderer.end_frame();
                    }
                    return LRESULT(0);
                }
                // Key down: map the virtual key + modifier state to bytes to
                // write into the active tab's PTY, or to an app action.
                // `focused = true` is a minimal default — the key event was
                // targeted at this window. F12 no longer appears here: it is a
                // registered global hotkey (Task 13) delivered as WM_HOTKEY, so
                // the system never sends us WM_KEYDOWN for it.
                WM_KEYDOWN => {
                    // While the settings panel is open it owns every key: the
                    // shell must not receive input (including Ctrl+D — the
                    // panel context has no EOF meaning, matching the spec).
                    if app.settings.is_open() {
                        let vk = wparam.0 as u16;
                        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                        let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                        match app.settings.handle_key(vk, ctrl, shift, alt) {
                            crate::settings::PanelKeyResult::Save => app.save_settings(),
                            crate::settings::PanelKeyResult::Close => app.settings.cancel(),
                            crate::settings::PanelKeyResult::PickFile(row) => app.pick_setting_file(row),
                            crate::settings::PanelKeyResult::Consumed => {}
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    let vk = wparam.0 as u16;
                    // VK_PROCESSKEY (and every key while an IME composition is
                    // active) belongs to the IME, not the terminal: hand it to
                    // the default proc so TranslateMessage's IME routing drives
                    // the composition. (The settings panel above owns all keys,
                    // so this never runs while it is open.)
                    if vk == VK_PROCESSKEY.0 || app.ime.composing {
                        ime::log(&format!(
                            "KEYDOWN->ime vk=0x{vk:02X} processkey={} composing={}",
                            vk == VK_PROCESSKEY.0,
                            app.ime.composing
                        ));
                        return DefWindowProcW(hwnd, msg, wparam, lparam);
                    }
                    // GetKeyState returns i16; the high bit (pressed) is set iff
                    // the value is negative. CapsLock's low bit is its toggle
                    // state (1 = engaged).
                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                    let caps = GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0;
                    // cmd has no Ctrl+D EOF (its EOF is Ctrl+Z), so it echoes
                    // the 0x04 byte as ^D — useless on an empty prompt. There
                    // the terminal owns the key and closes the active tab, the
                    // same "Ctrl+D exits the empty shell" gesture Unix shells
                    // get from the 0x04 passthrough below. Other shells keep
                    // the passthrough unchanged.
                    if ctrl && !shift && !alt && vk == 0x44 && is_cmd_shell(&app) {
                        if current_prompt_line_is_empty(&app) {
                            dispatch_app_action(hwnd, app, AppAction::CloseTab);
                            return LRESULT(0);
                        }
                    }
                    match map_key_with(vk, ctrl, shift, alt, true, &app.keymap, caps) {
                        KeyAction::PassThrough(bytes) => {
                            if let Some(tab) = app.manager.active_mut() {
                                let _ = tab.pty.write(&bytes);
                            }
                        }
                        KeyAction::App(action) => dispatch_app_action(hwnd, app, action),
                        KeyAction::Ignore => {
                            // Shift+PgUp / Shift+PgDn (mapped to Ignore) scroll
                            // the active pane a screenful.
                            if shift && !ctrl && !alt && (vk == 0x21 || vk == 0x22) {
                                let rows = app.terminal_cells().1 as i32;
                                let screen = (rows - 1).max(1);
                                let dir = if vk == 0x21 { -1 } else { 1 };
                                if let Some(tab) = app.manager.active_mut() {
                                    tab.pane.scroll_display(dir * screen);
                                }
                                let _ = InvalidateRect(Some(hwnd), None, true);
                            }
                        }
                    }
                    return LRESULT(0);
                }
                // TranslateMessage synthesizes WM_CHAR from a WM_KEYDOWN we
                // already wrote to the PTY, so ASCII chars (and control bytes)
                // are swallowed to avoid doubling. The exception: committed IME
                // text. The class is not CS_IME, so the system's default IME
                // window does the composition and TSF IMEs (MS Pinyin) deliver
                // the confirmed string as WM_CHAR carrying non-ASCII code
                // units. Those pass through to the PTY. `pending_ime_char`
                // guards the rare case where the same text also arrived via
                // GCS_RESULTSTR on WM_IME_COMPOSITION.
                WM_CHAR => {
                    let ch = wparam.0 as u16;
                    // The settings panel has no text input: no IME commit may
                    // reach the shell while it is open (the WM_KEYDOWN arm
                    // above owns every key in that state).
                    if app.settings.is_open() {
                        return LRESULT(0);
                    }
                    if app.ime.pending_ime_char {
                        ime::log(&format!("CHAR u=0x{ch:04X} swallow (was in GCS_RESULTSTR)"));
                        app.ime.pending_ime_char = false;
                        return LRESULT(0);
                    }
                    if ch >= 0x80 {
                        ime::log(&format!("CHAR u=0x{ch:04X} -> write (IME commit)"));
                        ime::write_ime_char(app, ch);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // IME composition — a belt-and-suspenders path. The class is
                // NOT CS_IME, so TSF IMEs never send these; a legacy IMM IME
                // may still deliver its composition here, and forwarding to
                // DefWindowProc keeps the system default IME window shown and
                // repainted. Only the commit (GCS_RESULTSTR) is owned here:
                // the committed string is written to the active tab's PTY and
                // a nonzero return tells the system not to also post
                // WM_IME_CHAR for the same text (`pending_ime_char` is the
                // fallback if it posts anyway). The settings panel has no IME
                // input; during it the messages still reach DefWindowProc but
                // no text reaches the PTY.
                WM_IME_STARTCOMPOSITION => {
                    ime::log(&format!(
                        "STARTCOMPOSITION settings={}",
                        app.settings.is_open()
                    ));
                    if !app.settings.is_open() {
                        app.ime.composing = true;
                        app.ime.pending_ime_char = false;
                        app.ime.surrogate_high = None;
                        if let Some(r) = app.ime_cursor_rect() {
                            ime::position_at(hwnd, r);
                        }
                    }
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                // The composition changed. A committed string (GCS_RESULTSTR)
                // goes to the PTY; an in-progress preedit re-positions the
                // window and is forwarded so the default IME window repaints.
                WM_IME_COMPOSITION => {
                    if app.settings.is_open() {
                        return DefWindowProcW(hwnd, msg, wparam, lparam);
                    }
                    let flags = lparam.0 as u32;
                    if flags & GCS_RESULTSTR.0 != 0 {
                        ime::log(&format!(
                            "COMPOSITION commit flags=0x{flags:08X} -> commit_result"
                        ));
                        ime::commit_result(hwnd, app);
                        app.ime.composing = false;
                        app.ime.pending_ime_char = true;
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        // Nonzero = the app owns the commit, so DefWindowProc
                        // will not generate WM_IME_CHAR for this same text
                        // (TSF IMEs). Legacy IMEs that post WM_IME_CHAR
                        // anyway are deduped via `pending_ime_char`.
                        return LRESULT(1);
                    }
                    // Preedit still building: keep the composition window at
                    // the cursor, then forward for the repaint.
                    ime::log(&format!(
                        "COMPOSITION preedit flags=0x{flags:08X} pos_ok={}",
                        app.ime_cursor_rect().is_some()
                    ));
                    if let Some(r) = app.ime_cursor_rect() {
                        ime::position_at(hwnd, r);
                    }
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                WM_IME_ENDCOMPOSITION => {
                    ime::log("ENDCOMPOSITION");
                    app.ime.composing = false;
                    app.ime.pending_ime_char = false;
                    app.ime.surrogate_high = None;
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                // Legacy-GDI IMEs deliver committed text one UTF-16 code unit
                // per WM_IME_CHAR; this is the fallback path when the commit
                // did not arrive as GCS_RESULTSTR.
                WM_IME_CHAR => {
                    ime::log(&format!("IME_CHAR u=0x{:04X} pending={}", wparam.0 as u16, app.ime.pending_ime_char));
                    if app.settings.is_open() {
                        return LRESULT(0);
                    }
                    if app.ime.pending_ime_char {
                        // The same commit already reached the PTY via
                        // GCS_RESULTSTR.
                        app.ime.pending_ime_char = false;
                        return LRESULT(0);
                    }
                    ime::write_ime_char(app, wparam.0 as u16);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    return LRESULT(0);
                }
                // Gaining keyboard focus re-arms the focus-gated settings
                // shortcut (see `App::sync_settings_hotkey`). A hotkey is the
                // only way to receive Ctrl+, while the IME is in Chinese mode
                // (it swallows the WM_KEYDOWN entirely); registering only while
                // focused keeps the combo free in every other app.
                WM_SETFOCUS => {
                    app.register_settings_hotkey();
                    return LRESULT(0);
                }
                // Losing focus ends any composition: Windows cancels the active
                // IME composition on a focus change, but not every IME posts a
                // matching WM_IME_ENDCOMPOSITION. Resetting here guarantees the
                // `composing` flag can never get stuck (which would otherwise
                // route every later WM_KEYDOWN to DefWindowProc, starving the
                // terminal of input).
                WM_KILLFOCUS => {
                    ime::log(&format!(
                        "KILLFOCUS composing={} pending={}",
                        app.ime.composing, app.ime.pending_ime_char
                    ));
                    // The settings shortcut is focus-gated: drop it as soon as
                    // focus leaves (WM_SETFOCUS re-arms it). Explicit rather
                    // than `sync_settings_hotkey` because GetForegroundWindow
                    // may still name this window during the activation hand-off.
                    super::hotkey::unregister_hotkey(hwnd, super::hotkey::SETTINGS_HOTKEY_ID);
                    app.ime.composing = false;
                    app.ime.pending_ime_char = false;
                    app.ime.surrogate_high = None;
                    return LRESULT(0);
                }
                // Left-button press: a press inside the tab bar focuses (or, on
                // the close box, closes) the tab and starts a drag; a press in
                // the terminal anchors the selection drag.
                WM_LBUTTONDOWN => {
                    if app.settings.is_open() {
                        let x = (lparam.0 & 0xFFFF) as i32 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                        let ui = app.settings_ui();
                        match app.settings.handle_click(x, y, app.client_width as f32, app.client_height as f32, &ui) {
                            crate::settings::PanelClick::Button(crate::settings::PanelButton::Save) => app.save_settings(),
                            crate::settings::PanelClick::Button(crate::settings::PanelButton::Cancel) => app.settings.cancel(),
                            _ => {}
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    let x = (lparam.0 & 0xFFFF) as i32 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                    let (tab_rect, terminal_rect) = app.terminal_layout();
                    let on_bar = tab_index_at(
                        (x, y),
                        app.manager.matrix.dock,
                        app.manager.matrix.dims(),
                        app.manager.matrix.fixed,
                        tab_rect,
                    );
                    if let Some(idx) = on_bar {
                        let items = app.manager.tab_bar_items();
                        if idx < items.len() {
                            let id = TabId(items[idx].id as u32);
                            let bar_cells = tab_cells(
                                &items,
                                app.manager.matrix.dock,
                                app.manager.matrix.dims(),
                                app.manager.matrix.fixed,
                                tab_rect,
                            );
                            if close_button_at((x, y), bar_cells[idx].rect) {
                                app.manager.close_tab(id);
                                if app.manager.len() == 0 && app.dropdown.visible {
                                    app.dropdown.toggle();
                                }
                            } else {
                                app.manager.focus(id);
                                app.tab_drag = Some(id);
                            }
                        }
                        app.relayout();
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    // Terminal selection. Positions are stored RELATIVE to the
                    // terminal-rect origin: the grid starts at that origin (the
                    // renderer translates text by it), so `cell_at`'s
                    // `py / cell_height, px / cell_width` client-pixel math is
                    // only correct after subtracting `(rx, ry)`. Top/Left docks
                    // have a non-zero origin (the bar occupies the dock edge);
                    // Bottom/Right are 0 and unaffected.
                    let ox = terminal_rect.0;
                    let oy = terminal_rect.1;
                    if let Some(renderer) = app.renderer.as_ref() {
                        app.mouse.metrics = renderer.metrics();
                    }
                    app.mouse.origin = (x - ox, y - oy);
                    app.mouse.current = (x - ox, y - oy);
                    app.mouse.selecting = true;
                    if let Some(tab) = app.manager.active_mut() {
                        tab.pane.clear_selection();
                    }
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    return LRESULT(0);
                }
                // Left-button drag: reorder a tab dragged across the bar, or
                // extend the terminal selection.
                WM_MOUSEMOVE => {
                    if app.settings.is_open() {
                        return LRESULT(0);
                    }
                    let x = (lparam.0 & 0xFFFF) as i32 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                    if let Some(drag) = app.tab_drag {
                        let (tab_rect, _) = app.terminal_layout();
                        let mut moved = false;
                        if let Some(idx) = tab_index_at(
                            (x, y),
                            app.manager.matrix.dock,
                            app.manager.matrix.dims(),
                            app.manager.matrix.fixed,
                            tab_rect,
                        ) {
                            let items = app.manager.tab_bar_items();
                            let current = items.iter().position(|it| it.id == drag.0 as usize);
                            let target = if idx < items.len() { Some(idx) } else { None };
                            if let (Some(ci), Some(ti)) = (current, target) {
                                if ci != ti {
                                    let dir = if ti < ci { MoveDir::Left } else { MoveDir::Right };
                                    for _ in 0..ci.abs_diff(ti) {
                                        app.manager.move_tab_id(drag, dir);
                                    }
                                    moved = true;
                                }
                            }
                        }
                        if moved {
                            let _ = InvalidateRect(Some(hwnd), None, true);
                        }
                        return LRESULT(0);
                    }
                    if app.mouse.selecting {
                        // Same terminal-rect origin subtraction as WM_LBUTTONDOWN
                        // so the drag range stays aligned with the grid.
                        let (_tab_rect, terminal_rect) = app.terminal_layout();
                        app.mouse.current = (x - terminal_rect.0, y - terminal_rect.1);
                        let cols = app.terminal_cells().0;
                        if let Some((start, end)) = app.mouse.selection_range(cols) {
                            if let Some(tab) = app.manager.active_mut() {
                                tab.pane.set_selection_linear(start, end, cols);
                            }
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // Left-button release: end a tab-bar drag; otherwise finalize
                // the selection. Only a real drag — the pointer physically
                // moved while pressed, or the range spans more than one cell —
                // copies the selected text; a plain click clears the selection
                // without touching the clipboard (an accidental click-to-focus
                // must not clobber it).
                WM_LBUTTONUP => {
                    if app.settings.is_open() {
                        return LRESULT(0);
                    }
                    if app.tab_drag.take().is_some() {
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    let x = (lparam.0 & 0xFFFF) as i32 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i32 as f32;
                    // Terminal-rect origin subtraction, consistent with the
                    // press/drag, so `is_drag` and the final selection use the
                    // same grid-aligned coordinates as the anchor.
                    let (_tab_rect, terminal_rect) = app.terminal_layout();
                    app.mouse.current = (x - terminal_rect.0, y - terminal_rect.1);
                    let cols = app.terminal_cells().0;
                    if app.mouse.is_drag(cols) {
                        if let Some((start, end)) = app.mouse.selection_range(cols) {
                            if let Some(tab) = app.manager.active_mut() {
                                tab.pane.set_selection_linear(start, end, cols);
                            }
                        }
                        if let Some(text) = app
                            .manager
                            .active_pane()
                            .and_then(|p| p.selection_to_string())
                        {
                            if !text.is_empty() {
                                copy_to_clipboard(hwnd, &text);
                            }
                        }
                    } else {
                        // Plain click: no copy, and don't leave a stale
                        // one-cell highlight behind.
                        if let Some(tab) = app.manager.active_mut() {
                            tab.pane.clear_selection();
                        }
                    }
                    app.mouse.selecting = false;
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    return LRESULT(0);
                }
                // Right / middle button: paste the clipboard into the shell.
                WM_RBUTTONUP | WM_MBUTTONUP => {
                    if let Some(text) = paste_from_clipboard() {
                        if let Some(tab) = app.manager.active_mut() {
                            let _ = tab.pty.write(text.as_bytes());
                        }
                    }
                    return LRESULT(0);
                }
                // Mouse wheel: over the tab bar it navigates tabs; otherwise
                // Ctrl zooms the font, and plain wheel scrolls the display 3
                // lines per notch.
                WM_MOUSEWHEEL => {
                    if app.settings.is_open() {
                        let delta = (((wparam.0 >> 16) & 0xFFFF) as u16) as i16;
                        app.settings.handle_wheel(delta.signum() as i32);
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }
                    let delta = (((wparam.0 >> 16) & 0xFFFF) as u16) as i16;
                    // WM_MOUSEWHEEL is delivered to the window under the cursor
                    // regardless of focus, so GetKeyState (thread message-queue
                    // keyboard state) may not have seen the Ctrl press.
                    // GetAsyncKeyState reads the physical key state.
                    let ctrl = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0;

                    // The wheel's lParam is in screen space; convert to client
                    // space to hit-test the tab bar.
                    let sx = (lparam.0 & 0xFFFF) as i32 as i16 as i32;
                    let sy = ((lparam.0 >> 16) & 0xFFFF) as i32 as i16 as i32;
                    let mut pt = POINT { x: sx, y: sy };
                    let on_bar = ScreenToClient(hwnd, &mut pt).as_bool()
                        && {
                            let (tab_rect, _) = app.terminal_layout();
                            let (x, y, w, h) = tab_rect;
                            (pt.x as f32) >= x
                                && (pt.x as f32) < x + w
                                && (pt.y as f32) >= y
                                && (pt.y as f32) < y + h
                        };
                    if on_bar {
                        if delta < 0 {
                            app.manager.navigate(MoveDir::Right);
                        } else if delta > 0 {
                            app.manager.navigate(MoveDir::Left);
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                        return LRESULT(0);
                    }

                    if ctrl {
                        if delta > 0 {
                            app.zoom_in();
                        } else if delta < 0 {
                            app.zoom_out();
                        }
                    } else {
                        let dir = delta.signum() as i32;
                        if dir != 0 {
                            if let Some(tab) = app.manager.active_mut() {
                                tab.pane.scroll_display(dir * 3);
                            }
                        }
                        let _ = InvalidateRect(Some(hwnd), None, true);
                    }
                    return LRESULT(0);
                }
                // Global F12 hotkey (registered in App::run). When about to
                // EXPAND (window currently hidden), teleport to the target
                // monitor first — the mouse's screen (follow_mouse_screen) or
                // the configured default_screen — then toggle and take focus.
                // A collapse stays in place on its current monitor.
                WM_HOTKEY => {
                    if wparam.0 as i32 == super::hotkey::HOTKEY_ID {
                        let expanding = !app.dropdown.visible;
                        if expanding {
                            let id = if app.config.display.follow_mouse_screen {
                                super::hotkey::mouse_monitor_id()
                            } else {
                                super::hotkey::monitor_by_index(app.config.display.default_screen)
                            };
                            super::hotkey::set_window_to_monitor(hwnd, id);
                        }
                        app.dropdown.toggle();
                        if expanding {
                            // Expanding with zero tabs (closing the last tab
                            // collapses the window): spawn one so the pane is
                            // not left blank (#67).
                            if app.manager.len() == 0 {
                                // Size the new tab's ConPTY from the EXPANDED
                                // grid, not the current one: `new_tab` reads
                                // `manager.cells`, which at this instant is the
                                // transient ~1-row size of the still-collapsed
                                // window, and elvish exits immediately in a
                                // 1-row ConPTY (#67). The slide's
                                // `resize_pty=false` holds the PTY at the size
                                // it was spawned with, so it stays at the
                                // settled size.
                                let (cols, rows) = app.expanded_cells();
                                app.manager.set_cells(cols, rows, false);
                                dispatch_app_action(hwnd, app, AppAction::NewTab);
                            }
                            let _ = SetForegroundWindow(hwnd);
                        }
                    } else if wparam.0 as i32 == super::hotkey::SETTINGS_HOTKEY_ID {
                        // Focus-gated settings shortcut (see
                        // `App::sync_settings_hotkey`): registered only while
                        // this window is focused, and a no-op when the panel is
                        // already open (in that state the WM_KEYDOWN arm owns
                        // every key, so we must not double-open here).
                        if !app.settings.is_open() {
                            app.settings.open(&app.config);
                            let rows = app.settings_viewport_rows();
                            app.settings.set_viewport(rows);
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, true);
                            }
                        }
                    }
                    return LRESULT(0);
                }
                // PTY reader-thread wake-up (data): drain every event queued on
                // the channel and route each by pid to its tab. Data feeds the
                // pane (which may produce PTY writes, e.g. the CPR reply
                // `ESC[1;1R` answering cmd.exe's DSR query `ESC[6n` — skipping
                // the write-back hangs the shell at a blank prompt); an Exited
                // event (Ctrl+D at the prompt) closes the tab.
                WM_APP_PTY_DATA => {
                    drain_pty(app);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    if app.manager.len() == 0 && app.dropdown.visible {
                        app.dropdown.toggle();
                    }
                    return LRESULT(0);
                }
                // The child process exited (EOF on the output pipe). Drain the
                // channel like the data wake-up so an exit never goes stale.
                WM_APP_PTY_EXITED => {
                    drain_pty(app);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                    if app.manager.len() == 0 && app.dropdown.visible {
                        app.dropdown.toggle();
                    }
                    return LRESULT(0);
                }
                // Focus-lost wake-up (WinEvent hook → PostMessage). Retract
                // per the configured scope. The `&& app.dropdown.visible`
                // guard is essential: FG_CHANGED fires even when the window is
                // already hidden, and toggling a hidden window would re-expand
                // it. A null foreground (desktop / no window) is treated as the
                // terminal's own monitor, so under CurrentMonitor scope the
                // window retracts (collapses) when it is on that monitor.
                WM_APP_FG_CHANGED => {
                    // Live toggle: the WinEvent hook stays registered for the
                    // app lifetime, but the retract decision honors the current
                    // setting, so disabling auto-hide in the settings panel
                    // takes effect immediately.
                    // While a modal file dialog is open it owns foreground focus;
                    // collapsing the terminal behind it would break the pick.
                    if app.config.behavior.auto_hide_on_focus_lost && !app.file_dialog_open {
                        let fg = GetForegroundWindow();
                        let fg_is_self = fg == app.hwnd;
                        let term_mon = super::hotkey::window_monitor_id(app.hwnd);
                        let fg_mon = if fg.0.is_null() {
                            Some(term_mon)
                        } else {
                            Some(super::hotkey::window_monitor_id(fg))
                        };
                        let decision = crate::window::focus::decide_retract(
                            app.config.behavior.focus_lost_scope,
                            fg_is_self,
                            Some(term_mon),
                            fg_mon,
                        );
                        if decision == crate::window::focus::Retract::Retract && app.dropdown.visible {
                            app.dropdown.toggle();
                        }
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Drain the PTY event channel, routing every event by pid to its tab.
///
/// `Data` feeds the owning tab's pane and flushes any emulation-requested
/// writes (the CPR reply); `Exited` (the shell's Ctrl+D / EOF) closes the tab.
/// Both `WM_APP_PTY_DATA` and `WM_APP_PTY_EXITED` call this so an event never
/// goes stale regardless of which wake-up posts it.
fn drain_pty(app: &mut App) {
    loop {
        match app.pty_rx.try_recv() {
            Ok(PtyEvent::Data { pid, bytes }) => {
                if let Some(id) = app.manager.tab_for_pid(pid) {
                    app.manager.on_data(id, &bytes);
                }
            }
            Ok(PtyEvent::Exited { pid }) => {
                app.manager.close_tab_by_pid(pid);
            }
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
        }
    }
}

/// Execute an application-level action on the tab manager / window.
fn dispatch_app_action(hwnd: HWND, app: &mut App, action: AppAction) {
    match action {
        AppAction::NewTab => {
            // Inherit the active tab's CWD so `cd …; Ctrl+Shift+T` keeps the
            // directory (Task 15's inherited-cwd requirement).
            let cwd_str = app
                .manager
                .active_id()
                .and_then(|id| app.manager.pty_pid(id))
                .and_then(read_process_cwd)
                .map(|p| p.to_string_lossy().into_owned());
            if let Err(e) = app.manager.new_tab(cwd_str.as_deref()) {
                log::error!("new tab failed: {e}");
            }
            app.relayout();
        }
        AppAction::CloseTab => {
            if let Some(id) = app.manager.active_id() {
                app.manager.close_tab(id);
            }
            // Closing the last tab hides the drop-down (Ctrl+D semantics).
            if app.manager.len() == 0 && app.dropdown.visible {
                app.dropdown.toggle();
            }
            app.relayout();
        }
        AppAction::NavigateTab(dir) => {
            app.manager.navigate(dir);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
        AppAction::MoveTab(dir) => {
            app.manager.move_tab(dir);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
        AppAction::ZoomIn => app.zoom_in(),
        AppAction::ZoomOut => app.zoom_out(),
        AppAction::Copy => {
            if let Some(text) = app.manager.active_pane().and_then(|p| p.selection_to_string()) {
                if !text.is_empty() {
                    copy_to_clipboard(hwnd, &text);
                }
            }
        }
        AppAction::Paste => {
            if let Some(text) = paste_from_clipboard() {
                if let Some(tab) = app.manager.active_mut() {
                    let _ = tab.pty.write(text.as_bytes());
                }
            }
        }
        AppAction::ToggleFullHeight => {
            let ratio = if app.dropdown.height_ratio >= 1.0 {
                app.base_height_ratio
            } else {
                1.0
            };
            app.dropdown.height_ratio = ratio;
            // Persist so the setting survives a restart (#57); the WM_TIMER
            // tick positions the window at the new size.
            app.config.full_height = ratio >= 1.0;
            app.persist_config();
        }
        AppAction::ToggleVisible => {
            // F12 arrives as WM_HOTKEY, never as a WM_KEYDOWN app action, so
            // this binding is unreachable in practice; nothing to do.
        }
        AppAction::OpenSettings => {
            // Bound to Ctrl+, by DEFAULT_COMBOS. The settings panel lands in
            // Task 6: open it on a clone of the live config and size its body
            // viewport from the current client area.
            app.settings.open(&app.config);
            let rows = app.settings_viewport_rows();
            app.settings.set_viewport(rows);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
        AppAction::Quit => {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_DESTROY, WPARAM(0), LPARAM(0)) };
        }
        AppAction::None => {}
    }
}

/// Whether the configured shell is cmd.exe, which has no Ctrl+D EOF (it
/// echoes the 0x04 byte as ^D instead). True for both `cmd` and `cmd.exe`
/// in any case / path form.
fn is_cmd_shell(app: &App) -> bool {
    app.config
        .shell
        .command
        .rsplit(['/', '\\'])
        .next()
        .map(|s| s.to_ascii_lowercase())
        .map(|s| s == "cmd" || s == "cmd.exe")
        .unwrap_or(false)
}

/// Whether the active pane's current line has no content before the cursor —
/// the "empty prompt" case where Ctrl+D conventionally means EOF / exit.
/// Returns `false` when there is no active pane or the cursor is scrolled
/// out of the visible viewport.
fn current_prompt_line_is_empty(app: &App) -> bool {
    let Some(pane) = app.manager.active_pane() else { return false };
    let content = pane.content();
    let line = content.cursor.point.line;
    let cursor_col = content.cursor.point.column;
    content
        .display_iter
        .filter(|i| i.point.line == line && i.point.column < cursor_col)
        .all(|i| i.cell.c == ' ')
}
