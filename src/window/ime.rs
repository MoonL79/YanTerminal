//! Win32 IME integration for CJK (Chinese/Japanese/Korean) text input.
//!
//! The window class is registered with `CS_IME` (see [`super::App::new`]) and
//! the wndproc routes the `WM_IME_*` messages here. The system-owned
//! composition window does the preedit (candidate-list) display — this module
//! only keeps that window positioned at the terminal cursor and delivers the
//! committed string to the active tab's PTY as UTF-8.
//!
//! Two commit paths exist across IME generations and both are covered:
//! TSF-based IMEs (modern MS Pinyin, etc.) deliver the committed text via
//! `GCS_RESULTSTR` on `WM_IME_COMPOSITION`; legacy GDI IMEs post `WM_IME_CHAR`
//! per UTF-16 code unit instead. [`Ime::pending_ime_char`] bridges the two so
//! a text that arrives through both paths is written exactly once.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::Ime::{
    CANDIDATEFORM, COMPOSITIONFORM, GCS_RESULTSTR, ImmGetCompositionStringW, ImmGetContext,
    ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow, CFS_CANDIDATEPOS, CFS_RECT,
};

use super::App;

/// IME state the app tracks across composition sessions.
pub struct Ime {
    /// True between `WM_IME_STARTCOMPOSITION` and `WM_IME_ENDCOMPOSITION`.
    /// While composing, every `WM_KEYDOWN` goes to `DefWindowProc` so the IME
    /// (not the terminal) owns the keystrokes.
    pub composing: bool,
    /// Set right after a `GCS_RESULTSTR` commit to swallow the `WM_IME_CHAR`
    /// the system may also post for the same text (TSF IMEs deliver via
    /// `GCS_RESULTSTR` only; legacy IMEs via `WM_IME_CHAR` only — this flag
    /// keeps either from double-writing). Cleared at the start of the next
    /// composition so a later standalone `WM_IME_CHAR` is never dropped.
    pub pending_ime_char: bool,
    /// A high surrogate held pending its low surrogate (astral-plane chars).
    pub surrogate_high: Option<u16>,
}

impl Ime {
    pub fn new() -> Self {
        Ime { composing: false, pending_ime_char: false, surrogate_high: None }
    }
}

/// Position the IME's composition and candidate windows at `rect` (client
/// coordinates in DIPs, which equal physical pixels under per-monitor-V2 DPI
/// awareness). The composition text follows the cursor; the candidate list
/// opens just below the cursor's cell.
pub fn position_at(hwnd: HWND, rect: (f32, f32, f32, f32)) {
    let hime = unsafe { ImmGetContext(hwnd) };
    if hime.is_invalid() {
        return;
    }
    let (x, y, w, h) = rect;
    let iw = w.round() as i32;
    let ih = h.round() as i32;
    let pt = POINT { x: x.round() as i32, y: y.round() as i32 };
    let rc = RECT { left: pt.x, top: pt.y, right: pt.x + iw, bottom: pt.y + ih };
    unsafe {
        let comp = COMPOSITIONFORM { dwStyle: CFS_RECT, ptCurrentPos: pt, rcArea: rc };
        let _ = ImmSetCompositionWindow(hime, &comp);
        let cand = CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: POINT { x: pt.x, y: pt.y + ih },
            rcArea: rc,
        };
        let _ = ImmSetCandidateWindow(hime, &cand);
        let _ = ImmReleaseContext(hwnd, hime);
    }
}

/// Read the committed composition string (`GCS_RESULTSTR`) and write it to the
/// active tab's PTY as UTF-8. Non-fatal: on any IME failure the text is
/// dropped and the caller's `pending_ime_char` guard still runs.
pub fn commit_result(hwnd: HWND, app: &mut App) {
    let hime = unsafe { ImmGetContext(hwnd) };
    if hime.is_invalid() {
        return;
    }
    // First call with a null buffer returns the required size (in bytes);
    // the string is UTF-16, so the buffer is sized in code units.
    let mut size = unsafe { ImmGetCompositionStringW(hime, GCS_RESULTSTR, None, 0) };
    let mut buf: Vec<u16> = Vec::new();
    if size > 0 {
        let units = size as usize / 2;
        buf.resize(units + 1, 0);
        size = unsafe {
            ImmGetCompositionStringW(
                hime,
                GCS_RESULTSTR,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                (units + 1) as u32 * 2,
            )
        };
        if size > 0 {
            buf.truncate(size as usize / 2);
        }
    }
    unsafe {
        let _ = ImmReleaseContext(hwnd, hime);
    }
    let text = String::from_utf16_lossy(&buf);
    if !text.is_empty() {
        write_text(app, &text);
    }
}

/// Write one `WM_IME_CHAR` UTF-16 code unit to the active tab's PTY, combining
/// surrogate pairs and substituting U+FFFD for a lone high surrogate.
pub fn write_ime_char(app: &mut App, unit: u16) {
    // Complete a pending high surrogate with its low half.
    if let Some(high) = app.ime.surrogate_high.take() {
        if (0xDC00..=0xDFFF).contains(&unit) {
            let scalar = 0x10000 + ((high as u32 - 0xD800) << 10) + (unit as u32 - 0xDC00);
            if let Some(ch) = char::from_u32(scalar) {
                write_text(app, &ch.to_string());
            }
            return;
        }
        // The high surrogate was never completed; emit a replacement first.
        write_text(app, "\u{FFFD}");
    }
    if (0xD800..=0xDBFF).contains(&unit) {
        app.ime.surrogate_high = Some(unit);
        return;
    }
    if let Some(ch) = char::from_u32(unit as u32) {
        write_text(app, &ch.to_string());
    }
}

/// Write `text` to the active tab's PTY as UTF-8, ignoring write failures.
fn write_text(app: &mut App, text: &str) {
    if let Some(tab) = app.manager.active_mut() {
        let _ = tab.pty.write(text.as_bytes());
    }
}
