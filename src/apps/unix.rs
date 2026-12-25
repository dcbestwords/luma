//! Lightweight macOS / Linux backend.
//!
//! Linux reads freedesktop `.desktop` entries and macOS enumerates `.app` bundles. Icons stay
//! unset here (the UI falls back to a generated monogram tile), and launching is delegated to the
//! system shell or `open(1)`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::{AppInfo, EntryKind, LoadedIcon};

pub fn scan_apps() -> Result<Vec<AppInfo>, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(scan_macos())
    }

    #[cfg(not(target_os = "macos"))]
    {
        Ok(scan_linux())
    }
}

pub fn load_icons(_targets: &[(u32, String)]) -> Vec<LoadedIcon> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn scan_macos() -> Vec<AppInfo> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }

    let mut apps = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("app") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            apps.push(AppInfo {
                id: 0,
                name: name.to_owned(),
                launch_target: path.to_string_lossy().into_owned(),
                keywords: Vec::new(),
                kind: EntryKind::Application,
            });
        }
    }
    apps
}

#[cfg(not(target_os = "macos"))]
fn scan_linux() -> Vec<AppInfo> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(PathBuf::from(data_home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_owned());
    for dir in data_dirs.split(':').filter(|dir| !dir.is_empty()) {
        roots.push(Path::new(dir).join("applications"));
    }

    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for root in roots {
        collect_desktop_files(&root, &mut seen, &mut apps, 0);
    }
    apps
}

#[cfg(not(target_os = "macos"))]
fn collect_desktop_files(
    dir: &Path,
    seen: &mut HashSet<String>,
    apps: &mut Vec<AppInfo>,
    depth: usize,
) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_desktop_files(&path, seen, apps, depth + 1);
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !seen.insert(file_name.to_owned()) {
            continue;
        }
        if let Some(app) = parse_desktop_entry(&path) {
            apps.push(app);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn parse_desktop_entry(path: &Path) -> Option<AppInfo> {
    let text = fs::read_to_string(path).ok()?;
    let mut in_main = false;
    let mut name: Option<String> = None;
    let mut generic_name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut hidden = false;
    let mut no_display = false;
    let mut entry_type: Option<String> = None;

    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key {
            "Name" => name = Some(value.to_owned()),
            "GenericName" => generic_name = Some(value.to_owned()),
            "Exec" => exec = Some(value.to_owned()),
            "Type" => entry_type = Some(value.to_owned()),
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if hidden || no_display || entry_type.as_deref() != Some("Application") {
        return None;
    }
    let name = name.filter(|name| !name.is_empty())?;
    let exec = strip_desktop_field_codes(exec?);
    if exec.is_empty() {
        return None;
    }

    let mut keywords = Vec::new();
    if let Some(generic) = generic_name.filter(|value| !value.is_empty()) {
        keywords.push(generic);
    }
    Some(AppInfo {
        id: 0,
        name,
        launch_target: exec,
        keywords,
        kind: EntryKind::Application,
    })
}

#[cfg(not(target_os = "macos"))]
fn strip_desktop_field_codes(exec: String) -> String {
    let mut out = String::with_capacity(exec.len());
    let mut chars = exec.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            if let Some(code) = chars.peek().copied() {
                chars.next();
                if code == '%' {
                    out.push('%');
                }
                continue;
            }
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

pub fn open_app(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法启动应用：{error}"))
    }

    #[cfg(not(target_os = "macos"))]
    {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法启动应用：{error}"))
    }
}

/// Opens a normalized `http`/`https` URL with the platform's default browser handler.
pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("仅支持打开 http / https 网址".to_owned());
    }
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(target_os = "macos"))]
    let opener = "xdg-open";

    // The URL is passed as a single argument without a shell, so no quoting or escaping can be
    // abused by specially crafted link text.
    std::process::Command::new(opener)
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("无法打开浏览器：{error}"))
}
