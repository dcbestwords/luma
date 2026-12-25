//! Interchange with the 网址精灵 (uTools plugin) `data.json` backup format.
//!
//! Export produces the same shape as the plugin's own backups: a root object with a `db` array
//! (groups, categories, cards, ordering tables) and a `flyDb` array (uTools main-bar commands for
//! cards that carry search keywords). Luma-specific identity is preserved through namespaced ids
//! (`cat_luma_inbox`, `cat_luma_g<id>`, `cat_luma_c<id>`, `cat_luma_f<group>`, `web_luma_<id>`)
//! so an exported file re-imported into Luma restores the exact structure.
//!
//! Import is intentionally tolerant: duplicate or invalid URLs are skipped and counted, overlong
//! fields are truncated, unknown documents are ignored (credentials are never read into the
//! book), and the caller picks between merging into the current book and replacing it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::model::{
    CardDraft, FALLBACK_CATEGORY_NAME, INBOX_CATEGORY_ID, INBOX_GROUP_ID, INBOX_GROUP_NAME,
    INBOX_SORT, LinkBook, LinkCard, LinkCategory, LinkGroup, MAX_CARDS, MAX_CATEGORIES_PER_GROUP,
    MAX_CATEGORY_NAME_CHARS, MAX_DESCRIPTION_CHARS, MAX_GROUPS, MAX_GROUP_NAME_CHARS,
    MAX_KEYWORDS, MAX_NAME_CHARS, ORDER_STEP, domain_of, normalize_url, now_unix,
};
use super::store::{config_dir, config_path};

/// Import refuses files larger than this; the reference backup is well below 1 MB.
pub const MAX_IMPORT_BYTES: usize = 5 * 1024 * 1024;
/// Name of the automatic backup written before a replace-mode import.
pub const PRE_IMPORT_BACKUP: &str = "links.pre-import.bak.json";

const ID_INBOX: &str = "cat_luma_inbox";
const GROUP_ID_PREFIX: &str = "cat_luma_g";
const CATEGORY_ID_PREFIX: &str = "cat_luma_c";
const FALLBACK_ID_PREFIX: &str = "cat_luma_f";
const CARD_ID_PREFIX: &str = "web_luma_";
const SPECIAL_DEFAULT: &str = "cat@default";
const SPECIAL_DUSTBIN: &str = "cat@dustbin";
const DEFAULT_BUCKET: &str = "\u{0}default";
const DUSTBIN_BUCKET: &str = "\u{0}dustbin";
const EXPORT_ICON_COLOR: &str = "#8480F9";

/// How an import is applied to the current book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// Reuse same-named groups/categories, append new ones and skip duplicate URLs.
    Merge,
    /// Replace the whole book; callers should back up the current config first.
    Replace,
}

impl ImportMode {
    pub fn label(self) -> &'static str {
        match self {
            ImportMode::Merge => "合并导入",
            ImportMode::Replace => "覆盖导入",
        }
    }
}

/// What the file contains, shown in the import preview before applying anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportStats {
    pub groups: usize,
    pub categories: usize,
    pub active_cards: usize,
    pub trashed_cards: usize,
    pub skipped_invalid: usize,
    pub skipped_truncated: usize,
    pub ignored_sensitive: bool,
    pub ignored_notes: usize,
    pub ignored_other: usize,
}

/// What actually happened when the parsed file was applied to a book.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportResult {
    pub groups_added: usize,
    pub categories_added: usize,
    pub cards_added: usize,
    pub trashed_added: usize,
    pub skipped_duplicate: usize,
    pub skipped_invalid: usize,
    pub skipped_overflow: usize,
}

impl ImportResult {
    /// Single-line summary for the success toast.
    pub fn summary(&self) -> String {
        let mut parts = vec![format!(
            "新增 {} 个分组、{} 个分类、{} 张卡片",
            self.groups_added, self.categories_added, self.cards_added
        )];
        if self.trashed_added > 0 {
            parts.push(format!("{} 张进入回收站", self.trashed_added));
        }
        if self.skipped_invalid > 0 {
            parts.push(format!("跳过 {} 张无效卡片", self.skipped_invalid));
        }
        if self.skipped_duplicate > 0 {
            parts.push(format!("跳过 {} 张重复网址", self.skipped_duplicate));
        }
        if self.skipped_overflow > 0 {
            parts.push(format!("{} 项超出上限未导入", self.skipped_overflow));
        }
        parts.join("，")
    }
}

/// Parsed, validated and capped import payload. Opaque to the UI layer.
#[derive(Debug, Clone)]
pub struct ImportData {
    groups: Vec<ImportGroup>,
    /// Cards in `cat@default` (or with no resolvable category): land in 收集箱 / 未分类.
    loose_cards: Vec<ImportCard>,
    /// Cards in `cat@dustbin`: land in 收集箱 / 未分类 and go straight to Luma's recycle bin.
    dustbin_cards: Vec<ImportCard>,
    stats: ImportStats,
}

impl ImportData {
    pub fn stats(&self) -> &ImportStats {
        &self.stats
    }
}

#[derive(Debug, Clone)]
struct ImportGroup {
    export_id: String,
    name: String,
    categories: Vec<ImportCategory>,
}

#[derive(Debug, Clone)]
struct ImportCategory {
    export_id: String,
    name: String,
    fallback: bool,
    cards: Vec<ImportCard>,
}

#[derive(Debug, Clone)]
struct ImportCard {
    /// Original uTools card id (`web_…` or `web_luma_<id>`), kept for sorting and id restoring.
    export_id: Option<String>,
    name: String,
    url: String,
    description: String,
    keywords: Vec<String>,
}

// ----------------------------------------------------------------------------------------
// Reading and parsing
// ----------------------------------------------------------------------------------------

/// Reads and parses an import file, enforcing the size cap before touching memory.
pub fn read_import_file(path: &Path) -> Result<ImportData, String> {
    let size = fs::metadata(path)
        .map_err(|error| format!("无法读取文件信息：{error}"))?
        .len();
    if size as usize > MAX_IMPORT_BYTES {
        return Err(format!(
            "文件过大（{:.1} MB），导入上限为 {} MB",
            size as f64 / (1024.0 * 1024.0),
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    let bytes = fs::read(path).map_err(|error| format!("无法读取文件：{error}"))?;
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(format!(
            "文件过大（{:.1} MB），导入上限为 {} MB",
            bytes.len() as f64 / (1024.0 * 1024.0),
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| "文件不是有效的 UTF-8 文本".to_owned())?;
    parse_data_json(&text)
}

/// Parses 网址精灵 `data.json` text into an import payload.
pub fn parse_data_json(text: &str) -> Result<ImportData, String> {
    let trimmed = text.trim_start_matches('\u{feff}');
    let root: Value = serde_json::from_str(trimmed)
        .map_err(|error| format!("文件不是有效的 JSON：{error}"))?;
    let db = root
        .get("db")
        .and_then(Value::as_array)
        .ok_or_else(|| "不是有效的网址精灵数据文件：缺少 db 数组".to_owned())?;

    let mut cats: Vec<RawCategory> = Vec::new();
    let mut cat_ids: HashSet<String> = HashSet::new();
    let mut sort_categories: Option<Vec<(String, Vec<String>)>> = None;
    let mut sort_web: HashMap<String, Vec<String>> = HashMap::new();
    let mut raw_cards: Vec<RawCard> = Vec::new();
    let mut ignored_notes = 0usize;
    let mut ignored_sensitive = false;
    let mut ignored_other = 0usize;

    for (order, doc) in db.iter().enumerate() {
        let Some(obj) = doc.as_object() else {
            continue;
        };
        let doc_id = obj.get("_id").and_then(Value::as_str).unwrap_or("");
        if let (Some(label), Some(pid)) = (
            obj.get("label").and_then(Value::as_str),
            obj.get("pid"),
        ) {
            let pid = pid.as_str().unwrap_or("");
            if !doc_id.is_empty() && cat_ids.insert(doc_id.to_owned()) {
                cats.push(RawCategory {
                    id: doc_id.to_owned(),
                    pid: pid.to_owned(),
                    label: label.to_owned(),
                });
            }
            continue;
        }
        if doc_id == "sort_cat@category" {
            sort_categories = Some(parse_sort_categories(obj.get("value")));
            continue;
        }
        if let Some(rest) = doc_id.strip_prefix("sort_web@cat@") {
            sort_web.insert(rest.to_owned(), obj.get("value").map(string_list).unwrap_or_default());
            continue;
        }
        if let Some(url) = obj.get("url").and_then(Value::as_str)
            && (obj.contains_key("catIds") || obj.contains_key("title"))
        {
            raw_cards.push(RawCard {
                id: obj
                    .get("_id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                title: obj
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: url.to_owned(),
                desc: obj
                    .get("desc")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                cat_ids: obj.get("catIds").map(string_list).unwrap_or_default(),
                order,
            });
            continue;
        }
        if doc_id.starts_with("note_") || obj.contains_key("content") {
            ignored_notes += 1;
            continue;
        }
        if doc_id.starts_with("backup@") {
            ignored_sensitive = true;
            continue;
        }
        // setting, ignoreList, stale keys and anything else unknown.
        ignored_other += 1;
    }

    // uTools fly commands (`open@web_…` → cmds) become Luma card keywords.
    let mut fly_raw: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(fly) = root.get("flyDb").and_then(Value::as_array) {
        for entry in fly {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(card_id) = obj
                .get("code")
                .and_then(Value::as_str)
                .and_then(|code| code.strip_prefix("open@"))
            else {
                continue;
            };
            let cmds = obj.get("cmds").map(string_list).unwrap_or_default();
            if cmds.is_empty() {
                continue;
            }
            let list = fly_raw.entry(card_id.to_owned()).or_default();
            list.extend(cmds);
            let cap = MAX_KEYWORDS * 2;
            if list.len() > cap {
                list.truncate(cap);
            }
        }
    }

    // Resolve the two-level hierarchy: top-level categories (empty `pid`) are groups, their
    // descendants are categories. Orphans and deeper nodes are folded into the nearest root.
    let lookup: HashMap<&str, usize> = cats
        .iter()
        .enumerate()
        .map(|(index, category)| (category.id.as_str(), index))
        .collect();
    let top_of: Vec<usize> = (0..cats.len())
        .map(|index| resolve_top(&cats, &lookup, index))
        .collect();
    let mut top_groups_db: Vec<usize> = Vec::new();
    let mut db_children: HashMap<usize, Vec<usize>> = HashMap::new();
    for index in 0..cats.len() {
        let top = top_of[index];
        if top == index {
            top_groups_db.push(index);
        } else {
            db_children.entry(top).or_default().push(index);
        }
    }

    let mut ordered_groups: Vec<usize> = Vec::new();
    if let Some(list) = &sort_categories {
        for (group_id, _) in list {
            if let Some(&index) = lookup.get(group_id.as_str())
                && top_of[index] == index
                && !ordered_groups.contains(&index)
            {
                ordered_groups.push(index);
            }
        }
    }
    for &index in &top_groups_db {
        if !ordered_groups.contains(&index) {
            ordered_groups.push(index);
        }
    }

    // Assign every valid card to a bucket keyed by its uTools category id (or a special bucket).
    let mut buckets: HashMap<String, Vec<PendingCard>> = HashMap::new();
    let mut skipped_invalid = 0usize;
    for raw in raw_cards {
        let Ok(url) = normalize_url(&raw.url) else {
            skipped_invalid += 1;
            continue;
        };
        let name = clean_card_name(&raw.title, &url);
        let description = clean_description(&raw.desc);
        let keywords = raw
            .id
            .as_deref()
            .and_then(|id| fly_raw.get(id))
            .map(|words| clean_keywords(words))
            .unwrap_or_default();

        let mut destination: Option<String> = None;
        let mut dustbin = false;
        for cat_id in &raw.cat_ids {
            if cat_id == SPECIAL_DUSTBIN {
                dustbin = true;
                continue;
            }
            if cat_id == SPECIAL_DEFAULT {
                continue;
            }
            if let Some(&index) = lookup.get(cat_id.as_str()) {
                destination = Some(cats[index].id.clone());
                break;
            }
        }
        let bucket = destination.unwrap_or_else(|| {
            if dustbin {
                DUSTBIN_BUCKET.to_owned()
            } else {
                DEFAULT_BUCKET.to_owned()
            }
        });
        let pending = PendingCard {
            id: raw.id.clone(),
            order: raw.order,
            card: ImportCard {
                export_id: raw.id,
                name,
                url,
                description,
                keywords,
            },
        };
        buckets.entry(bucket).or_default().push(pending);
    }

    let mut truncated = 0usize;
    let mut accepted_cards = 0usize;
    let mut out_groups: Vec<ImportGroup> = Vec::new();
    let mut inbox_taken = false;
    let has_explicit_inbox = ordered_groups
        .iter()
        .any(|&index| is_inbox_raw(&cats[index]));
    let max_groups = if has_explicit_inbox {
        MAX_GROUPS
    } else {
        MAX_GROUPS - 1
    };

    for &group_index in &ordered_groups {
        let group = &cats[group_index];
        if out_groups.len() >= max_groups {
            truncated += 1;
            let children = db_children
                .get(&group_index)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            for &child in children {
                truncated += buckets.get(&cats[child].id).map_or(0, Vec::len);
            }
            truncated += buckets.get(&group.id).map_or(0, Vec::len);
            continue;
        }
        let treat_as_inbox = !inbox_taken && is_inbox_raw(group);
        if treat_as_inbox {
            inbox_taken = true;
        }
        let group_name = if treat_as_inbox {
            INBOX_GROUP_NAME.to_owned()
        } else {
            clean_label(&group.label, MAX_GROUP_NAME_CHARS, "分组")
        };
        let children = ordered_children(
            group_index,
            &group.id,
            &cats,
            &db_children,
            &sort_categories,
        );
        let mut out_categories: Vec<ImportCategory> = Vec::new();
        let mut fallback_taken = false;
        let mut regular_count = 0usize;
        for child_index in children {
            let child = &cats[child_index];
            let cards = take_bucket(&mut buckets, &child.id, sort_web.get(&child.id));
            let raw_label = clean_label(&child.label, MAX_CATEGORY_NAME_CHARS, "分类");
            let marked_fallback =
                child.id.starts_with(FALLBACK_ID_PREFIX) || raw_label == FALLBACK_CATEGORY_NAME;
            let is_fallback = marked_fallback && !fallback_taken;
            if is_fallback {
                fallback_taken = true;
            } else if regular_count >= MAX_CATEGORIES_PER_GROUP - 1 {
                truncated += 1 + cards.len();
                continue;
            } else {
                regular_count += 1;
            }
            let category_name = if is_fallback {
                FALLBACK_CATEGORY_NAME.to_owned()
            } else if raw_label == FALLBACK_CATEGORY_NAME {
                "分类".to_owned()
            } else {
                raw_label
            };
            let mut kept = Vec::new();
            for card in cards {
                if accepted_cards >= MAX_CARDS {
                    truncated += 1;
                    continue;
                }
                accepted_cards += 1;
                kept.push(card);
            }
            out_categories.push(ImportCategory {
                export_id: child.id.clone(),
                name: category_name,
                fallback: is_fallback,
                cards: kept,
            });
        }

        // Cards whose catIds pointed at a top-level group id fall back to that group's 未分类.
        let fallback_cards = take_bucket(&mut buckets, &group.id, sort_web.get(&group.id));
        if let Some(slot) = out_categories.iter().position(|category| category.fallback) {
            for card in fallback_cards {
                if accepted_cards >= MAX_CARDS {
                    truncated += 1;
                    continue;
                }
                accepted_cards += 1;
                out_categories[slot].cards.push(card);
            }
        } else {
            let mut kept = Vec::new();
            for card in fallback_cards {
                if accepted_cards >= MAX_CARDS {
                    truncated += 1;
                    continue;
                }
                accepted_cards += 1;
                kept.push(card);
            }
            out_categories.push(ImportCategory {
                export_id: String::new(),
                name: FALLBACK_CATEGORY_NAME.to_owned(),
                fallback: true,
                cards: kept,
            });
        }
        out_groups.push(ImportGroup {
            export_id: group.id.clone(),
            name: group_name,
            categories: out_categories,
        });
    }

    let mut loose_cards = Vec::new();
    for card in take_bucket(&mut buckets, DEFAULT_BUCKET, sort_web.get("default")) {
        if accepted_cards >= MAX_CARDS {
            truncated += 1;
            continue;
        }
        accepted_cards += 1;
        loose_cards.push(card);
    }
    let mut dustbin_cards = Vec::new();
    for card in take_bucket(&mut buckets, DUSTBIN_BUCKET, sort_web.get("dustbin")) {
        if accepted_cards >= MAX_CARDS {
            truncated += 1;
            continue;
        }
        accepted_cards += 1;
        dustbin_cards.push(card);
    }

    let category_count: usize = out_groups
        .iter()
        .flat_map(|group| group.categories.iter())
        .filter(|category| !category.fallback)
        .count();
    let grouped_cards: usize = out_groups
        .iter()
        .flat_map(|group| group.categories.iter())
        .map(|category| category.cards.len())
        .sum();
    let stats = ImportStats {
        groups: out_groups.len(),
        categories: category_count,
        active_cards: grouped_cards + loose_cards.len(),
        trashed_cards: dustbin_cards.len(),
        skipped_invalid,
        skipped_truncated: truncated,
        ignored_sensitive,
        ignored_notes,
        ignored_other,
    };
    Ok(ImportData {
        groups: out_groups,
        loose_cards,
        dustbin_cards,
        stats,
    })
}

struct RawCategory {
    id: String,
    pid: String,
    label: String,
}

struct RawCard {
    id: Option<String>,
    title: String,
    url: String,
    desc: String,
    cat_ids: Vec<String>,
    order: usize,
}

struct PendingCard {
    id: Option<String>,
    order: usize,
    card: ImportCard,
}

fn resolve_top(cats: &[RawCategory], lookup: &HashMap<&str, usize>, start: usize) -> usize {
    let mut current = start;
    let mut visited: HashSet<usize> = HashSet::new();
    loop {
        if !visited.insert(current) {
            return start;
        }
        let parent_id = cats[current].pid.trim();
        if parent_id.is_empty() {
            return current;
        }
        match lookup.get(parent_id) {
            Some(&parent) if parent != current => current = parent,
            _ => return current,
        }
    }
}

fn ordered_children(
    group_index: usize,
    group_id: &str,
    cats: &[RawCategory],
    db_children: &HashMap<usize, Vec<usize>>,
    sort_categories: &Option<Vec<(String, Vec<String>)>>,
) -> Vec<usize> {
    let db_list = db_children
        .get(&group_index)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut ordered: Vec<usize> = Vec::new();
    if let Some(list) = sort_categories
        && let Some((_, ids)) = list.iter().find(|(id, _)| id == group_id)
    {
        for id in ids {
            if let Some(&index) = db_list.iter().find(|&&index| cats[index].id == *id)
                && !ordered.contains(&index)
            {
                ordered.push(index);
            }
        }
    }
    for &index in db_list {
        if !ordered.contains(&index) {
            ordered.push(index);
        }
    }
    ordered
}

fn take_bucket(
    buckets: &mut HashMap<String, Vec<PendingCard>>,
    key: &str,
    sort_list: Option<&Vec<String>>,
) -> Vec<ImportCard> {
    let Some(mut pending) = buckets.remove(key) else {
        return Vec::new();
    };
    if let Some(list) = sort_list {
        let mut positions: HashMap<&str, usize> = HashMap::new();
        for (index, id) in list.iter().enumerate() {
            positions.entry(id.as_str()).or_insert(index);
        }
        pending.sort_by_key(|item| {
            let position = item
                .id
                .as_deref()
                .and_then(|id| positions.get(id).copied())
                .unwrap_or(usize::MAX);
            (position, item.order)
        });
    } else {
        pending.sort_by_key(|item| item.order);
    }
    pending.into_iter().map(|item| item.card).collect()
}

fn parse_sort_categories(value: Option<&Value>) -> Vec<(String, Vec<String>)> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("_id").and_then(Value::as_str) else {
            continue;
        };
        let children = obj.get("children").map(string_list).unwrap_or_default();
        out.push((id.to_owned(), children));
    }
    out
}

fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Value::String(text) => vec![text.clone()],
        _ => Vec::new(),
    }
}

fn clean_text(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn truncate_chars(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        text
    } else {
        text.chars().take(max).collect()
    }
}

fn clean_label(raw: &str, max: usize, fallback: &str) -> String {
    let cleaned = truncate_chars(clean_text(raw), max);
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

fn clean_card_name(raw: &str, url: &str) -> String {
    let cleaned = truncate_chars(clean_text(raw), MAX_NAME_CHARS);
    if !cleaned.is_empty() {
        return cleaned;
    }
    let fallback = domain_of(url)
        .map(|domain| truncate_chars(clean_text(&domain), MAX_NAME_CHARS))
        .unwrap_or_default();
    if fallback.is_empty() {
        "未命名网站".to_owned()
    } else {
        fallback
    }
}

fn clean_description(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned: String = collapsed.chars().filter(|ch| !ch.is_control()).collect();
    truncate_chars(cleaned.trim().to_owned(), MAX_DESCRIPTION_CHARS)
}

fn clean_keywords(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in raw {
        let cleaned: String = word.chars().filter(|ch| !ch.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if out.iter().any(|existing| existing.to_lowercase() == lower) {
            continue;
        }
        out.push(trimmed.to_owned());
        if out.len() >= MAX_KEYWORDS {
            break;
        }
    }
    out
}

fn is_inbox_raw(category: &RawCategory) -> bool {
    category.id == ID_INBOX || category.label.trim() == INBOX_GROUP_NAME
}

fn is_inbox_export(group: &ImportGroup) -> bool {
    group.export_id == ID_INBOX || group.name == INBOX_GROUP_NAME
}

// ----------------------------------------------------------------------------------------
// Applying an import to a book
// ----------------------------------------------------------------------------------------

/// Applies a parsed import to `current` and returns the resulting book plus what changed.
pub fn apply_import(
    current: &LinkBook,
    data: &ImportData,
    mode: ImportMode,
) -> (LinkBook, ImportResult) {
    match mode {
        ImportMode::Merge => merge_import(current, data),
        ImportMode::Replace => replace_import(data),
    }
}

struct IdPool {
    used: HashSet<u32>,
    assigned: HashSet<u32>,
    cursor: u32,
}

impl IdPool {
    fn new(cursor: u32) -> Self {
        Self {
            used: HashSet::new(),
            assigned: HashSet::new(),
            cursor,
        }
    }

    fn reserve(&mut self, id: u32) {
        self.used.insert(id);
    }

    fn take_explicit(&mut self, id: u32) -> Option<u32> {
        if self.used.contains(&id) && self.assigned.insert(id) {
            Some(id)
        } else {
            None
        }
    }

    fn alloc(&mut self) -> u32 {
        while self.used.contains(&self.cursor) || self.assigned.contains(&self.cursor) {
            self.cursor += 1;
        }
        let id = self.cursor;
        self.used.insert(id);
        self.assigned.insert(id);
        self.cursor += 1;
        id
    }
}

fn parse_luma_group_id(export_id: &str) -> Option<u32> {
    let value: u32 = export_id.strip_prefix(GROUP_ID_PREFIX)?.parse().ok()?;
    (value >= 2).then_some(value)
}

fn parse_luma_category_id(export_id: &str) -> Option<u32> {
    let value: u32 = export_id.strip_prefix(CATEGORY_ID_PREFIX)?.parse().ok()?;
    (value >= 2).then_some(value)
}

fn parse_luma_card_id(export_id: Option<&str>) -> Option<u32> {
    let value: u32 = export_id?.strip_prefix(CARD_ID_PREFIX)?.parse().ok()?;
    (value >= 1).then_some(value)
}

fn replace_import(data: &ImportData) -> (LinkBook, ImportResult) {
    let now = now_unix();
    let mut report = ImportResult {
        skipped_invalid: data.stats.skipped_invalid,
        ..ImportResult::default()
    };

    let mut inbox_source: Option<&ImportGroup> = None;
    let mut other_groups: Vec<&ImportGroup> = Vec::new();
    for group in &data.groups {
        if inbox_source.is_none() && is_inbox_export(group) {
            inbox_source = Some(group);
        } else {
            other_groups.push(group);
        }
    }

    let mut group_pool = IdPool::new(2);
    group_pool.reserve(INBOX_GROUP_ID);
    let mut category_pool = IdPool::new(2);
    category_pool.reserve(INBOX_CATEGORY_ID);
    let mut card_pool = IdPool::new(1);

    for group in &other_groups {
        if let Some(id) = parse_luma_group_id(&group.export_id) {
            group_pool.reserve(id);
        }
    }
    for group in &data.groups {
        for category in &group.categories {
            if !category.fallback
                && let Some(id) = parse_luma_category_id(&category.export_id)
            {
                category_pool.reserve(id);
            }
        }
    }
    for card in data
        .groups
        .iter()
        .flat_map(|group| group.categories.iter())
        .flat_map(|category| category.cards.iter())
        .chain(data.loose_cards.iter())
        .chain(data.dustbin_cards.iter())
    {
        if let Some(id) = parse_luma_card_id(card.export_id.as_deref()) {
            card_pool.reserve(id);
        }
    }

    let mut groups: Vec<LinkGroup> = Vec::new();
    let mut categories: Vec<LinkCategory> = Vec::new();
    let mut cards: Vec<LinkCard> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();

    groups.push(LinkGroup {
        id: INBOX_GROUP_ID,
        name: INBOX_GROUP_NAME.to_owned(),
        sort_order: INBOX_SORT,
    });
    if inbox_source.is_some() {
        report.groups_added += 1;
    }
    let inbox_categories: &[ImportCategory] = inbox_source
        .map(|group| group.categories.as_slice())
        .unwrap_or(&[]);
    build_group_categories(
        inbox_categories,
        INBOX_GROUP_ID,
        INBOX_CATEGORY_ID,
        &data.loose_cards,
        &mut category_pool,
        &mut card_pool,
        &mut categories,
        &mut cards,
        &mut seen_urls,
        now,
        &mut report,
    );

    let mut group_order = 0i64;
    for group in &other_groups {
        let group_id = parse_luma_group_id(&group.export_id)
            .and_then(|id| group_pool.take_explicit(id))
            .unwrap_or_else(|| group_pool.alloc());
        group_order += 1;
        groups.push(LinkGroup {
            id: group_id,
            name: group.name.clone(),
            sort_order: group_order * ORDER_STEP,
        });
        report.groups_added += 1;
        let fallback_id = category_pool.alloc();
        build_group_categories(
            &group.categories,
            group_id,
            fallback_id,
            &[],
            &mut category_pool,
            &mut card_pool,
            &mut categories,
            &mut cards,
            &mut seen_urls,
            now,
            &mut report,
        );
    }

    // Trashed cards live in 收集箱 / 未分类 until restored.
    append_cards(
        INBOX_GROUP_ID,
        INBOX_CATEGORY_ID,
        &data.dustbin_cards,
        true,
        &mut card_pool,
        &mut cards,
        &mut seen_urls,
        now,
        &mut report,
    );

    let mut book = LinkBook {
        groups,
        categories,
        cards,
    };
    book.sanitize();
    (book, report)
}

#[allow(clippy::too_many_arguments)]
fn build_group_categories(
    source: &[ImportCategory],
    group_id: u32,
    fallback_id: u32,
    loose: &[ImportCard],
    category_pool: &mut IdPool,
    card_pool: &mut IdPool,
    categories: &mut Vec<LinkCategory>,
    cards: &mut Vec<LinkCard>,
    seen_urls: &mut HashSet<String>,
    now: i64,
    report: &mut ImportResult,
) {
    let mut fallback_pushed = false;
    let mut order_index = 0i64;
    for category in source {
        if category.fallback {
            if fallback_pushed {
                continue;
            }
            fallback_pushed = true;
            categories.push(LinkCategory {
                id: fallback_id,
                group_id,
                name: FALLBACK_CATEGORY_NAME.to_owned(),
                sort_order: 0,
                fallback: true,
            });
            append_cards(
                group_id,
                fallback_id,
                &category.cards,
                false,
                card_pool,
                cards,
                seen_urls,
                now,
                report,
            );
            continue;
        }
        let category_id = parse_luma_category_id(&category.export_id)
            .and_then(|id| category_pool.take_explicit(id))
            .unwrap_or_else(|| category_pool.alloc());
        order_index += 1;
        categories.push(LinkCategory {
            id: category_id,
            group_id,
            name: category.name.clone(),
            sort_order: order_index * ORDER_STEP,
            fallback: false,
        });
        report.categories_added += 1;
        append_cards(
            group_id,
            category_id,
            &category.cards,
            false,
            card_pool,
            cards,
            seen_urls,
            now,
            report,
        );
    }
    if !fallback_pushed {
        categories.push(LinkCategory {
            id: fallback_id,
            group_id,
            name: FALLBACK_CATEGORY_NAME.to_owned(),
            sort_order: 0,
            fallback: true,
        });
    }
    append_cards(
        group_id,
        fallback_id,
        loose,
        false,
        card_pool,
        cards,
        seen_urls,
        now,
        report,
    );
}

#[allow(clippy::too_many_arguments)]
fn append_cards(
    group_id: u32,
    category_id: u32,
    source: &[ImportCard],
    trashed: bool,
    card_pool: &mut IdPool,
    cards: &mut Vec<LinkCard>,
    seen_urls: &mut HashSet<String>,
    now: i64,
    report: &mut ImportResult,
) {
    for item in source {
        if !seen_urls.insert(item.url.clone()) {
            report.skipped_duplicate += 1;
            continue;
        }
        if cards.len() >= MAX_CARDS {
            report.skipped_overflow += 1;
            continue;
        }
        let id = parse_luma_card_id(item.export_id.as_deref())
            .and_then(|value| card_pool.take_explicit(value))
            .unwrap_or_else(|| card_pool.alloc());
        let sort_order = cards
            .iter()
            .filter(|card| card.category_id == category_id)
            .map(|card| card.sort_order)
            .max()
            .map(|max| max + ORDER_STEP)
            .unwrap_or(0);
        cards.push(LinkCard {
            id,
            name: item.name.clone(),
            url: item.url.clone(),
            description: item.description.clone(),
            keywords: item.keywords.clone(),
            group_id,
            category_id,
            icon: None,
            created_at: now,
            updated_at: now,
            deleted_at: trashed.then_some(now),
            sort_order,
        });
        if trashed {
            report.trashed_added += 1;
        } else {
            report.cards_added += 1;
        }
    }
}

fn merge_group(book: &mut LinkBook, group: &ImportGroup, report: &mut ImportResult) -> Option<u32> {
    if is_inbox_export(group) {
        return Some(INBOX_GROUP_ID);
    }
    if let Some(id) = parse_luma_group_id(&group.export_id)
        && id != INBOX_GROUP_ID
        && let Some(found) = book.groups.iter().find(|existing| existing.id == id)
    {
        return Some(found.id);
    }
    let lower = group.name.to_lowercase();
    if let Some(found) = book
        .groups
        .iter()
        .find(|existing| existing.name.to_lowercase() == lower)
    {
        return Some(found.id);
    }
    match book.add_group(&group.name) {
        Ok(id) => {
            report.groups_added += 1;
            Some(id)
        }
        Err(_) => None,
    }
}

fn merge_category(
    book: &mut LinkBook,
    group_id: u32,
    category: &ImportCategory,
    report: &mut ImportResult,
) -> Option<u32> {
    if category.fallback {
        return book.fallback_category(group_id).or(Some(INBOX_CATEGORY_ID));
    }
    if let Some(id) = parse_luma_category_id(&category.export_id)
        && let Some(found) = book
            .categories
            .iter()
            .find(|existing| existing.id == id && existing.group_id == group_id && !existing.fallback)
    {
        return Some(found.id);
    }
    let lower = category.name.to_lowercase();
    if let Some(found) = book.categories.iter().find(|existing| {
        existing.group_id == group_id
            && !existing.fallback
            && existing.name.to_lowercase() == lower
    }) {
        return Some(found.id);
    }
    match book.add_category(group_id, &category.name) {
        Ok(id) => {
            report.categories_added += 1;
            Some(id)
        }
        Err(_) => None,
    }
}

fn merge_import(current: &LinkBook, data: &ImportData) -> (LinkBook, ImportResult) {
    let mut book = current.clone();
    let mut report = ImportResult {
        skipped_invalid: data.stats.skipped_invalid,
        ..ImportResult::default()
    };

    for group in &data.groups {
        let Some(group_id) = merge_group(&mut book, group, &mut report) else {
            report.skipped_overflow += group
                .categories
                .iter()
                .map(|category| category.cards.len())
                .sum::<usize>();
            continue;
        };
        for category in &group.categories {
            let Some(category_id) = merge_category(&mut book, group_id, category, &mut report) else {
                report.skipped_overflow += category.cards.len();
                continue;
            };
            merge_cards(
                &mut book,
                group_id,
                category_id,
                &category.cards,
                false,
                &mut report,
            );
        }
    }

    let inbox_fallback = book
        .fallback_category(INBOX_GROUP_ID)
        .unwrap_or(INBOX_CATEGORY_ID);
    merge_cards(
        &mut book,
        INBOX_GROUP_ID,
        inbox_fallback,
        &data.loose_cards,
        false,
        &mut report,
    );
    merge_cards(
        &mut book,
        INBOX_GROUP_ID,
        inbox_fallback,
        &data.dustbin_cards,
        true,
        &mut report,
    );
    book.sanitize();
    (book, report)
}

fn merge_cards(
    book: &mut LinkBook,
    group_id: u32,
    category_id: u32,
    source: &[ImportCard],
    trashed: bool,
    report: &mut ImportResult,
) {
    for item in source {
        let duplicate = if trashed {
            book.cards.iter().any(|card| card.url == item.url)
        } else {
            book.cards
                .iter()
                .any(|card| card.deleted_at.is_none() && card.url == item.url)
        };
        if duplicate {
            report.skipped_duplicate += 1;
            continue;
        }
        if book.cards.len() >= MAX_CARDS || (!trashed && book.active_card_count() >= MAX_CARDS) {
            report.skipped_overflow += 1;
            continue;
        }
        let draft = CardDraft {
            name: item.name.clone(),
            url: item.url.clone(),
            description: item.description.clone(),
            keywords: item.keywords.join(" "),
            group_id,
            category_id,
        };
        match book.add_card(&draft) {
            Ok(id) => {
                // `add_card` re-parses keywords from text (splitting on spaces); restore the exact
                // uTools command list so multi-word commands stay one keyword.
                if let Some(stored) = book.cards.iter_mut().find(|card| card.id == id) {
                    stored.keywords = item.keywords.clone();
                }
                if trashed {
                    let _ = book.soft_delete(id);
                    report.trashed_added += 1;
                } else {
                    report.cards_added += 1;
                }
            }
            Err(_) => report.skipped_overflow += 1,
        }
    }
}

// ----------------------------------------------------------------------------------------
// Export
// ----------------------------------------------------------------------------------------

fn export_group_id(group_id: u32) -> String {
    if group_id == INBOX_GROUP_ID {
        ID_INBOX.to_owned()
    } else {
        format!("{GROUP_ID_PREFIX}{group_id}")
    }
}

fn export_category_id(group_id: u32, category: &LinkCategory) -> String {
    if category.fallback {
        format!("{FALLBACK_ID_PREFIX}{group_id}")
    } else {
        format!("{CATEGORY_ID_PREFIX}{}", category.id)
    }
}

fn export_card_id(card_id: u32) -> String {
    format!("{CARD_ID_PREFIX}{card_id}")
}

/// Serializes the book into the 网址精灵 `data.json` shape.
///
/// Active cards go into their category; soft-deleted cards are exported as `cat@dustbin` entries
/// (and `sort_web@cat@dustbin`), active cards with keywords get a matching `flyDb` command.
/// Credentials, notes, settings and other unrelated uTools documents are never written.
pub fn export_data_json(book: &LinkBook) -> Result<String, String> {
    let mut db: Vec<Value> = Vec::new();
    let mut fly_db: Vec<Value> = Vec::new();
    let mut sort_groups: Vec<Value> = Vec::new();
    let mut sort_web: Vec<Value> = Vec::new();

    for group in book.sorted_groups() {
        let group_export = export_group_id(group.id);
        db.push(json!({
            "pid": "",
            "label": group.name,
            "tabPosition": "left",
            "children": [],
            "_id": group_export,
        }));
        let mut children: Vec<Value> = Vec::new();
        let mut fallback_child: Option<Value> = None;
        for category in book.categories_for_group(group.id) {
            let category_export = export_category_id(group.id, category);
            db.push(json!({
                "pid": group_export,
                "label": category.name,
                "tabPosition": "top",
                "children": [],
                "_id": category_export,
            }));
            let reference = json!({ "_id": category_export });
            if category.fallback {
                fallback_child = Some(reference);
            } else {
                children.push(reference);
            }
            let cards = book.cards_in_category(category.id);
            if cards.is_empty() {
                continue;
            }
            let mut order_ids: Vec<Value> = Vec::new();
            for card in cards {
                let card_export = export_card_id(card.id);
                let is_fly = !card.keywords.is_empty();
                db.push(card_doc(
                    card,
                    &card_export,
                    std::slice::from_ref(&category_export),
                    is_fly,
                ));
                order_ids.push(Value::String(card_export.clone()));
                if is_fly {
                    fly_db.push(fly_doc(card, &card_export));
                }
            }
            sort_web.push(json!({
                "_id": format!("sort_web@cat@{category_export}"),
                "value": order_ids,
            }));
        }
        if let Some(fallback) = fallback_child {
            children.push(fallback);
        }
        sort_groups.push(json!({ "_id": group_export, "children": children }));
    }

    let trash = book.trash_cards();
    if !trash.is_empty() {
        let mut order_ids: Vec<Value> = Vec::new();
        for card in &trash {
            let card_export = export_card_id(card.id);
            let cat_ids = [SPECIAL_DUSTBIN.to_owned()];
            db.push(card_doc(card, &card_export, &cat_ids, false));
            order_ids.push(Value::String(card_export));
        }
        sort_web.push(json!({
            "_id": "sort_web@cat@dustbin",
            "value": order_ids,
        }));
    }

    db.push(json!({ "_id": "sort_cat@category", "value": sort_groups }));
    db.extend(sort_web);

    let root = json!({ "db": db, "flyDb": fly_db });
    serde_json::to_string_pretty(&root).map_err(|error| format!("无法生成导出数据：{error}"))
}

fn card_doc(card: &LinkCard, export_id: &str, cat_ids: &[String], is_fly: bool) -> Value {
    json!({
        "_id": export_id,
        "title": card.name,
        "url": card.url,
        "desc": card.description,
        "isFly": is_fly,
        "isOften": false,
        "icon": {
            "type": "image",
            "text": "",
            "fontSize": 16,
            "textColor": EXPORT_ICON_COLOR,
            "imageColor": "",
            "faviconId": "",
            "data": "",
        },
        "catIds": cat_ids,
        "browser": 0,
        "urls": [],
    })
}

fn fly_doc(card: &LinkCard, export_id: &str) -> Value {
    let explain = if card.description.is_empty() {
        format!("🌐 前往 ➜ {}", card.name)
    } else {
        format!("🌐 前往 ➜ {} - {}", card.name, card.description)
    };
    json!({
        "code": format!("open@{export_id}"),
        "cmds": card.keywords,
        "explain": explain,
        "platform": ["win32", "darwin", "linux"],
        "mainHide": true,
    })
}

/// Ensures a chosen export path ends with `.json`.
pub fn ensure_json_extension(path: &Path) -> PathBuf {
    if path.extension().is_some() {
        path.to_path_buf()
    } else {
        let mut owned = path.to_path_buf();
        owned.set_extension("json");
        owned
    }
}

/// Default save-dialog file name, e.g. `luma-website-spirit-20261220-105514.json` (local time).
pub fn default_export_name() -> String {
    format!("luma-website-spirit-{}.json", local_timestamp())
}

#[cfg(target_os = "windows")]
fn local_timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let time = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

#[cfg(not(target_os = "windows"))]
fn local_timestamp() -> String {
    std::process::Command::new("date")
        .arg("+%Y%m%d-%H%M%S")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "export".to_owned())
}

/// Writes the exported data through a temporary file, then renames it over `path`.
pub fn write_export_file(path: &Path, book: &LinkBook) -> Result<PathBuf, String> {
    let target = ensure_json_extension(path);
    let json = export_data_json(book)?;
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建导出目录 {}：{error}", parent.display()))?;
    }
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export.json".to_owned());
    let tmp = target.with_file_name(format!("{file_name}.tmp"));
    fs::write(&tmp, json.as_bytes())
        .map_err(|error| format!("无法写入导出文件 {}：{error}", tmp.display()))?;
    if let Err(error) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("无法保存导出文件 {}：{error}", target.display()));
    }
    Ok(target)
}

/// Copies the current `links.json` to `links.pre-import.bak.json` before a replace import.
pub fn backup_before_import() -> Result<Option<PathBuf>, String> {
    let path = config_path();
    if !path.exists() {
        return Ok(None);
    }
    let backup = config_dir().join(PRE_IMPORT_BACKUP);
    let bytes = fs::read(&path).map_err(|error| format!("无法读取当前配置以备份：{error}"))?;
    fs::write(&backup, bytes)
        .map_err(|error| format!("无法备份当前配置到 {}：{error}", backup.display()))?;
    Ok(Some(backup))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::model::{CardDraft, INBOX_GROUP_ID};

    fn draft(name: &str, url: &str, keywords: &str, group_id: u32, category_id: u32) -> CardDraft {
        CardDraft {
            name: name.to_owned(),
            url: url.to_owned(),
            description: format!("{name} 的描述"),
            keywords: keywords.to_owned(),
            group_id,
            category_id,
        }
    }

    #[test]
    fn export_is_namespaced_and_omits_secrets() {
        let mut book = LinkBook::default();
        let front = book
            .sorted_groups()
            .into_iter()
            .find(|group| group.name == "前端")
            .unwrap()
            .id;
        let category = book
            .add_category(front, "设计")
            .expect("category added");
        let keep = book
            .add_card(&draft("GitHub", "https://github.com/", "gh 代码", front, category))
            .unwrap();
        let trash = book
            .add_card(&draft("旧站", "https://old.example.com/", "", front, category))
            .unwrap();
        book.soft_delete(trash).unwrap();

        let text = export_data_json(&book).unwrap();
        let root: Value = serde_json::from_str(&text).unwrap();
        let db = root["db"].as_array().unwrap();
        let docs = |id: &str| db.iter().filter(move |doc| doc["_id"] == id).count();

        assert_eq!(docs("sort_cat@category"), 1);
        assert!(db.iter().any(|doc| doc["_id"] == "cat_luma_inbox"));
        assert!(db.iter().any(|doc| doc["_id"] == "cat_luma_f1"));
        assert!(db.iter().any(|doc| doc["_id"] == "cat_luma_g2"));
        assert!(db.iter().any(|doc| doc["_id"] == format!("cat_luma_c{category}")));
        let active_card = db
            .iter()
            .find(|doc| doc["_id"] == format!("web_luma_{keep}"))
            .unwrap();
        assert_eq!(active_card["isFly"], true);
        assert_eq!(active_card["catIds"][0], format!("cat_luma_c{category}"));
        assert_eq!(active_card["browser"], 0);
        assert!(active_card.get("isOverall").is_none());
        let trash_card = db
            .iter()
            .find(|doc| doc["_id"] == format!("web_luma_{trash}"))
            .unwrap();
        assert_eq!(trash_card["catIds"][0], "cat@dustbin");
        assert_eq!(trash_card["isFly"], false);

        let fly = root["flyDb"].as_array().unwrap();
        assert_eq!(fly.len(), 1);
        assert_eq!(fly[0]["code"], format!("open@web_luma_{keep}"));
        assert_eq!(fly[0]["cmds"], json!(["gh", "代码"]));
        assert!(fly[0]["explain"].as_str().unwrap().contains("GitHub"));
        assert_eq!(
            fly[0]["platform"],
            json!(["win32", "darwin", "linux"])
        );
        assert!(fly[0].get("icon").is_none());

        assert!(!text.contains("backup@"));
        assert!(!text.contains("password"));
        assert!(!text.contains("ignoreList"));
        assert!(!text.contains("note_"));
        assert!(db.iter().any(|doc| doc["_id"] == "sort_web@cat@dustbin"));
        assert!(db.iter().any(|doc| doc["_id"] == "sort_web@cat@dustbin"));
    }

    #[test]
    fn exported_book_reimports_with_same_structure() {
        let mut book = LinkBook::default();
        let front = book
            .sorted_groups()
            .into_iter()
            .find(|group| group.name == "前端")
            .unwrap()
            .id;
        let tools = book
            .sorted_groups()
            .into_iter()
            .find(|group| group.name == "工具集")
            .unwrap()
            .id;
        let design = book.add_group("设计灵感").unwrap();
        let icons = book.add_category(front, "图标库").unwrap();
        let design_cat = book.add_category(design, "配色").unwrap();
        let a = book
            .add_card(&draft("Figma", "https://figma.com/", "fig 设计", design, design_cat))
            .unwrap();
        let b = book
            .add_card(&draft("Element Plus", "https://element-plus.org/", "element", front, icons))
            .unwrap();
        // Simulates a keyword imported from a multi-word uTools fly command.
        if let Some(card) = book.cards.iter_mut().find(|card| card.id == b) {
            card.keywords = vec!["Element Plus".to_owned()];
        }
        let c = book
            .add_card(&draft("Old", "https://old.example.com/", "old", tools, book.fallback_category(tools).unwrap()))
            .unwrap();
        book.soft_delete(c).unwrap();

        // Multi-word keyword survives export → import as one keyword.
        let exported = export_data_json(&book).unwrap();
        let parsed = parse_data_json(&exported).unwrap();
        let stats = parsed.stats();
        assert_eq!(stats.groups, 6, "inbox + four starters + 设计灵感");
        assert_eq!(stats.categories, 42, "forty starter categories + 图标库 + 配色");
        assert_eq!(stats.active_cards, 2);
        assert_eq!(stats.trashed_cards, 1);
        assert_eq!(stats.skipped_invalid, 0);
        assert_eq!(stats.skipped_truncated, 0);

        let (restored, result) = apply_import(&LinkBook::default(), &parsed, ImportMode::Replace);
        assert_eq!(result.groups_added, 6);
        assert_eq!(result.cards_added, 2);
        assert_eq!(result.trashed_added, 1);
        assert_eq!(result.skipped_duplicate, 0);

        assert_eq!(restored.groups, book.groups, "group ids, names and order are restored");
        let mut restored_categories = restored.categories.clone();
        restored_categories.sort_by_key(|category| category.id);
        let mut original_categories = book.categories.clone();
        original_categories.sort_by_key(|category| category.id);
        assert_eq!(
            restored_categories, original_categories,
            "category ids and fallback flags match"
        );
        let summary = |book: &LinkBook| -> Vec<(u32, String, String, String, Vec<String>, bool)> {
            let mut rows: Vec<_> = book
                .cards
                .iter()
                .map(|card| {
                    (
                        card.id,
                        card.name.clone(),
                        card.url.clone(),
                        card.description.clone(),
                        if card.deleted_at.is_some() {
                            Vec::new()
                        } else {
                            card.keywords.clone()
                        },
                        card.deleted_at.is_some(),
                    )
                })
                .collect();
            rows.sort_by_key(|row| row.0);
            rows
        };
        assert_eq!(
            summary(&restored),
            summary(&book),
            "active cards keep keywords; trashed cards are exported without flyDb commands"
        );
        assert_eq!(restored.card(a).unwrap().category_id, design_cat);
        assert_eq!(restored.card(b).unwrap().keywords, vec!["Element Plus".to_owned()]);
        assert!(restored.card(c).unwrap().deleted_at.is_some());
        assert_eq!(restored.active_card_count(), 2);
        assert_eq!(restored.trash_count(), 1);

        // Exporting the restored book yields the same document again.
        let second: Value = serde_json::from_str(&export_data_json(&restored).unwrap()).unwrap();
        let first: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(second, first);
    }

    #[test]
    fn parses_utools_quirks_and_maps_specials() {
        let text = r##"{
            "db": [
                {"_id":"cat_g2","pid":"","label":"工具集","tabPosition":"left","children":[]},
                {"_id":"cat_a","pid":"","label":"前端","tabPosition":"left","children":[]},
                {"_id":"cat_a2","pid":"cat_a","label":"小游戏","tabPosition":"top","children":[]},
                {"_id":"cat_a1","pid":"cat_a","label":"工具","tabPosition":"top","children":[]},
                {"_id":"cat_b1","pid":"cat_g2","label":"AI 工具","tabPosition":"top","children":[]},
                {"_id":"web_b","title":"Beta","url":"https://beta.example/","desc":"第二条","catIds":["cat_a2"]},
                {"_id":"web_a","title":"Alpha","url":"https://alpha.example/","desc":"第一条","catIds":["cat_a1"]},
                {"_id":"web_c","title":"Gamma","url":"https://gamma.example/","desc":"未列入排序","catIds":["cat_a1"]},
                {"_id":"web_def","title":"Loose","url":"https://loose.example/","desc":"","catIds":["cat@default"]},
                {"_id":"web_multi","title":"Multi","url":"https://multi.example/","desc":"","catIds":["cat@default","cat_b1"]},
                {"_id":"web_bin","title":"Trash me","url":"https://trash.example/","desc":"","catIds":["cat@dustbin"]},
                {"_id":"web_orphan","title":"Orphan","url":"https://orphan.example/","desc":"","catIds":["cat_missing"]},
                {"_id":"web_bad","title":"Bad","url":"javascript:alert(1)","desc":"","catIds":["cat_a1"]},
                {"_id":"sort_cat@category","value":[
                    {"_id":"cat_a","children":[{"_id":"cat_a2"},{"_id":"cat_a1"}]},
                    {"_id":"cat_g2","children":[{"_id":"cat_b1"}]}
                ]},
                {"_id":"sort_web@cat@cat_a1","value":["web_c","web_a","web_stale"]},
                {"_id":"sort_web@cat@cat_a2","value":["web_b"]},
                {"_id":"setting","value":{"browser":{}}},
                {"_id":"ignoreList","value":[{"title":"x","url":"https://x.example"}]},
                {"_id":"note_1","title":"笔记","content":"<p>hi</p>"},
                {"_id":"backup@webdav","data":{"host":"https://dav.example","username":"u","password":"p"}}
            ],
            "flyDb": [
                {"code":"open@web_a","cmds":["alpha","Alpha 命令"],"explain":"x","platform":["win32"],"mainHide":true},
                {"code":"open@web_b","cmds":"beta","explain":"x","platform":["win32"],"mainHide":true}
            ]
        }"##;
        let data = parse_data_json(text).unwrap();
        let stats = data.stats();
        assert_eq!(stats.groups, 2);
        assert_eq!(stats.categories, 3);
        assert_eq!(stats.active_cards, 6, "alpha, beta, gamma, loose, multi, orphan");
        assert_eq!(stats.trashed_cards, 1);
        assert_eq!(stats.skipped_invalid, 1);
        assert_eq!(stats.skipped_truncated, 0);
        assert!(stats.ignored_sensitive);
        assert_eq!(stats.ignored_notes, 1);
        assert_eq!(stats.ignored_other, 2);

        let (book, result) = apply_import(&LinkBook::default(), &data, ImportMode::Replace);
        assert_eq!(result.groups_added, 2);
        assert_eq!(result.categories_added, 3);
        assert_eq!(result.cards_added, 6);
        assert_eq!(result.trashed_added, 1);
        assert_eq!(result.skipped_invalid, 1);
        assert_eq!(result.skipped_duplicate, 0);

        // sort_cat order: 前端 before 工具集, then pinned inbox.
        let names: Vec<&str> = book.sorted_groups().iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, vec!["前端", "工具集", "收集箱"]);
        let front = book.sorted_groups()[0].id;
        let cat_names: Vec<&str> = book
            .categories_for_group(front)
            .iter()
            .map(|category| category.name.as_str())
            .collect();
        assert_eq!(cat_names, vec!["未分类", "小游戏", "工具"]);

        // sort_web order: web_c precedes web_a; unlisted gamma is appended last.
        let tools = book
            .categories_for_group(front)
            .into_iter()
            .find(|category| category.name == "工具")
            .unwrap()
            .id;
        let tool_cards: Vec<&str> = book
            .cards_in_category(tools)
            .iter()
            .map(|card| card.name.as_str())
            .collect();
        assert_eq!(tool_cards, vec!["Gamma", "Alpha"]);

        let alpha = book.cards.iter().find(|card| card.name == "Alpha").unwrap();
        assert_eq!(alpha.keywords, vec!["alpha".to_owned(), "Alpha 命令".to_owned()]);
        let beta = book.cards.iter().find(|card| card.name == "Beta").unwrap();
        assert_eq!(beta.keywords, vec!["beta".to_owned()]);
        // Multi-category card picks its first real category (AI 工具), not 未分类.
        let ai = book.cards.iter().find(|card| card.name == "Multi").unwrap();
        assert_eq!(book.category_name(ai.category_id), "AI 工具");
        // cat@default and unresolved catIds land in 收集箱 / 未分类.
        let inbox = book.categories_for_group(INBOX_GROUP_ID)[0].id;
        let loose_names: Vec<&str> = book
            .cards_in_category(inbox)
            .iter()
            .map(|card| card.name.as_str())
            .collect();
        assert_eq!(loose_names, vec!["Loose", "Orphan"]);
        // cat@dustbin lands in the recycle bin.
        let trashed = book.trash_cards();
        assert_eq!(trashed.len(), 1);
        assert_eq!(trashed[0].name, "Trash me");
        assert_eq!(trashed[0].category_id, inbox);
        // No credentials or notes ended up anywhere in the book.
        let serialized = serde_json::to_string(&book).unwrap();
        assert!(!serialized.contains("dav.example"));
        assert!(!serialized.contains("密码"));
    }

    #[test]
    fn merge_reuses_names_and_skips_duplicates() {
        let mut current = LinkBook::default();
        let front = current
            .sorted_groups()
            .into_iter()
            .find(|group| group.name == "前端")
            .unwrap()
            .id;
        let tools = current
            .categories_for_group(front)
            .into_iter()
            .find(|category| category.name == "工具")
            .unwrap()
            .id;
        current
            .add_card(&draft("Existing", "https://existing.example/", "", front, tools))
            .unwrap();

        let text = r##"{
            "db": [
                {"_id":"cat_ext","pid":"","label":"前端","tabPosition":"left","children":[]},
                {"_id":"cat_ext_tools","pid":"cat_ext","label":"工具","tabPosition":"top","children":[]},
                {"_id":"cat_ext_new","pid":"cat_ext","label":"新分类","tabPosition":"top","children":[]},
                {"_id":"cat_ext_other","pid":"","label":"新分组","tabPosition":"left","children":[]},
                {"_id":"cat_ext_other_1","pid":"cat_ext_other","label":"唯一","tabPosition":"top","children":[]},
                {"_id":"web_1","title":"Existing copy","url":"https://existing.example/","desc":"","catIds":["cat_ext_tools"]},
                {"_id":"web_2","title":"Fresh","url":"https://fresh.example/","desc":"新卡片","catIds":["cat_ext_tools"]},
                {"_id":"web_3","title":"Second","url":"https://second.example/","desc":"","catIds":["cat_ext_new"]},
                {"_id":"web_4","title":"Other","url":"https://other.example/","desc":"","catIds":["cat_ext_other_1"]},
                {"_id":"web_5","title":"Gone","url":"https://gone.example/","desc":"","catIds":["cat@dustbin"]}
            ]
        }"##;
        let data = parse_data_json(text).unwrap();
        let (book, result) = apply_import(&current, &data, ImportMode::Merge);

        assert_eq!(result.groups_added, 1, "前端 reused, 新分组 added");
        assert_eq!(result.categories_added, 2, "工具 reused, 新分类 + 唯一 added");
        assert_eq!(result.cards_added, 3);
        assert_eq!(result.trashed_added, 1);
        assert_eq!(result.skipped_duplicate, 1);

        assert_eq!(book.groups.len(), current.groups.len() + 1);
        let front_now = book
            .groups
            .iter()
            .find(|group| group.name == "前端")
            .unwrap()
            .id;
        assert_eq!(front_now, front, "same-name group keeps its id");
        let tools_now = book
            .categories_for_group(front)
            .into_iter()
            .find(|category| category.name == "工具")
            .unwrap()
            .id;
        assert_eq!(tools_now, tools, "same-name category keeps its id");
        let tool_names: Vec<&str> = book
            .cards_in_category(tools)
            .iter()
            .map(|card| card.name.as_str())
            .collect();
        assert_eq!(tool_names, vec!["Existing", "Fresh"], "new cards append to the end");
        assert_eq!(book.trash_count(), 1);
        // The reused group keeps the starter categories untouched.
        assert_eq!(book.categories_for_group(front).len(), 12);
    }

    #[test]
    fn rejects_invalid_documents() {
        assert!(parse_data_json("not json").unwrap_err().contains("JSON"));
        assert!(parse_data_json("[]").unwrap_err().contains("db"));
        assert!(parse_data_json("{\"flyDb\":[]}").unwrap_err().contains("db"));
        assert!(parse_data_json("{\"db\":{}}").is_err());
        let empty = parse_data_json("{\"db\":[]}").unwrap();
        assert_eq!(empty.stats().groups, 0);
        let (book, _) = apply_import(&LinkBook::default(), &empty, ImportMode::Replace);
        assert_eq!(book.sorted_groups().len(), 1, "empty replace keeps only the inbox");
        assert_eq!(book.active_card_count(), 0);
    }

    #[test]
    fn caps_cards_groups_and_categories_with_counts() {
        let mut cards = String::new();
        for index in 0..(MAX_CARDS + 3) {
            if index > 0 {
                cards.push(',');
            }
            cards.push_str(&format!(
                "{{\"_id\":\"web_{index}\",\"title\":\"S{index}\",\"url\":\"https://s{index}.example/\",\"catIds\":[\"cat_a\"]}}"
            ));
        }
        let mut groups = String::new();
        for index in 0..(MAX_GROUPS + 2) {
            if index > 0 {
                groups.push(',');
            }
            groups.push_str(&format!(
                "{{\"_id\":\"cat_g{index}\",\"pid\":\"\",\"label\":\"G{index}\"}},{{\"_id\":\"cat_g{index}_c\",\"pid\":\"cat_g{index}\",\"label\":\"C{index}\"}}"
            ));
        }
        // Remove the final card from the overflow group so only the extra groups/categories drop.
        let text = format!(
            "{{\"db\":[{groups},{{\"_id\":\"cat_a\",\"pid\":\"cat_g0\",\"label\":\"工具\",\"tabPosition\":\"top\"}},{cards}]}}"
        );
        let data = parse_data_json(&text).unwrap();
        let stats = data.stats();
        assert_eq!(stats.groups, MAX_GROUPS - 1, "inbox reserved, extra groups dropped");
        assert_eq!(stats.active_cards, MAX_CARDS);
        assert!(stats.skipped_truncated > 0);

        // Category limit: 60 categories in one group → 47 regular kept (+ synthesized fallback).
        let mut cats = String::new();
        for index in 0..60 {
            if index > 0 {
                cats.push(',');
            }
            cats.push_str(&format!(
                "{{\"_id\":\"cat_x{index}\",\"pid\":\"cat_root\",\"label\":\"C{index}\"}}"
            ));
        }
        let text = format!(
            "{{\"db\":[{{\"_id\":\"cat_root\",\"pid\":\"\",\"label\":\"Root\"}},{cats},{{\"_id\":\"web_k\",\"title\":\"K\",\"url\":\"https://k.example/\",\"catIds\":[\"cat_x59\"]}},{{\"_id\":\"web_kept\",\"title\":\"Kept\",\"url\":\"https://kept.example/\",\"catIds\":[\"cat_x0\"]}}]}}"
        );
        let data = parse_data_json(&text).unwrap();
        let stats = data.stats();
        assert_eq!(stats.groups, 1);
        assert_eq!(stats.categories, MAX_CATEGORIES_PER_GROUP - 1);
        assert_eq!(stats.active_cards, 1, "card in the dropped category is skipped as truncated");
        assert_eq!(stats.skipped_truncated, 14, "13 dropped categories + dropped card");
    }

    #[test]
    fn backup_and_export_helpers_are_atomic() {
        let dir = std::env::temp_dir().join(format!(
            "luma-exchange-test-{}-{}",
            std::process::id(),
            now_unix()
        ));
        fs::create_dir_all(&dir).unwrap();
        let book = LinkBook::default();
        let target = dir.join("export");
        let written = write_export_file(&target, &book).unwrap();
        assert_eq!(written, dir.join("export.json"));
        assert!(written.exists());
        assert!(!dir.join("export.json.tmp").exists());
        let text = fs::read_to_string(&written).unwrap();
        assert!(text.contains("\"sort_cat@category\""));
        assert!(ensure_json_extension(Path::new("a/b.txt")) == Path::new("a/b.txt"));
        let _ = fs::remove_dir_all(&dir);
    }
}
