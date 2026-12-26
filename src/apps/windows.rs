//! Windows backend: enumerate `shell:AppsFolder`, extract icons through the shell image factory
//! and launch through `ShellExecuteW`.
//!
//! The approach mirrors the Windows backend of the `yuan` launcher: `AppsFolder` covers both
//! classic desktop programs and packaged (MSIX/UWP) applications, so one code path is enough.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, ReleaseDC,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItemImageFactory,
    KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Interface, PCWSTR, PWSTR};

use super::{AppInfo, EntryKind, LoadedIcon};

const UNINSTALLER_PREFIXES: &[&str] = &["uninstall", "uninst", "卸载", "卸載"];
/// 64 px covers 100-175% display scaling for a 36 logical-pixel row icon without blur.
const ICON_PIXEL_SIZE: i32 = 64;

/// Scans installed applications from `shell:AppsFolder`.
pub fn scan_apps() -> Result<Vec<AppInfo>, String> {
    let _com = ComGuard::init().map_err(|_| "无法初始化 Windows Shell 组件".to_owned())?;

    let apps_folder: IShellItem = unsafe {
        SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
    }
    .map_err(|error| format!("无法打开 shell:AppsFolder：{error}"))?;

    let enum_items: IEnumShellItems = unsafe { apps_folder.BindToHandler(None, &BHID_EnumItems) }
        .map_err(|error| format!("无法枚举已安装应用：{error}"))?;

    let mut apps = Vec::new();
    let mut batch: [Option<IShellItem>; 1] = [None];
    loop {
        let has_more = unsafe { enum_items.Next(&mut batch, None) }.is_ok() && batch[0].is_some();
        if !has_more {
            break;
        }
        let Some(item) = batch[0].take() else {
            continue;
        };

        let name = unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }
            .map(take_pwstr)
            .unwrap_or_default();
        let parsing = unsafe { item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING) }
            .map(take_pwstr)
            .unwrap_or_default();

        let name = name.trim().to_owned();
        if name.is_empty()
            || parsing.is_empty()
            || is_uninstaller_name(&name)
            || is_document_target(&parsing)
        {
            continue;
        }

        let launch_target = format!("shell:AppsFolder\\{parsing}");
        let mut keywords = Vec::new();
        // Package-family entries look like `FamilyName_hash!AppId`; the family segment is a
        // useful search keyword (e.g. `Tencent` in `TencentWeChatLimited...`).
        if parsing.contains('_') && parsing.contains('!') {
            if let Some(package) = parsing
                .split('_')
                .next()
                .and_then(|segment| segment.split('.').next_back())
                .map(str::to_lowercase)
            {
                if !package.is_empty() {
                    keywords.push(package);
                }
            }
        }

        apps.push(AppInfo {
            id: 0,
            name,
            launch_target,
            keywords,
            kind: EntryKind::Application,
        });
    }

    if apps.is_empty() {
        return Err("未在 shell:AppsFolder 中发现可启动的应用".to_owned());
    }
    Ok(apps)
}

/// Extracts RGBA icons for `(id, launch target)` pairs. Items without a usable icon are skipped.
pub fn load_icons(targets: &[(u64, String)]) -> Vec<LoadedIcon> {
    if targets.is_empty() {
        return Vec::new();
    }
    let Ok(_com) = ComGuard::init() else {
        return Vec::new();
    };

    let hdc = unsafe { GetDC(None) };
    if hdc.is_invalid() {
        return Vec::new();
    }

    let mut icons = Vec::with_capacity(targets.len());
    for (id, target) in targets {
        let wide = to_wide(target);
        let Ok(item) = (unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
        }) else {
            continue;
        };
        if let Some((width, height, rgba)) = extract_icon(hdc, &item) {
            icons.push(LoadedIcon {
                id: *id,
                width,
                height,
                rgba,
            });
        }
    }

    unsafe { ReleaseDC(None, hdc) };
    icons
}

fn extract_icon(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    item: &IShellItem,
) -> Option<(u32, u32, Vec<u8>)> {
    let factory: IShellItemImageFactory = item.cast().ok()?;
    let size = SIZE {
        cx: ICON_PIXEL_SIZE,
        cy: ICON_PIXEL_SIZE,
    };

    let hbitmap = unsafe { factory.GetImage(size, SIIGBF_ICONONLY) }
        .or_else(|_| unsafe { factory.GetImage(size, SIIGBF_RESIZETOFIT) })
        .ok()?;

    let rgba = hbitmap_to_rgba(hdc, hbitmap);
    unsafe {
        let _ = DeleteObject(hbitmap.into());
    }
    rgba
}

fn hbitmap_to_rgba(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    hbitmap: HBITMAP,
) -> Option<(u32, u32, Vec<u8>)> {
    let mut bitmap = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            hbitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut BITMAP as *mut _),
        )
    };
    if got == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        return None;
    }

    let width = bitmap.bmWidth as u32;
    let height = bitmap.bmHeight as u32;
    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut pixels = vec![0u8; byte_len];

    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bitmap.bmWidth,
            // A negative height asks for top-down rows, which matches RGBA row order.
            biHeight: -bitmap.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let lines = unsafe {
        GetDIBits(
            hdc,
            hbitmap,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut _),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    // Shell icons arrive as BGRA with premultiplied alpha in most cases. Convert to straight RGBA
    // for CPUI's bitmap format, un-premultiplying only when the color channels stay within alpha
    // (otherwise the DIB was already straight BGRA).
    for pixel in pixels.chunks_exact_mut(4) {
        let (blue, green, red, alpha) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        if alpha > 0 && alpha < 255 && red <= alpha && green <= alpha && blue <= alpha {
            let a = u16::from(alpha);
            pixel[0] = ((u16::from(red) * 255) / a).min(255) as u8;
            pixel[1] = ((u16::from(green) * 255) / a).min(255) as u8;
            pixel[2] = ((u16::from(blue) * 255) / a).min(255) as u8;
        } else {
            pixel[0] = red;
            pixel[1] = green;
            pixel[2] = blue;
        }
    }

    Some((width, height, pixels))
}

/// Launches an application target (`shell:AppsFolder\...` or a file path).
pub fn open_app(target: &str) -> Result<(), String> {
    let open_verb = to_wide("open");
    let result = if target.starts_with("shell:AppsFolder\\") {
        // explorer.exe resolves AppsFolder parsing names, including packaged apps.
        let explorer = to_wide("explorer.exe");
        let params = to_wide(target);
        unsafe {
            ShellExecuteW(
                None,
                PCWSTR(open_verb.as_ptr()),
                PCWSTR(explorer.as_ptr()),
                PCWSTR(params.as_ptr()),
                None,
                SW_SHOWNORMAL,
            )
        }
    } else {
        let file = to_wide(target);
        unsafe {
            ShellExecuteW(
                None,
                PCWSTR(open_verb.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                None,
                SW_SHOWNORMAL,
            )
        }
    };

    if (result.0 as isize) <= 32 {
        Err(format!(
            "启动应用失败（ShellExecuteW 返回 {}）",
            result.0 as isize
        ))
    } else {
        Ok(())
    }
}

/// Opens a normalized `http`/`https` URL in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("仅支持打开 http / https 网址".to_owned());
    }
    let open_verb = to_wide("open");
    let target = to_wide(url);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(open_verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            None,
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        Err(format!(
            "打开网址失败（ShellExecuteW 返回 {}）",
            result.0 as isize
        ))
    } else {
        Ok(())
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, ()> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // COM is already initialized on this thread with another model; still usable.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(())
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn take_pwstr(pwstr: PWSTR) -> String {
    if pwstr.is_null() {
        return String::new();
    }
    let text = unsafe { pwstr.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
    text
}

fn is_uninstaller_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    UNINSTALLER_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix) || lower.ends_with(prefix))
}

/// Help pages, readme shortcuts and web links show up in `AppsFolder` next to real programs;
/// they are reference material rather than launchable apps, so Luma leaves them out.
fn is_document_target(parsing: &str) -> bool {
    let lower = parsing.trim().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return true;
    }
    [".chm", ".html", ".htm", ".url", ".txt", ".pdf"]
        .iter()
        .any(|extension| lower.ends_with(extension))
}

fn to_wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_obvious_uninstallers() {
        assert!(is_uninstaller_name("卸载微信"));
        assert!(is_uninstaller_name("英雄联盟卸载"));
        assert!(is_uninstaller_name("Uninstall Node.js"));
        assert!(!is_uninstaller_name("Visual Studio Code"));
    }

    #[test]
    fn filters_documentation_entries() {
        assert!(is_document_target("https://gitforwindows.org/faq"));
        assert!(is_document_target(
            r"{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}\Windows Kits\10\Debuggers\x64\debugger.chm"
        ));
        assert!(is_document_target(
            r"C:\Python314\Doc\html\index.html"
        ));
        assert!(!is_document_target(r"{6D809377-6AF0-444B-8957-A3773F02200E}\Everything\Everything.exe"));
        assert!(!is_document_target("steam://rungameid/431960"));
    }
}
