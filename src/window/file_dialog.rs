//! Native Windows file browser for settings file fields.
//!
//! #58: fields like `shell.command` (the terminal executable) and
//! `background.image` open the standard `GetOpenFileNameW` dialog when the
//! user presses Enter. The dialog is modal — it pumps messages internally — so
//! the caller must keep `App::file_dialog_open` set while it runs: the
//! focus-lost auto-hide must not collapse the terminal behind an owned dialog.

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OPEN_FILENAME_FLAGS, OPENFILENAMEW, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
};

/// What kind of file the dialog should allow (decides the filter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// Executables (the shell command): `.exe`, `.cmd`, `.bat`, `.com`.
    Executable,
    /// Images (the background image): common raster formats.
    Image,
}

/// Show a modal `GetOpenFileNameW` dialog owned by `owner` and return the
/// chosen path, or `None` if the user cancelled.
pub fn pick_file(owner: HWND, kind: FileKind) -> Option<String> {
    let (filter, title) = match kind {
        FileKind::Executable => (
            // The filter list is description\0pattern\0 pairs terminated by a
            // final empty description — two consecutive NULs.
            "程序 (*.exe;*.cmd;*.bat;*.com)\0*.exe;*.cmd;*.bat;*.com\0所有文件 (*.*)\0*.*\0\0",
            "选择终端程序",
        ),
        FileKind::Image => (
            "图片 (*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp)\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0所有文件 (*.*)\0*.*\0\0",
            "选择背景图片",
        ),
    };
    // GetOpenFileNameW reads these strings up to a NUL terminator; `encode_utf16`
    // does not append one, so a missing terminator makes the dialog read past the
    // buffer (the title bar showed trailing garbage). The filter literal already
    // ends in the double-NUL, but terminating both explicitly is free.
    let mut filter_wide: Vec<u16> = filter.encode_utf16().collect();
    filter_wide.push(0);
    let mut title_wide: Vec<u16> = title.encode_utf16().collect();
    title_wide.push(0);
    // GetOpenFileNameW writes the chosen path into this buffer.
    let mut file_buf = vec![0u16; 1024];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter_wide.as_ptr()),
        lpstrFile: windows::core::PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title_wide.as_ptr()),
        Flags: OPEN_FILENAME_FLAGS(
            OFN_EXPLORER.0 | OFN_FILEMUSTEXIST.0 | OFN_PATHMUSTEXIST.0 | OFN_HIDEREADONLY.0
                | OFN_NOCHANGEDIR.0,
        ),
        ..Default::default()
    };
    unsafe {
        if GetOpenFileNameW(&mut ofn).as_bool() {
            let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
            Some(String::from_utf16_lossy(&file_buf[..len]))
        } else {
            None
        }
    }
}
