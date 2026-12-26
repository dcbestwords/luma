//! Application discovery, fuzzy ranking and launching.
//!
//! The platform backends only produce plain [`AppInfo`] values and RGBA icon buffers. All UI
//! concerns (creating `cpui::Bitmap`s, threading and wake-ups) stay outside this module.

#[cfg(target_os = "windows")]
mod windows;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
mod unix;

use std::collections::HashSet;

use cpui::Bitmap;
use ib_matcher::matcher::{IbMatcher, PinyinMatchConfig};
use ib_matcher::pinyin::PinyinNotation;

/// What a launcher entry represents. Applications are discovered from the system, links are
/// custom website shortcuts managed in the 网址精灵 panel, and settings are pages from the
/// built-in Windows Settings catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Application,
    Link,
    Setting,
}

/// A launchable application or website shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// Stable identity derived from [`launch_id`], so a rescan that inserts or removes entries
    /// never shifts an entry's id. Used to pair asynchronously loaded icons with their app.
    pub id: u64,
    pub name: String,
    /// Launch target: a shell/executable target for applications, or a normalized URL for links.
    pub launch_target: String,
    /// Extra search terms such as package identifiers or generic names.
    pub keywords: Vec<String>,
    pub kind: EntryKind,
}

/// An application together with its optional icon, owned by the UI state.
pub struct AppEntry {
    pub info: AppInfo,
    pub icon: Option<Bitmap>,
}

/// Raw RGBA pixels of an app icon, transferred from the worker thread to the UI thread.
pub struct LoadedIcon {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Scans installed applications and returns them sorted by display name.
pub fn scan_installed_apps() -> Result<Vec<AppInfo>, String> {
    #[cfg(target_os = "windows")]
    let mut apps = windows::scan_apps()?;

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
    let mut apps = unix::scan_apps()?;

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd"
    )))]
    let mut apps: Vec<AppInfo> = Vec::new();

    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.launch_target.cmp(&b.launch_target))
    });
    // The id is an identity, not a position: it comes from the launch target, so entries keep it
    // across rescans and an inserted app never shifts the icons of the entries after it.
    let mut seen = HashSet::new();
    for app in apps.iter_mut() {
        app.id = launch_id(&app.launch_target);
        // A 64-bit collision is not expected; folding the name in keeps both entries addressable
        // instead of silently letting one entry's icon land on the other.
        if !seen.insert(app.id) {
            app.id = launch_id(&format!("{}\u{0}{}", app.launch_target, app.name));
        }
    }
    Ok(apps)
}

/// Stable 64-bit identity of a launch target (FNV-1a). Deterministic across runs and machines.
pub fn launch_id(target: &str) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    for byte in target.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Extracts icons for the given `(id, launch target)` pairs. Failures are skipped silently so a
/// single broken icon never blocks the rest of the list.
pub fn load_icons(targets: &[(u64, String)]) -> Vec<LoadedIcon> {
    #[cfg(target_os = "windows")]
    {
        windows::load_icons(targets)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
    {
        unix::load_icons(targets)
    }

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd"
    )))]
    {
        let _ = targets;
        Vec::new()
    }
}

/// Launches an application by its platform-specific target.
pub fn launch_app(target: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::open_app(target)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
    {
        unix::open_app(target)
    }

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd"
    )))]
    {
        let _ = target;
        Err("当前平台暂不支持启动应用".to_owned())
    }
}

/// Opens an `http`/`https` URL in the user's default browser. The URL is validated again here so
/// only web links ever reach the operating system opener.
pub fn open_url(url: &str) -> Result<(), String> {
    let normalized = crate::links::normalize_url(url)?;
    #[cfg(target_os = "windows")]
    {
        windows::open_url(&normalized)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
    {
        unix::open_url(&normalized)
    }

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd"
    )))]
    {
        let _ = normalized;
        Err("当前平台暂不支持打开网址".to_owned())
    }
}

fn build_matcher(query: &str) -> IbMatcher<'_> {
    IbMatcher::builder(query)
        .pinyin(PinyinMatchConfig::notations(
            PinyinNotation::Ascii | PinyinNotation::AsciiFirstLetter,
        ))
        .is_pattern_partial(true)
        .build()
}

/// Builds the pinyin index once on a worker thread so the first Chinese keystroke does not pay
/// for initializing the dictionary.
pub fn warmup_matcher() {
    let _ = build_matcher("a");
}

/// Filters and ranks application indices for `query`.
///
/// An empty query keeps the scan order. Otherwise results are ordered by a descending relevance
/// score and then alphabetically:
///
/// 0. name prefix (100)
/// 1. pinyin or pinyin-initial match at the start of the name (90)
/// 2. initials of words, e.g. `vsc` for `Visual Studio Code` (80)
/// 3. substring of the name (60)
/// 4. pinyin match anywhere in the name (55)
/// 5. keyword or keyword pinyin match (40)
/// 6. ordered subsequence, e.g. `fx` for `Firefox` (20)
#[cfg(test)]
pub fn filter_apps(apps: &[AppEntry], query: &str) -> Vec<usize> {
    filter_items(
        apps,
        |entry| entry.info.name.as_str(),
        |entry| entry.info.keywords.as_slice(),
        query,
    )
}

/// Filters and ranks arbitrary named entries with the same relevance rules as [`filter_apps`].
/// Entries that share the same text-match score are ordered by `boost_of` (descending) before
/// falling back to name order; entries with different text-match scores keep their tier order
/// regardless of boost.
#[cfg(test)]
pub fn filter_items_ranked<T>(
    items: &[T],
    name_of: impl Fn(&T) -> &str,
    keywords_of: impl Fn(&T) -> &[String],
    query: &str,
    boost_of: impl Fn(usize) -> f32,
) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (0..items.len()).collect();
    }

    let q = trimmed.to_lowercase();
    let matcher = build_matcher(&q);
    let mut scored: Vec<(u8, f32, String, usize)> = Vec::new();

    for (index, item) in items.iter().enumerate() {
        let name = name_of(item);
        let name_lower = name.to_lowercase();
        if let Some(score) = match_score(name, keywords_of(item), &name_lower, &q, &matcher) {
            scored.push((score, boost_of(index), name_lower, index));
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    scored.into_iter().map(|(_, _, _, index)| index).collect()
}

/// Lowercase, word-initial and keyword forms precomputed once per entry so repeated queries
/// neither re-run `to_lowercase` nor allocate the word-initials string.
pub struct PreparedText {
    name_lower: String,
    initials: String,
    keywords_lower: Vec<String>,
}

impl PreparedText {
    pub fn new(name: &str, keywords: &[String]) -> Self {
        let name_lower = name.to_lowercase();
        let initials = word_initials(&name_lower);
        let keywords_lower = keywords.iter().map(|keyword| keyword.to_lowercase()).collect();
        Self {
            name_lower,
            initials,
            keywords_lower,
        }
    }
}

/// Same ranking as `filter_items_ranked`, but reads the lowercase / initial forms from each
/// entry's [`PreparedText`] instead of allocating them per query. Results are identical for
/// the same texts.
pub fn filter_items_prepared<T>(
    items: &[T],
    name_of: impl Fn(&T) -> &str,
    keywords_of: impl Fn(&T) -> &[String],
    prepared_of: impl Fn(&T) -> &PreparedText,
    query: &str,
    boost_of: impl Fn(usize) -> f32,
) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (0..items.len()).collect();
    }

    let q = trimmed.to_lowercase();
    let matcher = build_matcher(&q);
    let mut scored: Vec<(u8, f32, usize)> = Vec::new();

    for (index, item) in items.iter().enumerate() {
        if let Some(score) = match_score_prepared(
            name_of(item),
            keywords_of(item),
            prepared_of(item),
            &q,
            &matcher,
        ) {
            scored.push((score, boost_of(index), index));
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| {
                prepared_of(&items[a.2])
                    .name_lower
                    .cmp(&prepared_of(&items[b.2]).name_lower)
            })
            .then_with(|| a.2.cmp(&b.2))
    });
    scored.into_iter().map(|(_, _, index)| index).collect()
}

fn match_score_prepared(
    name: &str,
    keywords: &[String],
    prepared: &PreparedText,
    query_lower: &str,
    matcher: &IbMatcher<'_>,
) -> Option<u8> {
    if prepared.name_lower.starts_with(query_lower) {
        return Some(100);
    }

    let pinyin_match = matcher.find(name);
    if pinyin_match.as_ref().is_some_and(|m| m.start() == 0) {
        return Some(90);
    }

    if !prepared.initials.is_empty() && prepared.initials.starts_with(query_lower) {
        return Some(80);
    }

    if prepared.name_lower.contains(query_lower) {
        return Some(60);
    }

    if pinyin_match.is_some() {
        return Some(55);
    }

    let keyword_hit = keywords.iter().zip(&prepared.keywords_lower).any(|(keyword, lower)| {
        lower.contains(query_lower) || matcher.is_match(keyword.as_str())
    });
    if keyword_hit {
        return Some(40);
    }

    if is_subsequence(query_lower, &prepared.name_lower) {
        return Some(20);
    }

    None
}

/// Unweighted helper for tests and callers that do not rank by usage.
#[cfg(test)]
pub fn filter_items<T>(
    items: &[T],
    name_of: impl Fn(&T) -> &str,
    keywords_of: impl Fn(&T) -> &[String],
    query: &str,
) -> Vec<usize> {
    filter_items_ranked(items, name_of, keywords_of, query, |_| 0.0)
}

#[cfg(test)]
fn match_score(
    name: &str,
    keywords: &[String],
    name_lower: &str,
    query_lower: &str,
    matcher: &IbMatcher<'_>,
) -> Option<u8> {
    if name_lower.starts_with(query_lower) {
        return Some(100);
    }

    let pinyin_match = matcher.find(name);
    if pinyin_match.as_ref().is_some_and(|m| m.start() == 0) {
        return Some(90);
    }

    if matches_word_initials(name_lower, query_lower) {
        return Some(80);
    }

    if name_lower.contains(query_lower) {
        return Some(60);
    }

    if pinyin_match.is_some() {
        return Some(55);
    }

    let keyword_hit = keywords.iter().any(|keyword| {
        let keyword_lower = keyword.to_lowercase();
        keyword_lower.contains(query_lower) || matcher.is_match(keyword.as_str())
    });
    if keyword_hit {
        return Some(40);
    }

    if is_subsequence(query_lower, name_lower) {
        return Some(20);
    }

    None
}

fn word_initials(name_lower: &str) -> String {
    name_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.chars().next())
        .collect()
}

#[cfg(test)]
fn matches_word_initials(name_lower: &str, query_lower: &str) -> bool {
    let initials = word_initials(name_lower);
    !initials.is_empty() && initials.starts_with(query_lower)
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut haystack_chars = haystack.chars();
    for needle_char in needle.chars() {
        if !haystack_chars.any(|haystack_char| haystack_char == needle_char) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> AppEntry {
        AppEntry {
            info: AppInfo {
                id: 0,
                name: name.to_owned(),
                launch_target: format!("target:{name}"),
                keywords: Vec::new(),
                kind: EntryKind::Application,
            },
            icon: None,
        }
    }

    fn names_for(apps: &[AppEntry], query: &str) -> Vec<String> {
        filter_apps(apps, query)
            .into_iter()
            .map(|index| apps[index].info.name.clone())
            .collect()
    }

    #[test]
    fn empty_query_keeps_scan_order() {
        let apps = vec![app("Alpha"), app("Beta"), app("Gamma")];
        assert_eq!(names_for(&apps, ""), ["Alpha", "Beta", "Gamma"]);
        assert_eq!(names_for(&apps, "   "), ["Alpha", "Beta", "Gamma"]);
    }

    #[test]
    fn prefix_beats_substring_and_is_case_insensitive() {
        let apps = vec![app("VS Code"), app("Code Helper"), app("Code")];
        assert_eq!(
            names_for(&apps, "code"),
            ["Code", "Code Helper", "VS Code"]
        );
    }

    #[test]
    fn word_initials_match() {
        let apps = vec![app("Visual Studio Code"), app("Vim")];
        assert_eq!(names_for(&apps, "vsc"), ["Visual Studio Code"]);
    }

    #[test]
    fn ordered_subsequence_matches_as_last_resort() {
        let apps = vec![app("Firefox"), app("Figma")];
        assert_eq!(names_for(&apps, "fx"), ["Firefox"]);
        assert!(names_for(&apps, "xf").is_empty());
    }

    #[test]
    fn pinyin_initials_and_full_pinyin_match_chinese_names() {
        let apps = vec![app("微信"), app("网易云音乐"), app("Visual Studio Code")];
        assert_eq!(names_for(&apps, "wx"), ["微信"]);
        assert_eq!(names_for(&apps, "weixin"), ["微信"]);
        assert_eq!(names_for(&apps, "wyyy"), ["网易云音乐"]);
    }

    #[test]
    fn launch_id_is_stable_and_target_specific() {
        let a = launch_id("shell:AppsFolder\\WeChat");
        let b = launch_id("shell:AppsFolder\\WeChat");
        let c = launch_id("shell:AppsFolder\\Notepad");
        assert_eq!(a, b, "same target must hash identically");
        assert_ne!(a, c, "different targets must differ");
        // Pinned value: changing the hash silently would invalidate every cached icon key.
        assert_eq!(a, 0xd08a_f431_2ff5_4ec9);
    }

    #[test]
    fn launch_id_survives_an_insertion() {
        let id_of = |entries: &[AppEntry], name: &str| {
            entries
                .iter()
                .find(|entry| entry.info.name == name)
                .map(|entry| entry.info.id)
        };
        let stamp = |names: &[&str]| -> Vec<AppEntry> {
            let mut entries: Vec<AppEntry> = names.iter().map(|name| app(name)).collect();
            for entry in entries.iter_mut() {
                entry.info.id = launch_id(&entry.info.launch_target);
            }
            entries
        };
        // "Alpha" sorts before "Zeta"; inserting it must not change any other entry's id.
        let before = stamp(&["Zeta", "Beta"]);
        let after = stamp(&["Zeta", "Alpha", "Beta"]);
        assert_eq!(id_of(&before, "Zeta"), id_of(&after, "Zeta"));
        assert_eq!(id_of(&before, "Beta"), id_of(&after, "Beta"));
        assert!(id_of(&after, "Alpha").is_some_and(|id| Some(id) != id_of(&before, "Zeta")));
    }

    #[test]
    fn open_url_refuses_non_web_schemes() {
        assert!(open_url("javascript:alert(1)").is_err());
        assert!(open_url("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(open_url("mailto:user@example.com").is_err());
        assert!(open_url("not a url").is_err());
    }

    #[test]
    fn keywords_are_searchable() {
        let mut app = app("Terminal");
        app.info.keywords.push("gnome-terminal".to_owned());
        let apps = vec![app];
        assert_eq!(names_for(&apps, "gnome"), ["Terminal"]);
    }

    #[test]
    fn boost_reorders_only_within_the_same_match_tier() {
        let apps = vec![app("Code Alpha"), app("Code Beta"), app("My Code")];
        let names = |query: &str, boosts: [f32; 3]| -> Vec<String> {
            filter_items_ranked(
                &apps,
                |entry| entry.info.name.as_str(),
                |entry| entry.info.keywords.as_slice(),
                query,
                |index| boosts[index],
            )
            .into_iter()
            .map(|index| apps[index].info.name.clone())
            .collect()
        };
        // Both "Code ..." entries share the prefix tier (100); the boosted one wins.
        assert_eq!(
            names("code", [0.0, 2.0, 9.0]),
            ["Code Beta", "Code Alpha", "My Code"]
        );
        // The substring tier (60) stays behind the prefix tier no matter how large its boost.
        assert_eq!(
            names("code", [0.0, 0.0, 99.0]),
            ["Code Alpha", "Code Beta", "My Code"]
        );
        // Without boosts the order remains alphabetical as before.
        assert_eq!(
            names("code", [0.0, 0.0, 0.0]),
            ["Code Alpha", "Code Beta", "My Code"]
        );
    }

    #[test]
    fn prepared_ranking_matches_the_per_query_ranking() {
        let mut entries = vec![
            app("WeChat"),
            app("Visual Studio Code"),
            app("Firefox"),
            app("Code Alpha"),
            app("My Code"),
            app("微信"),
            app("网易云音乐"),
            app("Wireshark"),
            app("VLC media player"),
            app("Notepad++"),
        ];
        entries[0].info.keywords.push("聊天".to_owned());
        entries[1].info.keywords.push("vscode".to_owned());
        entries[2].info.keywords.push("browser".to_owned());
        entries[3].info.keywords.push("editor".to_owned());
        struct Item {
            app: AppEntry,
            prepared: PreparedText,
        }
        let items: Vec<Item> = entries
            .into_iter()
            .map(|app| {
                let prepared = PreparedText::new(&app.info.name, &app.info.keywords);
                Item { app, prepared }
            })
            .collect();
        let boosts = [0.0_f32, 3.0, 1.0, 2.0, 0.5, 4.0, 0.0, 1.5, 0.2, 2.5];
        for query in [
            "", " ", "c", "co", "code", "code ", "a", "fx", "fire", "vsc", "wx", "weixin",
            "wyyy", "browser", "editor", "chat", "vn", "np", "notepad", "zzz", "聊",
        ] {
            let expected = filter_items_ranked(
                &items,
                |item| item.app.info.name.as_str(),
                |item| item.app.info.keywords.as_slice(),
                query,
                |index| boosts[index],
            );
            let actual = filter_items_prepared(
                &items,
                |item| item.app.info.name.as_str(),
                |item| item.app.info.keywords.as_slice(),
                |item| &item.prepared,
                query,
                |index| boosts[index],
            );
            assert_eq!(actual, expected, "query {query:?} ranked differently");
        }
    }
}
