//! Win32 clipboard helpers: copy a string as `CF_UNICODETEXT` and paste text
//! back.
//!
//! Task 14 wires these to the wndproc: left-button drag release copies the
//! selected text ([`copy_to_clipboard`]), right / middle button pastes
//! ([`paste_from_clipboard`]). Both are safe to call from the wndproc — they
//! never panic; every failure path logs a warning, cleans up the clipboard
//! handle and frees the block when ownership has not transferred.

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};

/// `CF_UNICODETEXT` (13) — the Windows clipboard format for UTF-16 text.
///
/// windows-rs 0.62 exposes this constant under `Win32::System::Ole`, not
/// `Win32::System::DataExchange` where the clipboard functions live. To avoid
/// enabling an extra Cargo feature (the task contract only allows
/// `Win32_System_DataExchange`), the numeric value is defined here; the
/// clipboard APIs take a plain `u32` format.
const CF_UNICODETEXT: u32 = 13;

/// Copy `text` to the Windows clipboard as `CF_UNICODETEXT` (UTF-16).
///
/// On success ownership of the allocated block transfers to the system; on
/// failure the block is freed. The clipboard is always closed before returning.
pub fn copy_to_clipboard(hwnd: HWND, text: &str) {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            log::warn!("copy: OpenClipboard failed");
            return;
        }
        if EmptyClipboard().is_err() {
            log::warn!("copy: EmptyClipboard failed");
            let _ = CloseClipboard();
            return;
        }

        // UTF-16 with a null terminator; GlobalAlloc takes the size in bytes.
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        utf16.push(0);
        let bytes = utf16.len() * core::mem::size_of::<u16>();

        let hglobal = match GlobalAlloc(GMEM_MOVEABLE, bytes) {
            Ok(h) => h,
            Err(e) => {
                log::warn!("copy: GlobalAlloc failed: {e}");
                let _ = CloseClipboard();
                return;
            }
        };

        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            log::warn!("copy: GlobalLock failed");
            let _ = GlobalFree(Some(hglobal));
            let _ = CloseClipboard();
            return;
        }
        core::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, ptr as *mut u8, bytes);
        let _ = GlobalUnlock(hglobal);

        // Ownership of `hglobal` transfers to the system on success; only free
        // it if SetClipboardData fails (or is never reached).
        let handle = HANDLE(hglobal.0);
        if SetClipboardData(CF_UNICODETEXT, Some(handle)).is_err() {
            log::warn!("copy: SetClipboardData failed");
            let _ = GlobalFree(Some(hglobal));
        }
        let _ = CloseClipboard();
    }
}

/// Read `CF_UNICODETEXT` from the clipboard, or `None` when unavailable.
///
/// The text is read as UTF-16 until the null terminator, bounded by the size of
/// the clipboard's memory block. The clipboard is always closed (and the block
/// unlocked) before returning.
pub fn paste_from_clipboard() -> Option<String> {
    unsafe {
        if OpenClipboard(None).is_err() {
            log::warn!("paste: OpenClipboard failed");
            return None;
        }
        let handle = match GetClipboardData(CF_UNICODETEXT) {
            Ok(h) => h,
            Err(_) => {
                // No CF_UNICODETEXT on the clipboard (e.g. an image is copied).
                let _ = CloseClipboard();
                return None;
            }
        };

        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            log::warn!("paste: GlobalLock failed");
            let _ = CloseClipboard();
            return None;
        }

        let mut units: Vec<u16> = Vec::new();
        let max_units = GlobalSize(hglobal) / core::mem::size_of::<u16>();
        let mut i: usize = 0;
        while i < max_units {
            let unit = *((ptr as *const u16).add(i));
            if unit == 0 {
                break;
            }
            units.push(unit);
            i += 1;
        }

        let _ = GlobalUnlock(hglobal);
        let _ = CloseClipboard();
        Some(String::from_utf16_lossy(&units))
    }
}
