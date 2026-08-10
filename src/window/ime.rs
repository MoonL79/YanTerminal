//! Win32 IME integration for CJK (Chinese/Japanese/Korean) text input.
//!
//! The window class is deliberately NOT `CS_IME` (see [`super::App::new`]), so
//! the system's default IME window owns the composition / candidate display
//! and the input method stays selectable — a CS_IME build regressed exactly
//! that (the IME went dead). Committed text arrives through one of two paths,
//! both written to the active tab's PTY as UTF-8:
//!
//! * TSF IMEs (modern MS Pinyin, etc.) post the confirmed string as `WM_CHAR`
//!   code units (non-ASCII) — the wndproc's `WM_CHAR` arm routes them here.
//! * Legacy GDI IMEs post `WM_IME_CHAR` per UTF-16 code unit, or deliver
//!   `GCS_RESULTSTR` on `WM_IME_COMPOSITION`.
//!
//! [`Ime::pending_ime_char`] dedups a text that arrives through both a
//! `GCS_RESULTSTR` commit and a follow-up `WM_IME_CHAR` / `WM_CHAR`. The
//! composition window is kept positioned at the terminal cursor via the Imm*
//! APIs (IMM IMEs only; TSF positions its own UI).
//!
//! [`Ime::log`] writes a line-per-event diagnostic trail to
//! `%LOCALAPPDATA%\YanTerminal\ime.log` so a broken IME session can be
//! analyzed after the fact.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::Ime::{
    CANDIDATEFORM, COMPOSITIONFORM, GCS_RESULTSTR, ImmGetCompositionStringW, ImmGetContext,
    ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow, CFS_CANDIDATEPOS, CFS_RECT,
};

use super::App;

/// Append-only IME diagnostic log, opened lazily on first use and flushed on
/// every line. Lives in `%LOCALAPPDATA%\YanTerminal\ime.log` so an IME failure
/// can be reconstructed after the fact (the process has no console for
/// `log::info!`). Appending a line is non-fatal on any I/O error.
static IME_LOG: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();

/// Append one line to the IME diagnostic log (see [`IME_LOG`]).
pub fn log(msg: &str) {
    let log = IME_LOG.get_or_init(|| {
        let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| {
            std::env::temp_dir().to_string_lossy().into_owned()
        });
        let dir = std::path::Path::new(&base).join("YanTerminal");
        let _ = std::fs::create_dir_all(&dir);
        Mutex::new(OpenOptions::new().create(true).append(true).open(dir.join("ime.log")).ok())
    });
    if let Ok(mut guard) = log.lock() {
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{msg}");
            let _ = f.flush();
        }
    }
}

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
