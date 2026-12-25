//! 网址精灵 card panel: state, dialogs and rendering.
//!
//! Layout follows the card-manager reference (top bar, group tabs, category sidebar, three-column
//! card grid, floating recycle bin) while keeping Luma's blue accent and glass panel surface.
//! Data lives in [`LinksPanel::book`]; every successful mutation is saved through
//! [`LinksPanel::persist`] and bumps a revision the main launcher watches to rebuild its rows.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use cpui::{
    Bitmap, Color, CursorIcon, FileDialog, FileDialogOutcome, Gradient, IconName, Key,
    Scrollbar, Style, Ui, Waker,
};

use crate::apps;
use crate::links::exchange::{self, ImportData, ImportMode};
use crate::profile::{self, Sec};
use crate::links::{
    self, CardDraft, IconService, INBOX_CATEGORY_ID, INBOX_GROUP_ID, LinkBook, LinkCard, now_unix,
};
use crate::theme::{
    self, ACCENT, CARD_ACTION_BG, CARD_BG, CARD_BG_HOVER, CARD_BORDER, CARD_BORDER_HOVER,
    DANGER_TEXT, HAIRLINE, INPUT_BG, LINKS_CARD_GAP, LINKS_CARD_H, LINKS_CARD_RADIUS, LINKS_CARD_W,
    LINKS_CONTENT_PAD_X, LINKS_GRID_ROW_H, LINKS_SIDEBAR_W, LINKS_TABBAR_H, LINKS_TOPBAR_H,
    LINKS_TRASH_SIZE, LINKS_WINDOW_H, LINKS_WINDOW_W, PANEL_BORDER, PLACEHOLDER, ROW_HOVER,
    ROW_SELECTED, ROW_SELECTED_HOVER, SHADOW_MARGIN, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY,
};

const DIALOG_EDITOR: &str = "links-editor";
const DIALOG_TRASH: &str = "links-trash";
const DIALOG_TAXONOMY: &str = "links-taxonomy";
const DIALOG_NEW_GROUP: &str = "links-new-group";
const DIALOG_IMPORT: &str = "links-import";
const FD_IMPORT: &str = "links-import-dialog";
const FD_EXPORT: &str = "links-export-dialog";
const TRANSPARENT: Color = Color::hex(0x000000).alpha(0.0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormAction {
    None,
    Submit,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaxKind {
    Group,
    Category,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaxTab {
    Groups,
    Categories,
}

enum TaxAction {
    MoveGroup(u32, i32),
    StartRenameGroup(u32),
    DeleteGroup(u32),
    AddGroup,
    MoveCategory(u32, i32),
    StartRenameCategory(u32),
    DeleteCategory(u32),
    AddCategory,
    CommitRename,
    CancelRename,
}

struct TaxonomyRename {
    kind: TaxKind,
    id: u32,
    text: String,
    focus: bool,
}

/// Draft state of the add/edit card dialog.
struct CardEditor {
    editing: Option<u32>,
    name: String,
    url: String,
    description: String,
    keywords: String,
    group_id: u32,
    category_id: u32,
    feedback: Option<String>,
    focus_name: bool,
}

impl CardEditor {
    fn new(group_id: u32, category_id: u32) -> Self {
        Self {
            editing: None,
            name: String::new(),
            url: String::new(),
            description: String::new(),
            keywords: String::new(),
            group_id,
            category_id,
            feedback: None,
            focus_name: true,
        }
    }

    fn for_card(card: &LinkCard) -> Self {
        Self {
            editing: Some(card.id),
            name: card.name.clone(),
            url: card.url.clone(),
            description: card.description.clone(),
            keywords: card.keywords.join(" "),
            group_id: card.group_id,
            category_id: card.category_id,
            feedback: None,
            focus_name: true,
        }
    }
}

/// Snapshot of one card prepared for drawing (borrow-free inside the grid closures).
struct CardView {
    id: u32,
    name: String,
    subtitle: String,
    location: String,
    icon: Option<Bitmap>,
}

/// Cached card tiles for the current content view. Rebuilt only when the book revision, the
/// visible category, the search text or the resolved icons change.
struct CardCache {
    revision: u64,
    category: u32,
    search: String,
    icon_epoch: u64,
    cards: Rc<[CardView]>,
}

/// Owned copy of a file-dialog outcome so `ui` is free again for toasts.
enum PickedOutcome {
    Chosen(PathBuf),
    Cancelled,
    Unavailable,
}

/// Parsed import waiting for the user to confirm mode in the preview dialog.
struct ImportPending {
    file_name: String,
    data: ImportData,
}

/// State of the 网址精灵 window. Owns the persisted book.
pub struct LinksPanel {
    book: LinkBook,
    load_error: Option<String>,
    revision: u64,
    active_group: u32,
    active_category: u32,
    search: String,
    search_focus: bool,
    hovered_card: Option<u32>,

    editor: Option<CardEditor>,
    group_new_open: bool,
    group_new_name: String,
    group_new_error: Option<String>,
    group_new_focus: bool,

    trash_feedback: Option<String>,
    trash_clear_armed: bool,

    taxonomy_tab: TaxTab,
    taxonomy_group: u32,
    taxonomy_feedback: Option<String>,
    taxonomy_rename: Option<TaxonomyRename>,
    taxonomy_new_group: String,
    taxonomy_new_group_focus: bool,
    taxonomy_new_category: String,
    taxonomy_new_category_focus: bool,

    icons: Option<IconService>,
    icon_memory: HashMap<String, Option<Bitmap>>,
    /// Fingerprint of the active-card URL set at the last `sync_icons`; skips the per-frame scan
    /// when neither the cards nor the fetched icons changed.
    icons_synced: Option<u64>,
    /// Bumped whenever `icon_memory` changes content, so derived views (card tiles, row caches)
    /// know their icons are stale.
    icon_epoch: u64,
    /// Card tiles derived from the book + icons; rebuilt only when a key input changes.
    card_cache: Option<CardCache>,
    pending_toasts: Vec<(String, bool)>,

    import_pending: Option<ImportPending>,
    import_mode: ImportMode,
    import_feedback: Option<String>,
    /// True while a system file dialog is open and the panel has been dropped from always-on-top
    /// so the dialog is not hidden behind it.
    dialog_topmost_released: bool,
    /// True after opening the configuration directory while the panel is temporarily dropped from
    /// always-on-top so Explorer can appear above it; restored once the panel regains focus.
    dir_topmost_released: bool,
    dir_topmost_saw_unfocused: bool,
    /// Set when Esc on the root view asks to step back to the main launcher window.
    return_to_main: bool,
}

impl LinksPanel {
    pub fn new() -> Self {
        let (book, load_error) = match links::load() {
            Ok(book) => (book, None),
            Err(error) => (LinkBook::default(), Some(error)),
        };
        let (active_group, active_category) = book.default_view();
        Self {
            book,
            load_error,
            revision: 0,
            active_group,
            active_category,
            search: String::new(),
            search_focus: false,
            hovered_card: None,
            editor: None,
            group_new_open: false,
            group_new_name: String::new(),
            group_new_error: None,
            group_new_focus: false,
            trash_feedback: None,
            trash_clear_armed: false,
            taxonomy_tab: TaxTab::Categories,
            taxonomy_group: INBOX_GROUP_ID,
            taxonomy_feedback: None,
            taxonomy_rename: None,
            taxonomy_new_group: String::new(),
            taxonomy_new_group_focus: false,
            taxonomy_new_category: String::new(),
            taxonomy_new_category_focus: false,
            icons: None,
            icon_memory: HashMap::new(),
            icons_synced: None,
            icon_epoch: 0,
            card_cache: None,
            pending_toasts: Vec::new(),
            import_pending: None,
            import_mode: ImportMode::Merge,
            import_feedback: None,
            dialog_topmost_released: false,
            dir_topmost_released: false,
            dir_topmost_saw_unfocused: false,
            return_to_main: false,
        }
    }

    pub fn book(&self) -> &LinkBook {
        &self.book
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Takes the pending "Esc on the root view" request to return to the main launcher window.
    pub fn take_return_to_main(&mut self) -> bool {
        std::mem::take(&mut self.return_to_main)
    }

    /// Called right before the window is shown: resets transient dialog state, focuses search
    /// and keeps the last selected group/category.
    pub fn request_open(&mut self) {
        self.return_to_main = false;
        self.search.clear();
        self.search_focus = true;
        self.hovered_card = None;
        self.editor = None;
        self.group_new_open = false;
        self.group_new_error = None;
        self.trash_feedback = None;
        self.trash_clear_armed = false;
        self.taxonomy_feedback = None;
        self.taxonomy_rename = None;
        self.taxonomy_new_group.clear();
        self.taxonomy_new_category.clear();
        self.taxonomy_tab = TaxTab::Categories;
        self.import_pending = None;
        self.import_feedback = None;
        self.import_mode = ImportMode::Merge;
        self.validate_view();
        if let Some(error) = self.load_error.take() {
            self.pending_toasts
                .push((format!("网址配置读取失败：{error}"), true));
        }
    }

    pub fn ensure_icon_service(&mut self, waker: Waker) {
        if self.icons.is_none() {
            let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || waker.wake());
            self.icons = Some(IconService::new(notify));
        }
    }

    /// Drains finished favicon lookups; returns true when anything changed.
    pub fn poll_icons(&mut self) -> bool {
        let Some(service) = self.icons.as_mut() else {
            return false;
        };
        let finished = service.poll();
        let changed = !finished.is_empty();
        if changed {
            for (key, bitmap) in finished {
                self.icon_memory.insert(key, bitmap);
            }
            self.icon_epoch = self.icon_epoch.wrapping_add(1);
        }
        changed
    }

    /// Icon currently resolved for a card URL, if any (used by the main launcher rows too).
    pub fn icon_for_url(&self, url: &str) -> Option<Bitmap> {
        self.icon_memory
            .get(&links::favicon_key(url))
            .and_then(|icon| icon.clone())
    }

    /// Same as [`Self::icon_for_url`] with the key already computed (e.g. stored on a launcher row).
    pub fn icon_for_key(&self, key: &str) -> Option<Bitmap> {
        self.icon_memory.get(key).and_then(|icon| icon.clone())
    }

    /// Starts resolving every active card's favicon in the background (disk cache first, then
    /// network). Cheap to call after the main window is up so the panel and link rows have icons
    /// ready before the user looks for them.
    pub fn prefetch_icons(&mut self) {
        self.sync_icons();
    }

    // ------------------------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------------------------

    fn validate_view(&mut self) {
        if self.book.group(self.active_group).is_none() {
            let (group, category) = self.book.default_view();
            self.active_group = group;
            self.active_category = category;
            return;
        }
        let category_ok = self
            .book
            .category(self.active_category)
            .is_some_and(|category| category.group_id == self.active_group);
        if !category_ok {
            self.active_category = self.book.landing_category(self.active_group);
        }
    }

    /// Cheap fingerprint of the active-card id+URL set; changes whenever a card is added,
    /// removed, restored, trashed or edited.
    fn icon_fingerprint(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut count: u64 = 0;
        for card in self.book.cards.iter().filter(|card| card.deleted_at.is_none()) {
            count += 1;
            for byte in card
                .id
                .to_le_bytes()
                .into_iter()
                .chain(card.url.as_bytes().iter().copied())
            {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        hash ^ count.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }

    fn sync_icons(&mut self) {
        if self.icons.is_none() {
            return;
        }
        let fingerprint = self.icon_fingerprint();
        if self.icons_synced == Some(fingerprint) {
            return;
        }
        self.icons_synced = Some(fingerprint);
        let mut keys: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for card in self.book.cards.iter().filter(|card| card.deleted_at.is_none()) {
            let key = links::favicon_key(&card.url);
            if seen.insert(key.clone()) {
                keys.push(key);
            }
        }
        // Disk lookups (cached icon / recent failure) happen on the icon workers; the UI thread
        // only queues keys it has neither resolved nor asked about yet.
        for key in keys {
            if self.icon_memory.contains_key(&key) {
                continue;
            }
            if self
                .icons
                .as_ref()
                .is_some_and(|service| service.is_pending(&key))
            {
                continue;
            }
            if let Some(service) = self.icons.as_mut() {
                service.request(&key);
            }
        }
    }

    /// Saves the whole book. If the previous file was corrupt, it is preserved as
    /// `links.corrupt.bak.json` before the first overwrite.
    fn persist(&mut self) -> Result<(), String> {
        self.revision = self.revision.wrapping_add(1);
        if self.load_error.is_some() {
            let path = links::config_path();
            if path.exists() {
                let backup = links::config_dir().join("links.corrupt.bak.json");
                let _ = std::fs::rename(&path, &backup);
            }
            links::save(&self.book)?;
            self.load_error = None;
            Ok(())
        } else {
            links::save(&self.book)
        }
    }

    fn toast(&self, ui: &mut Ui<'_>, text: String, error: bool) {
        if error {
            ui.toast(text).danger();
        } else {
            ui.toast(text).success();
        }
    }

    fn card_view(&self, card: &LinkCard, with_location: bool) -> CardView {
        let subtitle = if card.description.is_empty() {
            links::display_url(&card.url)
        } else {
            card.description.clone()
        };
        CardView {
            id: card.id,
            name: card.name.clone(),
            subtitle,
            location: if with_location {
                self.book.location_label(card)
            } else {
                String::new()
            },
            icon: self.icon_for_url(&card.url),
        }
    }

    // ------------------------------------------------------------------------------------
    // Actions
    // ------------------------------------------------------------------------------------

    fn open_add_editor(&mut self, ui: &mut Ui<'_>) {
        let group = self.active_group;
        let category = if self
            .book
            .category(self.active_category)
            .is_some_and(|category| category.group_id == group)
        {
            self.active_category
        } else {
            self.book.landing_category(group)
        };
        self.editor = Some(CardEditor::new(group, category));
        ui.open_dialog(DIALOG_EDITOR);
    }

    fn open_edit_editor(&mut self, ui: &mut Ui<'_>, id: u32) {
        let Some(card) = self.book.card(id).cloned() else {
            return;
        };
        self.editor = Some(CardEditor::for_card(&card));
        ui.open_dialog(DIALOG_EDITOR);
    }

    fn delete_card(&mut self, ui: &mut Ui<'_>, id: u32) {
        match self.book.soft_delete(id) {
            Ok(card) => {
                self.hovered_card = None;
                match self.persist() {
                    Ok(()) => self.toast(ui, format!("已将「{}」移入回收站", card.name), false),
                    Err(error) => {
                        self.toast(ui, format!("已移入回收站，但保存失败：{error}"), true)
                    }
                }
            }
            Err(error) => self.toast(ui, error, true),
        }
    }

    fn open_card(&mut self, ui: &mut Ui<'_>, id: u32) {
        let Some(card) = self.book.card(id) else {
            return;
        };
        let name = card.name.clone();
        let url = card.url.clone();
        match apps::open_url(&url) {
            Ok(()) => ui.close_window(),
            Err(error) => self.toast(ui, format!("无法打开网址 {name}：{error}"), true),
        }
    }

    fn submit_editor(&mut self, ui: &mut Ui<'_>) {
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let draft = CardDraft {
            name: editor.name.clone(),
            url: editor.url.clone(),
            description: editor.description.clone(),
            keywords: editor.keywords.clone(),
            group_id: editor.group_id,
            category_id: editor.category_id,
        };
        let editing = editor.editing;
        let result: Result<(u32, &'static str), String> = match editing {
            Some(id) => self.book.update_card(id, &draft).map(|()| (id, "已更新")),
            None => self.book.add_card(&draft).map(|id| (id, "已添加")),
        };
        match result {
            Ok((id, verb)) => {
                let name = self
                    .book
                    .card(id)
                    .map(|card| card.name.clone())
                    .unwrap_or_default();
                ui.close_dialog(DIALOG_EDITOR);
                self.editor = None;
                self.search.clear();
                if let Some(card) = self.book.card(id) {
                    self.active_group = card.group_id;
                    self.active_category = card.category_id;
                }
                self.hovered_card = Some(id);
                match self.persist() {
                    Ok(()) => self.toast(ui, format!("{verb}「{name}」"), false),
                    Err(error) => {
                        self.toast(ui, format!("{verb}「{name}」，但保存失败：{error}"), true)
                    }
                }
            }
            Err(error) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.feedback = Some(error);
                }
            }
        }
    }

    fn refetch_icons(&mut self, ui: &mut Ui<'_>) {
        links::clear_icon_cache();
        self.icon_memory.clear();
        self.icons_synced = None;
        self.icon_epoch = self.icon_epoch.wrapping_add(1);
        self.toast(ui, "已清除图标缓存，正在重新抓取".to_owned(), false);
        // Clears failure markers too, so re-request every key right away instead of waiting for
        // the next card change.
        self.sync_icons();
    }

    fn open_config_dir(&mut self, ui: &mut Ui<'_>) {
        let dir = links::config_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            self.toast(ui, format!("无法创建配置目录：{error}"), true);
            return;
        }
        // Explorer is a normal window: an always-on-top panel would cover it. Drop the panel
        // below it until the user focuses the panel again.
        self.dir_topmost_released = true;
        self.dir_topmost_saw_unfocused = false;
        ui.set_always_on_top(false);
        #[cfg(target_os = "windows")]
        let spawned = std::process::Command::new("explorer").arg(&dir).spawn();
        #[cfg(target_os = "macos")]
        let spawned = std::process::Command::new("open").arg(&dir).spawn();
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        let spawned = std::process::Command::new("xdg-open").arg(&dir).spawn();
        if let Err(error) = spawned {
            self.dir_topmost_released = false;
            self.dir_topmost_saw_unfocused = false;
            ui.set_always_on_top(true);
            self.toast(ui, format!("无法打开配置目录：{error}"), true);
        }
    }

    // ------------------------------------------------------------------------------------
    // Import / export
    // ------------------------------------------------------------------------------------

    /// Shows a system file dialog above the panel. The panel is always-on-top, while the native
    /// dialog is an ordinary window owned by a hidden helper and disables the panel while it is
    /// open: left topmost, the panel covers the dialog and swallows every click, which looks like
    /// a freeze. The panel is dropped from the topmost band until the dialog closes.
    fn show_system_dialog(&mut self, ui: &mut Ui<'_>, key: &'static str, dialog: FileDialog) {
        self.dialog_topmost_released = true;
        ui.set_always_on_top(false);
        ui.show_file_dialog(key, dialog);
    }

    fn handle_file_dialogs(&mut self, ui: &mut Ui<'_>) {
        let mut finished = false;
        if let Some(outcome) = read_dialog_outcome(ui, FD_IMPORT) {
            finished = true;
            match outcome {
                PickedOutcome::Chosen(path) => {
                    let file_name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    match exchange::read_import_file(&path) {
                        Ok(data) => {
                            self.import_pending = Some(ImportPending { file_name, data });
                            self.import_mode = ImportMode::Merge;
                            self.import_feedback = None;
                            ui.open_dialog(DIALOG_IMPORT);
                        }
                        Err(error) => self.toast(ui, format!("无法导入：{error}"), true),
                    }
                }
                PickedOutcome::Unavailable => {
                    self.toast(ui, "当前系统无法打开文件选择对话框".to_owned(), true)
                }
                PickedOutcome::Cancelled => {}
            }
        }

        if let Some(outcome) = read_dialog_outcome(ui, FD_EXPORT) {
            finished = true;
            match outcome {
                PickedOutcome::Chosen(path) => match exchange::write_export_file(&path, &self.book)
                {
                    Ok(target) => {
                        let total = self.book.active_card_count() + self.book.trash_count();
                        self.toast(
                            ui,
                            format!("已导出 {total} 张卡片到 {}", target.display()),
                            false,
                        );
                    }
                    Err(error) => self.toast(ui, format!("导出失败：{error}"), true),
                },
                PickedOutcome::Unavailable => {
                    self.toast(ui, "当前系统无法打开文件保存对话框".to_owned(), true)
                }
                PickedOutcome::Cancelled => {}
            }
        }

        if finished && self.dialog_topmost_released {
            self.dialog_topmost_released = false;
            ui.set_always_on_top(true);
        }
    }

    fn import_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(pending) = self.import_pending.take() else {
            return;
        };
        let stats = pending.data.stats().clone();
        let mut confirm = false;
        let mut cancel = false;

        ui.dialog(DIALOG_IMPORT).title("导入预览").children(|ui| {
            ui.column().w_fill().gap(12.0).children(|ui| {
                ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                    ui.row()
                        .size(36, 36)
                        .center()
                        .rounded(10)
                        .bg(ACCENT.alpha(0.14))
                        .children(|ui| {
                            ui.icon(IconName::FileJson).size(18.0).text_color(ACCENT);
                        });
                    ui.column().gap(2.0).w_fill().children(|ui| {
                        ui.text(&pending.file_name)
                            .text_size(14.0)
                            .font_medium()
                            .text_color(TEXT_PRIMARY)
                            .truncate()
                            .w_fill();
                        ui.text("网址精灵 data.json")
                            .text_size(11.5)
                            .text_color(TEXT_TERTIARY);
                    });
                });

                ui.column()
                    .w_fill()
                    .gap(4.0)
                    .p(12.0)
                    .rounded(10.0)
                    .bg(CARD_BG)
                    .border(1, CARD_BORDER)
                    .children(|ui| {
                        ui.text(format!(
                            "识别到 {} 个分组 · {} 个分类",
                            stats.groups, stats.categories
                        ))
                        .text_size(13.0)
                        .text_color(TEXT_PRIMARY);
                        ui.text(format!(
                            "{} 张活跃卡片 · {} 张回收站卡片",
                            stats.active_cards, stats.trashed_cards
                        ))
                        .text_size(12.5)
                        .text_color(TEXT_SECONDARY);
                    });

                if stats.skipped_invalid > 0 || stats.skipped_truncated > 0 {
                    let mut parts: Vec<String> = Vec::new();
                    if stats.skipped_invalid > 0 {
                        parts.push(format!("{} 张无效网址", stats.skipped_invalid));
                    }
                    if stats.skipped_truncated > 0 {
                        parts.push(format!("{} 项超出上限", stats.skipped_truncated));
                    }
                    ui.text(format!("将自动跳过：{}", parts.join("、")))
                        .text_size(12.0)
                        .text_color(DANGER_TEXT)
                        .w_fill();
                }
                if let Some(note) = ignored_summary(&stats) {
                    ui.text(note)
                        .text_size(12.0)
                        .text_color(TEXT_TERTIARY)
                        .w_fill();
                }

                ui.text("导入方式").text_size(11.5).text_color(TEXT_TERTIARY);
                ui.column().w_fill().gap(6.0).children(|ui| {
                    if mode_option(
                        ui,
                        &mut self.import_mode,
                        ImportMode::Merge,
                        "合并导入（推荐）",
                        "同名分组与分类复用，卡片追加到末尾，重复网址跳过",
                    ) {
                        self.import_feedback = None;
                    }
                    if mode_option(
                        ui,
                        &mut self.import_mode,
                        ImportMode::Replace,
                        "覆盖当前数据",
                        "整库替换现有分组、分类与卡片；导入前自动备份为 links.pre-import.bak.json",
                    ) {
                        self.import_feedback = None;
                    }
                });

                if let Some(feedback) = &self.import_feedback {
                    ui.text(feedback)
                        .text_size(12.0)
                        .text_color(DANGER_TEXT)
                        .w_fill();
                }

                ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                    if ui
                        .button("开始导入")
                        .primary()
                        .icon(IconName::Download)
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button("取消").ghost().clicked() {
                        cancel = true;
                    }
                    ui.spacer();
                    ui.text("Esc 关闭")
                        .text_size(11.0)
                        .text_color(PLACEHOLDER);
                });
            });
        });

        if ui.dialog_dismissed(DIALOG_IMPORT) {
            self.import_feedback = None;
            return;
        }
        if cancel {
            ui.close_dialog(DIALOG_IMPORT);
            self.import_feedback = None;
            return;
        }
        if confirm {
            self.confirm_import(ui, pending);
        } else {
            self.import_pending = Some(pending);
        }
    }

    fn confirm_import(&mut self, ui: &mut Ui<'_>, pending: ImportPending) {
        let mode = self.import_mode;
        if mode == ImportMode::Replace
            && let Err(error) = exchange::backup_before_import()
        {
            self.import_feedback = Some(error);
            self.import_pending = Some(pending);
            return;
        }
        let (book, result) = exchange::apply_import(&self.book, &pending.data, mode);
        self.book = book;
        self.search.clear();
        self.search_focus = true;
        self.hovered_card = None;
        self.editor = None;
        self.group_new_open = false;
        self.import_pending = None;
        self.import_feedback = None;
        let (group, category) = self.book.default_view();
        self.active_group = group;
        self.active_category = category;
        ui.close_dialog(DIALOG_IMPORT);
        match self.persist() {
            Ok(()) => self.toast(ui, format!("{}完成：{}", mode.label(), result.summary()), false),
            Err(error) => {
                self.toast(ui, format!("导入已应用到当前会话，但保存失败：{error}"), true)
            }
        }
    }

    // ------------------------------------------------------------------------------------
    // Main window view
    // ------------------------------------------------------------------------------------

    pub fn render(&mut self, ui: &mut Ui<'_>) {
        let render_timer = profile::start(Sec::PanelRender);
        self.validate_view();
        let icons_timer = profile::start(Sec::PanelSyncIcons);
        self.sync_icons();
        profile::stop(Sec::PanelSyncIcons, icons_timer);

        if self.dir_topmost_released {
            if !ui.window_focused() {
                self.dir_topmost_saw_unfocused = true;
            } else if self.dir_topmost_saw_unfocused {
                self.dir_topmost_released = false;
                self.dir_topmost_saw_unfocused = false;
                ui.set_always_on_top(true);
            }
        }

        if !self.pending_toasts.is_empty() {
            let toasts = std::mem::take(&mut self.pending_toasts);
            for (text, error) in toasts {
                self.toast(ui, text, error);
            }
        }

        self.handle_file_dialogs(ui);

        let modal_open = ui.is_dialog_open(DIALOG_EDITOR)
            || ui.is_dialog_open(DIALOG_TRASH)
            || ui.is_dialog_open(DIALOG_TAXONOMY)
            || ui.is_dialog_open(DIALOG_NEW_GROUP)
            || ui.is_dialog_open(DIALOG_IMPORT);
        if !modal_open && ui.input().preedit.is_empty() && ui.take_key(Key::Escape) {
            if !self.search.is_empty() {
                self.search.clear();
                self.search_focus = true;
                self.hovered_card = None;
                ui.request_repaint();
            } else {
                // Step back to the main launcher instead of ending the session; the main window
                // then handles the next Esc (clear query, then hide).
                self.return_to_main = true;
                ui.close_window();
                profile::stop(Sec::PanelRender, render_timer);
                return;
            }
        }

        theme::panel_frame(ui, |ui| {
                    let timer = profile::start(Sec::PanelTopBar);
                    self.top_bar(ui);
                    profile::stop(Sec::PanelTopBar, timer);
                    let timer = profile::start(Sec::PanelTabBar);
                    self.tab_bar(ui);
                    profile::stop(Sec::PanelTabBar, timer);
                    ui.row().w_fill().fill().children(|ui| {
                        let timer = profile::start(Sec::PanelSidebar);
                        self.sidebar(ui);
                        profile::stop(Sec::PanelSidebar, timer);
                        let timer = profile::start(Sec::PanelContent);
                        self.content(ui);
                        profile::stop(Sec::PanelContent, timer);
                    });
                    // Dim only the rounded panel while a dialog is open; painted before the
                    // frame's rim so the 1 px highlight stays crisp above it.
                    if modal_open {
                        ui.container(
                            Style::row()
                                .absolute()
                                .inset(0)
                                .rounded(theme::PANEL_RADIUS)
                                .bg(theme::PANEL_SCRIM),
                        );
                    }
        });

        self.trash_button(ui);

        self.editor_dialog(ui);
        self.trash_dialog(ui);
        self.taxonomy_dialog(ui);
        self.new_group_dialog(ui);
        self.import_dialog(ui);
        profile::stop(Sec::PanelRender, render_timer);
    }

    fn top_bar(&mut self, ui: &mut Ui<'_>) {
        let mut refetch = false;
        let mut open_dir = false;
        let mut close = false;
        let mut query_changed = false;
        let mut import_clicked = false;
        let mut export_clicked = false;

        ui.row()
            .w_fill()
            .h(LINKS_TOPBAR_H)
            .px(20.0)
            .gap(14.0)
            .items_center()
            .drag_window()
            .children(|ui| {
                ui.row().gap(10.0).items_center().children(|ui| {
                    ui.row()
                        .size(34, 34)
                        .center()
                        .rounded(10)
                        .bg(ACCENT.alpha(0.16))
                        .children(|ui| {
                            ui.icon(IconName::Globe).size(18.0).text_color(ACCENT);
                        });
                    ui.text("网址精灵")
                        .text_size(17.0)
                        .font_semibold()
                        .text_color(TEXT_PRIMARY);
                });

                ui.row()
                    .w_fill()
                    .h(38.0)
                    .rounded(10.0)
                    .bg(INPUT_BG)
                    .border(1, HAIRLINE)
                    .px(12.0)
                    .gap(8.0)
                    .items_center()
                    .children(|ui| {
                        ui.icon(IconName::Search).size(16.0).text_color(PLACEHOLDER);
                        let search_theme = theme::panel_search_theme(&ui.theme());
                        let input = ui.with_theme(search_theme, |ui| {
                            ui.text_input(&mut self.search)
                                .placeholder("搜索卡片")
                                .unframed()
                                .w_fill()
                                .response()
                        });
                        if std::mem::take(&mut self.search_focus) {
                            ui.focus(&input);
                        }
                        if input.changed() {
                            query_changed = true;
                        }
                        if !self.search.is_empty() {
                            let (_, resp) = ui
                                .row()
                                .size(22, 22)
                                .center()
                                .rounded(6)
                                .hover(|style| style.bg(ROW_HOVER))
                                .children_with_response(|ui| {
                                    ui.icon(IconName::Close).size(12.0).text_color(TEXT_TERTIARY);
                                });
                            if resp.hovered() {
                                ui.set_cursor(CursorIcon::Pointer);
                                ui.tooltip(&resp, "清空搜索（Esc）");
                            }
                            if resp.clicked() {
                                self.search.clear();
                                self.search_focus = true;
                                query_changed = true;
                            }
                        }
                    });

                let more = ui
                    .button("更多")
                    .ghost()
                    .small()
                    .icon(IconName::More)
                    .icon_only()
                    .tooltip("更多操作")
                    .response();
                ui.popover(&more).children(|ui| {
                    ui.column().w(210.0).gap(2.0).children(|ui| {
                        if ui
                            .menu_item("导入数据…")
                            .icon(IconName::Download)
                            .clicked()
                        {
                            import_clicked = true;
                        }
                        if ui
                            .menu_item("导出数据…")
                            .icon(IconName::Upload)
                            .clicked()
                        {
                            export_clicked = true;
                        }
                        ui.menu_separator();
                        if ui
                            .menu_item("重新抓取全部图标")
                            .icon(IconName::Refresh)
                            .clicked()
                        {
                            refetch = true;
                        }
                        if ui
                            .menu_item("打开配置目录")
                            .icon(IconName::FolderOpen)
                            .clicked()
                        {
                            open_dir = true;
                        }
                        ui.menu_separator();
                        if ui.menu_item("关闭窗口").icon(IconName::Close).clicked() {
                            close = true;
                        }
                    });
                });
            });

        if query_changed {
            self.hovered_card = None;
        }
        if import_clicked {
            let dialog = FileDialog::open_file()
                .title("导入网址精灵数据")
                .filter("网址精灵数据 (data.json)", &["json"]);
            self.show_system_dialog(ui, FD_IMPORT, dialog);
        }
        if export_clicked {
            let mut dialog = FileDialog::save_file()
                .title("导出网址精灵数据")
                .filter("网址精灵数据 (data.json)", &["json"])
                .file_name(exchange::default_export_name());
            if let Some(documents) = dirs::document_dir() {
                dialog = dialog.directory(documents);
            }
            self.show_system_dialog(ui, FD_EXPORT, dialog);
        }
        if refetch {
            self.refetch_icons(ui);
        }
        if open_dir {
            self.open_config_dir(ui);
        }
        if close {
            ui.close_window();
        }
    }

    fn tab_bar(&mut self, ui: &mut Ui<'_>) {
        let groups: Vec<(u32, String, bool)> = self
            .book
            .sorted_groups()
            .iter()
            .map(|group| (group.id, group.name.clone(), group.id == self.active_group))
            .collect();
        let mut picked: Option<u32> = None;
        let mut new_group = false;
        let mut manage = false;

        ui.row()
            .w_fill()
            .h(LINKS_TABBAR_H)
            .px(20.0)
            .gap(4.0)
            .items_center()
            .children(|ui| {
                ui.row().gap(2.0).items_center().children(|ui| {
                    for (id, name, active) in groups {
                        let (_, resp) = ui
                            .column()
                            .h(46.0)
                            .px(12.0)
                            .justify_center()
                            .gap(5.0)
                            .rounded(8.0)
                            .hover(move |_| Style::row()).hover(move |style| style.bg(ROW_HOVER))
                            .children_with_response(|ui| {
                                ui.text(name)
                                    .text_size(14.5)
                                    .font_medium()
                                    .text_color(if active { ACCENT } else { TEXT_SECONDARY });
                                ui.row()
                                    .w_fill()
                                    .h(2.0)
                                    .rounded(1.0)
                                    .bg(if active { ACCENT } else { TRANSPARENT });
                            });
                        if resp.hovered() && !active {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if resp.clicked() {
                            picked = Some(id);
                        }
                    }
                });
                ui.spacer();
                if ui
                    .button("新建分组")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .clicked()
                {
                    new_group = true;
                }
                if ui
                    .button("管理")
                    .ghost()
                    .small()
                    .icon(IconName::Settings)
                    .tooltip("管理分组与分类")
                    .clicked()
                {
                    manage = true;
                }
            });

        if let Some(id) = picked
            && id != self.active_group
        {
            self.active_group = id;
            self.active_category = self.book.landing_category(id);
            self.hovered_card = None;
            if !self.search.is_empty() {
                self.search.clear();
                self.search_focus = true;
            }
        }
        if new_group {
            self.group_new_open = true;
            self.group_new_name.clear();
            self.group_new_error = None;
            self.group_new_focus = true;
            ui.open_dialog(DIALOG_NEW_GROUP);
        }
        if manage {
            self.taxonomy_tab = TaxTab::Categories;
            self.taxonomy_group = self.active_group;
            self.taxonomy_feedback = None;
            self.taxonomy_rename = None;
            self.taxonomy_new_group.clear();
            self.taxonomy_new_category.clear();
            ui.open_dialog(DIALOG_TAXONOMY);
        }
    }

    fn sidebar(&mut self, ui: &mut Ui<'_>) {
        let categories: Vec<(u32, String, bool)> = self
            .book
            .categories_for_group(self.active_group)
            .iter()
            .map(|category| {
                (
                    category.id,
                    category.name.clone(),
                    category.id == self.active_category,
                )
            })
            .collect();
        let mut picked: Option<u32> = None;

        ui.column()
            .w(LINKS_SIDEBAR_W)
            .h_fill()
            .pt(8.0)
            .px(10.0)
            .children(|ui| {
                ui.list(categories.len())
                    .row_height(36.0)
                    .fill()
                    .scroll_smooth()
                    .scrollbar(Scrollbar::Never)
                    .show(|ui, row| {
                        let Some((id, name, active)) = categories.get(row).cloned() else {
                            return;
                        };
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .h(36.0)
                            .px(8.0)
                            .gap(8.0)
                            .items_center()
                            .rounded(8.0)
                            .bg(if active { ROW_SELECTED } else { TRANSPARENT })
                            .hover(move |style| {
                                style.bg(if active { ROW_SELECTED_HOVER } else { ROW_HOVER })
                            })
                            .children_with_response(|ui| {
                                ui.row()
                                    .w(3.0)
                                    .h(16.0)
                                    .rounded(2.0)
                                    .bg(if active { ACCENT } else { TRANSPARENT });
                                ui.text(name)
                                    .text_size(14.0)
                                    .font_medium()
                                    .text_color(if active { ACCENT } else { TEXT_SECONDARY })
                                    .truncate()
                                    .w_fill();
                            });
                        if resp.hovered() && !active {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if resp.clicked() {
                            picked = Some(id);
                        }
                    });
            });

        if let Some(id) = picked
            && id != self.active_category
        {
            self.active_category = id;
            self.hovered_card = None;
            if !self.search.is_empty() {
                self.search.clear();
                self.search_focus = true;
            }
        }
    }

    fn content(&mut self, ui: &mut Ui<'_>) {
        let searching = !self.search.trim().is_empty();
        let build_timer = profile::start(Sec::PanelContentBuild);
        let cached = self.card_cache.as_ref().filter(|cache| {
            cache.revision == self.revision
                && cache.category == self.active_category
                && cache.icon_epoch == self.icon_epoch
                && cache.search == self.search
        });
        let cards: Rc<[CardView]> = match cached {
            Some(cache) => Rc::clone(&cache.cards),
            None => {
                let built: Vec<CardView> = if searching {
                    self.book
                        .search_cards(&self.search)
                        .into_iter()
                        .map(|card| self.card_view(card, true))
                        .collect()
                } else {
                    self.book
                        .cards_in_category(self.active_category)
                        .into_iter()
                        .map(|card| self.card_view(card, false))
                        .collect()
                };
                let cards: Rc<[CardView]> = Rc::from(built);
                self.card_cache = Some(CardCache {
                    revision: self.revision,
                    category: self.active_category,
                    search: self.search.clone(),
                    icon_epoch: self.icon_epoch,
                    cards: Rc::clone(&cards),
                });
                cards
            }
        };
        profile::stop(Sec::PanelContentBuild, build_timer);

        let mut open_card: Option<u32> = None;
        let mut edit_card: Option<u32> = None;
        let mut delete_card: Option<u32> = None;
        let mut add_card = false;
        let mut hovered_now: Option<u32> = None;
        let hovered_prev = self.hovered_card;
        let search_label = if searching {
            format!("搜索「{}」· {} 个结果", self.search.trim(), cards.len())
        } else {
            String::new()
        };

        ui.column()
            .fill()
            .pl(LINKS_CONTENT_PAD_X)
            .pr(LINKS_CONTENT_PAD_X)
            .pt(6.0)
            .pb(60.0)
            .children(|ui| {
                if searching {
                    ui.row().w_fill().h(28.0).items_center().children(|ui| {
                        ui.text(search_label)
                            .text_size(12.5)
                            .text_color(TEXT_TERTIARY);
                        ui.spacer();
                        ui.text("点击卡片打开 · 悬停可编辑或删除")
                            .text_size(11.5)
                            .text_color(PLACEHOLDER);
                    });
                }
                if searching && cards.is_empty() {
                    empty_search(ui);
                    return;
                }

                let tile_count = if searching { cards.len() } else { cards.len() + 1 };
                let rows = tile_count.div_ceil(3);
                ui.list(rows)
                    .row_height(LINKS_GRID_ROW_H)
                    .fill()
                    .scroll_smooth()
                    .scrollbar(Scrollbar::Auto)
                    .show(|ui, row| {
                        let list_timer = profile::start(Sec::PanelList);
                        ui.row()
                            .w_fill()
                            .h(LINKS_CARD_H)
                            .gap(LINKS_CARD_GAP)
                            .children(|ui| {
                                for column in 0..3 {
                                    let slot = row * 3 + column;
                                    if let Some(card) = cards.get(slot) {
                                        let actions_visible = hovered_prev == Some(card.id);
                                        card_tile(
                                            ui,
                                            card,
                                            actions_visible,
                                            searching,
                                            &mut hovered_now,
                                            &mut edit_card,
                                            &mut delete_card,
                                            &mut open_card,
                                        );
                                    } else if slot == cards.len() && !searching {
                                        if add_tile(ui) {
                                            add_card = true;
                                        }
                                    } else {
                                        ui.row().w(LINKS_CARD_W).h(LINKS_CARD_H).children(|_| {});
                                    }
                                }
                            });
                        profile::stop(Sec::PanelList, list_timer);
                    });
            });

        if self.hovered_card != hovered_now {
            self.hovered_card = hovered_now;
            ui.request_repaint();
        }
        if add_card {
            self.open_add_editor(ui);
        } else if let Some(id) = edit_card {
            self.open_edit_editor(ui, id);
        } else if let Some(id) = delete_card {
            self.delete_card(ui, id);
        } else if let Some(id) = open_card {
            self.open_card(ui, id);
        }
    }

    fn trash_button(&mut self, ui: &mut Ui<'_>) {
        let count = self.book.trash_count();
        let x = LINKS_WINDOW_W - SHADOW_MARGIN - LINKS_TRASH_SIZE - 18.0;
        let y = LINKS_WINDOW_H - SHADOW_MARGIN - LINKS_TRASH_SIZE - 14.0;
        let mut clicked = false;
        ui.overlay(cpui::Place::At(x, y)).children(|ui| {
            let (_, resp) = ui
                .stack()
                .size(LINKS_TRASH_SIZE, LINKS_TRASH_SIZE)
                .children_with_response(|ui| {
                    let (_, body) = ui
                        .row()
                        .size(LINKS_TRASH_SIZE, LINKS_TRASH_SIZE)
                        .center()
                        .rounded(LINKS_TRASH_SIZE / 2.0)
                        .bg(Color::hex(0x1F222B).alpha(0.96))
                        .border(1, PANEL_BORDER)
                        .hover(|style| style.bg(Color::hex(0x2A2E39).alpha(0.98)))
                        .children_with_response(|ui| {
                            ui.icon(IconName::Trash)
                                .size(20.0)
                                .text_color(if count > 0 { TEXT_PRIMARY } else { TEXT_TERTIARY });
                        });
                    if body.clicked() {
                        clicked = true;
                    }
                    if count > 0 {
                        ui.badge(count)
                            .danger()
                            .self_start()
                            .justify_self_end();
                    }
                });
            if resp.hovered() {
                ui.set_cursor(CursorIcon::Pointer);
                ui.tooltip(&resp, format!("回收站（{count} 张卡片）"));
            }
        });
        if clicked {
            self.trash_feedback = None;
            self.trash_clear_armed = false;
            ui.open_dialog(DIALOG_TRASH);
        }
    }

    // ------------------------------------------------------------------------------------
    // Dialogs
    // ------------------------------------------------------------------------------------

    fn editor_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let book = &self.book;
        let editing = editor.editing.is_some();
        let title = if editing { "编辑网址" } else { "添加网址" };
        let mut action = FormAction::None;

        ui.dialog(DIALOG_EDITOR).title(title).children(|ui| {
            ui.column().w_fill().gap(10.0).children(|ui| {
                let mut submit = false;
                submit |= field_input(
                    ui,
                    "名称",
                    &mut editor.name,
                    "例如 GitHub",
                    48,
                    &mut editor.focus_name,
                    &mut editor.feedback,
                );
                submit |= field_input(
                    ui,
                    "网址",
                    &mut editor.url,
                    "https://example.com（可省略 https://）",
                    512,
                    &mut editor.focus_name,
                    &mut editor.feedback,
                );
                submit |= field_input(
                    ui,
                    "描述（可选）",
                    &mut editor.description,
                    "",
                    120,
                    &mut editor.focus_name,
                    &mut editor.feedback,
                );
                submit |= field_input(
                    ui,
                    "匹配关键词（可选）",
                    &mut editor.keywords,
                    "空格或逗号分隔，例如 gh 代码",
                    200,
                    &mut editor.focus_name,
                    &mut editor.feedback,
                );

                let group_options: Vec<(u32, String)> = book
                    .sorted_groups()
                    .iter()
                    .map(|group| (group.id, group.name.clone()))
                    .collect();
                ui.row().w_fill().gap(10.0).children(|ui| {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        ui.text("分组").text_size(11.5).text_color(TEXT_TERTIARY);
                        if ui
                            .select(&mut editor.group_id, &group_options)
                            .w_fill()
                            .changed()
                        {
                            editor.feedback = None;
                            let valid = book
                                .category(editor.category_id)
                                .is_some_and(|category| category.group_id == editor.group_id);
                            if !valid {
                                editor.category_id = book
                                    .fallback_category(editor.group_id)
                                    .unwrap_or(editor.category_id);
                            }
                        }
                    });
                    let category_options: Vec<(u32, String)> = book
                        .categories_for_group(editor.group_id)
                        .iter()
                        .map(|category| (category.id, category.name.clone()))
                        .collect();
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        ui.text("分类").text_size(11.5).text_color(TEXT_TERTIARY);
                        if ui
                            .select(&mut editor.category_id, &category_options)
                            .w_fill()
                            .changed()
                        {
                            editor.feedback = None;
                        }
                    });
                });

                if let Some(feedback) = &editor.feedback {
                    ui.text(feedback)
                        .text_size(12.0)
                        .text_color(DANGER_TEXT)
                        .w_fill();
                }

                ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                    let label = if editing { "保存修改" } else { "添加网址" };
                    let icon = if editing {
                        IconName::Save
                    } else {
                        IconName::Plus
                    };
                    if ui.button(label).primary().icon(icon).clicked() {
                        submit = true;
                    }
                    if ui.button("取消").ghost().clicked() {
                        action = FormAction::Cancel;
                    }
                    ui.spacer();
                    ui.text("Enter 保存 · Esc 关闭")
                        .text_size(11.0)
                        .text_color(PLACEHOLDER);
                });

                if submit {
                    action = FormAction::Submit;
                }
            });
        });

        if ui.dialog_dismissed(DIALOG_EDITOR) {
            self.editor = None;
            return;
        }
        match action {
            FormAction::Submit => self.submit_editor(ui),
            FormAction::Cancel => {
                ui.close_dialog(DIALOG_EDITOR);
                self.editor = None;
            }
            FormAction::None => {}
        }
    }

    fn trash_dialog(&mut self, ui: &mut Ui<'_>) {
        let trash: Vec<(u32, String, String, i64)> = self
            .book
            .trash_cards()
            .iter()
            .map(|card| {
                (
                    card.id,
                    card.name.clone(),
                    links::display_url(&card.url),
                    card.deleted_at.unwrap_or(0),
                )
            })
            .collect();
        let now = now_unix();
        let mut restore: Option<u32> = None;
        let mut clear_clicked = false;
        let mut close_clicked = false;

        ui.dialog(DIALOG_TRASH)
            .title(format!("回收站 · {} 张卡片", trash.len()))
            .children(|ui| {
                ui.column().w_fill().gap(10.0).children(|ui| {
                    if trash.is_empty() {
                        ui.column()
                            .w_fill()
                            .items_center()
                            .py(26.0)
                            .gap(8.0)
                            .children(|ui| {
                                ui.icon(IconName::Trash).size(26.0).text_color(PLACEHOLDER);
                                ui.text("回收站是空的")
                                    .text_size(14.0)
                                    .font_medium()
                                    .text_color(TEXT_SECONDARY);
                                ui.text("删除的卡片会先放到这里，可随时恢复")
                                    .text_size(12.0)
                                    .text_color(TEXT_TERTIARY);
                            });
                    } else {
                        let list_height = (trash.len() as f32 * 48.0).min(288.0);
                        ui.column().w_fill().h(list_height).children(|ui| {
                            ui.list(trash.len())
                                .row_height(48.0)
                                .fill()
                                .scroll_smooth()
                                .scrollbar(Scrollbar::Auto)
                                .show(|ui, row| {
                                    let Some((id, name, url, deleted_at)) = trash.get(row).cloned()
                                    else {
                                        return;
                                    };
                                    ui.row()
                                        .w_fill()
                                        .h(48.0)
                                        .px(8.0)
                                        .gap(10.0)
                                        .items_center()
                                        .rounded(10.0)
                                        .hover(|style| style.bg(ROW_HOVER))
                                        .children(|ui| {
                                            icon_tile(ui, &name, None, 32.0, 9.0, 12.5);
                                            ui.column().gap(1.0).w_fill().children(|ui| {
                                                ui.text(&name)
                                                    .text_size(13.5)
                                                    .font_medium()
                                                    .text_color(TEXT_PRIMARY)
                                                    .truncate()
                                                    .w_fill();
                                                ui.text(format!(
                                                    "{url} · {}",
                                                    relative_time(now, deleted_at)
                                                ))
                                                .text_size(11.5)
                                                .text_color(TEXT_TERTIARY)
                                                .truncate()
                                                .w_fill();
                                            });
                                            if ui
                                                .button("恢复")
                                                .small()
                                                .icon(IconName::Undo)
                                                .clicked()
                                            {
                                                restore = Some(id);
                                            }
                                        });
                                });
                        });
                    }

                    if let Some(feedback) = &self.trash_feedback {
                        ui.text(feedback)
                            .text_size(12.0)
                            .text_color(DANGER_TEXT)
                            .w_fill();
                    }

                    ui.row().w_fill().gap(10.0).items_center().children(|ui| {
                        if !trash.is_empty() {
                            let label = if self.trash_clear_armed {
                                "再次点击确认清空"
                            } else {
                                "清空回收站"
                            };
                            if ui
                                .button(label)
                                .danger()
                                .small()
                                .icon(IconName::Trash)
                                .clicked()
                            {
                                clear_clicked = true;
                            }
                        }
                        ui.spacer();
                        if ui.button("关闭").ghost().small().clicked() {
                            close_clicked = true;
                        }
                    });
                });
            });

        if ui.dialog_dismissed(DIALOG_TRASH) {
            self.trash_feedback = None;
            self.trash_clear_armed = false;
            return;
        }
        if let Some(id) = restore {
            match self.book.restore_card(id) {
                Ok(()) => {
                    let name = self
                        .book
                        .card(id)
                        .map(|card| card.name.clone())
                        .unwrap_or_default();
                    self.trash_feedback = None;
                    self.trash_clear_armed = false;
                    match self.persist() {
                        Ok(()) => self.toast(ui, format!("已恢复「{name}」"), false),
                        Err(error) => {
                            self.toast(ui, format!("已恢复「{name}」，但保存失败：{error}"), true)
                        }
                    }
                }
                Err(error) => self.trash_feedback = Some(error),
            }
        }
        if clear_clicked {
            if self.trash_clear_armed {
                let removed = self.book.empty_trash();
                self.trash_clear_armed = false;
                self.trash_feedback = None;
                match self.persist() {
                    Ok(()) => {
                        self.toast(ui, format!("已永久删除 {removed} 张卡片"), false)
                    }
                    Err(error) => {
                        self.toast(ui, format!("已清空回收站，但保存失败：{error}"), true)
                    }
                }
            } else {
                self.trash_clear_armed = true;
            }
        }
        if close_clicked {
            ui.close_dialog(DIALOG_TRASH);
            self.trash_feedback = None;
            self.trash_clear_armed = false;
        }
    }

    fn taxonomy_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut tab = self.taxonomy_tab;
        let mut tax_group = self.taxonomy_group;
        let mut feedback = self.taxonomy_feedback.take();
        let mut rename = self.taxonomy_rename.take();
        let mut new_group = std::mem::take(&mut self.taxonomy_new_group);
        let mut new_group_focus = std::mem::take(&mut self.taxonomy_new_group_focus);
        let mut new_category = std::mem::take(&mut self.taxonomy_new_category);
        let mut new_category_focus = std::mem::take(&mut self.taxonomy_new_category_focus);
        let mut action: Option<TaxAction> = None;
        let mut close_clicked = false;
        let book = &self.book;

        if book.group(tax_group).is_none() {
            tax_group = book
                .sorted_groups()
                .first()
                .map(|group| group.id)
                .unwrap_or(INBOX_GROUP_ID);
        }

        ui.dialog(DIALOG_TAXONOMY)
            .title("管理分组与分类")
            .children(|ui| {
                ui.column().w_fill().gap(10.0).children(|ui| {
                    ui.row().gap(6.0).items_center().children(|ui| {
                        for (kind, label) in [(TaxTab::Groups, "分组"), (TaxTab::Categories, "分类")] {
                            let active = tab == kind;
                            let (_, resp) = ui
                                .row()
                                .h(30.0)
                                .px(12.0)
                                .center()
                                .rounded(8.0)
                                .bg(if active { ROW_SELECTED } else { TRANSPARENT })
                                .hover(|style| style.bg(ROW_HOVER))
                                .children_with_response(|ui| {
                                    ui.text(label)
                                        .text_size(13.5)
                                        .font_medium()
                                        .text_color(if active { ACCENT } else { TEXT_SECONDARY });
                                });
                            if resp.hovered() {
                                ui.set_cursor(CursorIcon::Pointer);
                            }
                            if resp.clicked() {
                                tab = kind;
                            }
                        }
                        ui.spacer();
                        if ui.button("完成").ghost().small().clicked() {
                            close_clicked = true;
                        }
                    });

                    match tab {
                        TaxTab::Groups => {
                            let groups: Vec<(u32, String, usize, bool)> = book
                                .sorted_groups()
                                .iter()
                                .map(|group| {
                                    (
                                        group.id,
                                        group.name.clone(),
                                        book.active_card_count_in_group(group.id),
                                        group.id == INBOX_GROUP_ID,
                                    )
                                })
                                .collect();
                            let list_height = (groups.len() as f32 * 46.0).clamp(92.0, 300.0);
                            ui.column().w_fill().h(list_height).children(|ui| {
                                ui.list(groups.len())
                                    .row_height(46.0)
                                    .fill()
                                    .scroll_smooth()
                                    .scrollbar(Scrollbar::Auto)
                                    .show(|ui, row| {
                                        let Some((id, name, count, inbox)) = groups.get(row).cloned()
                                        else {
                                            return;
                                        };
                                        let renaming = rename.as_ref().is_some_and(|state| {
                                            state.kind == TaxKind::Group && state.id == id
                                        });
                                        ui.row()
                                            .w_fill()
                                            .h(46.0)
                                            .px(8.0)
                                            .gap(6.0)
                                            .items_center()
                                            .rounded(10.0)
                                            .hover(|style| style.bg(ROW_HOVER))
                                            .children(|ui| {
                                                if renaming {
                                                    let Some(state) = rename.as_mut() else {
                                                        return;
                                                    };
                                                    let resp = ui
                                                        .text_input(&mut state.text)
                                                        .max_length(24)
                                                        .w_fill()
                                                        .response();
                                                    if std::mem::take(&mut state.focus) {
                                                        ui.focus(&resp);
                                                    }
                                                    if resp.submitted() {
                                                        action = Some(TaxAction::CommitRename);
                                                    }
                                                    if mini_action_plain(ui, IconName::Check, "保存").clicked {
                                                        action = Some(TaxAction::CommitRename);
                                                    }
                                                    if mini_action_plain(ui, IconName::Close, "取消").clicked {
                                                        action = Some(TaxAction::CancelRename);
                                                    }
                                                } else {
                                                    ui.text(&name)
                                                        .text_size(14.0)
                                                        .font_medium()
                                                        .text_color(if inbox {
                                                            TEXT_SECONDARY
                                                        } else {
                                                            TEXT_PRIMARY
                                                        })
                                                        .truncate()
                                                        .w_fill();
                                                    ui.text(format!("{count} 张"))
                                                        .text_size(11.5)
                                                        .text_color(TEXT_TERTIARY);
                                                    if inbox {
                                                        ui.text("默认")
                                                            .text_size(11.0)
                                                            .text_color(PLACEHOLDER);
                                                    } else {
                                                        if mini_action_plain(ui, IconName::ArrowUp, "上移")
                                                            .clicked
                                                        {
                                                            action = Some(TaxAction::MoveGroup(id, -1));
                                                        }
                                                        if mini_action_plain(ui, IconName::ArrowDown, "下移")
                                                            .clicked
                                                        {
                                                            action = Some(TaxAction::MoveGroup(id, 1));
                                                        }
                                                        if mini_action_plain(ui, IconName::Edit, "重命名")
                                                            .clicked
                                                        {
                                                            action =
                                                                Some(TaxAction::StartRenameGroup(id));
                                                        }
                                                        if mini_action_plain(ui, IconName::Trash, "删除分组")
                                                            .clicked
                                                        {
                                                            action = Some(TaxAction::DeleteGroup(id));
                                                        }
                                                    }
                                                }
                                            });
                                    });
                            });
                            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                                let resp = ui
                                    .text_input(&mut new_group)
                                    .placeholder("新分组名称")
                                    .max_length(24)
                                    .w_fill()
                                    .response();
                                if std::mem::take(&mut new_group_focus) {
                                    ui.focus(&resp);
                                }
                                if resp.changed() {
                                    feedback = None;
                                }
                                if resp.submitted() {
                                    action = Some(TaxAction::AddGroup);
                                }
                                if ui
                                    .button("添加分组")
                                    .small()
                                    .icon(IconName::Plus)
                                    .clicked()
                                {
                                    action = Some(TaxAction::AddGroup);
                                }
                            });
                        }
                        TaxTab::Categories => {
                            let group_options: Vec<(u32, String)> = book
                                .sorted_groups()
                                .iter()
                                .map(|group| (group.id, group.name.clone()))
                                .collect();
                            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                                ui.text("所属分组").text_size(12.0).text_color(TEXT_TERTIARY);
                                if ui
                                    .select(&mut tax_group, &group_options)
                                    .w_fill()
                                    .changed()
                                {
                                    feedback = None;
                                    rename = None;
                                }
                            });
                            let categories: Vec<(u32, String, bool, usize)> = book
                                .categories_for_group(tax_group)
                                .iter()
                                .map(|category| {
                                    (
                                        category.id,
                                        category.name.clone(),
                                        category.fallback,
                                        book.active_card_count_in_category(category.id),
                                    )
                                })
                                .collect();
                            let list_height =
                                (categories.len() as f32 * 46.0).clamp(92.0, 300.0);
                            ui.column().w_fill().h(list_height).children(|ui| {
                                ui.list(categories.len())
                                    .row_height(46.0)
                                    .fill()
                                    .scroll_smooth()
                                    .scrollbar(Scrollbar::Auto)
                                    .show(|ui, row| {
                                        let Some((id, name, fallback, count)) =
                                            categories.get(row).cloned()
                                        else {
                                            return;
                                        };
                                        let renaming = rename.as_ref().is_some_and(|state| {
                                            state.kind == TaxKind::Category && state.id == id
                                        });
                                        ui.row()
                                            .w_fill()
                                            .h(46.0)
                                            .px(8.0)
                                            .gap(6.0)
                                            .items_center()
                                            .rounded(10.0)
                                            .hover(|style| style.bg(ROW_HOVER))
                                            .children(|ui| {
                                                if renaming {
                                                    let Some(state) = rename.as_mut() else {
                                                        return;
                                                    };
                                                    let resp = ui
                                                        .text_input(&mut state.text)
                                                        .max_length(24)
                                                        .w_fill()
                                                        .response();
                                                    if std::mem::take(&mut state.focus) {
                                                        ui.focus(&resp);
                                                    }
                                                    if resp.submitted() {
                                                        action = Some(TaxAction::CommitRename);
                                                    }
                                                    if mini_action_plain(ui, IconName::Check, "保存").clicked {
                                                        action = Some(TaxAction::CommitRename);
                                                    }
                                                    if mini_action_plain(ui, IconName::Close, "取消").clicked {
                                                        action = Some(TaxAction::CancelRename);
                                                    }
                                                } else {
                                                    ui.text(&name)
                                                        .text_size(14.0)
                                                        .font_medium()
                                                        .text_color(if fallback {
                                                            TEXT_SECONDARY
                                                        } else {
                                                            TEXT_PRIMARY
                                                        })
                                                        .truncate()
                                                        .w_fill();
                                                    ui.text(format!("{count} 张"))
                                                        .text_size(11.5)
                                                        .text_color(TEXT_TERTIARY);
                                                    if fallback {
                                                        ui.text("默认")
                                                            .text_size(11.0)
                                                            .text_color(PLACEHOLDER);
                                                    } else {
                                                        if mini_action_plain(ui, IconName::ArrowUp, "上移")
                                                            .clicked
                                                        {
                                                            action = Some(TaxAction::MoveCategory(
                                                                id, -1,
                                                            ));
                                                        }
                                                        if mini_action_plain(ui, IconName::ArrowDown, "下移")
                                                            .clicked
                                                        {
                                                            action = Some(TaxAction::MoveCategory(
                                                                id, 1,
                                                            ));
                                                        }
                                                        if mini_action_plain(ui, IconName::Edit, "重命名")
                                                            .clicked
                                                        {
                                                            action = Some(
                                                                TaxAction::StartRenameCategory(id),
                                                            );
                                                        }
                                                        if mini_action_plain(ui, IconName::Trash, "删除分类")
                                                            .clicked
                                                        {
                                                            action =
                                                                Some(TaxAction::DeleteCategory(id));
                                                        }
                                                    }
                                                }
                                            });
                                    });
                            });
                            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                                let resp = ui
                                    .text_input(&mut new_category)
                                    .placeholder("新分类名称")
                                    .max_length(24)
                                    .w_fill()
                                    .response();
                                if std::mem::take(&mut new_category_focus) {
                                    ui.focus(&resp);
                                }
                                if resp.changed() {
                                    feedback = None;
                                }
                                if resp.submitted() {
                                    action = Some(TaxAction::AddCategory);
                                }
                                if ui
                                    .button("添加分类")
                                    .small()
                                    .icon(IconName::Plus)
                                    .clicked()
                                {
                                    action = Some(TaxAction::AddCategory);
                                }
                            });
                        }
                    }

                    if let Some(message) = &feedback {
                        ui.text(message)
                            .text_size(12.0)
                            .text_color(DANGER_TEXT)
                            .w_fill();
                    }
                    ui.text("空分组与空分类可删除；有卡片时请先移走或删除卡片")
                        .text_size(11.0)
                        .text_color(PLACEHOLDER)
                        .w_fill();
                });
            });

        // Write UI-local drafts back before acting so early returns never drop input.
        self.taxonomy_tab = tab;
        self.taxonomy_group = tax_group;
        self.taxonomy_new_group = new_group;
        self.taxonomy_new_category = new_category;
        self.taxonomy_new_group_focus = new_group_focus;
        self.taxonomy_new_category_focus = new_category_focus;
        self.taxonomy_rename = rename;

        if ui.dialog_dismissed(DIALOG_TAXONOMY) {
            self.taxonomy_feedback = None;
            self.taxonomy_rename = None;
            return;
        }
        if close_clicked {
            ui.close_dialog(DIALOG_TAXONOMY);
            self.taxonomy_feedback = None;
            self.taxonomy_rename = None;
            return;
        }
        if let Some(action) = action {
            self.handle_tax_action(ui, action);
        } else if feedback != self.taxonomy_feedback {
            self.taxonomy_feedback = feedback;
        }
    }

    fn handle_tax_action(&mut self, ui: &mut Ui<'_>, action: TaxAction) {
        let mut message: Option<(String, bool)> = None;
        let is_commit_rename = matches!(action, TaxAction::CommitRename);
        let mutated = !matches!(
            action,
            TaxAction::StartRenameGroup(_)
                | TaxAction::StartRenameCategory(_)
                | TaxAction::CancelRename
        );
        match action {
            TaxAction::StartRenameGroup(id) => {
                if let Some(group) = self.book.group(id) {
                    self.taxonomy_rename = Some(TaxonomyRename {
                        kind: TaxKind::Group,
                        id,
                        text: group.name.clone(),
                        focus: true,
                    });
                }
            }
            TaxAction::StartRenameCategory(id) => {
                if let Some(category) = self.book.category(id) {
                    self.taxonomy_rename = Some(TaxonomyRename {
                        kind: TaxKind::Category,
                        id,
                        text: category.name.clone(),
                        focus: true,
                    });
                }
            }
            TaxAction::CommitRename => {
                let Some(state) = self.taxonomy_rename.as_ref() else {
                    return;
                };
                let result = match state.kind {
                    TaxKind::Group => self.book.rename_group(state.id, &state.text),
                    TaxKind::Category => self.book.rename_category(state.id, &state.text),
                };
                match result {
                    Ok(()) => {
                        let label = self
                            .taxonomy_rename
                            .take()
                            .map(|state| state.text.trim().to_owned())
                            .unwrap_or_default();
                        self.taxonomy_feedback = None;
                        message = Some((format!("已重命名为「{label}」"), false));
                    }
                    Err(error) => self.taxonomy_feedback = Some(error),
                }
            }
            TaxAction::CancelRename => {
                self.taxonomy_rename = None;
                self.taxonomy_feedback = None;
            }
            TaxAction::MoveGroup(id, delta) => match self.book.move_group(id, delta) {
                Ok(()) => self.taxonomy_feedback = None,
                Err(error) => self.taxonomy_feedback = Some(error),
            },
            TaxAction::DeleteGroup(id) => match self.book.delete_group(id) {
                Ok(()) => {
                    if self.taxonomy_group == id {
                        self.taxonomy_group = INBOX_GROUP_ID;
                    }
                    self.validate_view();
                    self.taxonomy_feedback = None;
                    message = Some(("已删除分组".to_owned(), false));
                }
                Err(error) => self.taxonomy_feedback = Some(error),
            },
            TaxAction::AddGroup => {
                let name = self.taxonomy_new_group.trim().to_owned();
                match self.book.add_group(&name) {
                    Ok(id) => {
                        let label = self.book.group_name(id).to_owned();
                        self.taxonomy_new_group.clear();
                        self.taxonomy_new_group_focus = true;
                        self.taxonomy_feedback = None;
                        message = Some((format!("已创建分组「{label}」"), false));
                    }
                    Err(error) => {
                        self.taxonomy_feedback = Some(error);
                        self.taxonomy_new_group_focus = true;
                    }
                }
            }
            TaxAction::MoveCategory(id, delta) => {
                let group = self.taxonomy_group;
                match self.book.move_category(id, delta) {
                    Ok(()) => {
                        self.taxonomy_group = group;
                        self.taxonomy_feedback = None;
                    }
                    Err(error) => self.taxonomy_feedback = Some(error),
                }
            }
            TaxAction::DeleteCategory(id) => match self.book.delete_category(id) {
                Ok(()) => {
                    self.validate_view();
                    self.taxonomy_feedback = None;
                    message = Some(("已删除分类".to_owned(), false));
                }
                Err(error) => self.taxonomy_feedback = Some(error),
            },
            TaxAction::AddCategory => {
                let group = self.taxonomy_group;
                let name = self.taxonomy_new_category.trim().to_owned();
                match self.book.add_category(group, &name) {
                    Ok(id) => {
                        let label = self.book.category_name(id).to_owned();
                        self.taxonomy_new_category.clear();
                        self.taxonomy_new_category_focus = true;
                        self.taxonomy_feedback = None;
                        message = Some((format!("已添加分类「{label}」"), false));
                    }
                    Err(error) => {
                        self.taxonomy_feedback = Some(error);
                        self.taxonomy_new_category_focus = true;
                    }
                }
            }
        }

        // Persist after real mutations; a rename only persists when it succeeded.
        if mutated && (!is_commit_rename || self.taxonomy_feedback.is_none()) {
            match self.persist() {
                Ok(()) => {
                    if let Some((text, _)) = message.take() {
                        self.toast(ui, text, false);
                    }
                }
                Err(error) => {
                    let text = format!("保存失败：{error}");
                    self.taxonomy_feedback = Some(text.clone());
                    self.toast(ui, text, true);
                }
            }
        }
    }

    fn new_group_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.group_new_open {
            return;
        }
        let mut create = false;
        let mut cancel = false;
        ui.dialog(DIALOG_NEW_GROUP).title("新建分组").children(|ui| {
            ui.column().w_fill().gap(10.0).children(|ui| {
                ui.text("分组名称").text_size(11.5).text_color(TEXT_TERTIARY);
                let resp = ui
                    .text_input(&mut self.group_new_name)
                    .placeholder("例如 设计灵感")
                    .max_length(24)
                    .w_fill()
                    .response();
                if std::mem::take(&mut self.group_new_focus) {
                    ui.focus(&resp);
                }
                if resp.changed() {
                    self.group_new_error = None;
                }
                if resp.submitted() {
                    create = true;
                }
                if let Some(error) = &self.group_new_error {
                    ui.text(error).text_size(12.0).text_color(DANGER_TEXT).w_fill();
                }
                ui.row().w_fill().gap(10.0).children(|ui| {
                    if ui
                        .button("创建分组")
                        .primary()
                        .icon(IconName::Plus)
                        .clicked()
                    {
                        create = true;
                    }
                    if ui.button("取消").ghost().clicked() {
                        cancel = true;
                    }
                });
            });
        });

        if ui.dialog_dismissed(DIALOG_NEW_GROUP) {
            self.group_new_open = false;
            return;
        }
        if cancel {
            ui.close_dialog(DIALOG_NEW_GROUP);
            self.group_new_open = false;
            return;
        }
        if create {
            let name = self.group_new_name.trim().to_owned();
            match self.book.add_group(&name) {
                Ok(group_id) => {
                    let label = self.book.group_name(group_id).to_owned();
                    self.active_group = group_id;
                    self.active_category = self
                        .book
                        .fallback_category(group_id)
                        .unwrap_or(INBOX_CATEGORY_ID);
                    self.search.clear();
                    self.hovered_card = None;
                    ui.close_dialog(DIALOG_NEW_GROUP);
                    self.group_new_open = false;
                    match self.persist() {
                        Ok(()) => self.toast(ui, format!("已创建分组「{label}」"), false),
                        Err(error) => {
                            self.toast(ui, format!("已创建分组，但保存失败：{error}"), true)
                        }
                    }
                }
                Err(error) => self.group_new_error = Some(error),
            }
        }
    }
}

// ----------------------------------------------------------------------------------------
// Widgets and helpers
// ----------------------------------------------------------------------------------------

fn field_input(
    ui: &mut Ui<'_>,
    label: &str,
    value: &mut String,
    placeholder: &str,
    max_length: usize,
    focus: &mut bool,
    feedback: &mut Option<String>,
) -> bool {
    let mut submitted = false;
    ui.column().w_fill().gap(4.0).children(|ui| {
        ui.text(label).text_size(11.5).text_color(TEXT_TERTIARY);
        let resp = ui
            .text_input(value)
            .placeholder(placeholder)
            .max_length(max_length)
            .w_fill()
            .response();
        if std::mem::take(focus) {
            ui.focus(&resp);
        }
        if resp.changed() {
            *feedback = None;
        }
        if resp.submitted() {
            submitted = true;
        }
    });
    submitted
}

struct MiniAction {
    clicked: bool,
}

fn mini_action(ui: &mut Ui<'_>, icon: IconName, tip: &'static str) -> MiniAction {
    let (_, resp) = ui
        .row()
        .size(24.0, 24.0)
        .center()
        .rounded(7.0)
        .bg(CARD_ACTION_BG)
        .border(1, HAIRLINE)
        .hover(|style| style.bg(Color::hex(0x000000).alpha(0.65)))
        .children_with_response(|ui| {
            ui.icon(icon).size(13.0).text_color(TEXT_SECONDARY);
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
        ui.tooltip(&resp, tip);
    }
    MiniAction {
        clicked: resp.clicked(),
    }
}

fn mini_action_plain(ui: &mut Ui<'_>, icon: IconName, tip: &'static str) -> MiniAction {
    let (_, resp) = ui
        .row()
        .size(24.0, 24.0)
        .center()
        .rounded(7.0)
        .hover(|style| style.bg(ROW_HOVER))
        .children_with_response(|ui| {
            ui.icon(icon).size(14.0).text_color(TEXT_TERTIARY);
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
        ui.tooltip(&resp, tip);
    }
    MiniAction {
        clicked: resp.clicked(),
    }
}

fn read_dialog_outcome(ui: &Ui<'_>, key: &str) -> Option<PickedOutcome> {
    match ui.file_dialog_outcome(key)? {
        FileDialogOutcome::Chosen(paths) => Some(match paths.first() {
            Some(path) => PickedOutcome::Chosen(path.clone()),
            None => PickedOutcome::Cancelled,
        }),
        FileDialogOutcome::Cancelled => Some(PickedOutcome::Cancelled),
        FileDialogOutcome::Unavailable => Some(PickedOutcome::Unavailable),
        _ => None,
    }
}

fn mode_option(
    ui: &mut Ui<'_>,
    current: &mut ImportMode,
    value: ImportMode,
    title: &str,
    description: &str,
) -> bool {
    let selected = *current == value;
    let (_, resp) = ui
        .row()
        .w_fill()
        .gap(10.0)
        .p(10.0)
        .items_center()
        .rounded(10.0)
        .bg(if selected {
            ACCENT.alpha(0.12)
        } else {
            CARD_BG
        })
        .border(
            1,
            if selected {
                ACCENT.alpha(0.55)
            } else {
                CARD_BORDER
            },
        )
        .hover(move |style| {
            style.bg(if selected {
                ACCENT.alpha(0.16)
            } else {
                CARD_BG_HOVER
            })
        })
        .children_with_response(|ui| {
            ui.row()
                .size(16, 16)
                .center()
                .rounded(8.0)
                .border(
                    1,
                    if selected {
                        ACCENT
                    } else {
                        Color::hex(0xFFFFFF).alpha(0.28)
                    },
                )
                .children(|ui| {
                    if selected {
                        ui.row().size(8, 8).rounded(4.0).bg(ACCENT);
                    }
                });
            ui.column().gap(2.0).w_fill().children(|ui| {
                ui.text(title)
                    .text_size(13.0)
                    .font_medium()
                    .text_color(if selected { TEXT_PRIMARY } else { TEXT_SECONDARY });
                ui.text(description)
                    .text_size(11.5)
                    .text_color(TEXT_TERTIARY)
                    .w_fill();
            });
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if resp.clicked() && !selected {
        *current = value;
        return true;
    }
    false
}

fn ignored_summary(stats: &exchange::ImportStats) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if stats.ignored_sensitive {
        parts.push("WebDAV 凭据".to_owned());
    }
    if stats.ignored_notes > 0 {
        parts.push(format!("{} 篇笔记", stats.ignored_notes));
    }
    if stats.ignored_other > 0 {
        parts.push(format!("{} 项其他数据（设置 / 忽略列表等）", stats.ignored_other));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("已忽略无关内容：{}", parts.join("、")))
    }
}

/// Two-letter monogram in the style of the reference tiles: "Flexbox Froggy" → "Fl".
pub(crate) fn monogram_label(name: &str) -> String {
    let chars: Vec<char> = name
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .take(2)
        .collect();
    match chars.as_slice() {
        [] => "?".to_owned(),
        [first] => first.to_uppercase().collect(),
        [first, second] => {
            let mut label = String::new();
            label.extend(first.to_uppercase());
            label.extend(second.to_lowercase());
            label
        }
        _ => unreachable!("the monogram takes at most two characters"),
    }
}

fn icon_tile(
    ui: &mut Ui<'_>,
    name: &str,
    icon: Option<&Bitmap>,
    size: f32,
    radius: f32,
    font_size: f32,
) {
    if let Some(bitmap) = icon {
        ui.image(bitmap).size(size, size).alt(name);
        return;
    }
    let (from, to) = theme::monogram_gradient(name);
    ui.row()
        .size(size, size)
        .center()
        .rounded(radius)
        .bg_gradient(Gradient::linear(135.0, from, to))
        .children(|ui| {
            ui.text(monogram_label(name))
                .text_size(font_size)
                .font_semibold()
                .text_color(Color::hex(0xFFFFFF));
        });
}

fn card_tile(
    ui: &mut Ui<'_>,
    card: &CardView,
    show_actions: bool,
    searching: bool,
    hovered_now: &mut Option<u32>,
    edit_out: &mut Option<u32>,
    delete_out: &mut Option<u32>,
    open_out: &mut Option<u32>,
) {
    let ((edit, delete, open_now), stack_resp) = ui
        .stack()
        .size(LINKS_CARD_W, LINKS_CARD_H)
        .children_with_response(|ui| {
            let (_, body) = ui
                .row()
                .size(LINKS_CARD_W, LINKS_CARD_H)
                .px(14.0)
                .gap(12.0)
                .items_center()
                .rounded(LINKS_CARD_RADIUS)
                .bg(CARD_BG)
                .border(1, CARD_BORDER)
                .hover(|style| style.bg(CARD_BG_HOVER).border(1, CARD_BORDER_HOVER))
                .children_with_response(|ui| {
                    icon_tile(ui, &card.name, card.icon.as_ref(), 44.0, 12.0, 16.0);
                    ui.column().gap(2.0).w_fill().children(|ui| {
                        ui.text(&card.name)
                            .text_size(15.0)
                            .font_medium()
                            .text_color(TEXT_PRIMARY)
                            .truncate()
                            .w_fill();
                        ui.text(&card.subtitle)
                            .text_size(12.0)
                            .text_color(TEXT_TERTIARY)
                            .truncate()
                            .w_fill();
                        if searching && !card.location.is_empty() {
                            ui.text(&card.location)
                                .text_size(11.0)
                                .text_color(ACCENT)
                                .truncate()
                                .w_fill();
                        }
                    });
                });
            let mut edit = false;
            let mut delete = false;
            if show_actions {
                let _ = ui
                    .container(
                        Style::row()
                            .self_start()
                            .justify_self_end()
                            .p(6.0)
                            .gap(2.0),
                    )
                    .children(|ui| {
                        edit = mini_action(ui, IconName::Edit, "编辑卡片").clicked;
                        delete = mini_action(ui, IconName::Trash, "移入回收站").clicked;
                    });
            }
            if body.hovered() && !show_actions {
                ui.set_cursor(CursorIcon::Pointer);
            }
            (edit, delete, body.clicked() && !edit && !delete)
        });
    if stack_resp.hovered() {
        *hovered_now = Some(card.id);
        if !show_actions {
            ui.set_cursor(CursorIcon::Pointer);
        }
    }
    if edit {
        *edit_out = Some(card.id);
    }
    if delete {
        *delete_out = Some(card.id);
    }
    if open_now {
        *open_out = Some(card.id);
    }
}

fn add_tile(ui: &mut Ui<'_>) -> bool {
    let (_, resp) = ui
        .row()
        .size(LINKS_CARD_W, LINKS_CARD_H)
        .center()
        .gap(8.0)
        .rounded(LINKS_CARD_RADIUS)
        .bg(Color::hex(0xFFFFFF).alpha(0.02))
        .border(1, Color::hex(0xFFFFFF).alpha(0.10))
        .hover(|style| style.bg(CARD_BG_HOVER).border(1, ACCENT.alpha(0.5)))
        .children_with_response(|ui| {
            ui.icon(IconName::Plus).size(18.0).text_color(TEXT_TERTIARY);
            ui.text("添加网址")
                .text_size(13.0)
                .text_color(TEXT_TERTIARY);
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
        ui.tooltip(&resp, "添加网址卡片");
    }
    resp.clicked()
}

fn empty_search(ui: &mut Ui<'_>) {
    ui.column()
        .fill()
        .items_center()
        .justify_center()
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .size(52, 52)
                .center()
                .rounded(16)
                .bg(Color::hex(0xFFFFFF).alpha(0.045))
                .children(|ui| {
                    ui.icon(IconName::Search).size(22.0).text_color(TEXT_TERTIARY);
                });
            ui.text("没有找到匹配的卡片")
                .text_size(15.0)
                .font_medium()
                .text_color(TEXT_PRIMARY);
            ui.text("试试名称、关键词、域名或描述里的其他词")
                .text_size(12.5)
                .text_color(TEXT_TERTIARY);
        });
}

fn relative_time(now: i64, then: i64) -> String {
    let diff = (now - then).max(0);
    if diff < 60 {
        "刚刚".to_owned()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86_400 {
        format!("{} 小时前", diff / 3600)
    } else if diff < 86_400 * 30 {
        format!("{} 天前", diff / 86_400)
    } else {
        format!("{} 个月前", (diff / (86_400 * 30)).max(1))
    }
}
