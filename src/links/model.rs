//! Pure domain model for 网址精灵: groups, per-group categories, cards and the recycle bin.
//!
//! Nothing in this file touches the filesystem, the network or CPUI, so every rule (validation,
//! ordering, recycle-bin semantics, taxonomy deletion guards) is directly unit-testable.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use url::Url;

/// Upper bound on stored cards (recycle bin included) to keep the config and grid responsive.
pub const MAX_CARDS: usize = 500;
pub const MAX_GROUPS: usize = 24;
pub const MAX_CATEGORIES_PER_GROUP: usize = 48;
pub const MAX_KEYWORDS: usize = 12;
pub(crate) const MAX_NAME_CHARS: usize = 48;
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 120;
pub(crate) const MAX_GROUP_NAME_CHARS: usize = 24;
pub(crate) const MAX_CATEGORY_NAME_CHARS: usize = 24;

/// Built-in default group that can be neither renamed, reordered nor deleted.
pub const INBOX_GROUP_ID: u32 = 1;
pub const INBOX_GROUP_NAME: &str = "收集箱";
/// Fallback category of the inbox group; every group owns one equivalent category.
pub const INBOX_CATEGORY_ID: u32 = 1;
pub const FALLBACK_CATEGORY_NAME: &str = "未分类";

/// Starter groups offered on first run, in screenshot order. The inbox is appended last.
pub const SEED_GROUPS: [&str; 4] = ["前端", "工具集", "学习", "配置文件"];
/// Starter categories written into each starter group; users may rename or delete them.
pub const SEED_CATEGORIES: [&str; 10] = [
    "小游戏", "图标", "工具", "社区", "框架", "组件", "样式", "博客", "CDN", "源码",
];

/// Inbox always sorts after every user group, no matter how users reorder the rest.
pub(crate) const INBOX_SORT: i64 = 100_000;
pub(crate) const ORDER_STEP: i64 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkGroup {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub sort_order: i64,
}

/// A category belongs to exactly one group. Each group owns one `fallback` category named
/// 「未分类」that cannot be renamed, moved or deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCategory {
    pub id: u32,
    pub group_id: u32,
    pub name: String,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub fallback: bool,
}

/// One website card. Soft deletion keeps the card in the list with `deleted_at` set; the same
/// group/category remain valid until the card is restored or the trash is emptied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkCard {
    pub id: u32,
    pub name: String,
    /// Normalized URL (always `http://` or `https://`).
    pub url: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub group_id: u32,
    pub category_id: u32,
    /// Reserved for a future custom icon override; never written by the current UI.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub deleted_at: Option<i64>,
    #[serde(default)]
    pub sort_order: i64,
}

/// Raw form values for adding or editing a card.
#[derive(Debug, Clone, Default)]
pub struct CardDraft {
    pub name: String,
    pub url: String,
    pub description: String,
    pub keywords: String,
    pub group_id: u32,
    pub category_id: u32,
}

/// Validated, normalized card content detached from its location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardContent {
    pub name: String,
    pub url: String,
    pub description: String,
    pub keywords: Vec<String>,
}

/// The whole 网址精灵 configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkBook {
    #[serde(default)]
    pub groups: Vec<LinkGroup>,
    #[serde(default)]
    pub categories: Vec<LinkCategory>,
    #[serde(default)]
    pub cards: Vec<LinkCard>,
}

impl Default for LinkBook {
    fn default() -> Self {
        Self::seeded()
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn next_sort(orders: impl Iterator<Item = i64>) -> i64 {
    orders.max().map(|max| max + ORDER_STEP).unwrap_or(ORDER_STEP)
}

fn validate_label(raw: &str, max_chars: usize, what: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("请填写{what}名称"));
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("{what}名称不能超过 {max_chars} 个字符"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(format!("{what}名称不能包含控制字符"));
    }
    Ok(trimmed.to_owned())
}

/// Validates raw card fields and returns a normalized content record.
pub fn validate_content(
    name: &str,
    url: &str,
    description: &str,
    keywords_raw: &str,
) -> Result<CardContent, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("请填写网址名称".to_owned());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("名称不能超过 {MAX_NAME_CHARS} 个字符"));
    }
    if name.chars().any(char::is_control) {
        return Err("名称不能包含控制字符".to_owned());
    }

    let url = normalize_url(url)?;

    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.chars().any(char::is_control) {
        return Err("描述不能包含控制字符".to_owned());
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!("描述不能超过 {MAX_DESCRIPTION_CHARS} 个字符"));
    }

    Ok(CardContent {
        name: name.to_owned(),
        url,
        description,
        keywords: parse_keywords(keywords_raw),
    })
}

/// Splits a keywords string on whitespace, commas and semicolons, dropping duplicates.
pub fn parse_keywords(raw: &str) -> Vec<String> {
    let mut keywords: Vec<String> = Vec::new();
    for part in raw.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | '、')
    }) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let lower = part.to_lowercase();
        if keywords
            .iter()
            .any(|existing| existing.to_lowercase() == lower)
        {
            continue;
        }
        keywords.push(part.to_owned());
        if keywords.len() >= MAX_KEYWORDS {
            break;
        }
    }
    keywords
}

/// Validates and normalizes a URL. Bare hosts such as `github.com` become `https://github.com/`;
/// only `http` and `https` are accepted so `file:`, `javascript:` or shell URLs never reach the
/// operating system's URL opener.
pub fn normalize_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请填写网址".to_owned());
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("网址不能包含空格或控制字符".to_owned());
    }

    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        // Reject explicit non-http schemes (`javascript:`, `mailto:`, `file:`) before treating
        // the text as a bare host. `localhost:3000` is the one alphabetic prefix kept as host:port.
        if let Some((prefix, _)) = trimmed.split_once(':')
            && prefix.chars().all(|c| c.is_ascii_alphabetic())
            && !prefix.eq_ignore_ascii_case("localhost")
        {
            return Err("网址需以 http:// 或 https:// 开头，例如 https://github.com".to_owned());
        }
        format!("https://{trimmed}")
    };

    let parsed =
        Url::parse(&candidate).map_err(|_| "请输入有效的网址，例如 https://github.com".to_owned())?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return Err("仅支持 http / https 网址".to_owned()),
    }
    if parsed.host_str().is_none_or(|host| host.is_empty()) {
        return Err("网址缺少域名".to_owned());
    }
    Ok(parsed.to_string())
}

/// Short form used in cards and lists: without the scheme and without a trailing slash on
/// origin-only URLs.
pub fn display_url(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    stripped.trim_end_matches('/').to_owned()
}

/// Host name without a leading `www.`, used as an extra search term.
pub fn domain_of(url: &str) -> Option<String> {
    let host = Url::parse(url).ok()?.host_str()?.to_lowercase();
    Some(host.strip_prefix("www.").unwrap_or(&host).to_owned())
}

/// Origin (`scheme://host[:port]`) of a URL; favicons are per origin and cached under this key.
pub fn origin_of(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    match parsed.port() {
        Some(port) => Some(format!("{}://{host}:{port}", parsed.scheme())),
        None => Some(format!("{}://{host}", parsed.scheme())),
    }
}

impl LinkBook {
    /// First-run configuration: screenshot starter groups (each with the starter categories) plus
    /// the fixed inbox.
    pub fn seeded() -> Self {
        let mut book = LinkBook {
            groups: Vec::new(),
            categories: Vec::new(),
            cards: Vec::new(),
        };

        // Inbox first so its fixed ids (1 / 1) never depend on the starter list.
        book.groups.push(LinkGroup {
            id: INBOX_GROUP_ID,
            name: INBOX_GROUP_NAME.to_owned(),
            sort_order: INBOX_SORT,
        });
        book.push_fallback_category(INBOX_GROUP_ID);

        for (group_index, group_name) in SEED_GROUPS.iter().enumerate() {
            let group_id = book.next_group_id();
            book.groups.push(LinkGroup {
                id: group_id,
                name: (*group_name).to_owned(),
                sort_order: (group_index as i64 + 1) * ORDER_STEP,
            });
            book.push_fallback_category(group_id);
            for (cat_index, cat_name) in SEED_CATEGORIES.iter().enumerate() {
                let category_id = book.next_category_id();
                book.categories.push(LinkCategory {
                    id: category_id,
                    group_id,
                    name: (*cat_name).to_owned(),
                    sort_order: (cat_index as i64 + 1) * ORDER_STEP,
                    fallback: false,
                });
            }
        }
        book
    }

    /// Builds a book from v1 links: every valid link lands in 收集箱 / 未分类, preserving order.
    pub fn from_legacy(links: impl IntoIterator<Item = (String, String, Vec<String>)>) -> Self {
        let mut book = LinkBook::seeded();
        let fallback = book
            .fallback_category(INBOX_GROUP_ID)
            .unwrap_or(INBOX_CATEGORY_ID);
        for (name, url, keywords) in links {
            let draft = CardDraft {
                name,
                url,
                description: String::new(),
                keywords: keywords.join(" "),
                group_id: INBOX_GROUP_ID,
                category_id: fallback,
            };
            let _ = book.add_card(&draft);
        }
        book
    }

    fn next_group_id(&self) -> u32 {
        self.groups
            .iter()
            .map(|group| group.id)
            .max()
            .unwrap_or(0)
            + 1
    }

    fn next_category_id(&self) -> u32 {
        self.categories
            .iter()
            .map(|category| category.id)
            .max()
            .unwrap_or(0)
            + 1
    }

    fn next_card_id(&self) -> u32 {
        self.cards.iter().map(|card| card.id).max().unwrap_or(0) + 1
    }

    fn push_fallback_category(&mut self, group_id: u32) -> u32 {
        let id = self.next_category_id();
        self.categories.push(LinkCategory {
            id,
            group_id,
            name: FALLBACK_CATEGORY_NAME.to_owned(),
            sort_order: 0,
            fallback: true,
        });
        id
    }

    /// Repairs loaded data so every reference is valid: inbox exists, every group owns exactly
    /// one fallback category, and every card points at a category of its own group.
    pub fn sanitize(&mut self) {
        if !self.groups.iter().any(|group| group.id == INBOX_GROUP_ID) {
            self.groups.insert(
                0,
                LinkGroup {
                    id: INBOX_GROUP_ID,
                    name: INBOX_GROUP_NAME.to_owned(),
                    sort_order: INBOX_SORT,
                },
            );
        }
        for group in &mut self.groups {
            if group.id == INBOX_GROUP_ID {
                group.name = INBOX_GROUP_NAME.to_owned();
                group.sort_order = INBOX_SORT;
            } else if group.name.trim().is_empty() {
                group.name = format!("分组 {}", group.id);
            }
        }
        let mut seen_groups = HashSet::new();
        self.groups.retain(|group| seen_groups.insert(group.id));

        let group_ids: HashSet<u32> = self.groups.iter().map(|group| group.id).collect();
        let mut seen_categories = HashSet::new();
        self.categories.retain(|category| {
            group_ids.contains(&category.group_id) && seen_categories.insert(category.id)
        });

        let group_list: Vec<u32> = self.groups.iter().map(|group| group.id).collect();
        for group_id in group_list {
            let fallback = self
                .categories
                .iter()
                .find(|category| category.group_id == group_id && category.fallback)
                .map(|category| category.id);
            match fallback {
                Some(fallback_id) => {
                    for category in &mut self.categories {
                        if category.group_id != group_id {
                            continue;
                        }
                        if category.id == fallback_id {
                            category.name = FALLBACK_CATEGORY_NAME.to_owned();
                            category.sort_order = 0;
                            category.fallback = true;
                        } else {
                            if category.fallback {
                                category.fallback = false;
                                if category.name.trim().is_empty()
                                    || category.name == FALLBACK_CATEGORY_NAME
                                {
                                    category.name = format!("分类 {}", category.id);
                                }
                            }
                            if category.name.trim().is_empty() {
                                category.name = format!("分类 {}", category.id);
                            }
                        }
                    }
                }
                None => {
                    let id = self.next_category_id();
                    self.categories.push(LinkCategory {
                        id,
                        group_id,
                        name: FALLBACK_CATEGORY_NAME.to_owned(),
                        sort_order: 0,
                        fallback: true,
                    });
                }
            }
        }

        // Cards: dedupe ids and repair dangling group/category references.
        let categories = &self.categories;
        let cards = &mut self.cards;
        let mut used_ids: HashSet<u32> = HashSet::new();
        let mut next_id = cards.iter().map(|card| card.id).max().unwrap_or(0) + 1;
        for card in cards.iter_mut() {
            if card.id == 0 || !used_ids.insert(card.id) {
                card.id = next_id;
                next_id += 1;
                used_ids.insert(card.id);
            }
            match categories
                .iter()
                .find(|category| category.id == card.category_id)
            {
                Some(category) if category.group_id == card.group_id => {}
                Some(category) => card.group_id = category.group_id,
                None => {
                    let fallback = categories
                        .iter()
                        .find(|category| category.group_id == card.group_id && category.fallback)
                        .or_else(|| {
                            categories
                                .iter()
                                .find(|category| category.group_id == INBOX_GROUP_ID && category.fallback)
                        });
                    if let Some(category) = fallback {
                        card.group_id = category.group_id;
                        card.category_id = category.id;
                    }
                }
            }
            if card.deleted_at == Some(0) {
                card.deleted_at = Some(now_unix());
            }
        }
        if self.cards.len() > MAX_CARDS {
            // Keep active cards; trim the oldest excess from the recycle bin.
            let overflow = self.cards.len() - MAX_CARDS;
            let mut removed = 0usize;
            self.cards.retain(|card| {
                if removed < overflow && card.deleted_at.is_some() {
                    removed += 1;
                    false
                } else {
                    true
                }
            });
        }
    }

    // ------------------------------------------------------------------------------------
    // Queries
    // ------------------------------------------------------------------------------------

    pub fn group(&self, id: u32) -> Option<&LinkGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    pub fn category(&self, id: u32) -> Option<&LinkCategory> {
        self.categories.iter().find(|category| category.id == id)
    }

    pub fn card(&self, id: u32) -> Option<&LinkCard> {
        self.cards.iter().find(|card| card.id == id)
    }

    /// Groups in display order: user groups by their order, inbox pinned last.
    pub fn sorted_groups(&self) -> Vec<&LinkGroup> {
        let mut groups: Vec<&LinkGroup> = self.groups.iter().collect();
        groups.sort_by_key(|group| {
            let inbox = group.id == INBOX_GROUP_ID;
            (inbox, group.sort_order, group.id)
        });
        groups
    }

    pub fn fallback_category(&self, group_id: u32) -> Option<u32> {
        self.categories
            .iter()
            .find(|category| category.group_id == group_id && category.fallback)
            .map(|category| category.id)
    }

    /// Categories of one group in display order: the fallback 「未分类」 first, then the rest.
    pub fn categories_for_group(&self, group_id: u32) -> Vec<&LinkCategory> {
        let mut categories: Vec<&LinkCategory> = self
            .categories
            .iter()
            .filter(|category| category.group_id == group_id)
            .collect();
        categories.sort_by_key(|category| (!category.fallback, category.sort_order, category.id));
        categories
    }

    fn active_cards(&self) -> impl Iterator<Item = &LinkCard> {
        self.cards.iter().filter(|card| card.deleted_at.is_none())
    }

    pub fn active_card_count(&self) -> usize {
        self.active_cards().count()
    }

    pub fn active_card_count_in_group(&self, group_id: u32) -> usize {
        self.active_cards()
            .filter(|card| card.group_id == group_id)
            .count()
    }

    pub fn active_card_count_in_category(&self, category_id: u32) -> usize {
        self.active_cards()
            .filter(|card| card.category_id == category_id)
            .count()
    }

    /// Active cards of one category ordered by their `sort_order`.
    pub fn cards_in_category(&self, category_id: u32) -> Vec<&LinkCard> {
        let mut cards: Vec<&LinkCard> = self
            .active_cards()
            .filter(|card| card.category_id == category_id)
            .collect();
        cards.sort_by_key(|card| (card.sort_order, card.id));
        cards
    }

    /// Trashed cards, most recently deleted first.
    pub fn trash_cards(&self) -> Vec<&LinkCard> {
        let mut cards: Vec<&LinkCard> = self
            .cards
            .iter()
            .filter(|card| card.deleted_at.is_some())
            .collect();
        cards.sort_by_key(|card| (std::cmp::Reverse(card.deleted_at), std::cmp::Reverse(card.id)));
        cards
    }

    pub fn trash_count(&self) -> usize {
        self.cards
            .iter()
            .filter(|card| card.deleted_at.is_some())
            .count()
    }

    pub fn group_name(&self, id: u32) -> &str {
        self.group(id).map(|group| group.name.as_str()).unwrap_or("")
    }

    pub fn category_name(&self, id: u32) -> &str {
        self.category(id)
            .map(|category| category.name.as_str())
            .unwrap_or("")
    }

    /// Label used on search results: `分组 › 分类`.
    pub fn location_label(&self, card: &LinkCard) -> String {
        format!(
            "{} › {}",
            self.group_name(card.group_id),
            self.category_name(card.category_id)
        )
    }

    /// First category of a group that actually holds cards, falling back to its fallback category.
    pub fn landing_category(&self, group_id: u32) -> u32 {
        let fallback = self
            .fallback_category(group_id)
            .unwrap_or(INBOX_CATEGORY_ID);
        for category in self.categories_for_group(group_id) {
            if !category.fallback && self.active_card_count_in_category(category.id) > 0 {
                return category.id;
            }
        }
        for category in self.categories_for_group(group_id) {
            if self.active_card_count_in_category(category.id) > 0 {
                return category.id;
            }
        }
        fallback
    }

    /// Group + category shown when the panel opens before the user has chosen anything.
    pub fn default_view(&self) -> (u32, u32) {
        let groups = self.sorted_groups();
        for group in &groups {
            if self.active_card_count_in_group(group.id) > 0 {
                return (group.id, self.landing_category(group.id));
            }
        }
        match groups.first() {
            Some(group) => (group.id, self.landing_category(group.id)),
            None => (INBOX_GROUP_ID, INBOX_CATEGORY_ID),
        }
    }

    // ------------------------------------------------------------------------------------
    // Card mutations
    // ------------------------------------------------------------------------------------

    fn validate_location(&self, group_id: u32, category_id: u32) -> Result<(), String> {
        if self.group(group_id).is_none() {
            return Err("请选择所属分组".to_owned());
        }
        match self.category(category_id) {
            Some(category) if category.group_id == group_id => Ok(()),
            Some(_) => Err("所选分类不属于该分组".to_owned()),
            None => Err("请选择所属分类".to_owned()),
        }
    }

    fn duplicate_url(&self, url: &str, except_id: Option<u32>) -> Option<&LinkCard> {
        self.active_cards()
            .find(|card| card.url == url && Some(card.id) != except_id)
    }

    fn next_card_sort(&self, category_id: u32) -> i64 {
        self.cards
            .iter()
            .filter(|card| card.category_id == category_id)
            .map(|card| card.sort_order)
            .max()
            .map(|max| max + ORDER_STEP)
            .unwrap_or(0)
    }

    pub fn add_card(&mut self, draft: &CardDraft) -> Result<u32, String> {
        let content = validate_content(
            &draft.name,
            &draft.url,
            &draft.description,
            &draft.keywords,
        )?;
        self.validate_location(draft.group_id, draft.category_id)?;
        if self.active_card_count() >= MAX_CARDS {
            return Err(format!(
                "最多保存 {MAX_CARDS} 张卡片，请先删除不用的卡片"
            ));
        }
        if let Some(existing) = self.duplicate_url(&content.url, None) {
            return Err(format!("网址已存在：「{}」", existing.name));
        }
        let id = self.next_card_id();
        let now = now_unix();
        let sort_order = self.next_card_sort(draft.category_id);
        self.cards.push(LinkCard {
            id,
            name: content.name,
            url: content.url,
            description: content.description,
            keywords: content.keywords,
            group_id: draft.group_id,
            category_id: draft.category_id,
            icon: None,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            sort_order,
        });
        Ok(id)
    }

    pub fn update_card(&mut self, id: u32, draft: &CardDraft) -> Result<(), String> {
        let content = validate_content(
            &draft.name,
            &draft.url,
            &draft.description,
            &draft.keywords,
        )?;
        self.validate_location(draft.group_id, draft.category_id)?;
        if let Some(existing) = self.duplicate_url(&content.url, Some(id)) {
            return Err(format!("网址已存在：「{}」", existing.name));
        }
        let moved = match self.card(id) {
            Some(card) if card.deleted_at.is_none() => {
                card.category_id != draft.category_id || card.group_id != draft.group_id
            }
            Some(_) => return Err("卡片已在回收站中，请先恢复".to_owned()),
            None => return Err("卡片不存在".to_owned()),
        };
        let new_sort = if moved {
            self.next_card_sort(draft.category_id)
        } else {
            0
        };
        let now = now_unix();
        let card = self
            .cards
            .iter_mut()
            .find(|card| card.id == id)
            .ok_or_else(|| "卡片不存在".to_owned())?;
        card.name = content.name;
        card.url = content.url;
        card.description = content.description;
        card.keywords = content.keywords;
        card.group_id = draft.group_id;
        card.category_id = draft.category_id;
        if moved {
            card.sort_order = new_sort;
        }
        card.updated_at = now;
        Ok(())
    }

    /// Moves a card to the recycle bin. Returns the removed card for feedback text.
    pub fn soft_delete(&mut self, id: u32) -> Result<LinkCard, String> {
        let now = now_unix();
        let card = self
            .cards
            .iter_mut()
            .find(|card| card.id == id && card.deleted_at.is_none())
            .ok_or_else(|| "卡片不存在或已在回收站".to_owned())?;
        card.deleted_at = Some(now);
        card.updated_at = now;
        Ok(card.clone())
    }

    pub fn restore_card(&mut self, id: u32) -> Result<(), String> {
        let Some(existing) = self.card(id) else {
            return Err("卡片不存在".to_owned());
        };
        if existing.deleted_at.is_none() {
            return Err("卡片不在回收站中".to_owned());
        }
        if let Some(conflict) = self.duplicate_url(&existing.url, Some(id)) {
            return Err(format!(
                "无法恢复：网址已存在「{}」，请先删除或修改该卡片",
                conflict.name
            ));
        }
        let now = now_unix();
        if let Some(card) = self.cards.iter_mut().find(|card| card.id == id) {
            card.deleted_at = None;
            card.updated_at = now;
        }
        Ok(())
    }

    /// Permanently removes every trashed card; returns how many were removed.
    pub fn empty_trash(&mut self) -> usize {
        let before = self.cards.len();
        self.cards.retain(|card| card.deleted_at.is_none());
        before - self.cards.len()
    }

    // ------------------------------------------------------------------------------------
    // Group mutations
    // ------------------------------------------------------------------------------------

    fn group_name_taken(&self, name: &str, except_id: Option<u32>) -> bool {
        let lower = name.to_lowercase();
        self.groups
            .iter()
            .any(|group| Some(group.id) != except_id && group.name.to_lowercase() == lower)
    }

    pub fn add_group(&mut self, name: &str) -> Result<u32, String> {
        let name = validate_label(name, MAX_GROUP_NAME_CHARS, "分组")?;
        if self.groups.len() >= MAX_GROUPS {
            return Err(format!("最多创建 {MAX_GROUPS} 个分组"));
        }
        if self.group_name_taken(&name, None) {
            return Err(format!("分组「{name}」已存在"));
        }
        let sort_order = next_sort(
            self.groups
                .iter()
                .filter(|group| group.id != INBOX_GROUP_ID)
                .map(|group| group.sort_order),
        );
        let id = self.next_group_id();
        self.groups.push(LinkGroup {
            id,
            name,
            sort_order,
        });
        self.push_fallback_category(id);
        Ok(id)
    }

    pub fn rename_group(&mut self, id: u32, name: &str) -> Result<(), String> {
        if id == INBOX_GROUP_ID {
            return Err(format!("「{INBOX_GROUP_NAME}」是默认分组，不能重命名"));
        }
        let name = validate_label(name, MAX_GROUP_NAME_CHARS, "分组")?;
        if self.group_name_taken(&name, Some(id)) {
            return Err(format!("分组「{name}」已存在"));
        }
        let group = self
            .groups
            .iter_mut()
            .find(|group| group.id == id)
            .ok_or_else(|| "分组不存在".to_owned())?;
        group.name = name;
        Ok(())
    }

    pub fn move_group(&mut self, id: u32, delta: i32) -> Result<(), String> {
        if id == INBOX_GROUP_ID {
            return Err(format!("「{INBOX_GROUP_NAME}」固定在末尾，不能移动"));
        }
        let mut order: Vec<u32> = self
            .sorted_groups()
            .into_iter()
            .filter(|group| group.id != INBOX_GROUP_ID)
            .map(|group| group.id)
            .collect();
        let Some(position) = order.iter().position(|&group_id| group_id == id) else {
            return Err("分组不存在".to_owned());
        };
        let target = (position as i32 + delta).clamp(0, order.len() as i32 - 1) as usize;
        if target == position {
            return Ok(());
        }
        let moved = order.remove(position);
        order.insert(target, moved);
        for (index, group_id) in order.iter().enumerate() {
            if let Some(group) = self.groups.iter_mut().find(|group| group.id == *group_id) {
                group.sort_order = (index as i64 + 1) * ORDER_STEP;
            }
        }
        Ok(())
    }

    pub fn delete_group(&mut self, id: u32) -> Result<(), String> {
        if id == INBOX_GROUP_ID {
            return Err(format!("「{INBOX_GROUP_NAME}」是默认分组，不能删除"));
        }
        if self.group(id).is_none() {
            return Err("分组不存在".to_owned());
        }
        let category_ids: HashSet<u32> = self
            .categories
            .iter()
            .filter(|category| category.group_id == id)
            .map(|category| category.id)
            .collect();
        let cards = self
            .cards
            .iter()
            .filter(|card| category_ids.contains(&card.category_id))
            .count();
        if cards > 0 {
            return Err(format!("该分组下还有 {cards} 张卡片，请先移动或删除"));
        }
        self.categories
            .retain(|category| category.group_id != id);
        self.groups.retain(|group| group.id != id);
        Ok(())
    }

    // ------------------------------------------------------------------------------------
    // Category mutations
    // ------------------------------------------------------------------------------------

    fn category_name_taken(&self, group_id: u32, name: &str, except_id: Option<u32>) -> bool {
        let lower = name.to_lowercase();
        self.categories
            .iter()
            .any(|category| {
                category.group_id == group_id
                    && Some(category.id) != except_id
                    && category.name.to_lowercase() == lower
            })
    }

    pub fn add_category(&mut self, group_id: u32, name: &str) -> Result<u32, String> {
        if self.group(group_id).is_none() {
            return Err("分组不存在".to_owned());
        }
        let name = validate_label(name, MAX_CATEGORY_NAME_CHARS, "分类")?;
        let count = self
            .categories
            .iter()
            .filter(|category| category.group_id == group_id)
            .count();
        if count >= MAX_CATEGORIES_PER_GROUP {
            return Err(format!("每个分组最多 {MAX_CATEGORIES_PER_GROUP} 个分类"));
        }
        if self.category_name_taken(group_id, &name, None) {
            return Err(format!("分类「{name}」已存在"));
        }
        let sort_order = next_sort(
            self.categories
                .iter()
                .filter(|category| category.group_id == group_id && !category.fallback)
                .map(|category| category.sort_order),
        );
        let id = self.next_category_id();
        self.categories.push(LinkCategory {
            id,
            group_id,
            name,
            sort_order,
            fallback: false,
        });
        Ok(id)
    }

    pub fn rename_category(&mut self, id: u32, name: &str) -> Result<(), String> {
        let Some(category) = self.category(id) else {
            return Err("分类不存在".to_owned());
        };
        if category.fallback {
            return Err(format!("「{FALLBACK_CATEGORY_NAME}」不能重命名"));
        }
        let group_id = category.group_id;
        let name = validate_label(name, MAX_CATEGORY_NAME_CHARS, "分类")?;
        if self.category_name_taken(group_id, &name, Some(id)) {
            return Err(format!("分类「{name}」已存在"));
        }
        if let Some(category) = self.categories.iter_mut().find(|category| category.id == id) {
            category.name = name;
        }
        Ok(())
    }

    pub fn move_category(&mut self, id: u32, delta: i32) -> Result<(), String> {
        let Some(category) = self.category(id) else {
            return Err("分类不存在".to_owned());
        };
        if category.fallback {
            return Err(format!("「{FALLBACK_CATEGORY_NAME}」固定在最前，不能移动"));
        }
        let group_id = category.group_id;
        let mut order: Vec<u32> = self
            .categories_for_group(group_id)
            .into_iter()
            .filter(|category| !category.fallback)
            .map(|category| category.id)
            .collect();
        let Some(position) = order.iter().position(|&category_id| category_id == id) else {
            return Ok(());
        };
        let target = (position as i32 + delta).clamp(0, order.len() as i32 - 1) as usize;
        if target == position {
            return Ok(());
        }
        let moved = order.remove(position);
        order.insert(target, moved);
        let fallback = self.fallback_category(group_id);
        for (index, category_id) in order.iter().enumerate() {
            if let Some(category) = self
                .categories
                .iter_mut()
                .find(|category| category.id == *category_id)
            {
                category.sort_order = (index as i64 + 1) * ORDER_STEP;
            }
        }
        if let Some(fallback) = fallback
            && let Some(category) = self
                .categories
                .iter_mut()
                .find(|category| category.id == fallback)
        {
            category.sort_order = 0;
        }
        Ok(())
    }

    pub fn delete_category(&mut self, id: u32) -> Result<(), String> {
        let Some(category) = self.category(id) else {
            return Err("分类不存在".to_owned());
        };
        if category.fallback {
            return Err(format!("「{FALLBACK_CATEGORY_NAME}」不能删除"));
        }
        let cards = self
            .cards
            .iter()
            .filter(|card| card.category_id == id)
            .count();
        if cards > 0 {
            return Err(format!("该分类下还有 {cards} 张卡片，请先移动或删除"));
        }
        self.categories.retain(|category| category.id != id);
        Ok(())
    }

    // ------------------------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------------------------

    /// Global card search across groups and categories. Matches name, keywords, domain, URL and
    /// description, ranked by where the query hit.
    pub fn search_cards(&self, query: &str) -> Vec<&LinkCard> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u8, String, u32, &LinkCard)> = Vec::new();
        for card in self.active_cards() {
            let name_lower = card.name.to_lowercase();
            let domain = domain_of(&card.url).unwrap_or_default();
            let keyword_lower: Vec<String> = card
                .keywords
                .iter()
                .map(|keyword| keyword.to_lowercase())
                .collect();
            let score = if name_lower.starts_with(&needle) {
                100
            } else if name_lower.contains(&needle) {
                80
            } else if keyword_lower.iter().any(|keyword| *keyword == needle) {
                75
            } else if keyword_lower
                .iter()
                .any(|keyword| keyword.contains(&needle))
            {
                60
            } else if domain.contains(&needle) {
                55
            } else if card.url.to_lowercase().contains(&needle) {
                45
            } else if card.description.to_lowercase().contains(&needle) {
                35
            } else {
                continue;
            };
            hits.push((score, name_lower, card.id, card));
        }
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        hits.into_iter().map(|(_, _, _, card)| card).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str, url: &str) -> CardDraft {
        CardDraft {
            name: name.to_owned(),
            url: url.to_owned(),
            description: String::new(),
            keywords: String::new(),
            group_id: INBOX_GROUP_ID,
            category_id: INBOX_CATEGORY_ID,
        }
    }

    #[test]
    fn default_seed_matches_screenshot_structure() {
        let book = LinkBook::default();
        let groups: Vec<&str> = book.sorted_groups().iter().map(|g| g.name.as_str()).collect();
        assert_eq!(groups, ["前端", "工具集", "学习", "配置文件", "收集箱"]);
        assert_eq!(book.group(INBOX_GROUP_ID).unwrap().name, "收集箱");
        assert!(book.categories_for_group(INBOX_GROUP_ID)[0].fallback);
        assert_eq!(
            book.categories_for_group(INBOX_GROUP_ID).len(),
            1,
            "inbox starts with only 未分类"
        );
        let frontend = book.sorted_groups()[0].id;
        let cats = book.categories_for_group(frontend);
        assert_eq!(cats.len(), 11);
        assert!(cats[0].fallback);
        assert_eq!(cats[1].name, "小游戏");
        assert_eq!(cats[10].name, "源码");
        assert_eq!(book.active_card_count(), 0);
    }

    #[test]
    fn normalizes_bare_hosts_and_keeps_paths() {
        assert_eq!(normalize_url("github.com").unwrap(), "https://github.com/");
        assert_eq!(
            normalize_url("https://example.com/docs?q=1#top").unwrap(),
            "https://example.com/docs?q=1#top"
        );
        assert_eq!(
            normalize_url("example.com:8080/path").unwrap(),
            "https://example.com:8080/path"
        );
        assert_eq!(
            normalize_url("localhost:3000").unwrap(),
            "https://localhost:3000/"
        );
    }

    #[test]
    fn rejects_unsafe_or_malformed_urls() {
        assert!(normalize_url("").is_err());
        assert!(normalize_url("not a url").is_err());
        assert!(normalize_url("javascript:alert(1)").is_err());
        assert!(normalize_url("mailto:user@example.com").is_err());
        assert!(normalize_url("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(normalize_url("ftp://example.com/file").is_err());
        assert!(normalize_url("https://").is_err());
    }

    #[test]
    fn parses_keywords_with_dedup_and_separators() {
        assert_eq!(
            parse_keywords("gh, GitHub  gh；代码、  "),
            ["gh", "GitHub", "代码"]
        );
    }

    #[test]
    fn builds_clean_content_and_rejects_bad_fields() {
        let content = validate_content(
            " GitHub ",
            "github.com",
            "  代码托管\n平台  ",
            "gh git",
        )
        .unwrap();
        assert_eq!(content.name, "GitHub");
        assert_eq!(content.url, "https://github.com/");
        assert_eq!(content.description, "代码托管 平台");
        assert_eq!(content.keywords, ["gh", "git"]);
        assert!(validate_content("  ", "github.com", "", "").is_err());
        assert!(validate_content("x", "github.com", &"长".repeat(121), "").is_err());
        assert!(validate_content("x", "github.com", &"长".repeat(120), "").is_ok());
    }

    #[test]
    fn displays_url_and_derives_origin() {
        assert_eq!(display_url("https://github.com/"), "github.com");
        assert_eq!(display_url("https://example.com/docs/"), "example.com/docs");
        assert_eq!(domain_of("https://www.example.com/a"), Some("example.com".to_owned()));
        assert_eq!(
            origin_of("https://www.example.com/a/b?q=1"),
            Some("https://www.example.com".to_owned())
        );
        assert_eq!(
            origin_of("http://localhost:3000/x"),
            Some("http://localhost:3000".to_owned())
        );
    }

    #[test]
    fn add_update_and_duplicate_rules() {
        let mut book = LinkBook::default();
        let mut d = draft("GitHub", "github.com");
        d.description = "代码托管".to_owned();
        let id = book.add_card(&d).unwrap();

        let again = draft("另一个", "https://github.com/");
        assert!(book.add_card(&again).is_err(), "duplicate URL is rejected");

        let mut edit = draft("GitHub 官网", "github.com");
        edit.keywords = "gh".to_owned();
        book.update_card(id, &edit).unwrap();
        assert_eq!(book.card(id).unwrap().name, "GitHub 官网");
        assert_eq!(book.card(id).unwrap().keywords, ["gh"]);

        // Moving a card appends it to the end of the destination category.
        let frontend = book.sorted_groups()[0].id;
        let first_cat = book.categories_for_group(frontend)[1].id;
        let second_cat = book.categories_for_group(frontend)[2].id;
        let a = book.add_card(&CardDraft { group_id: frontend, category_id: first_cat, ..draft("A", "a.example.com") }).unwrap();
        let b = book.add_card(&CardDraft { group_id: frontend, category_id: first_cat, ..draft("B", "b.example.com") }).unwrap();
        assert_eq!(book.cards_in_category(first_cat).iter().map(|c| c.id).collect::<Vec<_>>(), [a, b]);
        let move_a = CardDraft { group_id: frontend, category_id: second_cat, ..draft("A", "a.example.com") };
        book.update_card(a, &move_a).unwrap();
        assert_eq!(book.cards_in_category(first_cat).iter().map(|c| c.id).collect::<Vec<_>>(), [b]);
        assert_eq!(book.cards_in_category(second_cat).iter().map(|c| c.id).collect::<Vec<_>>(), [a]);
    }

    #[test]
    fn rejects_mismatched_group_and_category() {
        let mut book = LinkBook::default();
        let frontend = book.sorted_groups()[0].id;
        let d = draft("X", "x.example.com");
        let d = CardDraft { group_id: frontend, category_id: INBOX_CATEGORY_ID, ..d };
        assert!(book.add_card(&d).is_err());
        assert!(book.add_card(&CardDraft { group_id: 999, category_id: 999, ..draft("X", "x.example.com") }).is_err());
    }

    #[test]
    fn recycle_bin_soft_delete_restore_and_empty() {
        let mut book = LinkBook::default();
        let id = book.add_card(&draft("GitHub", "github.com")).unwrap();
        let first_cat = book.categories_for_group(book.sorted_groups()[0].id)[1].id;
        let frontend = book.sorted_groups()[0].id;
        let other = book.add_card(&CardDraft { group_id: frontend, category_id: first_cat, ..draft("Figma", "figma.com") }).unwrap();

        let removed = book.soft_delete(id).unwrap();
        assert_eq!(removed.name, "GitHub");
        assert_eq!(book.active_card_count(), 1);
        assert_eq!(book.trash_count(), 1);
        assert_eq!(book.cards_in_category(INBOX_CATEGORY_ID).len(), 0);

        // A soft-deleted card disappears from search.
        assert!(book.search_cards("github").is_empty());

        // Its URL may be added again while it sits in the trash; restoring then conflicts.
        let dup = book.add_card(&draft("新 GitHub", "github.com")).unwrap();
        assert!(book.restore_card(id).is_err());
        book.soft_delete(dup).unwrap();
        book.restore_card(id).unwrap();
        assert_eq!(book.active_card_count(), 2);
        assert_eq!(book.trash_count(), 1);

        assert_eq!(book.empty_trash(), 1);
        assert_eq!(book.trash_count(), 0);
        assert_eq!(book.cards.iter().map(|c| c.id).collect::<Vec<_>>(), [id, other]);
    }

    #[test]
    fn group_and_category_management_guards() {
        let mut book = LinkBook::default();
        let group = book.add_group(" 设计 ").unwrap();
        assert_eq!(book.group_name(group), "设计");
        assert!(book.add_group("设计").is_err());
        assert!(book.add_group("收集箱").is_err(), "inbox name is taken");
        assert!(book.rename_group(INBOX_GROUP_ID, "其他").is_err());
        assert!(book.delete_group(INBOX_GROUP_ID).is_err());
        assert!(book.move_group(INBOX_GROUP_ID, -1).is_err());

        // New groups are placed before the inbox, with their own 未分类.
        let names: Vec<&str> = book.sorted_groups().iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["前端", "工具集", "学习", "配置文件", "设计", "收集箱"]);
        let fallback = book.fallback_category(group).unwrap();
        assert!(book.delete_category(fallback).is_err());
        assert!(book.rename_category(fallback, "其它").is_err());

        let cat_a = book.add_category(group, "灵感").unwrap();
        let cat_b = book.add_category(group, "素材").unwrap();
        assert!(book.add_category(group, "灵感").is_err());
        assert_eq!(book.categories_for_group(group).iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["未分类", "灵感", "素材"]);

        book.move_category(cat_b, -1).unwrap();
        assert_eq!(book.categories_for_group(group).iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["未分类", "素材", "灵感"]);

        // Non-empty categories and groups cannot be deleted.
        let card = book.add_card(&CardDraft { group_id: group, category_id: cat_a, ..draft("Dribbble", "dribbble.com") }).unwrap();
        assert!(book.delete_category(cat_a).is_err());
        assert!(book.delete_group(group).is_err());
        assert!(book.delete_category(cat_b).is_ok(), "empty category deletes");

        // Trashed cards still count as content of a category.
        book.soft_delete(card).unwrap();
        assert!(book.delete_category(cat_a).is_err());
        book.restore_card(card).unwrap();
        book.update_card(card, &CardDraft { group_id: group, category_id: cat_a, ..draft("Dribbble", "dribbble.com") }).unwrap();
        // Move the card out to inbox, then remove category and group.
        book.update_card(card, &CardDraft { group_id: INBOX_GROUP_ID, category_id: INBOX_CATEGORY_ID, ..draft("Dribbble", "dribbble.com") }).unwrap();
        assert!(book.delete_category(cat_a).is_ok());
        assert!(book.delete_group(group).is_ok());
        assert!(book.categories.iter().all(|c| c.group_id != group));
    }

    #[test]
    fn group_reordering_keeps_inbox_last() {
        let mut book = LinkBook::default();
        let frontend = book.sorted_groups()[0].id;
        book.move_group(frontend, 1).unwrap();
        let names: Vec<String> = book.sorted_groups().iter().map(|g| g.name.clone()).collect();
        assert_eq!(names, ["工具集", "前端", "学习", "配置文件", "收集箱"]);
        book.move_group(frontend, 10).unwrap();
        let names: Vec<String> = book.sorted_groups().iter().map(|g| g.name.clone()).collect();
        assert_eq!(names, ["工具集", "学习", "配置文件", "前端", "收集箱"]);
    }

    #[test]
    fn search_ranks_name_then_keywords_domain_and_description() {
        let mut book = LinkBook::default();
        let frontend = book.sorted_groups()[0].id;
        let cat = book.categories_for_group(frontend)[2].id;
        let mut a = CardDraft { group_id: frontend, category_id: cat, ..draft("GitHub", "github.com") };
        a.description = "代码托管".to_owned();
        let mut b = CardDraft { group_id: frontend, category_id: cat, ..draft("Git 教程", "example.com/git") };
        b.keywords = "git 学习".to_owned();
        let mut c = CardDraft { group_id: INBOX_GROUP_ID, category_id: INBOX_CATEGORY_ID, ..draft("文档", "docs.example.com") };
        c.description = "关于 github 的使用".to_owned();
        book.add_card(&a).unwrap();
        book.add_card(&b).unwrap();
        book.add_card(&c).unwrap();

        let hits = book.search_cards("github");
        assert_eq!(hits.iter().map(|card| card.name.as_str()).collect::<Vec<_>>(), ["GitHub", "文档"]);
        let hits = book.search_cards("git");
        assert_eq!(hits[0].name, "Git 教程");
        assert_eq!(hits[1].name, "GitHub");
        let hits = book.search_cards("docs.example");
        assert_eq!(hits[0].name, "文档");
        let front_hit = book.search_cards("github")[0];
        assert_eq!(book.location_label(front_hit), "前端 › 图标");
        assert!(book.search_cards("   ").is_empty());
        assert!(book.search_cards("zzz-no-match").is_empty());
    }

    #[test]
    fn legacy_links_land_in_inbox_uncategorized_in_order() {
        let book = LinkBook::from_legacy(vec![
            ("GitHub".to_owned(), "github.com".to_owned(), vec!["gh".to_owned()]),
            ("Bad".to_owned(), "javascript:alert(1)".to_owned(), vec![]),
            ("Docs".to_owned(), "https://example.com/docs".to_owned(), vec![]),
        ]);
        let cards = book.cards_in_category(INBOX_CATEGORY_ID);
        assert_eq!(cards.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["GitHub", "Docs"]);
        assert_eq!(cards[0].keywords, ["gh"]);
        assert_eq!(book.active_card_count(), 2);
    }

    #[test]
    fn sanitize_repairs_dangling_references_and_duplicate_ids() {
        let mut book = LinkBook::default();
        let bogus = LinkCard {
            id: 1,
            name: "Broken".to_owned(),
            url: "https://broken.example/".to_owned(),
            description: String::new(),
            keywords: Vec::new(),
            group_id: 999,
            category_id: 999,
            icon: None,
            created_at: 0,
            updated_at: 0,
            deleted_at: None,
            sort_order: 0,
        };
        let mut duplicate = bogus.clone();
        duplicate.name = "Also".to_owned();
        book.cards = vec![bogus, duplicate];
        book.categories.retain(|c| !c.fallback);
        book.groups.retain(|g| g.id != INBOX_GROUP_ID);
        book.sanitize();

        assert!(book.group(INBOX_GROUP_ID).is_some());
        assert!(book.fallback_category(INBOX_GROUP_ID).is_some());
        for card in &book.cards {
            let category = book.category(card.category_id).expect("card category is repaired");
            assert_eq!(category.group_id, card.group_id);
            assert_eq!(book.fallback_category(card.group_id), Some(card.category_id));
        }
        let mut ids: Vec<u32> = book.cards.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn default_view_prefers_populated_group_and_category() {
        let mut book = LinkBook::default();
        let (group, _) = book.default_view();
        assert_eq!(book.group_name(group), "前端");

        let frontend = book.sorted_groups()[0].id;
        let icons_cat = book.categories_for_group(frontend)[2].id; // 图标
        let mut d = draft("Iconify", "iconify.design");
        d.group_id = frontend;
        d.category_id = icons_cat;
        book.add_card(&d).unwrap();
        let (view_group, view_cat) = book.default_view();
        assert_eq!(view_group, frontend);
        assert_eq!(view_cat, icons_cat);

        let book = LinkBook::from_legacy(vec![("GitHub".to_owned(), "github.com".to_owned(), vec![])]);
        let (group, cat) = book.default_view();
        assert_eq!((group, cat), (INBOX_GROUP_ID, INBOX_CATEGORY_ID));
    }
}
