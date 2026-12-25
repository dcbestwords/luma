//! Per-user Windows autostart through `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! The `Luma` value points at the current executable without arguments so a login starts the
//! resident background instance only (no window is shown).

use std::path::PathBuf;

const VALUE_NAME: &str = "Luma";

/// Current executable path quoted as a Windows command line, without any arguments.
pub fn command_line() -> Result<String, String> {
    let exe: PathBuf = std::env::current_exe().map_err(|error| format!("无法获取当前程序路径：{error}"))?;
    Ok(format!("\"{}\"", exe.display()))
}

#[cfg(target_os = "windows")]
mod imp {
    use super::VALUE_NAME;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
        REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn wide(text: &str) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        std::ffi::OsStr::new(text).encode_wide().chain(Some(0)).collect()
    }

    /// Whether the `Luma` Run value exists and points at this executable.
    pub fn is_enabled() -> bool {
        let Ok(expected) = super::command_line() else {
            return false;
        };
        read_value().is_some_and(|actual| actual.eq_ignore_ascii_case(&expected))
    }

    fn read_value() -> Option<String> {
        unsafe {
            let subkey = wide(RUN_KEY);
            let mut key = HKEY::default();
            let status = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut key,
            );
            if status != ERROR_SUCCESS {
                return None;
            }
            let name = wide(VALUE_NAME);
            let mut kind = REG_VALUE_TYPE::default();
            let mut size = 0u32;
            let status = RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            );
            if status != ERROR_SUCCESS || size == 0 || kind != REG_SZ {
                let _ = RegCloseKey(key);
                return None;
            }
            let mut buffer = vec![0u8; size as usize];
            let status = RegQueryValueExW(
                key,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                Some(buffer.as_mut_ptr()),
                Some(&mut size),
            );
            let _ = RegCloseKey(key);
            if status != ERROR_SUCCESS || kind != REG_SZ {
                return None;
            }
            let units: Vec<u16> = buffer[..size as usize]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
            Some(String::from_utf16_lossy(&units[..len]))
        }
    }

    pub fn set_enabled(enabled: bool) -> Result<(), String> {
        if enabled {
            // Resolve the command line before touching the registry so an error leaves it as is.
            let _ = super::command_line()?;
        }
        unsafe {
            let subkey = wide(RUN_KEY);
            let mut key = HKEY::default();
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                None,
                &mut key,
                None,
            );
            if status != ERROR_SUCCESS {
                return Err(format!("无法打开开机自启注册表项（错误码 {}）", status.0));
            }
            let name = wide(VALUE_NAME);
            let result = if enabled {
                match super::command_line() {
                    Ok(line) => {
                        let command = wide(&line);
                        let bytes = std::slice::from_raw_parts(
                            command.as_ptr().cast::<u8>(),
                            command.len() * 2,
                        );
                        let status = RegSetValueExW(
                            key,
                            PCWSTR(name.as_ptr()),
                            Some(0),
                            REG_SZ,
                            Some(bytes),
                        );
                        if status == ERROR_SUCCESS {
                            Ok(())
                        } else {
                            Err(format!("无法写入开机自启项（错误码 {}）", status.0))
                        }
                    }
                    Err(error) => Err(error),
                }
            } else {
                let status = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
                if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
                    Ok(())
                } else {
                    Err(format!("无法移除开机自启项（错误码 {}）", status.0))
                }
            };
            let _ = RegCloseKey(key);
            result
        }
    }

    /// Keeps the feature flags referenced when compiling tests on other platforms.
    #[allow(dead_code)]
    fn _flags_type_hint(_: REG_SAM_FLAGS) {}
}

#[cfg(target_os = "windows")]
pub use imp::{is_enabled, set_enabled};

#[cfg(not(target_os = "windows"))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn set_enabled(_enabled: bool) -> Result<(), String> {
    Err("当前平台不支持开机自启".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_the_current_executable_without_arguments() {
        let line = command_line().unwrap();
        assert!(line.starts_with('"') && line.ends_with('"'));
        assert!(!line.contains("--show"));
        let exe = std::env::current_exe().unwrap();
        assert_eq!(line, format!("\"{}\"", exe.display()));
    }
}
