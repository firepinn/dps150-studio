// SPDX-License-Identifier: GPL-3.0-only
//! The console on Windows. The release build is a windowed program, so
//! starting it opens no console window; but then `dps150-studio mcp --help`
//! or `mcp setup`, typed in a terminal, would print nowhere. For those this
//! borrows the terminal's console. An MCP client starts the program with
//! pipes instead, and a redirection with a file; both are left alone.
//!
//! The terminal does not wait for a windowed program, so its prompt may come
//! back before the text; `| more` (or any pipe) makes it wait.

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn use_parent_console() {
    use std::os::windows::io::IntoRawHandle;

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };

    let missing = |id: STD_HANDLE| {
        // SAFETY: GetStdHandle takes one of the STD_* constants and returns a
        // handle value; it reads and writes no memory of ours.
        let h: HANDLE = unsafe { GetStdHandle(id) };
        h.is_null() || h == INVALID_HANDLE_VALUE
    };
    if !missing(STD_OUTPUT_HANDLE) {
        return;
    }
    // SAFETY: AttachConsole takes a process id (here the parent's, by the
    // constant) and fails harmlessly when that process has no console.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return;
    }
    for (id, name, write) in [
        (STD_INPUT_HANDLE, "CONIN$", false),
        (STD_OUTPUT_HANDLE, "CONOUT$", true),
        (STD_ERROR_HANDLE, "CONOUT$", true),
    ] {
        if !missing(id) {
            continue;
        }
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(write)
            .open(name)
        else {
            continue;
        };
        // SAFETY: the handle is open and owned by nobody else once
        // into_raw_handle has given it up; the standard handle table keeps it
        // for the rest of the process.
        unsafe { SetStdHandle(id, f.into_raw_handle() as HANDLE) };
    }
}

#[cfg(not(windows))]
pub fn use_parent_console() {}
