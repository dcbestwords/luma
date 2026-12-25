//! Console output helpers.
//!
//! The binary is linked with the Windows GUI subsystem, so starting Luma never opens a console
//! window. With a console-subsystem binary Windows allocates a terminal for the resident process,
//! and closing that terminal terminates the process.
//!
//! Two consequences are handled here:
//!
//! * The arguments that print and exit (`--help`, `--version`, `--list-apps`) have to attach to
//!   the console of the process that started Luma; a GUI process has no console of its own.
//! * Every write must tolerate a missing console. `println!` / `eprintln!` panic when the standard
//!   handle is invalid, which would take the resident process down.

use std::io::Write;

/// Writes `text` to standard output, ignoring a missing or broken console.
pub fn out(text: &str) {
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// Writes `text` followed by a newline to standard error, ignoring a missing or broken console.
pub fn err(text: &str) {
    let mut stderr = std::io::stderr();
    let _ = stderr.write_all(text.as_bytes());
    let _ = stderr.write_all(b"\n");
    let _ = stderr.flush();
}

/// Makes the arguments that print and exit visible to the user.
///
/// This must only be called for those arguments. The resident instance must never attach to a
/// console: a process attached to a console is terminated when that console is closed.
#[cfg(target_os = "windows")]
pub fn attach_console_for_output() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };

    // Standard handles that are already valid (inherited or redirected, for example
    // `luma --version > out.txt`) must be kept as they are.
    if unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok() {
        return;
    }

    // Share the terminal that started Luma. Nothing is allocated when there is no such terminal:
    // Luma must never open a console window of its own.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }

    // Attaching does not repoint the standard handles, so reopen the console output device.
    let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open("CONOUT$") else {
        return;
    };
    let handle = HANDLE(file.as_raw_handle() as *mut core::ffi::c_void);
    unsafe {
        let _ = SetStdHandle(STD_OUTPUT_HANDLE, handle);
        let _ = SetStdHandle(STD_ERROR_HANDLE, handle);
    }
    // The standard handles now refer to this descriptor; closing it would invalidate them.
    std::mem::forget(file);
}

/// No-op outside Windows: the process already shares the terminal that started it.
#[cfg(not(target_os = "windows"))]
pub fn attach_console_for_output() {}
