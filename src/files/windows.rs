//! Windows backend: the Everything IPC protocol over `WM_COPYDATA`.
//!
//! A query is sent to Everything's hidden `EVERYTHING_TASKBAR_NOTIFICATION` window; Everything
//! answers by `SendMessage`-ing the result list back to a window of ours, so this thread has to
//! pump messages while it waits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, HWND_MESSAGE,
    MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SendMessageW, SW_SHOWNORMAL, TranslateMessage,
    WINDOW_STYLE, WINDOW_EX_STYLE, WNDCLASSW, WM_COPYDATA,
};

use super::{Availability, FileHit, Search};

/// Everything's hidden notification window accepts IPC queries.
const IPC_WNDCLASS: PCWSTR = w!("EVERYTHING_TASKBAR_NOTIFICATION");
/// `EVERYTHING_IPC_COPYDATAQUERYW`: query with a UTF-16 search string.
const IPC_COPYDATA_QUERYW: usize = 2;
/// Echoed back in the reply's `dwData`; any value works as long as both sides agree.
const REPLY_MESSAGE: usize = 0x8A11;
/// `EVERYTHING_IPC_FOLDER` in an item's flags.
const IPC_FOLDER: u32 = 0x0000_0001;
/// Our window class for receiving replies.
const CLIENT_WNDCLASS: PCWSTR = w!("LumaEverythingIpc");

/// The `COPYDATASTRUCT` layout; the windows crate keeps it behind a feature this binary does not
/// otherwise need, and the struct is three fields.
#[repr(C)]
struct CopyData {
    dw_data: usize,
    cb_data: u32,
    lp_data: *const core::ffi::c_void,
}

/// Reply bytes copied by the window procedure and parsed by [`query`] afterwards.
static RAW_REPLY: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static REPLY_READY: AtomicBool = AtomicBool::new(false);

/// True when an Everything window is present and therefore able to answer queries.
pub fn probe() -> Availability {
    match unsafe { FindWindowW(IPC_WNDCLASS, None) } {
        Ok(hwnd) if !hwnd.is_invalid() => Availability::Ready,
        _ => Availability::NotRunning,
    }
}

/// Runs one query and waits at most `timeout` for the reply.
pub fn query(text: &str, limit: usize, timeout: Duration) -> Result<Search, String> {
    let everything = match unsafe { FindWindowW(IPC_WNDCLASS, None) } {
        Ok(hwnd) if !hwnd.is_invalid() => hwnd,
        _ => return Err("未检测到正在运行的 Everything".to_owned()),
    };
    let client = ClientWindow::create()?;

    // The query header is five DWORDs followed by the null-terminated UTF-16 search string.
    let mut payload: Vec<u8> = Vec::with_capacity(20 + (text.len() + 1) * 2);
    let reply_hwnd = (client.hwnd.0 as usize) as u32;
    payload.extend_from_slice(&reply_hwnd.to_le_bytes());
    payload.extend_from_slice(&(REPLY_MESSAGE as u32).to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes()); // search_flags: no match-case/path/regex
    payload.extend_from_slice(&0u32.to_le_bytes()); // offset
    payload.extend_from_slice(&(limit as u32).to_le_bytes());
    for unit in text.encode_utf16() {
        payload.extend_from_slice(&unit.to_le_bytes());
    }
    payload.extend_from_slice(&0u16.to_le_bytes());

    REPLY_READY.store(false, Ordering::Release);
    if let Ok(mut slot) = RAW_REPLY.lock() {
        slot.clear();
    }

    let copy = CopyData {
        dw_data: IPC_COPYDATA_QUERYW,
        cb_data: payload.len() as u32,
        lp_data: payload.as_ptr().cast(),
    };
    let started = Instant::now();
    let accepted = unsafe {
        SendMessageW(
            everything,
            WM_COPYDATA,
            Some(WPARAM(client.hwnd.0 as usize)),
            Some(LPARAM((&copy as *const CopyData) as isize)),
        )
    };
    if accepted.0 == 0 {
        return Err("Everything 拒绝了查询请求（IPC 未被接受）".to_owned());
    }

    // Everything answers from its own thread; pump ours until the reply lands or time is up.
    let deadline = started + timeout;
    let mut message = MSG::default();
    while Instant::now() < deadline {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if REPLY_READY.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let elapsed = started.elapsed();
    if !REPLY_READY.load(Ordering::Acquire) {
        return Err(format!("Everything 在 {} ms 内没有回应", timeout.as_millis()));
    }
    drop(client);

    let raw = RAW_REPLY
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or_default();
    let (hits, total) = parse_reply(&raw)?;
    Ok(Search {
        hits,
        elapsed,
        total,
    })
}

/// A message-only window whose procedure collects the reply.
struct ClientWindow {
    hwnd: HWND,
}

impl ClientWindow {
    fn create() -> Result<Self, String> {
        static REGISTERED: OnceLock<()> = OnceLock::new();
        REGISTERED.get_or_init(|| unsafe {
            let class = WNDCLASSW {
                style: Default::default(),
                lpfnWndProc: Some(client_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: HINSTANCE::default(),
                hIcon: Default::default(),
                hCursor: Default::default(),
                hbrBackground: Default::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: CLIENT_WNDCLASS,
            };
            // A duplicate class name only means a previous query in this process registered it.
            let _ = RegisterClassW(&class);
        });
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLIENT_WNDCLASS,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|error| format!("无法创建 IPC 接收窗口：{error}"))?;
        Ok(Self { hwnd })
    }
}

impl Drop for ClientWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn client_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_COPYDATA {
        let copy = unsafe { &*(lparam.0 as *const CopyData) };
        if copy.dw_data == REPLY_MESSAGE && !copy.lp_data.is_null() && copy.cb_data > 0 {
            let bytes =
                unsafe { std::slice::from_raw_parts(copy.lp_data.cast::<u8>(), copy.cb_data as usize) };
            if let Ok(mut slot) = RAW_REPLY.lock() {
                slot.clear();
                slot.extend_from_slice(bytes);
            }
            REPLY_READY.store(true, Ordering::Release);
            return LRESULT(1);
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Reads an `EVERYTHING_IPC_LIST` out of the reply bytes.
///
/// The 1.4 reply header is seven DWORDs — `totfolders, totfiles, totitems, numfolders, numfiles,
/// numitems, offset` — followed by `numitems` records of `{flags, name_offset, path_offset}`, 12
/// bytes each. The strings sit after the records; `name_offset` points at the file or folder name
/// and `path_offset` at its **parent directory** (despite the `fullpath` name in the SDK docs), so
/// the full path is assembled here. Every offset is a byte offset from the start of the reply.
///
/// The three-DWORD header in the C example on voidtools' site does not match 1.4.1, so this layout
/// was verified against a live instance instead.
///
/// Every offset comes from another process, so each one is bounds-checked against the buffer the
/// message marshaller copied into ours; a truncated or unexpected reply is an error, never a read
/// past the end.
fn parse_reply(raw: &[u8]) -> Result<(Vec<FileHit>, usize), String> {
    const HEADER: usize = 28;
    const RECORD: usize = 12;
    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes = raw.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    if raw.len() < HEADER {
        return Err(reply_error(raw, "回包短于表头"));
    }
    let total = read_u32(8).ok_or_else(|| reply_error(raw, "缺少表头"))? as usize;
    let count = read_u32(20).ok_or_else(|| reply_error(raw, "缺少表头"))? as usize;
    let mut hits = Vec::with_capacity(count.min(256));
    for index in 0..count {
        let item = HEADER + index * RECORD;
        let flags = read_u32(item).ok_or_else(|| reply_error(raw, "条目越界"))?;
        let name_offset = read_u32(item + 4).ok_or_else(|| reply_error(raw, "条目越界"))? as usize;
        let path_offset = read_u32(item + 8).ok_or_else(|| reply_error(raw, "条目越界"))? as usize;
        let name = read_wide(raw, name_offset).ok_or_else(|| reply_error(raw, "名称越界"))?;
        let parent = read_wide(raw, path_offset).ok_or_else(|| reply_error(raw, "路径越界"))?;
        if name.is_empty() {
            continue;
        }
        let path = if parent.is_empty() || parent.ends_with('\\') {
            format!("{parent}{name}")
        } else {
            format!("{parent}\\{name}")
        };
        hits.push(FileHit {
            path,
            name,
            is_dir: flags & IPC_FOLDER != 0,
        });
    }
    Ok((hits, total))
}

/// First bytes of a reply that could not be parsed, for the diagnostic log.
fn reply_error(raw: &[u8], what: &str) -> String {
    // Keep the whole reply around: the structure can only be worked out from the bytes.
    let dump = std::env::temp_dir().join("luma-ipc-dump.bin");
    let _ = std::fs::write(&dump, raw);
    let head: Vec<String> = raw
        .iter()
        .take(32)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "Everything 回包无法解析（{what}；{} 字节，已写入 {}）：{}",
        raw.len(),
        dump.display(),
        head.join(" ")
    )
}

/// Reads a null-terminated UTF-16 string starting at a byte offset into `raw`.
fn read_wide(raw: &[u8], offset: usize) -> Option<String> {
    let mut units = Vec::new();
    let mut cursor = offset;
    loop {
        let bytes = raw.get(cursor..cursor.checked_add(2)?)?;
        let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
        cursor += 2;
        if unit == 0 {
            break;
        }
        units.push(unit);
        if units.len() > 32768 {
            return None;
        }
    }
    Some(String::from_utf16_lossy(&units))
}

/// Shows `path` in Explorer with the file selected. Uses `explorer.exe /select,` because there is
/// no Shell API for "reveal" that works for both files and folders.
pub fn reveal(path: &str) -> Result<(), String> {
    let explorer = to_wide("explorer.exe");
    let params = to_wide(&format!("/select,\"{path}\""));
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR::null(),
            PCWSTR(explorer.as_ptr()),
            PCWSTR(params.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        return Err(format!("资源管理器没有响应（代码 {}）", result.0 as isize));
    }
    Ok(())
}

/// UTF-16 buffer with a terminating NUL for the wide Win32 calls.
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds an `EVERYTHING_IPC_LIST` the way Everything 1.4 lays it out: a seven-DWORD header, a
    /// record per item and the string pool after them.
    fn reply(items: &[(u32, &str, &str)]) -> Vec<u8> {
        const HEADER: usize = 28;
        const RECORD: usize = 12;
        let pool_base = HEADER + items.len() * RECORD;
        let mut pool: Vec<u16> = Vec::new();
        let mut records: Vec<[u32; 3]> = Vec::new();
        for (flags, name, parent) in items {
            let name_offset = pool_base + pool.len() * 2;
            pool.extend(name.encode_utf16());
            pool.push(0);
            let path_offset = pool_base + pool.len() * 2;
            pool.extend(parent.encode_utf16());
            pool.push(0);
            records.push([*flags, name_offset as u32, path_offset as u32]);
        }
        let folders = items.iter().filter(|(flags, _, _)| flags & IPC_FOLDER != 0).count() as u32;
        let files = items.len() as u32 - folders;
        let mut raw = Vec::new();
        for value in [
            folders,
            files,
            items.len() as u32,
            folders,
            files,
            items.len() as u32,
            0,
        ] {
            raw.extend_from_slice(&value.to_le_bytes());
        }
        for record in records {
            for value in record {
                raw.extend_from_slice(&value.to_le_bytes());
            }
        }
        for unit in pool {
            raw.extend_from_slice(&unit.to_le_bytes());
        }
        raw
    }

    #[test]
    fn parses_names_parents_and_folder_flags() {
        let raw = reply(&[
            (IPC_FOLDER, "docs", "C:\\Users\\Administrator"),
            (0, "报告.pdf", "D:\\document"),
        ]);
        let (hits, total) = parse_reply(&raw).expect("valid reply");
        assert_eq!(total, 2);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "docs");
        assert_eq!(hits[0].path, "C:\\Users\\Administrator\\docs");
        assert!(hits[0].is_dir);
        assert_eq!(hits[1].name, "报告.pdf");
        assert_eq!(hits[1].path, "D:\\document\\报告.pdf");
        assert!(!hits[1].is_dir);
    }

    #[test]
    fn missing_trailing_separator_is_not_doubled() {
        let raw = reply(&[(0, "a.txt", "C:\\")]);
        let (hits, _) = parse_reply(&raw).expect("valid reply");
        assert_eq!(hits[0].path, "C:\\a.txt");
    }

    #[test]
    fn truncated_or_short_replies_are_errors() {
        assert!(parse_reply(&[0u8; 10]).is_err(), "shorter than the header");
        let mut raw = reply(&[(0, "a.txt", "C:\\Users")]);
        raw.truncate(raw.len() - 4);
        assert!(parse_reply(&raw).is_err(), "path ran past the buffer");
    }

    #[test]
    fn empty_reply_is_no_hits() {
        let (hits, total) = parse_reply(&reply(&[])).expect("valid empty reply");
        assert!(hits.is_empty());
        assert_eq!(total, 0);
    }
}