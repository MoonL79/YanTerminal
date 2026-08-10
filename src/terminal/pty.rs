//! ConPTY pseudo-terminal wrapper with a reader thread and a child-exit
//! watcher thread.
//!
//! This module owns a Windows pseudo console ([ConPTY]) and the pipes that
//! carry the child process's input and output. Output is drained by a
//! background reader thread that forwards every chunk through an
//! [`std::sync::mpsc`] channel as [`PtyEvent::Data`], and posts the custom
//! [`WM_APP_PTY_DATA`] window message to wake the UI thread. Process exit is
//! reported as [`PtyEvent::Exited`] (and [`WM_APP_PTY_EXITED`]) by a dedicated
//! watcher thread that waits on the child process handle: the ConPTY output
//! pipe does not reliably reach EOF on exit, so the read loop alone cannot
//! observe termination.
//!
//! Every event carries the child PID so the tab manager (Task 15) can route a
//! background tab's output to the right pane and identify which tab exited.
//!
//! [ConPTY]: https://learn.microsoft.com/en-us/windows/console/pseudoconsole

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc::Sender;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, PSEUDOCONSOLE_INHERIT_CURSOR, ResizePseudoConsole,
    COORD, HPCON,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTUPINFOEXW, STARTF_USESTDHANDLES,
    UpdateProcThreadAttribute, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Custom window messages used to wake the UI thread from the PTY reader
/// thread. Defined here so Task 5's `wndproc` can reference them.
pub const WM_APP_PTY_DATA: u32 = 0x8000 + 1;
pub const WM_APP_PTY_EXITED: u32 = 0x8000 + 2;
pub const WM_APP_FG_CHANGED: u32 = 0x8000 + 3;

/// Events produced by the PTY reader thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyEvent {
    /// A chunk of output read from the pseudo console, tagged with the child
    /// PID so a multi-tab app can route it to the correct tab's pane.
    Data { pid: u32, bytes: Vec<u8> },
    /// The child process exited and the output pipe reached EOF.
    Exited { pid: u32 },
}

/// `HWND` wraps a raw pointer, which Rust's `Send` rules reject for moving
/// into a thread even though an `HWND` *value* is safe to share (the OS routes
/// messages to the window's owning thread based on the handle). This wrapper
/// makes that explicit for the reader thread.
#[derive(Clone, Copy)]
struct SendHwnd(HWND);
unsafe impl Send for SendHwnd {}

impl SendHwnd {
    /// Access the wrapped `HWND`.
    ///
    /// This is a method (not a field read) so that RFC 2229 disjoint-field
    /// capture does not copy just the `HWND` field into the reader-thread
    /// closure — the closure captures the whole `SendHwnd`, which is `Send`.
    fn get(&self) -> HWND {
        self.0
    }
}

/// A ConPTY-backed pseudo terminal running a child process.
///
/// All fields are private. Two background threads are spawned by
/// [`Self::spawn`]: a child-exit watcher (waits on the process handle) and a
/// reader (drains the output pipe). Both send [`PtyEvent`]s on the channel and
/// post the wake-up window message.
pub struct Pty {
    /// Write side of the input pipe; the child reads its stdin from here.
    writer: OwnedHandle,
    /// The pseudo console object.
    hpc: HPCON,
    /// PID of the child process.
    pid: u32,
}

impl Pty {
    /// Launch `command` with `args` in the current working directory `cwd`
    /// inside a new pseudo console sized `columns` x `rows`.
    ///
    /// Two threads are spawned before this function returns: a watcher that
    /// waits on the child process handle and reports [`PtyEvent::Exited`] (and
    /// posts [`WM_APP_PTY_EXITED`]) when it terminates, and a reader that
    /// forwards every output chunk as [`PtyEvent::Data`] on `tx` and posts
    /// [`WM_APP_PTY_DATA`] to `hwnd`.
    pub fn spawn(
        command: &str,
        args: &[String],
        cwd: Option<&str>,
        columns: u16,
        rows: u16,
        tx: Sender<PtyEvent>,
        hwnd: HWND,
    ) -> std::io::Result<Pty> {
        unsafe {
            // 1. Create the input and output pipes. The handles passed to
            //    `CreatePseudoConsole` must be *inheritable* so the ConHost
            //    process it spawns can connect them to the child; a
            //    non-inheritable pipe leaves the child with no working console
            //    (it starts, then hangs silent). The child launched below does
            //    not inherit them because we pass `bInheritHandles = false`.
            let pipe_attr = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: true.into(),
            };

            let mut input_read_handle = HANDLE::default();
            let mut input_write_handle = HANDLE::default();
            let mut output_read_handle = HANDLE::default();
            let mut output_write_handle = HANDLE::default();

            CreatePipe(
                &mut input_read_handle,
                &mut input_write_handle,
                Some(&pipe_attr),
                0,
            )
            .map_err(to_io)?;
            CreatePipe(
                &mut output_read_handle,
                &mut output_write_handle,
                Some(&pipe_attr),
                0,
            )
            .map_err(to_io)?;

            let input_read = OwnedHandle::from_raw_handle(input_read_handle.0);
            let input_write = OwnedHandle::from_raw_handle(input_write_handle.0);
            let output_read = OwnedHandle::from_raw_handle(output_read_handle.0);
            let output_write = OwnedHandle::from_raw_handle(output_write_handle.0);

            // 2. Create the pseudo console.
            let size = COORD {
                X: columns as i16,
                Y: rows as i16,
            };
            let hpc = match CreatePseudoConsole(
                size,
                HANDLE(input_read.as_raw_handle()),
                HANDLE(output_write.as_raw_handle()),
                PSEUDOCONSOLE_INHERIT_CURSOR,
            ) {
                Ok(hpc) => hpc,
                Err(e) => {
                    drop(input_read);
                    drop(input_write);
                    drop(output_read);
                    drop(output_write);
                    return Err(to_io(e));
                }
            };

            // ConPTY already duplicated these two; our copies must be closed
            // so they do not leak (closing them here does not affect the child).
            drop(input_read);
            drop(output_write);

            // 3. Build the command line (program token + args, each quoted per
            //    cmd/CommandLineToArgvW rules) and wide buffers for the Win32
            //    call. The buffers must outlive CreateProcessW.
            let command_line = build_command_line(command, args);
            let mut command_line_wide = to_wide(&command_line);
            let cwd_wide = cwd.map(to_wide);
            let cwd_pcwstr = match &cwd_wide {
                Some(wide) => PCWSTR(wide.as_ptr()),
                None => PCWSTR::null(),
            };

            // 4. Set up STARTUPINFOEXW with the pseudo console in the process
            //    thread attribute list.
            let mut startup_info = STARTUPINFOEXW::default();
            startup_info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            // ConPTY children must not inherit the parent's standard handles;
            // `STARTF_USESTDHANDLES` with null std handles (the default here)
            // makes CreateProcessW give the child clean handles that the
            // ConHost then wires to the pseudo console. Without this flag a
            // console child inherits the parent's console and dies with
            // STATUS_DLL_INIT_FAILED (0xC0000142) at startup.
            startup_info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;

            //    Two-call pattern: the first call (null list) only returns the
            //    required buffer size, failing with ERROR_INSUFFICIENT_BUFFER
            //    (0x7A) — that failure is expected and ignored here.
            let mut attr_list_size: usize = 0;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut attr_list_size);

            let mut attr_list_buf = vec![0u8; attr_list_size];
            let attr_list =
                LPPROC_THREAD_ATTRIBUTE_LIST(attr_list_buf.as_mut_ptr() as *mut c_void);

            if let Err(e) =
                InitializeProcThreadAttributeList(Some(attr_list), 1, None, &mut attr_list_size)
            {
                ClosePseudoConsole(hpc);
                return Err(to_io(e));
            }
            // NOTE: `lpValue` must be the HPCON handle *value*, not a pointer
            // to the `hpc` variable. ConPTY's attribute list stores the raw
            // value (the official samples pass `hPC` by value); passing
            // `&hpc` would store the address of the local variable, which the
            // ConHost resolves to a bogus pseudo console and the child then
            // fails to start (STATUS_DLL_INIT_FAILED, 0xC0000142).
            if let Err(e) = UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(hpc.0 as *const c_void),
                size_of::<HPCON>(),
                None,
                None,
            ) {
                DeleteProcThreadAttributeList(attr_list);
                ClosePseudoConsole(hpc);
                return Err(to_io(e));
            }
            startup_info.lpAttributeList = attr_list;

            // 5. Launch the child process attached to the pseudo console.
            //    `lpApplicationName` is left null: a bare command like
            //    "cmd.exe" would otherwise only be looked up in the current
            //    directory (CreateProcessW does *not* search PATH for a
            //    partial application name). With a null application name, the
            //    first token of the command line is resolved via the standard
            //    search path, which is the documented, robust form (and the
            //    one the official ConPTY sample uses).
            let mut process_info = PROCESS_INFORMATION::default();
            let create_result = CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(command_line_wide.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                None,
                cwd_pcwstr,
                &startup_info.StartupInfo,
                &mut process_info,
            );
            DeleteProcThreadAttributeList(attr_list);
            if let Err(e) = create_result {
                ClosePseudoConsole(hpc);
                return Err(to_io(e));
            }

            // The child process handle is the one we keep; the thread handle is
            // released immediately.
            let _child_thread = OwnedHandle::from_raw_handle(process_info.hThread.0);
            let child = OwnedHandle::from_raw_handle(process_info.hProcess.0);
            let pid = process_info.dwProcessId;

            // 6. Child-exit watcher thread. The ConPTY output pipe does NOT
            //    reliably reach EOF when the child exits (verified empirically:
            //    ReadFile stays blocked on the output handle even after the
            //    process is gone — the `--headless` conhost server keeps the
            //    write end open for the life of the HPCON), so the reader alone
            //    can never observe the exit. This thread waits on the process
            //    handle and reports [`PtyEvent::Exited`] the moment it
            //    terminates. `close_tab_by_pid` is idempotent, so the reader's
            //    own EOF-based Exited (when the app shuts the PTY down) is a
            //    harmless duplicate.
            let hwnd_watch = SendHwnd(hwnd);
            let tx_watch = tx.clone();
            std::thread::spawn(move || {
                let _ = WaitForSingleObject(HANDLE(child.as_raw_handle()), INFINITE);
                let _ = tx_watch.send(PtyEvent::Exited { pid });
                let _ =
                    PostMessageW(Some(hwnd_watch.get()), WM_APP_PTY_EXITED, WPARAM(0), LPARAM(0));
            });

            // 7. Reader thread: drain output_read, forward data on the channel
            //    and wake the UI thread. `output_read` is moved into the thread
            //    and closes when the thread ends. The child handle is owned by
            //    the watcher above, so this thread only ever sees the pipe.
            let hwnd = SendHwnd(hwnd);
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    let mut n: u32 = 0;
                    let read_result = ReadFile(
                        HANDLE(output_read.as_raw_handle()),
                        Some(&mut buf),
                        Some(&mut n),
                        None,
                    );
                    match read_result {
                        // Data received: forward it (tagged with the child PID)
                        // and poke the UI.
                        Ok(()) if n > 0 => {
                            let chunk = buf[..n as usize].to_vec();
                            if tx.send(PtyEvent::Data { pid, bytes: chunk }).is_err() {
                                break; // receiver gone
                            }
                            let _ =
                                PostMessageW(Some(hwnd.get()), WM_APP_PTY_DATA, WPARAM(0), LPARAM(0));
                        }
                        // EOF (n == 0) or a read error: the pipe is closed,
                        // so the process has exited.
                        _ => break,
                    }
                }
                let _ = tx.send(PtyEvent::Exited { pid });
                let _ = PostMessageW(Some(hwnd.get()), WM_APP_PTY_EXITED, WPARAM(0), LPARAM(0));
            });

            Ok(Pty {
                writer: input_write,
                hpc,
                pid,
            })
        }
    }

    /// The PID of the child process.
    pub fn child_pid(&self) -> u32 {
        self.pid
    }

    /// Write raw bytes into the pseudo console's input pipe.
    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        let handle = HANDLE(self.writer.as_raw_handle());
        let mut offset = 0;
        while offset < bytes.len() {
            let mut written: u32 = 0;
            unsafe {
                WriteFile(handle, Some(&bytes[offset..]), Some(&mut written), None)
                    .map_err(to_io)?;
            }
            if written == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "ConPTY input pipe accepted 0 bytes",
                ));
            }
            offset += written as usize;
        }
        Ok(())
    }

    /// Resize the pseudo console.
    pub fn resize(&self, columns: u16, rows: u16) -> std::io::Result<()> {
        let size = COORD {
            X: columns as i16,
            Y: rows as i16,
        };
        unsafe { ResizePseudoConsole(self.hpc, size).map_err(to_io) }
    }

    /// Shut the pseudo terminal down.
    ///
    /// Closing the pseudo console makes the reader thread's blocked
    /// [`ReadFile`] return EOF, which causes it to send [`PtyEvent::Exited`]
    /// and then close its output-pipe handle. The input-pipe writer and child
    /// process handles are released when the `Pty` is dropped.
    pub fn shutdown(&mut self) {
        if self.hpc.0 != 0 {
            unsafe { ClosePseudoConsole(self.hpc) };
            self.hpc = HPCON(0);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Encode a Rust string as a null-terminated UTF-16 buffer for Win32 calls.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Map a windows-rs error to a `std::io::Error`, extracting the Win32 error
/// code from the low 16 bits of the HRESULT (all the APIs used here report
/// `HRESULT_FROM_WIN32`-encoded system errors).
fn to_io(e: windows::core::Error) -> std::io::Error {
    std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

/// Build a Windows command line from a program path and its arguments.
///
/// The program token is wrapped in quotes when it contains whitespace (this is
/// required both for `CommandLineToArgvW`-style parsing and so
/// [`CreateProcessW`] resolves a space-containing path correctly). Every
/// argument is quoted with the standard backslash / quote escaping rules:
/// a run of backslashes preceding a quote is doubled, embedded quotes are
/// backslash-escaped, and the token is wrapped in quotes when it contains
/// whitespace.
fn build_command_line(command: &str, args: &[String]) -> String {
    let mut line = quote_windows_arg(command);
    for arg in args {
        line.push(' ');
        line.push_str(&quote_windows_arg(arg));
    }
    line
}

/// Quote one token for the Windows command line.
fn quote_windows_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quotes = arg.contains([' ', '\t', '"']);
    let mut out = String::with_capacity(arg.len() + 2);
    if needs_quotes {
        out.push('"');
    }

    let mut n_backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => n_backslashes += 1,
            '"' => {
                // Double the preceding backslashes, then escape the quote.
                for _ in 0..(n_backslashes * 2 + 1) {
                    out.push('\\');
                }
                n_backslashes = 0;
                out.push('"');
            }
            other => {
                for _ in 0..n_backslashes {
                    out.push('\\');
                }
                n_backslashes = 0;
                out.push(other);
            }
        }
    }

    if needs_quotes {
        // Trailing backslashes must be doubled before the closing quote.
        for _ in 0..(n_backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
    } else {
        for _ in 0..n_backslashes {
            out.push('\\');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    #[ignore] // needs a real Windows session; CI / headless environments may not run it
    fn spawn_cmd_echo() {
        let (tx, rx) = mpsc::channel();
        let pty = Pty::spawn("cmd.exe", &[], None, 80, 24, tx, HWND::default()).unwrap();
        pty.write(b"echo hello-from-pty\r").unwrap();
        // Collect output until the marker shows up or we time out.
        let mut out = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while out.find("hello-from-pty").is_none() && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { bytes, .. }) => {
                    // ConPTY sessions are VT-enabled, so cmd.exe opens with a
                    // cursor-position query (ESC[6n) and blocks until answered.
                    // The emulation layer (Task 15) answers these; this test
                    // drives the Pty raw, so reply with the starting position.
                    if bytes.windows(4).any(|w| w == b"\x1b[6n") {
                        pty.write(b"\x1b[1;1R").ok();
                    }
                    out.push_str(&String::from_utf8_lossy(&bytes));
                }
                Ok(PtyEvent::Exited { .. }) => break,
                Err(_) => {}
            }
        }
        assert!(out.contains("hello-from-pty"), "got: {}", out);
        pty.write(b"exit\r").ok();
    }

    #[test]
    #[ignore] // needs a real Windows session; CI / headless environments may not run it
    fn backspace_byte_semantics_in_cmd() {
        // Ground truth for the user-reported "backspace deletes everything
        // before a space / the whole line" bug. The app maps Backspace to
        // `\x08` (BS); ConPTY converts that into Ctrl+H word-delete semantics,
        // so cmd's submitted line loses the whole preceding word. The ConPTY
        // convention is `\x7f` (DEL) for backspace. This test feeds one line
        // with each byte and asserts on the command cmd actually runs.
        let (tx, rx) = mpsc::channel();
        let pty = Pty::spawn("cmd.exe", &[], None, 80, 24, tx, HWND::default()).unwrap();

        fn collect(
            pty: &Pty,
            rx: &mpsc::Receiver<PtyEvent>,
            until: impl Fn(&str) -> bool,
        ) -> String {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            let mut out = String::new();
            while !until(&out) && std::time::Instant::now() < deadline {
                match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                    Ok(PtyEvent::Data { bytes, .. }) => {
                        let text = String::from_utf8_lossy(&bytes);
                        // Reply to every cursor-position query; cmd blocks on it
                        // and a reply that races its read is lost.
                        if text.contains("\x1b[6n") {
                            pty.write(b"\x1b[1;1R").ok();
                        }
                        out.push_str(&text);
                    }
                    Ok(PtyEvent::Exited { .. }) => break,
                    Err(_) => {}
                }
            }
            out
        }

        // cmd's "command not recognized" error, in either the zh-CN or en-US
        // system locale.
        let errored = |out: &str| out.contains("不是内部") || out.contains("not recognized");

        // Wait for cmd's banner so the first command does not race startup.
        collect(&pty, &rx, |out| out.contains("Microsoft Windows"));

        // \x08 (BS, the app's current byte) — reproduce the word-eat bug:
        // `abc def` + backspace + `xyz` → the edited line is `abc xyz`
        // (the whole preceding word, space included, was deleted).
        pty.write(b"abc def\x08xyz\r").unwrap();
        let out1 = collect(&pty, &rx, errored);
        assert!(
            out1.contains("abc xyz"),
            "expected \\x08 to eat the word; got output:\n{out1}"
        );

        // \x7f (DEL, the candidate fix) — one character only:
        // `ghi jkl` + backspace + `xyz` → the edited line is `ghi jkxyz`.
        pty.write(b"ghi jkl\x7fxyz\r").unwrap();
        let out2 = collect(&pty, &rx, errored);
        assert!(
            out2.contains("ghi jkxyz"),
            "expected \\x7f to delete one character; got output:\n{out2}"
        );

        pty.write(b"exit\r").ok();
    }

    /// Whether a Win32 process with `pid` is still running (`STILL_ACTIVE`).
    fn process_is_alive(pid: u32) -> bool {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => {
                    let mut code: u32 = 0;
                    let _ = GetExitCodeProcess(h, &mut code);
                    let _ = CloseHandle(h);
                    code == 259 // STILL_ACTIVE
                }
                Err(_) => false,
            }
        }
    }

    /// Poll until `pid` is gone or `timeout` elapses. True once it is gone.
    fn wait_process_dead(pid: u32, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if !process_is_alive(pid) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        !process_is_alive(pid)
    }

    /// True once elvish has rendered its prompt into `out`. Elvish positions
    /// its cursor on the prompt line with a CUP escape at the prompt column
    /// (`ESC[<row>;6H`); the row depends on the daemon state (see the elvish
    /// test below), so any row is accepted. `~>` and `❯` are text fallbacks.
    fn elvish_prompt_rendered(out: &str) -> bool {
        if out.contains("~>") || out.contains('❯') {
            return true;
        }
        let b = out.as_bytes();
        let mut i = 0;
        while i + 3 < b.len() {
            if b[i] == b'\x1b' && b[i + 1] == b'[' {
                let mut j = i + 2;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                if j + 2 < b.len() && b[j] == b';' && b[j + 1] == b'6' && b[j + 2] == b'H' {
                    return true;
                }
                i = j;
            }
            i += 1;
        }
        false
    }

    /// Deterministic probe of the exit-detection path (#66): when the child
    /// process exits, the reader thread must surface `PtyEvent::Exited` so the
    /// app can close the tab. cmd is the simplest probe — type `exit`, confirm
    /// the process actually terminates, then await the event.
    #[test]
    #[ignore] // needs a real Windows session; CI / headless environments may not run it
    fn pty_reports_exit_when_cmd_exits() {
        let (tx, rx) = mpsc::channel();
        let pty = Pty::spawn("cmd.exe", &[], None, 80, 24, tx, HWND::default()).unwrap();
        let pid = pty.child_pid();

        // Wait for cmd's banner so `exit` lands at an interactive prompt.
        let mut out = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.contains("Microsoft") && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { bytes, .. }) => {
                    let text = String::from_utf8_lossy(&bytes);
                    if text.contains("\x1b[6n") {
                        pty.write(b"\x1b[1;1R").ok();
                    }
                    out.push_str(&text);
                }
                Ok(PtyEvent::Exited { .. }) => break, // exited before the banner
                Err(_) => {}
            }
        }
        assert!(out.contains("Microsoft"), "cmd banner did not appear: {out:?}");

        // Type exit, then confirm the child process really terminates.
        pty.write(b"exit\r").ok();
        assert!(
            wait_process_dead(pid, std::time::Duration::from_secs(5)),
            "cmd (pid {pid}) did not terminate after `exit`"
        );

        // The reader thread must now surface Exited.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut exited = false;
        while !exited && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { .. }) => {}
                Ok(PtyEvent::Exited { .. }) => exited = true,
                Err(_) => {}
            }
        }
        assert!(
            exited,
            "PtyEvent::Exited never arrived after cmd (pid {pid}) terminated"
        );
    }

    /// Harshest possible exit: TerminateProcess the child outright. If the
    /// reader thread still does not surface `PtyEvent::Exited`, the output-pipe
    /// EOF alone cannot be trusted for exit detection and the reader must also
    /// watch the child process handle (#66).
    #[test]
    #[ignore] // needs a real Windows session; CI / headless environments may not run it
    fn pty_reports_exit_when_child_terminated() {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_TERMINATE,
        };

        let (tx, rx) = mpsc::channel();
        let pty = Pty::spawn("cmd.exe", &[], None, 80, 24, tx, HWND::default()).unwrap();
        let pid = pty.child_pid();

        // Reach an interactive prompt (proves the ConPTY + CPR wiring works).
        let mut out = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.contains("Microsoft") && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { bytes, .. }) => {
                    let text = String::from_utf8_lossy(&bytes);
                    if text.contains("\x1b[6n") {
                        pty.write(b"\x1b[1;1R").ok();
                    }
                    out.push_str(&text);
                }
                Ok(PtyEvent::Exited { .. }) => break,
                Err(_) => {}
            }
        }
        assert!(out.contains("Microsoft"), "cmd banner did not appear: {out:?}");

        // Kill the child outright.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, false, pid).expect("open child");
            TerminateProcess(h, 0).expect("terminate child");
            CloseHandle(h).expect("close handle");
        }
        assert!(
            wait_process_dead(pid, std::time::Duration::from_secs(3)),
            "child (pid {pid}) did not die after TerminateProcess"
        );

        // The reader thread must now surface Exited.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut got = false;
        while !got && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { .. }) => {}
                Ok(PtyEvent::Exited { .. }) => got = true,
                Err(_) => {}
            }
        }
        assert!(
            got,
            "PtyEvent::Exited never arrived after child (pid {pid}) was terminated"
        );
    }

    /// The user's exact flow (#66): elvish at a prompt, Ctrl+D → the shell
    /// exits → the reader must report `PtyEvent::Exited` so the app can close
    /// the tab and collapse the drop-down.
    #[test]
    #[ignore] // needs a real Windows session (spawns the user's elvish)
    fn pty_reports_exit_when_elvish_ctrl_d() {
        let (tx, rx) = mpsc::channel();
        let shell = r"C:\Users\LUOYINGYING\scoop\shims\elvish.exe";
        let pty = Pty::spawn(shell, &[], None, 80, 24, tx, HWND::default()).unwrap();
        let pid = pty.child_pid();

        // Wait for elvish's rendered prompt, replying to its DSR query. Elvish
        // blocks on the cursor report at startup, so the reply is load-bearing.
        //
        // The prompt is detected by the cursor-position (CUP) escape at the
        // prompt column: elvish places the cursor on the prompt line at column 6
        // (`ESC[<row>;6H`), and the row varies with whether the daemon was
        // reachable. When the daemon is running the prompt sits on row 1; when
        // it is not (ConPTY clients sit in a Job that forbids
        // CREATE_BREAKAWAY_FROM_JOB, so elvish under ConPTY can never spawn its
        // own daemon) elvish prints a "Daemon-related functions" notice that
        // pushes the prompt down — row 7 for the standard notice. `~>` / `❯`
        // are kept as text-marker fallbacks for default prompts.
        let mut out = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !elvish_prompt_rendered(&out) && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { bytes, .. }) => {
                    let text = String::from_utf8_lossy(&bytes);
                    if text.contains("\x1b[6n") {
                        pty.write(b"\x1b[1;1R").ok();
                    }
                    out.push_str(&text);
                }
                Ok(PtyEvent::Exited { .. }) => break,
                Err(_) => {}
            }
        }
        eprintln!(
            "elvish startup ({} bytes): {:?}",
            out.len(),
            out.chars().take(200).collect::<String>()
        );
        assert!(
            elvish_prompt_rendered(&out),
            "elvish prompt did not appear; output: {:?}",
            out.chars().take(220).collect::<String>()
        );

        // Ctrl+D (0x04) exits elvish at the prompt; fall back to `exit\r`.
        pty.write(b"\x04").ok();
        if !wait_process_dead(pid, std::time::Duration::from_secs(2)) {
            pty.write(b"exit\r").ok();
        }
        assert!(
            wait_process_dead(pid, std::time::Duration::from_secs(5)),
            "elvish (pid {pid}) did not terminate after Ctrl+D"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut exited = false;
        while !exited && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(PtyEvent::Data { .. }) => {}
                Ok(PtyEvent::Exited { .. }) => exited = true,
                Err(_) => {}
            }
        }
        assert!(
            exited,
            "PtyEvent::Exited never arrived after elvish (pid {pid}) exited"
        );
    }
}
