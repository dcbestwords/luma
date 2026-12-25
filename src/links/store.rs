//! Persistence for 网址精灵: atomic v2 writes plus a one-way, backed-up migration from v1.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::model::{LinkBook, LinkCard, LinkCategory, LinkGroup};

/// Current on-disk schema version.
pub const FILE_VERSION: u32 = 2;
const FILE_NAME: &str = "links.json";
const V1_BACKUP_NAME: &str = "links.v1.bak.json";
const LEGACY_MAX_LINKS: usize = 500;

/// Marker file that switches Luma into portable mode. When it sits next to the executable,
/// every data file lives in `<exe dir>\LumaData` instead of the per-user configuration
/// directory, so the whole folder can be copied to another machine or a USB stick.
pub const PORTABLE_MARKER: &str = "portable.txt";
/// Data folder created next to the executable in portable mode.
pub const PORTABLE_DIR_NAME: &str = "LumaData";

/// Directory holding Luma's data files: `<exe dir>\LumaData` in portable mode, otherwise the
/// per-user configuration directory (`%APPDATA%\Luma` on Windows).
pub fn config_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    resolve_config_dir(exe_dir.as_deref(), dirs::config_dir())
}

/// Whether this run uses the portable data directory (a `portable.txt` marker next to the
/// executable).
pub fn is_portable() -> bool {
    let exe_dir = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    portable_dir(exe_dir.as_deref()).is_some()
}

fn resolve_config_dir(exe_dir: Option<&Path>, roaming: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = portable_dir(exe_dir) {
        return dir;
    }
    roaming.unwrap_or_else(|| PathBuf::from(".")).join("Luma")
}

fn portable_dir(exe_dir: Option<&Path>) -> Option<PathBuf> {
    let dir = exe_dir?;
    dir.join(PORTABLE_MARKER)
        .is_file()
        .then(|| dir.join(PORTABLE_DIR_NAME))
}

pub fn config_path() -> PathBuf {
    config_dir().join(FILE_NAME)
}

/// Directory holding downloaded favicon caches.
pub fn icons_dir() -> PathBuf {
    config_dir().join("icons")
}

#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    groups: Vec<LinkGroup>,
    #[serde(default)]
    categories: Vec<LinkCategory>,
    #[serde(default)]
    cards: Vec<LinkCard>,
    /// v1 payload: a flat list of links with no groups or categories.
    #[serde(default)]
    links: Vec<LegacyLink>,
}

#[derive(Deserialize)]
struct LegacyLink {
    name: String,
    url: String,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    groups: &'a [LinkGroup],
    categories: &'a [LinkCategory],
    cards: &'a [LinkCard],
}

/// Reads the configuration. A missing file yields the seeded defaults; a v1 file is migrated to
/// v2 (old links → 收集箱 / 未分类), backed up and rewritten; malformed JSON is reported without
/// overwriting the user's file.
pub fn load() -> Result<LinkBook, String> {
    load_from(&config_path())
}

fn load_from(path: &Path) -> Result<LinkBook, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(LinkBook::default()),
        Err(error) => return Err(format!("无法读取网址配置 {}：{error}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(LinkBook::default());
    }
    let raw: RawFile = serde_json::from_str(&text)
        .map_err(|error| format!("网址配置文件格式错误 {}：{error}", path.display()))?;

    let looks_v2 = raw.version >= 2
        || !raw.groups.is_empty()
        || !raw.categories.is_empty()
        || !raw.cards.is_empty();
    let (book, migrated) = if looks_v2 {
        let mut book = LinkBook {
            groups: raw.groups,
            categories: raw.categories,
            cards: raw.cards,
        };
        book.sanitize();
        (book, false)
    } else {
        let legacy: Vec<(String, String, Vec<String>)> = raw
            .links
            .into_iter()
            .take(LEGACY_MAX_LINKS)
            .map(|link| (link.name, link.url, link.keywords))
            .collect();
        (LinkBook::from_legacy(legacy), true)
    };

    if migrated {
        // Keep the untouched v1 file next to the new one so the user can roll back manually.
        let backup = path.with_file_name(V1_BACKUP_NAME);
        if !backup.exists() {
            let _ = fs::write(&backup, text.as_bytes());
        }
        save_to(path, &book).map_err(|error| format!("旧版网址已迁移，但保存新格式失败：{error}"))?;
    }
    Ok(book)
}

/// Persists the whole book atomically through a temporary file.
pub fn save(book: &LinkBook) -> Result<(), String> {
    save_to(&config_path(), book)
}

fn save_to(path: &Path, book: &LinkBook) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录 {}：{error}", parent.display()))?;
    }
    let payload = FileOut {
        version: FILE_VERSION,
        groups: &book.groups,
        categories: &book.categories,
        cards: &book.cards,
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|error| format!("无法序列化网址配置：{error}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes())
        .map_err(|error| format!("无法写入网址配置 {}：{error}", tmp.display()))?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("无法保存网址配置 {}：{error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::model::{INBOX_CATEGORY_ID, INBOX_GROUP_ID};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luma-links-store-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_returns_seeded_book() {
        let dir = temp_dir("missing");
        let book = load_from(&dir.join("links.json")).unwrap();
        assert_eq!(book.groups.len(), 5);
        assert_eq!(book.active_card_count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trips_v2_through_json_file() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("links.json");
        let mut book = LinkBook::default();
        let mut d = crate::links::model::CardDraft {
            name: "GitHub".to_owned(),
            url: "github.com".to_owned(),
            description: "代码托管".to_owned(),
            keywords: "gh 代码".to_owned(),
            group_id: INBOX_GROUP_ID,
            category_id: INBOX_CATEGORY_ID,
        };
        book.add_card(&d).unwrap();
        d.name = "Figma".to_owned();
        d.url = "figma.com".to_owned();
        let figma = book.add_card(&d).unwrap();
        book.soft_delete(figma).unwrap();

        save_to(&path, &book).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\": 2"));
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded, book, "save/load is lossless including trash and timestamps");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_v1_links_to_inbox_with_backup() {
        let dir = temp_dir("migrate");
        let path = dir.join("links.json");
        let legacy = r#"{
            "version": 1,
            "links": [
                { "name": "GitHub", "url": "https://github.com/", "keywords": ["gh", "代码"] },
                { "name": "坏链接", "url": "javascript:alert(1)", "keywords": [] },
                { "name": "Docs", "url": "example.com/docs", "keywords": [] }
            ]
        }"#;
        fs::write(&path, legacy).unwrap();

        let book = load_from(&path).unwrap();
        let cards = book.cards_in_category(INBOX_CATEGORY_ID);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].name, "GitHub");
        assert_eq!(cards[0].keywords, ["gh", "代码"]);
        assert_eq!(cards[1].url, "https://example.com/docs");
        assert_eq!(book.groups.len(), 5, "v1 migration seeds the starter groups");
        assert_eq!(book.cards.iter().filter(|card| card.deleted_at.is_none()).count(), 2);

        // Old file kept verbatim as a backup; the main file is rewritten as v2.
        let backup = dir.join(V1_BACKUP_NAME);
        assert_eq!(fs::read_to_string(&backup).unwrap(), legacy);
        let rewritten: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rewritten["version"], 2);
        assert_eq!(rewritten["cards"].as_array().unwrap().len(), 2);

        // A second load is stable and no longer re-migrates.
        assert_eq!(load_from(&path).unwrap(), book);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_marker_moves_the_data_directory_next_to_the_executable() {
        let dir = temp_dir("portable");
        let roaming = dir.join("roaming");

        // Without the marker the per-user configuration directory is used.
        assert_eq!(
            resolve_config_dir(Some(&dir), Some(roaming.clone())),
            roaming.join("Luma")
        );
        assert!(portable_dir(Some(&dir)).is_none());
        assert!(portable_dir(None).is_none());

        // A directory named like the marker does not count; only a file does.
        fs::create_dir_all(dir.join(PORTABLE_MARKER)).unwrap();
        assert!(portable_dir(Some(&dir)).is_none());
        fs::remove_dir_all(dir.join(PORTABLE_MARKER)).unwrap();

        // With the marker everything lives in <exe dir>\LumaData.
        fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
        assert_eq!(portable_dir(Some(&dir)), Some(dir.join(PORTABLE_DIR_NAME)));
        assert_eq!(
            resolve_config_dir(Some(&dir), Some(roaming.clone())),
            dir.join(PORTABLE_DIR_NAME)
        );
        // The roaming directory is irrelevant once portable mode is active.
        assert_eq!(resolve_config_dir(Some(&dir), None), dir.join(PORTABLE_DIR_NAME));

        // Without a roaming directory and without a marker the current directory is used.
        fs::remove_file(dir.join(PORTABLE_MARKER)).unwrap();
        assert_eq!(resolve_config_dir(Some(&dir), None), PathBuf::from(".").join("Luma"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_file_is_reported_without_overwrite() {
        let dir = temp_dir("malformed");
        let path = dir.join("links.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(load_from(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
        let _ = fs::remove_dir_all(&dir);
    }
}
