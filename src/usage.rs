//! Launch usage memory and pinned launcher entries.
//!
//! Kept separate from the 网址精灵 book (`links.json`) in `usage.json`: per-entry successful
//! launch counts and last-used timestamps plus the ordered list of pinned stable keys
//! (`app:<launch_target>`, `link:<card id>`, `setting:<URI>`). Writes are atomic.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Maximum number of entries the user can pin.
pub const PINNED_LIMIT: usize = 9;

const FILE_VERSION: u32 = 1;
const FILE_NAME: &str = "usage.json";
/// Extra score for using an entry today; decays with a 14-day half-life-like curve.
const RECENCY_WEIGHT: f64 = 0.35;
const RECENCY_DAYS: f64 = 14.0;
const SECONDS_PER_DAY: f64 = 86_400.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct UsageRecord {
    #[serde(default)]
    count: u32,
    #[serde(default)]
    last_used: i64,
}

/// Result of toggling a pin on one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinOutcome {
    Pinned,
    Unpinned,
    /// The pinned list is already at [`PINNED_LIMIT`]; nothing changed.
    LimitReached,
}

/// The user's usage history and pinned entries. Stale keys are kept so a removed application or
/// link that comes back regains its history; the launcher hides keys that match no visible row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageBook {
    entries: BTreeMap<String, UsageRecord>,
    pinned: Vec<String>,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    entries: &'a BTreeMap<String, UsageRecord>,
    pinned: &'a [String],
}

#[derive(Deserialize, Default)]
struct RawFile {
    #[serde(default)]
    entries: BTreeMap<String, UsageRecord>,
    #[serde(default)]
    pinned: Vec<String>,
}

/// Path of the usage file inside the Luma configuration directory.
pub fn usage_path() -> PathBuf {
    crate::links::config_dir().join(FILE_NAME)
}

/// Reads the usage file. A missing file is an empty history; a malformed file is reported and
/// left untouched.
pub fn load() -> Result<UsageBook, String> {
    load_from(&usage_path())
}

fn load_from(path: &Path) -> Result<UsageBook, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(UsageBook::default());
        }
        Err(error) => return Err(format!("无法读取使用记录 {}：{error}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(UsageBook::default());
    }
    let raw: RawFile = serde_json::from_str(&text)
        .map_err(|error| format!("使用记录格式错误 {}：{error}", path.display()))?;
    Ok(UsageBook::from_raw(raw))
}

/// Persists the usage book atomically through a temporary file.
pub fn save(book: &UsageBook) -> Result<(), String> {
    save_to(&usage_path(), book)
}

fn save_to(path: &Path, book: &UsageBook) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录 {}：{error}", parent.display()))?;
    }
    let payload = FileOut {
        version: FILE_VERSION,
        entries: &book.entries,
        pinned: &book.pinned,
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|error| format!("无法序列化使用记录：{error}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes())
        .map_err(|error| format!("无法写入使用记录 {}：{error}", tmp.display()))?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("无法保存使用记录 {}：{error}", path.display()));
    }
    Ok(())
}

impl UsageBook {
    fn from_raw(raw: RawFile) -> Self {
        let mut entries = BTreeMap::new();
        for (key, mut record) in raw.entries {
            let key = key.trim();
            if key.is_empty() || record.count == 0 {
                continue;
            }
            record.last_used = record.last_used.max(0);
            entries.insert(key.to_owned(), record);
        }
        let mut pinned: Vec<String> = Vec::new();
        for key in raw.pinned {
            let key = key.trim();
            if key.is_empty() || pinned.iter().any(|existing| existing == key) {
                continue;
            }
            pinned.push(key.to_owned());
            if pinned.len() >= PINNED_LIMIT {
                break;
            }
        }
        Self { entries, pinned }
    }

    /// Ordered stable keys of pinned entries.
    pub fn pinned_keys(&self) -> &[String] {
        &self.pinned
    }

    pub fn is_pinned(&self, key: &str) -> bool {
        self.pinned.iter().any(|pinned| pinned == key)
    }

    /// Records one successful launch of `key`.
    pub fn record(&mut self, key: &str, now_unix: i64) {
        if key.is_empty() {
            return;
        }
        let record = self.entries.entry(key.to_owned()).or_default();
        record.count = record.count.saturating_add(1);
        record.last_used = now_unix;
    }

    /// Drops pinned keys for which `is_live` returns false. The launcher calls this only when
    /// the pinned list is full and the user pins a new entry, so stale pins cannot occupy a
    /// slot forever while still returning automatically whenever there is room.
    pub fn retain_pinned(&mut self, is_live: impl Fn(&str) -> bool) {
        self.pinned.retain(|key| is_live(key));
    }

    /// Pins `key`, unpins it when already pinned, or reports the limit.
    pub fn toggle_pin(&mut self, key: &str) -> PinOutcome {
        if let Some(position) = self.pinned.iter().position(|pinned| pinned == key) {
            self.pinned.remove(position);
            return PinOutcome::Unpinned;
        }
        if self.pinned.len() >= PINNED_LIMIT {
            return PinOutcome::LimitReached;
        }
        self.pinned.push(key.to_owned());
        PinOutcome::Pinned
    }

    /// Number of entries with at least one recorded launch (stale keys included).
    pub fn recorded_count(&self) -> usize {
        self.entries.values().filter(|record| record.count > 0).count()
    }

    /// Timestamp of the last successful launch, when the entry has been used.
    #[cfg(test)]
    pub fn last_used(&self, key: &str) -> Option<i64> {
        self.entries
            .get(key)
            .filter(|record| record.count > 0 && record.last_used > 0)
            .map(|record| record.last_used)
    }

    /// Drops the least recently used keys with `prefix` once more than `limit` of them exist.
    /// Pinned keys are never dropped, and keys outside the prefix are untouched.
    pub fn trim_prefix(&mut self, prefix: &str, limit: usize) {
        let mut matching: Vec<(String, i64)> = self
            .entries
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(key, record)| (key.clone(), record.last_used))
            .collect();
        if matching.len() <= limit {
            return;
        }
        matching.sort_by_key(|(_, last_used)| *last_used);
        let surplus = matching.len() - limit;
        for (key, _) in matching.into_iter().take(surplus) {
            if self.pinned.iter().any(|pinned| pinned == &key) {
                continue;
            }
            self.entries.remove(&key);
        }
    }

    /// The `count` most recently used keys with `prefix`, newest first. Only used by tests for now:
    /// the Files screen keeps the history for ranking but shows no recent list.
    #[cfg(test)]
    pub fn recent_with_prefix(&self, prefix: &str, count: usize) -> Vec<String> {
        let mut matching: Vec<(&String, i64)> = self
            .entries
            .iter()
            .filter(|(key, record)| key.starts_with(prefix) && record.count > 0)
            .map(|(key, record)| (key, record.last_used))
            .collect();
        matching.sort_by(|(_, left), (_, right)| right.cmp(left));
        matching
            .into_iter()
            .take(count)
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Ranking boost within one text-match tier: `ln(1 + count) + 0.35 * e^(-days / 14)`.
    /// Unused entries score zero.
    pub fn score(&self, key: &str, now_unix: i64) -> f32 {
        let Some(record) = self.entries.get(key) else {
            return 0.0;
        };
        if record.count == 0 {
            return 0.0;
        }
        let elapsed = now_unix.saturating_sub(record.last_used).max(0) as f64;
        let days = elapsed / SECONDS_PER_DAY;
        let frequency = (f64::from(record.count) + 1.0).ln();
        let recency = RECENCY_WEIGHT * (-(days / RECENCY_DAYS)).exp();
        (frequency + recency) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luma-usage-store-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn score_combines_frequency_and_recency() {
        let now = 1_800_000_000;
        let mut usage = UsageBook::default();
        assert_eq!(usage.score("app:unused", now), 0.0);

        usage.record("app:a", now);
        let expected_today = ((2.0_f64).ln() + RECENCY_WEIGHT) as f32;
        assert!((usage.score("app:a", now) - expected_today).abs() < 1e-5);

        usage.record("app:b", now - 14 * 86_400);
        let expected_old = ((2.0_f64).ln() + RECENCY_WEIGHT * (-1.0_f64).exp()) as f32;
        assert!((usage.score("app:b", now) - expected_old).abs() < 1e-5);
        assert!(usage.score("app:a", now) > usage.score("app:b", now));

        // A second launch increases the score, and a future timestamp does not inflate it
        // beyond today's value.
        let before = usage.score("app:a", now);
        usage.record("app:a", now);
        assert!(usage.score("app:a", now) > before);
        assert!((usage.score("app:a", now - 3600) - usage.score("app:a", now)).abs() < 1e-5);
    }

    #[test]
    fn file_history_keeps_the_newest_and_drops_the_rest() {
        let now = 1_800_000_000;
        let mut usage = UsageBook::default();
        usage.record("app:a", now);
        for index in 0..5 {
            usage.record(&format!("file:D:\\doc{index}.pdf"), now + index);
        }
        // Newest first, and only for the requested prefix.
        assert_eq!(
            usage.recent_with_prefix("file:", 3),
            vec![
                "file:D:\\doc4.pdf".to_owned(),
                "file:D:\\doc3.pdf".to_owned(),
                "file:D:\\doc2.pdf".to_owned(),
            ]
        );
        // Trimming keeps the newest two and never touches other prefixes.
        usage.trim_prefix("file:", 2);
        assert_eq!(usage.recent_with_prefix("file:", 10).len(), 2);
        assert_eq!(usage.recent_with_prefix("file:", 1)[0], "file:D:\\doc4.pdf");
        assert!(usage.score("app:a", now) > 0.0);
    }

    #[test]
    fn toggle_pin_enforces_limit_and_keeps_order() {
        let mut usage = UsageBook::default();
        for index in 0..PINNED_LIMIT {
            assert_eq!(
                usage.toggle_pin(&format!("app:{index}")),
                PinOutcome::Pinned
            );
        }
        assert_eq!(usage.pinned_keys().len(), PINNED_LIMIT);
        assert_eq!(
            usage.toggle_pin("app:overflow"),
            PinOutcome::LimitReached
        );
        assert_eq!(usage.pinned_keys().len(), PINNED_LIMIT);
        assert!(!usage.is_pinned("app:overflow"));

        // Unpinning frees a slot; re-pinning appends at the end.
        assert_eq!(usage.toggle_pin("app:1"), PinOutcome::Unpinned);
        assert_eq!(usage.toggle_pin("app:overflow"), PinOutcome::Pinned);
        let last = usage.pinned_keys().last().map(String::as_str);
        assert_eq!(last, Some("app:overflow"));
        assert!(!usage.is_pinned("app:1"));
    }

    #[test]
    fn round_trips_usage_and_pins_through_json_file() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("usage.json");
        let mut usage = UsageBook::default();
        usage.record("app:C:\\Apps\\Code.exe", 1_800_000_000);
        usage.record("app:C:\\Apps\\Code.exe", 1_800_000_100);
        usage.record("link:7", 1_700_000_000);
        usage.toggle_pin("app:C:\\Apps\\Code.exe");
        usage.toggle_pin("link:7");

        save_to(&path, &usage).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\": 1"));
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded, usage);
        assert_eq!(loaded.last_used("link:7"), Some(1_700_000_000));
        assert_eq!(loaded.last_used("app:missing"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_sanitizes_pins_and_ignores_empty_records() {
        let dir = temp_dir("sanitize");
        let path = dir.join("usage.json");
        let pins: Vec<String> = (0..12).map(|index| format!("\"app:{index}\"")).collect();
        let raw = format!(
            r#"{{
                "version": 1,
                "entries": {{
                    "app:ok": {{ "count": 2, "last_used": 1700000000 }},
                    "app:zero": {{ "count": 0, "last_used": 1700000000 }},
                    "  ": {{ "count": 3, "last_used": 1700000000 }}
                }},
                "pinned": ["app:0", " ", "app:0", {}]
            }}"#,
            pins.join(", ")
        );
        fs::write(&path, raw).unwrap();

        let usage = load_from(&path).unwrap();
        assert_eq!(usage.pinned_keys().len(), PINNED_LIMIT);
        assert_eq!(usage.pinned_keys()[0], "app:0");
        assert_eq!(usage.score("app:zero", 1_700_000_000), 0.0);
        assert!(usage.score("app:ok", 1_700_000_000) > 0.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_empty_and_malformed_file_is_reported_untouched() {
        let dir = temp_dir("malformed");
        let missing = dir.join("missing.json");
        assert_eq!(load_from(&missing).unwrap(), UsageBook::default());

        let path = dir.join("usage.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(load_from(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
        let _ = fs::remove_dir_all(&dir);
    }
}
