//! Whole-disk file search backed by a running Everything instance.
//!
//! Luma never indexes the file system itself: Everything already keeps a NTFS USN index of every
//! local volume behind its service, so a query here is one IPC round trip. The client talks the
//! raw `WM_COPYDATA` protocol instead of loading `Everything64.dll`, which keeps the launcher a
//! single self-contained executable and avoids redistributing a third-party binary.
//!
//! Layout of the two structs involved (Everything 1.4 SDK, `EVERYTHING_IPC_QUERY` and
//! `EVERYTHING_IPC_LIST`):
//!
//! ```text
//! query:  DWORD reply_hwnd, reply_copydata_message, search_flags, offset, max_results;
//!         WCHAR search_string[];              // null terminated, directly after the header
//! reply:  DWORD totitems, numitems, offset;
//!         struct { DWORD flags, filename_offset, fullpath_offset } items[];
//!         // strings live at byte offsets relative to the start of the reply
//! ```
//!
//! Handles are 32 bits wide on the wire even on x64, so `reply_hwnd` is truncated.

use std::time::Duration;

/// Default cap on the wait for a reply. Everything answers in milliseconds when it is healthy; a
/// stuck instance must not hold the caller longer than this.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(300);

/// One row of a file search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHit {
    /// Full path as Everything reported it.
    pub path: String,
    /// Last path component, used as the row title.
    pub name: String,
    pub is_dir: bool,
}

/// Whether a usable Everything instance was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// A window is there and it accepted our query.
    Ready,
    /// No Everything window: not installed, or not running.
    NotRunning,
}

/// One query, including how long the IPC round trip took.
#[derive(Debug)]
pub struct Search {
    pub hits: Vec<FileHit>,
    pub elapsed: Duration,
    /// Rows Everything could return in total, before `limit` cut them.
    pub total: usize,
}

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{probe, query};

#[cfg(not(target_os = "windows"))]
mod other;
#[cfg(not(target_os = "windows"))]
pub use other::{probe, query};