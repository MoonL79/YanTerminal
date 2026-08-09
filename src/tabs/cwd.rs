//! Read a child process's current working directory from its PEB.
//!
//! The initial working directory of a process is recorded in
//! `PEB.ProcessParameters->CurrentDirectory.DosPath`, an NT-style path like
//! `\??\C:\Users\foo`. This module opens the process, queries the PEB base via
//! `NtQueryInformationProcess`, walks the fixed x64 offsets into the process
//! parameters, reads the buffer with `ReadProcessMemory`, and strips the
//! `\??\` / `\??\UNC\` prefix to yield a normal Windows path.
//!
//! Every step is fallible (access denied, vanished process, unreadable PEB);
//! failures return `None` and the process handle is closed on every path.

use std::ffi::c_void;
use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, HANDLE, NTSTATUS};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};

/// Defensive cap on the CWD path buffer size, in bytes. Real paths are tiny;
/// this guards against a corrupt `UNICODE_STRING.Length` in a foreign
/// process's PEB.
const MAX_CWD_BYTES: usize = 32768;

/// `PEB.ProcessParameters` offset (x64).
const PEB_PROCESS_PARAMETERS_OFFSET: usize = 0x20;
/// `RTL_USER_PROCESS_PARAMETERS.CurrentDirectory` offset (x64).
const RUPP_CURRENT_DIRECTORY_OFFSET: usize = 0x38;
/// `PROCESSINFOCLASS` value for `ProcessBasicInformation`.
const PROCESS_BASIC_INFORMATION_CLASS: u32 = 0;

/// Minimal PEB (x64). Only `ProcessParameters` at offset `0x20` is read.
#[repr(C)]
struct Peb {
    _pad: [u8; PEB_PROCESS_PARAMETERS_OFFSET],
    process_parameters: *mut c_void,
}

/// Minimal `CURDIR` — the `CurrentDirectory` field of
/// `RTL_USER_PROCESS_PARAMETERS` (x64). `DosPath` is a `UNICODE_STRING`
/// (`Length` u16, `MaximumLength` u16, pad u32, `Buffer` ptr) followed by the
/// 8-byte `Handle`.
#[repr(C)]
struct CurDir {
    length: u16,
    _maximum_length: u16,
    _pad: u32,
    buffer: *mut u16,
    _handle: usize,
}

/// Minimal `PROCESS_BASIC_INFORMATION` returned by
/// `NtQueryInformationProcess`. Only `peb_base_address` is read.
#[repr(C)]
struct ProcessBasicInformation {
    _exit_status: NTSTATUS,
    peb_base_address: *mut c_void,
    _affinity_mask: usize,
    _base_priority: i32,
    _unique_process_id: usize,
    _inherited_from_unique_process_id: usize,
}

impl ProcessBasicInformation {
    fn zeroed() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

// `NtQueryInformationProcess` is exposed by windows-rs only under the `Wdk`
// feature (not enabled, and the import is stable for decades), so the ntdll
// import is declared directly. ntdll.lib ships with the Windows SDK and is on
// the `LIB` path set by `build.ps1`.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process_handle: HANDLE,
        process_information_class: u32,
        process_information: *mut c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> NTSTATUS;
}

/// Read `pid`'s current working directory via its PEB.
///
/// Returns `None` on any failure (access denied, vanished process, unreadable
/// PEB, empty path). The process handle is closed on every exit path.
pub fn read_process_cwd(pid: u32) -> Option<PathBuf> {
    unsafe {
        // 1. Open with query + VM read access so we can inspect the PEB.
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;

        // Guard closes the handle on every exit path (including `?` returns).
        struct CloseOnDrop(HANDLE);
        impl Drop for CloseOnDrop {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _guard = CloseOnDrop(handle);

        // 2. Query the PEB base address.
        let mut pbi = ProcessBasicInformation::zeroed();
        let status = NtQueryInformationProcess(
            handle,
            PROCESS_BASIC_INFORMATION_CLASS,
            &mut pbi as *mut _ as *mut c_void,
            size_of::<ProcessBasicInformation>() as u32,
            std::ptr::null_mut(),
        );
        if status != NTSTATUS(0) {
            return None;
        }
        let peb_base = pbi.peb_base_address;
        if peb_base.is_null() {
            return None;
        }

        // 3. Read ProcessParameters (a pointer at PEB + 0x20).
        let mut peb = Peb {
            _pad: [0u8; PEB_PROCESS_PARAMETERS_OFFSET],
            process_parameters: std::ptr::null_mut(),
        };
        if ReadProcessMemory(
            handle,
            peb_base.cast(),
            &mut peb as *mut _ as *mut c_void,
            size_of::<Peb>(),
            None,
        )
        .is_err()
        {
            return None;
        }
        let params = peb.process_parameters;
        if params.is_null() {
            return None;
        }

        // 4. Read CurrentDirectory (a CURDIR) at ProcessParameters + 0x38.
        let curdir_addr = params
            .cast::<u8>()
            .add(RUPP_CURRENT_DIRECTORY_OFFSET)
            .cast();
        let mut curdir = CurDir {
            length: 0,
            _maximum_length: 0,
            _pad: 0,
            buffer: std::ptr::null_mut(),
            _handle: 0,
        };
        if ReadProcessMemory(
            handle,
            curdir_addr,
            &mut curdir as *mut _ as *mut c_void,
            size_of::<CurDir>(),
            None,
        )
        .is_err()
        {
            return None;
        }
        let buffer = curdir.buffer;
        let byte_len = curdir.length as usize;
        if buffer.is_null() || byte_len == 0 {
            return None;
        }

        // 5. Read the DosPath buffer. `UNICODE_STRING.Length` is in bytes;
        //    cap defensively and allocate enough u16 slots.
        let capped = byte_len.min(MAX_CWD_BYTES);
        let mut wide = vec![0u16; capped.div_ceil(2)];
        if ReadProcessMemory(
            handle,
            buffer.cast(),
            wide.as_mut_ptr().cast(),
            capped,
            None,
        )
        .is_err()
        {
            return None;
        }
        let mut path = String::from_utf16_lossy(&wide[..capped / 2]);

        // 6. Strip the NT object-manager prefix. UNC order matters: match
        //    `\??\UNC\` before the bare `\??\`.
        if let Some(rest) = path.strip_prefix("\\??\\UNC\\") {
            path = format!("\\\\{rest}");
        } else if let Some(rest) = path.strip_prefix("\\??\\") {
            path = rest.to_string();
        }

        if path.is_empty() {
            return None;
        }
        Some(PathBuf::from(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore] // spawns a real child and reads its PEB; CI / headless sessions may not allow it
    fn reads_cmd_cwd() {
        use std::process::Command;
        let mut child = Command::new("cmd.exe").spawn().unwrap();
        let cwd = read_process_cwd(child.id());
        child.kill().ok();
        assert!(cwd.is_some());
    }
}
