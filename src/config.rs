//! Persistent launcher preferences (`config.json`).
//!
//! Kept separate from the 网址精灵 book (`links.json`) and launch history (`usage.json`):
//! the summon hotkey, the fallback web search engine, per-entry search aliases and the list
//! of hidden entries. Writes are atomic and the file is sanitised on load.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cpui::{Key, KeyCode, Shortcut};
use serde::{Deserialize, Serialize};

/// Maximum number of search aliases one entry may carry.
pub const MAX_ALIASES: usize = 8;
/// Maximum length of one alias in characters.
pub const MAX_ALIAS_CHARS: usize = 24;

const FILE_NAME: &str = "config.json";
const FILE_VERSION: u32 = 1;

/// The user's choice for the global summon hotkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum HotkeySetting {
    /// Try the default candidates in order (Alt+Space → Ctrl+Alt+Space → Ctrl+Shift+Space).
    #[default]
    Default,
    /// One explicit shortcut, stored as the text [`Shortcut::parse`] reads back.
    Bound { spec: String },
    /// No global hotkey; the launcher stays reachable from the tray.
    Disabled,
}

/// Browser used for the fallback web search when nothing matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchEngine {
    #[default]
    Bing,
    Baidu,
    Google,
    DuckDuckGo,
}

impl SearchEngine {
    pub const ALL: [SearchEngine; 4] = [
        SearchEngine::Bing,
        SearchEngine::Baidu,
        SearchEngine::Google,
        SearchEngine::DuckDuckGo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SearchEngine::Bing => "必应",
            SearchEngine::Baidu => "百度",
            SearchEngine::Google => "Google",
            SearchEngine::DuckDuckGo => "DuckDuckGo",
        }
    }

    /// Search URL for `query` in this engine, with the query percent-encoded as UTF-8.
    pub fn search_url(self, query: &str) -> String {
        let encoded = percent_encode(query.trim());
        match self {
            SearchEngine::Bing => format!("https://www.bing.com/search?q={encoded}"),
            SearchEngine::Baidu => format!("https://www.baidu.com/s?wd={encoded}"),
            SearchEngine::Google => format!("https://www.google.com/search?q={encoded}"),
            SearchEngine::DuckDuckGo => format!("https://duckduckgo.com/?q={encoded}"),
        }
    }
}

/// How often the resident process re-scans the installed-application index while it runs.
///
/// Every summon asks the index worker for a fresh scan once this period has elapsed; a scan that
/// finds no change costs one enumeration on the worker thread and nothing on the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RescanInterval {
    /// Scan only at startup and on an explicit refresh from the tray menu.
    Disabled,
    #[default]
    ThirtySeconds,
    OneMinute,
    FiveMinutes,
}

impl RescanInterval {
    /// Choices in the order the settings dropdown lists them.
    pub const ALL: [RescanInterval; 4] = [
        RescanInterval::Disabled,
        RescanInterval::ThirtySeconds,
        RescanInterval::OneMinute,
        RescanInterval::FiveMinutes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RescanInterval::Disabled => "关闭",
            RescanInterval::ThirtySeconds => "30 秒",
            RescanInterval::OneMinute => "1 分钟",
            RescanInterval::FiveMinutes => "5 分钟",
        }
    }

    /// Minimum time between two background scans; `None` turns automatic rescans off.
    pub fn period(self) -> Option<Duration> {
        match self {
            RescanInterval::Disabled => None,
            RescanInterval::ThirtySeconds => Some(Duration::from_secs(30)),
            RescanInterval::OneMinute => Some(Duration::from_secs(60)),
            RescanInterval::FiveMinutes => Some(Duration::from_secs(300)),
        }
    }
}

fn percent_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len() * 3);
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Error when parsing the comma-separated alias text of the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasError {
    TooManyAliases(usize),
    AliasTooLong(String, usize),
}

impl std::fmt::Display for AliasError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AliasError::TooManyAliases(found) => {
                write!(f, "最多 {MAX_ALIASES} 个别名，当前输入了 {found} 个")
            }
            AliasError::AliasTooLong(alias, len) => {
                write!(f, "别名「{alias}」有 {len} 个字符，超过 {MAX_ALIAS_CHARS} 个上限")
            }
        }
    }
}

/// Splits the editor text into sanitised aliases. Commas (ASCII or full-width) and the
/// enumeration comma separate aliases; empty items are ignored and duplicates dropped.
pub fn parse_alias_text(text: &str) -> Result<Vec<String>, AliasError> {
    let mut aliases: Vec<String> = Vec::new();
    for raw in text.split([',', '，', '、']) {
        let alias = raw.trim();
        if alias.is_empty() {
            continue;
        }
        let len = alias.chars().count();
        if len > MAX_ALIAS_CHARS {
            return Err(AliasError::AliasTooLong(alias.to_owned(), len));
        }
        if aliases
            .iter()
            .any(|existing| existing.to_lowercase() == alias.to_lowercase())
        {
            continue;
        }
        aliases.push(alias.to_owned());
        if aliases.len() > MAX_ALIASES {
            return Err(AliasError::TooManyAliases(aliases.len()));
        }
    }
    Ok(aliases)
}

/// Lenient sanitisation for aliases read from disk: drops empty or over-long items, removes
/// duplicates and caps the list at [`MAX_ALIASES`].
fn sanitize_alias_list(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut clean: Vec<String> = Vec::new();
    for raw in values {
        let alias = raw.trim();
        if alias.is_empty() || alias.chars().count() > MAX_ALIAS_CHARS {
            continue;
        }
        if clean
            .iter()
            .any(|existing| existing.to_lowercase() == alias.to_lowercase())
        {
            continue;
        }
        clean.push(alias.to_owned());
        if clean.len() >= MAX_ALIASES {
            break;
        }
    }
    clean
}

/// All persisted preferences. Missing fields fall back to their defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub hotkey: HotkeySetting,
    #[serde(default)]
    pub search_engine: SearchEngine,
    /// How often the application index is re-scanned while the launcher runs.
    #[serde(default)]
    pub rescan_interval: RescanInterval,
    /// Whole-disk file search in the Files screen. Off until the user turns it on, because it is
    /// useless without a running Everything instance; when none is found the switch stays visible
    /// but greyed out, and the screen explains why.
    #[serde(default)]
    pub file_search: bool,
    /// Extra search terms per stable entry key (`app:<target>`, `link:<id>`, `setting:<uri>`).
    #[serde(default)]
    pub aliases: BTreeMap<String, Vec<String>>,
    /// Stable keys of entries hidden from the launcher's overview and search.
    #[serde(default)]
    pub hidden: Vec<String>,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    hotkey: &'a HotkeySetting,
    search_engine: SearchEngine,
    rescan_interval: RescanInterval,
    file_search: bool,
    aliases: &'a BTreeMap<String, Vec<String>>,
    hidden: &'a [String],
}

#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    hotkey: HotkeySetting,
    #[serde(default)]
    search_engine: SearchEngine,
    #[serde(default)]
    rescan_interval: RescanInterval,
    #[serde(default)]
    file_search: bool,
    #[serde(default)]
    aliases: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    hidden: Vec<String>,
}

/// Path of the preferences file inside the Luma configuration directory.
pub fn config_path() -> PathBuf {
    crate::links::config_dir().join(FILE_NAME)
}

/// Reads the preferences. A missing file yields defaults; malformed JSON is reported and left
/// untouched.
pub fn load() -> Result<Config, String> {
    load_from(&config_path())
}

fn load_from(path: &Path) -> Result<Config, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Config::default());
        }
        Err(error) => return Err(format!("无法读取设置 {}：{error}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Config::default());
    }
    let raw: RawFile = serde_json::from_str(&text)
        .map_err(|error| format!("设置文件格式错误 {}：{error}", path.display()))?;
    Ok(Config::from_raw(raw))
}

/// Persists the preferences atomically through a temporary file.
pub fn save(config: &Config) -> Result<(), String> {
    save_to(&config_path(), config)
}

fn save_to(path: &Path, config: &Config) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录 {}：{error}", parent.display()))?;
    }
    let payload = FileOut {
        version: FILE_VERSION,
        hotkey: &config.hotkey,
        search_engine: config.search_engine,
        rescan_interval: config.rescan_interval,
        file_search: config.file_search,
        aliases: &config.aliases,
        hidden: &config.hidden,
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|error| format!("无法序列化设置：{error}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes())
        .map_err(|error| format!("无法写入设置 {}：{error}", tmp.display()))?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("无法保存设置 {}：{error}", path.display()));
    }
    Ok(())
}

impl Config {
    fn from_raw(raw: RawFile) -> Self {
        let hotkey = match raw.hotkey {
            HotkeySetting::Bound { spec } if Shortcut::parse(&spec).is_none() => {
                HotkeySetting::Default
            }
            other => other,
        };
        let mut aliases = BTreeMap::new();
        for (key, values) in raw.aliases {
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let clean = sanitize_alias_list(values);
            if !clean.is_empty() {
                aliases.insert(key.to_owned(), clean);
            }
        }
        let mut hidden: Vec<String> = Vec::new();
        for key in raw.hidden {
            let key = key.trim();
            if key.is_empty() || hidden.iter().any(|existing| existing == key) {
                continue;
            }
            hidden.push(key.to_owned());
        }
        Self {
            hotkey,
            search_engine: raw.search_engine,
            rescan_interval: raw.rescan_interval,
            file_search: raw.file_search,
            aliases,
            hidden,
        }
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden.iter().any(|hidden| hidden == key)
    }

    /// Shows or hides the entry with `key`; hiding also keeps its aliases and usage history.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        let present = self.hidden.iter().any(|existing| existing == key);
        match (hidden, present) {
            (true, false) => self.hidden.push(key.to_owned()),
            (false, true) => self.hidden.retain(|existing| existing != key),
            _ => {}
        }
    }

    pub fn aliases_for(&self, key: &str) -> &[String] {
        self.aliases.get(key).map_or(&[], Vec::as_slice)
    }

    /// Replaces the aliases of `key`. An empty list removes the entry from the map.
    pub fn set_aliases(&mut self, key: &str, aliases: Vec<String>) {
        if aliases.is_empty() {
            self.aliases.remove(key);
        } else {
            self.aliases.insert(key.to_owned(), aliases);
        }
    }
}

/// Canonical spec text for `shortcut`, accepted again by [`Shortcut::parse`].
pub fn shortcut_spec(shortcut: &Shortcut) -> Option<String> {
    shortcut.to_text()
}

/// Human-readable label such as `Ctrl + Alt + K` or `F5`.
pub fn shortcut_label(shortcut: &Shortcut) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mods = shortcut.mods;
    if mods.cmd {
        parts.push(if cfg!(target_os = "macos") { "Cmd" } else { "Win" }.to_owned());
    }
    if mods.ctrl {
        parts.push("Ctrl".to_owned());
    }
    if mods.alt {
        parts.push("Alt".to_owned());
    }
    if mods.shift {
        parts.push("Shift".to_owned());
    }
    parts.push(match shortcut.key {
        KeyCode::Char(ch) => ch.to_uppercase().to_string(),
        KeyCode::Named(key) => match key {
            Key::Space => "Space",
            Key::Enter => "Enter",
            Key::Tab => "Tab",
            Key::Backspace => "Backspace",
            Key::Delete => "Delete",
            Key::Insert => "Insert",
            Key::Left => "←",
            Key::Right => "→",
            Key::Up => "↑",
            Key::Down => "↓",
            Key::Home => "Home",
            Key::End => "End",
            Key::PageUp => "PageUp",
            Key::PageDown => "PageDown",
            Key::Escape => "Esc",
            Key::F1 => "F1",
            Key::F2 => "F2",
            Key::F3 => "F3",
            Key::F4 => "F4",
            Key::F5 => "F5",
            Key::F6 => "F6",
            Key::F7 => "F7",
            Key::F8 => "F8",
            Key::F9 => "F9",
            Key::F10 => "F10",
            Key::F11 => "F11",
            Key::F12 => "F12",
            _ => "Key",
        }
        .to_owned(),
    });
    parts.join(" + ")
}

/// Whether `shortcut` is allowed as the summon hotkey: at least one modifier key, or a
/// standalone function key (F1–F12, the range the shortcut layer can represent).
pub fn valid_hotkey(shortcut: &Shortcut) -> bool {
    let mods = shortcut.mods;
    let has_modifier = mods.ctrl || mods.alt || mods.shift || mods.cmd;
    let function_key = matches!(
        shortcut.key,
        KeyCode::Named(
            Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        )
    );
    (has_modifier || function_key) && shortcut.to_text().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luma-config-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn aliases_split_on_commas_and_drop_duplicates() {
        assert_eq!(
            parse_alias_text(" 浏览器, 上网 ，chrome、CHROME ,, ").unwrap(),
            ["浏览器", "上网", "chrome"]
        );
        assert_eq!(parse_alias_text("   ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn alias_limits_are_enforced() {
        let too_long = "a".repeat(MAX_ALIAS_CHARS + 1);
        assert!(matches!(
            parse_alias_text(&too_long),
            Err(AliasError::AliasTooLong(_, _))
        ));
        assert!(parse_alias_text(&"字".repeat(MAX_ALIAS_CHARS)).is_ok());

        let eight: Vec<String> = (0..MAX_ALIASES).map(|index| format!("a{index}")).collect();
        assert_eq!(parse_alias_text(&eight.join(",")).unwrap().len(), MAX_ALIASES);
        let nine: Vec<String> = (0..=MAX_ALIASES).map(|index| format!("b{index}")).collect();
        assert!(matches!(
            parse_alias_text(&nine.join(",")),
            Err(AliasError::TooManyAliases(9))
        ));
    }

    #[test]
    fn hotkey_validation_accepts_modifiers_or_function_keys() {
        assert!(valid_hotkey(&Shortcut::parse("alt-space").unwrap()));
        assert!(valid_hotkey(&Shortcut::parse("ctrl-alt-k").unwrap()));
        assert!(valid_hotkey(&Shortcut::parse("f5").unwrap()));
        assert!(!valid_hotkey(&Shortcut::parse("a").unwrap()));
        assert!(!valid_hotkey(&Shortcut::parse("space").unwrap()));
        assert!(!valid_hotkey(&Shortcut::parse("enter").unwrap()));
        assert!(!valid_hotkey(&Shortcut::parse("escape").unwrap()));
    }

    #[test]
    fn shortcut_spec_round_trips_and_labels_are_readable() {
        for spec in ["alt-space", "ctrl-alt-k", "ctrl-shift-f5", "f12"] {
            let shortcut = Shortcut::parse(spec).unwrap();
            let stored = shortcut_spec(&shortcut).unwrap();
            assert_eq!(Shortcut::parse(&stored), Some(shortcut), "spec {spec}");
        }
        assert_eq!(shortcut_label(&Shortcut::parse("alt-space").unwrap()), "Alt + Space");
        assert_eq!(
            shortcut_label(&Shortcut::parse("ctrl-alt-k").unwrap()),
            "Ctrl + Alt + K"
        );
        assert_eq!(shortcut_label(&Shortcut::parse("f5").unwrap()), "F5");
        assert_eq!(
            shortcut_label(&Shortcut::parse("ctrl-shift-f5").unwrap()),
            "Ctrl + Shift + F5"
        );
    }

    #[test]
    fn search_engines_encode_the_query() {
        assert_eq!(
            SearchEngine::Bing.search_url("luma 启动器"),
            "https://www.bing.com/search?q=luma%20%E5%90%AF%E5%8A%A8%E5%99%A8"
        );
        assert_eq!(
            SearchEngine::Baidu.search_url("rust"),
            "https://www.baidu.com/s?wd=rust"
        );
        assert_eq!(
            SearchEngine::Google.search_url("a+b"),
            "https://www.google.com/search?q=a%2Bb"
        );
        assert!(
            SearchEngine::DuckDuckGo
                .search_url("x")
                .starts_with("https://duckduckgo.com/?q=x")
        );
    }

    #[test]
    fn round_trips_preferences_and_sanitises_on_load() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("config.json");
        let mut config = Config {
            hotkey: HotkeySetting::Bound {
                spec: "ctrl-alt-k".to_owned(),
            },
            search_engine: SearchEngine::Google,
            ..Config::default()
        };
        config.set_aliases("app:C:\\Code\\Code.exe", vec!["编辑器".to_owned()]);
        config.set_hidden("link:7", true);
        save_to(&path, &config).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\": 1"));
        assert_eq!(load_from(&path).unwrap(), config);

        // Invalid bound specs, over-long aliases and duplicate hidden keys are repaired.
        let raw = r#"{
            "version": 1,
            "hotkey": { "mode": "bound", "spec": "not-a-shortcut" },
            "search_engine": "baidu",
            "aliases": {
                "app:a": ["ok", "ok", "way-too-long-way-too-long-way-too-long"],
                "  ": ["ignored"],
                "app:b": ["  "]
            },
            "hidden": [" link:1 ", "link:1", ""]
        }"#;
        fs::write(&path, raw).unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.hotkey, HotkeySetting::Default);
        assert_eq!(loaded.search_engine, SearchEngine::Baidu);
        assert_eq!(loaded.aliases_for("app:a"), ["ok".to_owned()]);
        assert!(loaded.aliases_for("app:b").is_empty());
        assert_eq!(loaded.hidden, ["link:1"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rescan_interval_defaults_to_thirty_seconds_and_parses_old_files() {
        assert_eq!(
            Config::default().rescan_interval,
            RescanInterval::ThirtySeconds
        );
        assert_eq!(RescanInterval::default(), RescanInterval::ThirtySeconds);
        assert_eq!(
            RescanInterval::default().period(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(RescanInterval::Disabled.period(), None);

        // A config.json written before the field existed keeps working and picks up the default.
        let dir = temp_dir("rescan-legacy");
        let path = dir.join("config.json");
        fs::write(
            &path,
            r#"{ "version": 1, "hotkey": { "mode": "default" }, "search_engine": "baidu" }"#,
        )
        .unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.rescan_interval, RescanInterval::ThirtySeconds);

        // Every label and period round-trips through JSON.
        for value in RescanInterval::ALL {
            fs::write(
                &path,
                format!(
                    r#"{{ "version": 1, "rescan_interval": "{}" }}"#,
                    match value {
                        RescanInterval::Disabled => "disabled",
                        RescanInterval::ThirtySeconds => "thirty_seconds",
                        RescanInterval::OneMinute => "one_minute",
                        RescanInterval::FiveMinutes => "five_minutes",
                    }
                ),
            )
            .unwrap();
            assert_eq!(load_from(&path).unwrap().rescan_interval, value);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_search_is_off_until_the_user_opts_in() {
        assert!(!Config::default().file_search);

        // A config.json from before the switch existed loads with the feature off, not on.
        let dir = temp_dir("file-search-legacy");
        let path = dir.join("config.json");
        fs::write(
            &path,
            r#"{ "version": 1, "hotkey": { "mode": "default" }, "search_engine": "baidu" }"#,
        )
        .unwrap();
        assert!(!load_from(&path).unwrap().file_search);

        // Once turned on it survives a save/load round trip.
        let enabled = Config {
            file_search: true,
            ..Config::default()
        };
        save_to(&path, &enabled).unwrap();
        assert!(load_from(&path).unwrap().file_search);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_default_and_malformed_file_is_untouched() {
        let dir = temp_dir("errors");
        assert_eq!(load_from(&dir.join("missing.json")).unwrap(), Config::default());
        let path = dir.join("config.json");
        fs::write(&path, "{ broken").unwrap();
        assert!(load_from(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ broken");
        let _ = fs::remove_dir_all(&dir);
    }
}
