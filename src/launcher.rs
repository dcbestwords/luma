//! Resident launcher state, CPUI view and background coordination.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use cpui::{
    Align, App, AppControl, Appearance, Bitmap, Color, CursorIcon, Gradient, IconName, Key,
    KeyCode, Mods, Options, Scrollbar, Shortcut, Style, Ui, Waker, Window,
};
use cpui_desktop::{
    Event as ShortcutEvent, GlobalShortcuts, SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu,
};

use crate::apps::{self, AppEntry, AppInfo, EntryKind, LoadedIcon};
use crate::autostart;
use crate::config::{self, Config, HotkeySetting, RescanInterval, SearchEngine};
use crate::files;
use crate::links;
use crate::links_panel::{LinksPanel, monogram_label};
use crate::profile::{self, FrameKind, Sec};
use crate::theme::{
    self, ACCENT, BODY_PAD_Y, DANGER_TEXT, FALLBACK_TILE_BG, FALLBACK_TILE_BORDER, FOOTER_H,
    HAIRLINE, HEADER_H, HINT_TEXT, KEYCAP_BG, KEYCAP_BORDER, KEYCAP_TEXT, LINKS_WINDOW_H,
    LINKS_WINDOW_W, PINNED_CAPTION_H, PINNED_GRID_COLS, PINNED_GRID_GAP, PINNED_GRID_WIDTH, PINNED_ICON_INSET, PINNED_TILE_H,
    PINNED_TILE_ICON, PLACEHOLDER, ROW_H, ROW_HOVER, ROW_ICON, ROW_SELECTED, ROW_SELECTED_HOVER,
    SHADOW_MARGIN, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY, VISIBLE_ROWS, WINDOW_H, WINDOW_W,
};
use crate::settings;
use crate::usage::{self, PINNED_LIMIT, PinOutcome, UsageBook};

/// Namespaced identifier shared by single-instance, tray and global shortcuts.
pub const APP_ID: &str = "com.luma.launcher";
pub const APP_NAME: &str = "Luma 启动器";
/// Description shown by the system for the global summon shortcut.
const HOTKEY_DESCRIPTION: &str = "打开 Luma 启动器";

const ICON_BATCH: usize = 8;
/// Upper bound of resident application icons (64 × 64 RGBA, 16 KB each = ~1 MB). Only rows that
/// are actually painted request their icon; icons outside the current viewport are evicted least
/// recently seen first once this limit is exceeded.
const ICON_CACHE_LIMIT: usize = 64;
/// Rows the Files screen asks Everything for. The IPC round trip carries this many items in one
/// reply; more would only add parsing cost without being visible.
const FILES_LIMIT: usize = 40;
/// How long the Files query waits for Everything before giving up: an order of magnitude above
/// the measured round trip, so a slow moment does not show up as an empty list.
const FILES_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);
/// Recently opened files listed on the Files screen before a query is typed.
const FILES_RECENT: usize = 3;
/// Quiet window that ends a typing burst before the `luma-everything` thread queries.
const FILES_COALESCE: std::time::Duration = std::time::Duration::from_millis(60);
/// How long the worker keeps retrying while Everything is not running yet.
const FILES_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// Usage keys of opened files are `file:<path>`; the prefix is also how they are found again.
const FILE_PREFIX: &str = "file:";
/// Opened files remembered for the recent list before the oldest are dropped.
const FILE_USAGE_LIMIT: usize = 200;
/// Logical pixels of vertical wheel travel that move the search selection by one row: one
/// default mouse-wheel notch (three text lines of the launcher theme). Trackpad deltas
/// accumulate to the same distance.
const WHEEL_ROW_STEP: f32 = 69.0;
/// Auto-hide is suppressed for this long after showing, so a slow focus hand-off cannot hide the
/// window immediately after it appears.
const AUTO_HIDE_GRACE: Duration = Duration::from_millis(900);

/// The registered global summon shortcut and its display label.
#[derive(Debug, Clone)]
struct ActiveHotkey {
    shortcut: Shortcut,
    label: String,
}

/// Default summon shortcuts, tried in order until one can be registered.
fn default_hotkey_specs() -> [&'static str; 3] {
    [
        "alt-space",
        "ctrl-alt-space",
        if cfg!(target_os = "macos") {
            "mod-shift-space"
        } else {
            "ctrl-shift-space"
        },
    ]
}

/// Registers the first available default shortcut.
fn register_first_default(shortcuts: &GlobalShortcuts) -> Option<ActiveHotkey> {
    for spec in default_hotkey_specs() {
        let Some(shortcut) = Shortcut::parse(spec) else {
            continue;
        };
        if shortcuts.register(shortcut, HOTKEY_DESCRIPTION).is_ok() {
            return Some(ActiveHotkey {
                shortcut,
                label: config::shortcut_label(&shortcut),
            });
        }
    }
    None
}

/// Whether the main window shows the search view, the whole-disk Files screen or the embedded
/// settings center. The Files screen deliberately shares nothing with the search pipeline: it has
/// its own query text, its own result list and its own worker, so app/link ranking stays untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Search,
    Files,
    Settings,
}

/// Where the Files screen's current query stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilesStatus {
    /// No query typed yet; the screen shows the how-to hints and recent files.
    Idle,
    /// A request is out at the worker.
    Waiting,
    /// The list reflects the latest answered query.
    Ready,
    /// Everything is not running (or refused the query).
    Unavailable,
}

/// Sections of the embedded settings center.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    General,
    Entries,
    Data,
    About,
}

impl SettingsSection {
    const ALL: [SettingsSection; 4] = [
        SettingsSection::General,
        SettingsSection::Entries,
        SettingsSection::Data,
        SettingsSection::About,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsSection::General => "通用",
            SettingsSection::Entries => "条目管理",
            SettingsSection::Data => "数据",
            SettingsSection::About => "关于",
        }
    }

    fn icon(self) -> IconName {
        match self {
            SettingsSection::General => IconName::Keyboard,
            SettingsSection::Entries => IconName::List,
            SettingsSection::Data => IconName::Database,
            SettingsSection::About => IconName::Info,
        }
    }
}

/// Category filter of the 条目管理 list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntriesKindFilter {
    All,
    Application,
    Link,
    Setting,
}

impl EntriesKindFilter {
    const ALL: [Self; 4] = [Self::All, Self::Application, Self::Link, Self::Setting];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部分类",
            Self::Application => "应用",
            Self::Link => "网址",
            Self::Setting => "设置",
        }
    }

    fn matches(self, kind: EntryKind) -> bool {
        match self {
            Self::All => true,
            Self::Application => kind == EntryKind::Application,
            Self::Link => kind == EntryKind::Link,
            Self::Setting => kind == EntryKind::Setting,
        }
    }
}

/// Inline alias editor shown in the 条目管理 section.
struct AliasEditor {
    key: String,
    name: String,
    text: String,
    error: Option<String>,
    focus: bool,
}

/// Identifier of the 网址精灵 card panel window.
fn links_window() -> Window {
    Window::named("links")
}

/// Window options of the 网址精灵 card panel. The panel is a normal top-level window (no
/// focus-loss auto-hide) so dialogs and IME composition are not interrupted.
fn links_window_options() -> Options {
    Options::new("网址精灵 — Luma")
        .size(LINKS_WINDOW_W, LINKS_WINDOW_H)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .centered()
        .appearance(Appearance::Dark)
        .theme(theme::theme())
        .icon(theme::app_icon())
}

#[derive(Debug)]
enum ScanState {
    Scanning,
    Ready,
    Failed(String),
}

enum WorkerMessage {
    /// Result of a full scan. The UI replaces its list when it is still building, and merges the
    /// result into the live list when the index was already ready.
    Scanned(Vec<AppInfo>),
    /// Answer to one icon request: every id that was attempted plus the icons that could be
    /// extracted (ids without a matching icon keep their monogram tile).
    Icons {
        ids: Vec<u64>,
        icons: Vec<LoadedIcon>,
    },
    Failed(String),
}

/// What the UI asks the index worker to do. The worker builds the list when it starts, then stays
/// resident and serves both repeat scans and icon extraction.
enum IndexRequest {
    /// Scan `shell:AppsFolder` again and report through [`WorkerMessage::Scanned`].
    Rescan,
    /// Extract icons for `(id, launch target)` pairs, answered through [`WorkerMessage::Icons`].
    Icons(Vec<(u64, String)>),
}

/// Bookkeeping for lazily extracted application icons.
///
/// A painted app row without an icon asks the worker once: the id stays in `pending` until the
/// answer arrives, and ids the shell could not provide land in `unavailable` so the row keeps
/// its monogram tile without asking again. `recent` orders resident icons by last visibility
/// (least recent first) so the cache can drop icons outside the current viewport.
#[derive(Default)]
struct LazyIcons {
    pending: HashSet<u64>,
    unavailable: HashSet<u64>,
    recent: VecDeque<u64>,
}

impl LazyIcons {
    fn reset(&mut self) {
        self.pending.clear();
        self.unavailable.clear();
        self.recent.clear();
    }

    /// True when the app still has to be requested from the worker.
    fn wants(&self, id: u64) -> bool {
        !self.pending.contains(&id) && !self.unavailable.contains(&id)
    }

    fn request(&mut self, id: u64) {
        self.pending.insert(id);
    }

    /// Undoes [`Self::request`] when the request could not be handed to the worker.
    fn unrequest(&mut self, id: u64) {
        self.pending.remove(&id);
    }

    /// Records the worker's answer for `id`; returns true when a bitmap was stored.
    fn finish(&mut self, id: u64, stored: bool) -> bool {
        self.pending.remove(&id);
        if !stored {
            self.unavailable.insert(id);
        }
        stored
    }

    /// Marks a resident icon as visible in the latest frame.
    fn touch(&mut self, id: u64) {
        if let Some(position) = self.recent.iter().position(|&entry| entry == id) {
            self.recent.remove(position);
        }
        self.recent.push_back(id);
    }

    /// Picks resident icons to drop once `resident` exceeds `limit`: least recently visible
    /// first, never one whose id is part of `visible`.
    fn trim(&mut self, resident: usize, limit: usize, visible: &[u64]) -> Vec<u64> {
        let mut evicted = Vec::new();
        let mut resident = resident;
        while resident > limit {
            let Some(position) = self
                .recent
                .iter()
                .position(|id| !visible.contains(id))
            else {
                break;
            };
            let Some(id) = self.recent.remove(position) else {
                break;
            };
            evicted.push(id);
            resident -= 1;
        }
        evicted
    }
}

enum AppEvent {
    Worker {
        generation: u64,
        message: WorkerMessage,
    },
    /// One answered file query from the `luma-everything` thread.
    Files(FilesReply),
    AutoHide,
}

/// Answer to one whole-disk query. `query` echoes what was asked so the UI can drop replies that
/// a newer keystroke has already made obsolete.
struct FilesReply {
    query: String,
    result: Result<files::Search, String>,
}

/// Where a row of the unified launcher list comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowSource {
    /// Index into `Launcher::apps`.
    App(usize),
    /// Stable id of an active card in the 网址精灵 book.
    Link(u32),
    /// Index into [`settings::CATALOG`].
    Setting(usize),
}

/// One entry shown by the main launcher window: a scanned application, an active link card or
/// a built-in Windows Settings page. All three share one row model, so filtering, selection
/// and launching never depend on positional offsets or synthetic ids.
struct LauncherRow {
    source: RowSource,
    name: String,
    launch_target: String,
    keywords: Vec<String>,
    kind: EntryKind,
    /// Hidden entries stay in the row table (so the 条目管理 list can show them again) but are
    /// excluded from the overview, pinned/recent zones and search.
    hidden: bool,
    /// [`Self::stable_key`] materialized once, so usage lookups during ranking never allocate.
    key: String,
    /// Favicon cache key for link rows, resolved from the card URL at rebuild time.
    favicon_key: Option<String>,
    /// Lowercase / initials / lowercase keywords for the shared search ranker.
    search: apps::PreparedText,
}

impl LauncherRow {
    fn new(
        source: RowSource,
        name: String,
        launch_target: String,
        keywords: Vec<String>,
        kind: EntryKind,
    ) -> Self {
        let key = match source {
            RowSource::App(_) => format!("app:{launch_target}"),
            RowSource::Link(id) => format!("link:{id}"),
            RowSource::Setting(_) => format!("setting:{launch_target}"),
        };
        let favicon_key = match source {
            RowSource::Link(_) => Some(links::favicon_key(&launch_target)),
            _ => None,
        };
        let search = apps::PreparedText::new(&name, &keywords);
        Self {
            source,
            name,
            launch_target,
            keywords,
            kind,
            hidden: false,
            key,
            favicon_key,
            search,
        }
    }

    /// Recomputes the derived search forms after `name` or `keywords` changed.
    fn refresh_search(&mut self) {
        self.search = apps::PreparedText::new(&self.name, &self.keywords);
    }

    /// Stable key used by usage history and pins. Unlike the positional row source it survives
    /// rescans and list reordering.
    fn stable_key(&self) -> &str {
        &self.key
    }

    fn tag(&self) -> &'static str {
        match self.kind {
            EntryKind::Application => "应用",
            EntryKind::Link => "网址",
            EntryKind::Setting => "设置",
        }
    }

    fn subtitle(&self) -> Option<String> {
        match (self.kind, self.source) {
            (EntryKind::Application, _) => None,
            (EntryKind::Link, _) => Some(links::display_url(&self.launch_target)),
            (EntryKind::Setting, RowSource::Setting(index)) => {
                settings::CATALOG.get(index).map(|item| item.category.label().to_owned())
            }
            (EntryKind::Setting, _) => None,
        }
    }
}

/// Which zone a row of the current list belongs to. Empty queries show the pinned zone only;
/// typed queries produce a single search zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowZone {
    Pinned,
    Search,
}

/// One visual element of the scrollable list: the pinned section caption or a selectable entry
/// identified by its index in `filtered`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListSlot {
    Caption(&'static str),
    Entry { filtered: usize },
}

/// Result of clicking inside the list area: an ordinary row, the fallback web-search row, or the
/// "search files" candidate that opens the Files screen with the typed query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListActivation {
    Row(usize),
    WebSearch,
    Files,
}

/// The whole application state. CPUI rebuilds the view from this on demand, so there are no
/// widget handles to keep in sync.
pub struct Launcher {
    query: String,
    /// Scanned applications, sorted by name. `AppInfo::id` is a stable identity derived from the
    /// launch target (see [`apps::launch_id`]); `id_index` maps it to the current position.
    apps: Vec<AppEntry>,
    /// Unified rows: scanned applications, active 网址精灵 cards, then the built-in Windows
    /// Settings catalogue. Settings rows stay out of the empty-query view (see
    /// [`Self::rebuild_filtered`]) and only join the list once the user types a query or pins them.
    rows: Vec<LauncherRow>,
    /// `LinksPanel::revision()` the link part of `rows` was built from.
    links_revision: u64,
    /// The 网址精灵 card panel; owns the persisted link book.
    panel: LinksPanel,
    filtered: Vec<usize>,
    /// Zone of each entry in `filtered`, same length and order.
    zones: Vec<RowZone>,
    selected: usize,
    /// Launch history, ranking boosts and pinned entries (persisted in `usage.json`).
    usage: UsageBook,
    /// Transient, non-error status such as the pin limit notice shown in the footer.
    notice: Option<String>,
    scan: ScanState,
    /// Lazy app-icon bookkeeping: requested / failed ids and recency of resident icons.
    icons: LazyIcons,
    /// Sends icon batches and rescan requests to the index worker.
    icon_tx: Option<Sender<IndexRequest>>,
    /// `AppInfo::id` → index into `apps`. Rebuilt whenever the app list changes, so icon bookkeeping
    /// can follow identities while the vector is re-sorted by a rescan.
    id_index: HashMap<u64, usize>,
    /// When the last rescan request was handed to the worker; throttles automatic rescans.
    last_rescan_request: Option<Instant>,
    /// Consecutive failed rescans; drives the exponential backoff before the next attempt.
    rescan_failures: u32,
    /// Transient launch failure shown at the left of the footer.
    error: Option<String>,
    /// Requests keyboard focus for the search field on the next frame.
    focus_input: bool,

    generation: u64,
    events_tx: Sender<AppEvent>,
    events_rx: Receiver<AppEvent>,
    initial_update_done: bool,
    focus_watch_started: bool,
    /// Set once favicon lookups for every active link card were kicked off, so they resolve in
    /// the background before the user opens the panel or scrolls to a link row.
    icons_prefetch_started: bool,
    hwnd: Arc<AtomicIsize>,
    shown_at: Option<Instant>,
    /// Last pointer position seen in the window. Used to tell real mouse movement from a pointer
    /// that merely happens to rest over the list when the launcher opens or the selection moves
    /// with the keyboard.
    last_pointer: Option<(f32, f32)>,
    /// Becomes true once the mouse actually moves after the launcher opens, so a pointer that
    /// is merely resting over the list does not paint a hover highlight on an unrelated row.
    pointer_engaged: bool,
    /// Vertical wheel travel (logical pixels) not yet turned into selection steps.
    wheel_accum: f32,
    /// Whether the pinned grid shows a selection highlight. Opening on the empty query and
    /// clearing a query leave the grid unselected (hover only); arrow keys and the wheel arm it.
    pinned_selection_visible: bool,
    /// Outer window height last requested from CPUI. Starts at the full list height of
    /// [`Self::window_options`]; the compact pinned view shrinks and grows around it.
    requested_window_height: f32,
    /// Vertical offset still owed to keep the window's visual centre stable after a height
    /// change, when the window position was not known yet in the frame that asked for it.
    pending_vertical_shift: f32,

    instance: Option<SingleInstance>,
    shortcuts: Option<GlobalShortcuts>,
    shortcut: Option<ActiveHotkey>,
    tray: Option<Tray>,
    show_on_start: bool,
    /// Which view the main window currently shows.
    screen: Screen,
    settings_section: SettingsSection,
    /// Persisted preferences (`config.json`): hotkey, search engine, aliases and hidden entries.
    config: Config,
    /// True while the hotkey field is waiting for the user to press a new combination.
    recording_hotkey: bool,
    /// The shortcut that was unregistered when recording began; restored on cancel or failure.
    hotkey_released: Option<ActiveHotkey>,
    /// Inline validation / registration error of the hotkey field.
    hotkey_error: Option<String>,
    /// Loaded bound hotkey that could not be registered at startup and fell back to defaults.
    hotkey_fallback_from: Option<String>,
    /// Inline alias editor (only one entry is edited at a time).
    alias_editor: Option<AliasEditor>,
    /// Name filter text of the 条目管理 list.
    entries_filter: String,
    /// Category filter of the 条目管理 list.
    entries_kind: EntriesKindFilter,
    /// Requests keyboard focus for the entries filter on the next frame.
    entries_filter_focus: bool,
    /// Two-step confirmation for clearing usage and pins.
    confirm_clear: bool,
    /// Status line of the settings footer (success/notice), separate from the search view's.
    settings_notice: Option<String>,
    /// Error line of the settings footer.
    settings_error: Option<String>,
    /// Ctrl+, inside the launcher asks for the 网址精灵 window; it is opened from `update` so the
    /// new window can be focused explicitly alongside opening it.
    open_links_requested: bool,
    /// Set when Esc in the 网址精灵 panel asks to step back to the main launcher window.
    return_to_main_requested: bool,
    /// Waker of the event loop, to schedule an `update` right after a frame asks for one.
    waker: Option<Waker>,

    // -- Files screen -------------------------------------------------------------------------
    /// Query text of the Files screen. Kept apart from [`Self::query`] so stepping back to the
    /// search view restores exactly what the user typed there.
    files_query: String,
    /// Latest hits from Everything, already trimmed to [`FILES_LIMIT`].
    files_hits: Vec<files::FileHit>,
    /// How many files Everything matched in total, before the limit.
    files_total: usize,
    /// IPC round trip of the answer currently on screen.
    files_elapsed: Option<std::time::Duration>,
    files_status: FilesStatus,
    /// Why the last query failed, shown in place of the list.
    files_error: Option<String>,
    files_selected: usize,
    /// Scroll accumulator for the Files list, mirrored from the search view's wheel handling.
    files_wheel_accum: f32,
    /// Requests to the `luma-everything` thread; created the first time the screen opens.
    files_tx: Option<Sender<String>>,
    /// The query that is out at the worker, so identical text is not sent twice.
    files_requested: String,
    /// Latest availability probe; drives the candidate row and the settings switch.
    files_ready: bool,
    /// Requests keyboard focus for the Files input on the next frame.
    files_focus: bool,
    /// Per-extension icons keyed by [`apps::launch_id`] of [`files::icon_key`]. `None` means the
    /// shell had nothing for that extension, so the row keeps its letter tile.
    files_icons: std::collections::HashMap<u64, Option<Bitmap>>,
    /// True while the "search files" row above the results holds the keyboard selection. The
    /// candidate row is not part of `filtered`, so this flag is the whole of its selection state.
    candidate_selected: bool,
}

impl Launcher {
    pub fn new(instance: Option<SingleInstance>, show_on_start: bool) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let panel = LinksPanel::new();
        let links_revision = panel.revision();
        let usage = match usage::load() {
            Ok(usage) => usage,
            Err(error) => {
                crate::console::err(&format!("luma: {error}"));
                UsageBook::default()
            }
        };
        let config = match config::load() {
            Ok(config) => config,
            Err(error) => {
                crate::console::err(&format!("luma: {error}"));
                Config::default()
            }
        };
        Self {
            query: String::new(),
            apps: Vec::new(),
            rows: Vec::new(),
            links_revision,
            panel,
            filtered: Vec::new(),
            zones: Vec::new(),
            selected: 0,
            usage,
            notice: None,
            scan: ScanState::Scanning,
            icons: LazyIcons::default(),
            icon_tx: None,
            id_index: HashMap::new(),
            last_rescan_request: None,
            rescan_failures: 0,
            error: None,
            focus_input: false,
            generation: 0,
            events_tx,
            events_rx,
            initial_update_done: false,
            focus_watch_started: false,
            icons_prefetch_started: false,
            hwnd: Arc::new(AtomicIsize::new(0)),
            shown_at: None,
            last_pointer: None,
            pointer_engaged: false,
            wheel_accum: 0.0,
            pinned_selection_visible: false,
            requested_window_height: WINDOW_H,
            pending_vertical_shift: 0.0,
            instance,
            shortcuts: None,
            shortcut: None,
            tray: None,
            show_on_start,
            screen: Screen::Search,
            settings_section: SettingsSection::General,
            config,
            recording_hotkey: false,
            hotkey_released: None,
            hotkey_error: None,
            hotkey_fallback_from: None,
            alias_editor: None,
            entries_filter: String::new(),
            entries_kind: EntriesKindFilter::All,
            entries_filter_focus: false,
            confirm_clear: false,
            settings_notice: None,
            settings_error: None,
            open_links_requested: false,
            return_to_main_requested: false,
            waker: None,
            files_query: String::new(),
            files_hits: Vec::new(),
            files_total: 0,
            files_elapsed: None,
            files_status: FilesStatus::Idle,
            files_error: None,
            files_selected: 0,
            files_wheel_accum: 0.0,
            files_tx: None,
            files_requested: String::new(),
            files_ready: false,
            files_focus: false,
            files_icons: std::collections::HashMap::new(),
            candidate_selected: false,
        }
    }

    fn window_options(&self) -> Options {
        Options::new(APP_NAME)
            .app_id(APP_ID)
            .size(WINDOW_W, WINDOW_H)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .centered()
            .appearance(Appearance::Dark)
            .theme(theme::theme())
            .icon(theme::app_icon())
    }

    /// Outer window height wanted by the current screen and query. The empty-query search view
    /// hugs the pinned grid; a typed query and the settings screen use the full list height.
    fn desired_window_height(&self) -> f32 {
        if self.screen == Screen::Search && self.query.trim().is_empty() {
            if self.empty_query_blank() {
                // No pins to show: only header and footer remain, no body strip between them.
                SHADOW_MARGIN * 2.0 + HEADER_H + 1.0 + 1.0 + FOOTER_H
            } else {
                compact_base_height() + pinned_grid_height(self.filtered.len())
            }
        } else {
            WINDOW_H
        }
    }

    /// Resizes the main window when the wanted height changes and shifts it so its visual
    /// centre stays put (CPUI anchors a resize at the top-left corner). Applied after the frame.
    fn sync_window_height(&mut self, ui: &mut Ui<'_>) {
        let target = self.desired_window_height();
        let mut shift = self.pending_vertical_shift;
        if (target - self.requested_window_height).abs() > 0.5 {
            shift += (self.requested_window_height - target) / 2.0;
            self.requested_window_height = target;
            ui.set_window_size(WINDOW_W, target);
        }
        if shift.abs() > 0.05 {
            if let Some((x, y)) = ui.window_position() {
                ui.set_window_position(x, y + shift);
                shift = 0.0;
            }
        }
        self.pending_vertical_shift = shift;
    }

    /// Rebuilds the unified row list from the scanned applications, the active cards of the
    /// 网址精灵 book and the static Windows Settings catalogue.
    fn rebuild_rows(&mut self) {
        let Self {
            rows,
            apps,
            panel,
            links_revision,
            config,
            ..
        } = self;
        rows.clear();
        let mut push = |mut row: LauncherRow| {
            apply_config_to_row(&mut row, config);
            rows.push(row);
        };
        for (index, app) in apps.iter().enumerate() {
            push(LauncherRow::new(
                RowSource::App(index),
                app.info.name.clone(),
                app.info.launch_target.clone(),
                app.info.keywords.clone(),
                EntryKind::Application,
            ));
        }
        let book = panel.book();
        for card in book
            .cards
            .iter()
            .filter(|card| card.deleted_at.is_none())
        {
            let mut keywords = card.keywords.clone();
            keywords.push("网址".to_owned());
            keywords.push(card.url.clone());
            if let Some(domain) = links::domain_of(&card.url) {
                keywords.push(domain);
            }
            if !card.description.is_empty() {
                keywords.push(card.description.clone());
            }
            push(LauncherRow::new(
                RowSource::Link(card.id),
                card.name.clone(),
                card.url.clone(),
                keywords,
                EntryKind::Link,
            ));
        }
        for (index, item) in settings::CATALOG.iter().enumerate() {
            push(LauncherRow::new(
                RowSource::Setting(index),
                item.name.to_owned(),
                item.uri.to_owned(),
                item.keywords.iter().map(|keyword| (*keyword).to_owned()).collect(),
                EntryKind::Setting,
            ));
        }
        *links_revision = panel.revision();
    }

    /// Picks up mutations made in the 网址精灵 panel (add, edit, move, trash, restore, empty).
    fn sync_links(&mut self) {
        let timer = profile::start(Sec::SyncLinks);
        if self.links_revision != self.panel.revision() {
            self.rebuild_rows();
            self.rebuild_filtered();
            // New or changed cards need their favicons resolved even when the panel is closed.
            self.panel.prefetch_icons();
        }
        profile::stop(Sec::SyncLinks, timer);
    }

    /// Starts favicon lookups for the whole link book once the launcher window is actually being
    /// shown (never for the resident background process, which draws no frames at all).
    fn maybe_prefetch_icons(&mut self) {
        if !self.icons_prefetch_started && self.shown_at.is_some() {
            self.icons_prefetch_started = true;
            self.panel.prefetch_icons();
        }
    }

    /// Opens the 网址精灵 window, resetting its transient state and focusing its search field.
    fn request_links_panel(&mut self) {
        self.sync_links();
        self.panel.request_open();
    }

    /// Opens the 网址精灵 panel and asks for keyboard focus explicitly: opening alone only shows
    /// the window, which from a tray click or a hotkey can stay unfocused behind the active app.
    fn open_links_panel(&mut self, app: &mut AppControl<'_>) {
        app.open_window(links_window(), links_window_options());
        app.focus_window(links_window());
    }

    /// True while the application index is being built. Icons load lazily per painted row and
    /// never keep the header spinner running.
    fn is_loading(&self) -> bool {
        matches!(self.scan, ScanState::Scanning)
    }

    fn prepare_for_open(&mut self) {
        let timer = profile::start(Sec::PrepareForOpen);
        if self.recording_hotkey {
            self.cancel_hotkey_recording();
        }
        self.screen = Screen::Search;
        self.alias_editor = None;
        self.confirm_clear = false;
        self.hotkey_error = None;
        self.settings_notice = None;
        self.settings_error = None;
        self.query.clear();
        self.selected = 0;
        self.candidate_selected = false;
        self.pinned_selection_visible = false;
        // Entering the launcher is also the first moment the Files screen could be used; probing
        // here keeps the candidate row honest without touching the query path later on.
        if self.config.file_search {
            self.refresh_files_ready();
        }
        self.files_query.clear();
        self.files_hits.clear();
        self.files_total = 0;
        self.files_elapsed = None;
        self.files_status = FilesStatus::Idle;
        self.files_error = None;
        self.files_requested.clear();
        self.sync_links();
        self.rebuild_filtered();
        self.error = None;
        self.notice = None;
        self.focus_input = true;
        self.shown_at = Some(Instant::now());
        // The pointer resting over the window when it opens must not steal the initial selection.
        self.last_pointer = None;
        self.pointer_engaged = false;
        self.wheel_accum = 0.0;
        profile::stop(Sec::PrepareForOpen, timer);
    }

    fn rebuild_filtered(&mut self) {
        let timer = profile::start(Sec::RebuildFiltered);
        let (filtered, zones) =
            build_filtered(&self.rows, &self.usage, &self.query, links::now_unix());
        self.filtered = filtered;
        self.zones = zones;
        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len().saturating_sub(1);
        }
        profile::stop(Sec::RebuildFiltered, timer);
    }

    /// Rebuilds the list and keeps the selection on `row_index` when it is still present (a pin
    /// toggle moves the row between zones instead of leaving the selection on a neighbor).
    fn rebuild_filtered_keeping(&mut self, row_index: usize) {
        self.rebuild_filtered();
        if let Some(position) = self.filtered.iter().position(|&index| index == row_index) {
            self.selected = position;
        }
    }

    /// Pins or unpins the selected entry with `Ctrl+D`.
    fn toggle_pin_selected(&mut self) {
        let Some(row_index) = self.selected_row_index() else {
            return;
        };
        let before = self.usage.clone();
        match toggle_row_pin(&mut self.usage, &self.rows, row_index) {
            Some(PinOutcome::LimitReached) => {
                self.notice = Some(format!("最多固定 {PINNED_LIMIT} 项"));
                return;
            }
            Some(PinOutcome::Pinned | PinOutcome::Unpinned) => {}
            None => return,
        }
        if let Err(error) = usage::save(&self.usage) {
            self.usage = before;
            self.notice = Some(format!("无法保存固定项：{error}"));
            return;
        }
        self.notice = None;
        self.rebuild_filtered_keeping(row_index);
    }

    /// Records a successful launch and persists the usage file (best effort).
    fn record_success(&mut self, key: &str) {
        self.usage.record(key, links::now_unix());
        self.error = None;
        self.notice = None;
        if let Err(error) = usage::save(&self.usage) {
            crate::console::err(&format!("luma: {error}"));
        }
    }

    /// Row index of the entry pinned in slot `slot` (0-based), if it still exists.
    fn pinned_row_index(&self, slot: usize) -> Option<usize> {
        let key = self.usage.pinned_keys().get(slot)?;
        self.rows
            .iter()
            .position(|row| !row.hidden && row.stable_key() == *key)
    }

    fn summon(&mut self, app: &mut AppControl<'_>) {
        self.prepare_for_open();
        // Newly installed applications show up without a restart: the worker re-scans in the
        // background once the configured interval has elapsed, and the result is merged in.
        self.maybe_rescan_on_summon(app.waker());
        if app.windows().contains(&Window::MAIN) {
            app.focus_window(Window::MAIN);
        } else {
            let options = self.window_options();
            app.open_window(Window::MAIN, options);
            // Opening only shows the window. When woken from the background (global shortcut or
            // tray) Windows may refuse the activation that comes with showing, leaving the window
            // visible but unfocused until the focus watcher hides it again. An explicit focus
            // request takes the foreground for real, as it does on later summons.
            app.focus_window(Window::MAIN);
        }
    }

    fn toggle(&mut self, app: &mut AppControl<'_>) {
        if app.is_window_visible(Window::MAIN) && self.is_foreground() {
            app.hide_window(Window::MAIN);
            return;
        }
        self.summon(app);
    }

    /// Starts (or restarts) the index worker with a clean state. Used at startup and as a fallback
    /// when the resident worker is unreachable.
    fn begin_scan(&mut self, waker: Waker) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.apps.clear();
        self.id_index.clear();
        self.icons.reset();
        // Saved links remain usable while the system index is being rebuilt.
        self.rebuild_rows();
        self.rebuild_filtered();
        self.selected = 0;
        self.scan = ScanState::Scanning;
        self.error = None;
        self.rescan_failures = 0;
        // Replacing the sender lets the previous index worker (parked on its request channel) exit.
        let (icon_tx, icon_rx) = mpsc::channel();
        self.icon_tx = Some(icon_tx);
        spawn_scan_worker(generation, self.events_tx.clone(), waker, icon_rx);
    }

    /// Asks the resident worker for a fresh scan without touching the current list: the answer is
    /// merged in afterwards, so the window never flashes an empty list and icons stay put.
    fn request_rescan(&mut self, waker: Waker) {
        self.last_rescan_request = Some(Instant::now());
        let sent = self
            .icon_tx
            .as_ref()
            .is_some_and(|tx| tx.send(IndexRequest::Rescan).is_ok());
        if !sent {
            // The worker died (its thread could not be spawned, or it panicked): rebuild it.
            self.begin_scan(waker);
        }
    }

    /// Re-scans at most once per configured interval, backing off after consecutive failures.
    fn maybe_rescan_on_summon(&mut self, waker: Waker) {
        let Some(period) = self.config.rescan_interval.period() else {
            return;
        };
        if !matches!(self.scan, ScanState::Ready) {
            return;
        }
        let wait = rescan_delay(period, self.rescan_failures);
        if self
            .last_rescan_request
            .is_some_and(|last| last.elapsed() < wait)
        {
            return;
        }
        self.request_rescan(waker);
    }

    // ----------------------------------------------------------------------------------------
    // Files screen (whole-disk search through a running Everything)
    // ----------------------------------------------------------------------------------------

    /// Re-probes Everything: one `FindWindowW`, so this is cheap enough to refresh on open and
    /// whenever the settings page is painted.
    fn refresh_files_ready(&mut self) {
        self.files_ready = matches!(files::probe(), files::Availability::Ready);
    }

    /// Opens the Files screen, carrying the search view's query over as the first search.
    fn open_files(&mut self) {
        self.refresh_files_ready();
        self.files_query = self.query.trim().to_owned();
        self.files_hits.clear();
        self.files_total = 0;
        self.files_elapsed = None;
        self.files_selected = 0;
        self.files_wheel_accum = 0.0;
        self.files_error = None;
        self.files_requested.clear();
        self.screen = Screen::Files;
        self.files_focus = true;
        if self.files_query.is_empty() {
            self.files_status = FilesStatus::Idle;
        } else if self.files_ready {
            self.files_status = FilesStatus::Waiting;
            self.request_files();
        } else {
            self.files_status = FilesStatus::Unavailable;
        }
    }

    /// Steps back to the search view, which still holds the query the user typed there.
    fn close_files(&mut self) {
        self.screen = Screen::Search;
        self.focus_input = true;
    }

    /// True while the "search files" row should sit above the search results.
    fn files_candidate(&self) -> bool {
        self.config.file_search && self.files_ready && !self.query.trim().is_empty()
    }

    /// Hands the current Files query to the `luma-everything` thread. The same text is never sent
    /// twice, so a frame that merely repaints does not cost a round trip.
    fn request_files(&mut self) {
        let query = self.files_query.trim().to_owned();
        if query.is_empty() || query == self.files_requested {
            return;
        }
        if self.files_tx.is_none() {
            self.files_tx = spawn_files_worker(self.events_tx.clone(), self.waker.clone());
        }
        let Some(tx) = &self.files_tx else {
            self.files_status = FilesStatus::Unavailable;
            self.files_error = Some("无法启动文件搜索线程".to_owned());
            return;
        };
        self.files_requested = query.clone();
        if tx.send(query).is_err() {
            // The thread is gone; rebuild it on the next keystroke.
            self.files_tx = None;
            self.files_status = FilesStatus::Unavailable;
            self.files_error = Some("文件搜索线程已退出".to_owned());
        }
    }

    fn handle_files_reply(&mut self, reply: FilesReply) {
        // A newer keystroke already asked for something else: the answer would only flicker.
        if reply.query != self.files_requested {
            return;
        }
        match reply.result {
            Ok(search) => {
                self.files_hits = search.hits;
                self.files_total = search.total;
                self.files_elapsed = Some(search.elapsed);
                self.files_status = FilesStatus::Ready;
                self.files_error = None;
                self.files_ready = true;
                if self.files_selected >= self.files_hits.len() {
                    self.files_selected = self.files_hits.len().saturating_sub(1);
                }
                self.request_file_icons();
            }
            Err(error) => {
                self.files_hits.clear();
                self.files_total = 0;
                self.files_elapsed = None;
                self.files_status = FilesStatus::Unavailable;
                self.files_ready = false;
                self.files_error = Some(error);
            }
        }
    }

    fn move_files_selection(&mut self, delta: isize) {
        if self.files_hits.is_empty() {
            self.files_selected = 0;
            return;
        }
        let last = (self.files_hits.len() - 1) as isize;
        self.files_selected = (self.files_selected as isize + delta).clamp(0, last) as usize;
    }

    fn files_selected_hit(&self) -> Option<&files::FileHit> {
        self.files_hits.get(self.files_selected)
    }

    /// Opens the selected hit and remembers it as a recently used file.
    fn open_selected_file(&mut self, ui: &mut Ui<'_>) {
        let Some(hit) = self.files_selected_hit() else {
            return;
        };
        let path = hit.path.clone();
        match apps::launch_app(&path) {
            Ok(()) => {
                let key = file_usage_key(&path);
                self.usage.record(&key, links::now_unix());
                self.trim_file_usage();
                if let Err(error) = usage::save(&self.usage) {
                    crate::console::err(&format!("luma: {error}"));
                }
                ui.hide_window();
            }
            Err(error) => self.files_error = Some(format!("无法打开文件：{error}")),
        }
    }

    /// Shows the selected hit in Explorer with the file selected.
    fn reveal_selected_file(&mut self) {
        let Some(hit) = self.files_selected_hit() else {
            return;
        };
        let path = hit.path.clone();
        if let Err(error) = files::reveal(&path) {
            self.files_error = Some(format!("无法定位文件：{error}"));
        }
    }

    /// Keeps `file:` usage keys bounded: file history would otherwise grow without limit because
    /// every opened document is a new entry.
    fn trim_file_usage(&mut self) {
        self.usage.trim_prefix("file:", FILE_USAGE_LIMIT);
    }

    /// Recently opened files, newest first — the three shown before a query is typed.
    fn recent_files(&self) -> Vec<String> {
        self.usage
            .recent_with_prefix("file:", FILES_RECENT)
            .into_iter()
            .map(|key| key[FILE_PREFIX.len()..].to_owned())
            .collect()
    }

    /// Requests one icon per extension seen in the current hits. Extracting from the hit itself
    /// makes Explorer hand back the icon it would use for that file.
    fn request_file_icons(&mut self) {
        let mut wanted: Vec<(u64, String)> = Vec::new();
        for hit in &self.files_hits {
            let id = apps::launch_id(&files::icon_key(hit));
            if self.files_icons.contains_key(&id) {
                continue;
            }
            self.files_icons.insert(id, None);
            wanted.push((id, hit.path.clone()));
            if wanted.len() >= ICON_BATCH {
                break;
            }
        }
        if wanted.is_empty() {
            return;
        }
        if let Some(tx) = &self.icon_tx
            && tx.send(IndexRequest::Icons(wanted)).is_err()
        {
            self.icon_tx = None;
        }
    }

    /// Replaces the list with a first scan result: nothing to reuse and the icons are gone.
    fn replace_scan(&mut self, infos: Vec<AppInfo>) {
        self.apps = infos
            .into_iter()
            .map(|info| AppEntry { info, icon: None })
            .collect();
        self.icons.reset();
        self.rebuild_id_index();
        self.scan = ScanState::Ready;
        self.selected = 0;
        self.rebuild_rows();
        self.rebuild_filtered();
    }

    /// Merges a rescan result into the live list: entries keep their icons, their position in the
    /// selection and their pinned slot, and an unchanged result costs nothing but the comparison.
    fn merge_scan(&mut self, infos: Vec<AppInfo>) {
        let timer = profile::start(Sec::Merge);
        let changes = scan_changes(&self.apps, &infos);
        if changes.unchanged {
            profile::stop(Sec::Merge, timer);
            return;
        }

        // The selection follows its entry instead of its row number; the pinned grid keeps its
        // armed/unarmed state across the merge.
        let keep_key = self
            .selected_row_index()
            .and_then(|index| self.rows.get(index))
            .map(|row| row.stable_key().to_owned());
        let keep_pinned_selection = self.pinned_selection_visible;

        let mut previous: HashMap<u64, AppEntry> =
            self.apps.drain(..).map(|entry| (entry.info.id, entry)).collect();
        let mut apps = Vec::with_capacity(infos.len());
        for info in infos {
            // Icons are keyed by identity, so an icon that was already extracted stays with its
            // entry; only genuinely new entries start without one.
            let icon = previous.remove(&info.id).and_then(|old| old.icon);
            apps.push(AppEntry { info, icon });
        }
        self.apps = apps;
        self.rebuild_id_index();
        self.scan = ScanState::Ready;
        self.rebuild_rows();
        self.rebuild_filtered();
        if let Some(key) = keep_key
            && let Some(position) = self
                .filtered
                .iter()
                .position(|&index| self.rows[index].stable_key() == key)
        {
            self.selected = position;
        }
        self.pinned_selection_visible = keep_pinned_selection;

        // A query typed by the user is more important than the notice: the result list itself
        // already shows what the rescan found.
        if self.query.trim().is_empty() && (changes.added > 0 || changes.removed > 0) {
            self.notice = Some(rescan_notice(
                changes.added,
                changes.removed,
                changes.first_added.as_deref(),
            ));
        }
        profile::stop(Sec::Merge, timer);
    }

    fn rebuild_id_index(&mut self) {
        self.id_index.clear();
        self.id_index.extend(
            self.apps
                .iter()
                .enumerate()
                .map(|(index, entry)| (entry.info.id, index)),
        );
    }

    fn ensure_shortcuts(&mut self) -> bool {
        if self.shortcuts.is_none() {
            match GlobalShortcuts::new(APP_ID) {
                Ok(shortcuts) => self.shortcuts = Some(shortcuts),
                Err(_) => return false,
            }
        }
        true
    }

    /// Registers the hotkey chosen in `config.json` on startup. A configured shortcut that
    /// cannot be registered falls back to the default candidates so the launcher stays reachable
    /// by keyboard; the settings page reports the fallback.
    fn register_startup_hotkey(&mut self) {
        self.hotkey_fallback_from = None;
        let setting = self.config.hotkey.clone();
        if !self.ensure_shortcuts() {
            self.shortcut = None;
            return;
        }
        let shortcuts = self.shortcuts.as_ref().expect("shortcuts just ensured");
        match setting {
            HotkeySetting::Disabled => self.shortcut = None,
            HotkeySetting::Bound { spec } => match Shortcut::parse(&spec) {
                Some(shortcut)
                    if shortcuts.register(shortcut, HOTKEY_DESCRIPTION).is_ok() =>
                {
                    self.shortcut = Some(ActiveHotkey {
                        shortcut,
                        label: config::shortcut_label(&shortcut),
                    });
                }
                Some(shortcut) => {
                    self.hotkey_fallback_from = Some(config::shortcut_label(&shortcut));
                    self.shortcut = register_first_default(shortcuts);
                }
                None => {
                    self.hotkey_fallback_from = Some(spec);
                    self.shortcut = register_first_default(shortcuts);
                }
            },
            HotkeySetting::Default => self.shortcut = register_first_default(shortcuts),
        }
    }

    /// Re-registers `active` (or falls back to the default chain when that fails).
    fn restore_hotkey(&mut self, active: Option<ActiveHotkey>) {
        self.shortcut = match active {
            Some(active) => {
                let registered = self
                    .shortcuts
                    .as_ref()
                    .is_some_and(|shortcuts| {
                        shortcuts.register(active.shortcut, HOTKEY_DESCRIPTION).is_ok()
                    });
                if registered {
                    Some(active)
                } else {
                    self.shortcuts.as_ref().and_then(register_first_default)
                }
            }
            None => None,
        };
    }

    fn restore_released_hotkey(&mut self) {
        self.recording_hotkey = false;
        let previous = self.hotkey_released.take();
        self.restore_hotkey(previous);
    }

    /// Unregisters the active shortcut and waits for a new combination. Releasing the old
    /// shortcut first is required so pressing it again reaches the window instead of toggling.
    fn begin_hotkey_recording(&mut self) {
        if self.recording_hotkey {
            return;
        }
        self.recording_hotkey = true;
        self.hotkey_error = None;
        self.settings_notice = None;
        self.settings_error = None;
        self.hotkey_released = self.shortcut.take();
        if let (Some(shortcuts), Some(active)) = (self.shortcuts.as_ref(), self.hotkey_released.as_ref())
        {
            shortcuts.unregister(active.shortcut);
        }
    }

    /// Leaves recording without changing the preference and restores the previous shortcut.
    fn cancel_hotkey_recording(&mut self) {
        self.hotkey_error = None;
        self.restore_released_hotkey();
    }

    fn hotkey_taken_error(shortcut: &Shortcut) -> String {
        format!("{} 已被其他程序占用，请换一个组合键", config::shortcut_label(shortcut))
    }

    /// Validates and registers a recorded combination, then persists it. On failure the previous
    /// shortcut is restored and the error stays inline next to the hotkey field.
    fn finish_hotkey_recording(&mut self, shortcut: Shortcut) {
        let Some(spec) = config::shortcut_spec(&shortcut) else {
            self.hotkey_error = Some("不支持的热键".to_owned());
            return;
        };
        let label = config::shortcut_label(&shortcut);
        if !self.ensure_shortcuts() {
            self.hotkey_error = Some("无法连接全局热键服务".to_owned());
            self.restore_released_hotkey();
            return;
        }
        let shortcuts = self.shortcuts.as_ref().expect("shortcuts just ensured");
        if let Err(error) = shortcuts.register(shortcut, HOTKEY_DESCRIPTION) {
            self.hotkey_error = Some(match error {
                cpui_desktop::Error::Taken => Self::hotkey_taken_error(&shortcut),
                other => format!("无法注册 {label}：{other}"),
            });
            self.restore_released_hotkey();
            return;
        }

        let mut new_config = self.config.clone();
        new_config.hotkey = HotkeySetting::Bound { spec };
        if let Err(error) = config::save(&new_config) {
            let shortcuts = self.shortcuts.as_ref().expect("shortcuts just ensured");
            shortcuts.unregister(shortcut);
            self.hotkey_error = Some(format!("无法保存设置：{error}"));
            self.restore_released_hotkey();
            return;
        }

        self.config = new_config;
        self.recording_hotkey = false;
        self.hotkey_released = None;
        self.hotkey_fallback_from = None;
        self.hotkey_error = None;
        self.shortcut = Some(ActiveHotkey { shortcut, label: label.clone() });
        self.refresh_tray();
        self.settings_error = None;
        self.settings_notice = Some(format!("已设置唤起热键：{label}"));
    }

    /// Clears the hotkey while recording (Backspace): the old shortcut is already unregistered.
    fn clear_hotkey_during_recording(&mut self) {
        let mut new_config = self.config.clone();
        new_config.hotkey = HotkeySetting::Disabled;
        if let Err(error) = config::save(&new_config) {
            self.hotkey_error = Some(format!("无法保存设置：{error}"));
            self.restore_released_hotkey();
            return;
        }
        self.config = new_config;
        self.recording_hotkey = false;
        self.hotkey_released = None;
        self.hotkey_fallback_from = None;
        self.shortcut = None;
        self.refresh_tray();
        self.settings_error = None;
        self.settings_notice = Some("已清除唤起热键，可通过托盘图标打开 Luma".to_owned());
    }

    /// Clears the hotkey from the "清除热键" button (not recording).
    fn disable_hotkey(&mut self) {
        self.settings_notice = None;
        self.settings_error = None;
        self.hotkey_error = None;
        if self.config.hotkey == HotkeySetting::Disabled && self.shortcut.is_none() {
            self.settings_notice = Some("当前未绑定全局热键".to_owned());
            return;
        }
        let mut new_config = self.config.clone();
        new_config.hotkey = HotkeySetting::Disabled;
        if let Err(error) = config::save(&new_config) {
            self.settings_error = Some(format!("无法保存设置：{error}"));
            return;
        }
        let previous = self.shortcut.take();
        if let (Some(shortcuts), Some(active)) = (self.shortcuts.as_ref(), previous.as_ref()) {
            shortcuts.unregister(active.shortcut);
        }
        self.config = new_config;
        self.hotkey_fallback_from = None;
        self.refresh_tray();
        self.settings_notice = Some("已清除唤起热键，可通过托盘图标打开 Luma".to_owned());
    }

    /// Returns to the default candidate chain (Alt+Space → Ctrl+Alt+Space → Ctrl+Shift+Space).
    fn reset_hotkey_default(&mut self) {
        self.hotkey_error = None;
        self.settings_notice = None;
        self.settings_error = None;
        if !self.ensure_shortcuts() {
            self.settings_error = Some("无法连接全局热键服务".to_owned());
            return;
        }
        let previous_active = self.shortcut.take();
        if let (Some(shortcuts), Some(active)) = (self.shortcuts.as_ref(), previous_active.as_ref()) {
            shortcuts.unregister(active.shortcut);
        }
        let effective = self
            .shortcuts
            .as_ref()
            .and_then(register_first_default);
        let Some(effective) = effective else {
            self.restore_hotkey(previous_active);
            self.settings_error = Some("默认热键均被占用，已保留原设置".to_owned());
            return;
        };
        let mut new_config = self.config.clone();
        new_config.hotkey = HotkeySetting::Default;
        if let Err(error) = config::save(&new_config) {
            if let Some(shortcuts) = self.shortcuts.as_ref() {
                shortcuts.unregister(effective.shortcut);
            }
            self.restore_hotkey(previous_active);
            self.settings_error = Some(format!("无法保存设置：{error}"));
            return;
        }
        self.config = new_config;
        self.hotkey_fallback_from = None;
        let label = effective.label.clone();
        self.shortcut = Some(effective);
        self.refresh_tray();
        self.settings_notice = Some(format!("已恢复默认热键：{label}"));
    }

    fn refresh_tray(&self) {
        if let Some(tray) = &self.tray {
            tray.set_tooltip(&self.tooltip());
            tray.set_menu(&self.tray_menu());
        }
    }

    fn tooltip(&self) -> String {
        match &self.shortcut {
            Some(hotkey) => format!("{APP_NAME} · {}", hotkey.label),
            None => APP_NAME.to_owned(),
        }
    }

    fn tray_menu(&self) -> TrayMenu {
        let open_label = match &self.shortcut {
            Some(hotkey) => format!("打开启动器    {}", hotkey.label),
            None => "打开启动器".to_owned(),
        };
        TrayMenu::new()
            .item(TrayItem::new("open", open_label))
            .item(TrayItem::new("links", "网址精灵…"))
            .item(TrayItem::new("reload", "立即刷新应用列表"))
            .separator()
            .item(TrayItem::new("quit", "退出 Luma"))
    }

    fn ensure_tray(&mut self, app: &mut AppControl<'_>) {
        if self.tray.is_some() {
            return;
        }
        match Tray::new(APP_ID, &theme::app_icon()) {
            Ok(tray) => {
                tray.wake_with(app.waker());
                tray.set_tooltip(&self.tooltip());
                tray.set_menu(&self.tray_menu());
                self.tray = Some(tray);
            }
            Err(_) => {
                // No tray area: keep running on the global shortcut, or show the window once so
                // the app is not running invisibly when neither is available.
                self.show_on_start = true;
            }
        }
    }

    fn ensure_background(&mut self, app: &mut AppControl<'_>) {
        // The favicon service is created once from the app waker so finished fetches repaint
        // both the panel and the main launcher rows.
        self.panel.ensure_icon_service(app.waker());
        self.sync_links();

        if self.initial_update_done {
            return;
        }
        self.initial_update_done = true;

        self.begin_scan(app.waker());

        if !self.focus_watch_started {
            self.focus_watch_started = true;
            spawn_focus_watcher(self.hwnd.clone(), self.events_tx.clone(), app.waker());
        }

        self.register_startup_hotkey();
        self.ensure_tray(app);
        if self.shortcut.is_none() {
            // Without a global shortcut the tray (or a one-off visible window) is the only way in.
            self.show_on_start = true;
        }
    }

    fn handle_worker(&mut self, message: WorkerMessage) {
        match message {
            WorkerMessage::Scanned(infos) => {
                self.rescan_failures = 0;
                if matches!(self.scan, ScanState::Ready) {
                    self.merge_scan(infos);
                } else {
                    self.replace_scan(infos);
                }
            }
            WorkerMessage::Icons { ids, mut icons } => {
                for id in ids {
                    let loaded = icons
                        .iter()
                        .position(|icon| icon.id == id)
                        .map(|position| icons.swap_remove(position));
                    let bitmap = loaded.and_then(|loaded| {
                        Bitmap::from_rgba(loaded.width, loaded.height, loaded.rgba)
                    });
                    // File-extension icons share the worker but keep their own cache: the id is
                    // never in `id_index`, and the Files list paints straight from this map.
                    if self.files_icons.contains_key(&id) {
                        self.files_icons.insert(id, bitmap);
                        continue;
                    }
                    let mut stored = false;
                    if let Some(bitmap) = bitmap
                        && let Some(&index) = self.id_index.get(&id)
                        && let Some(entry) = self.apps.get_mut(index)
                    {
                        entry.icon = Some(bitmap);
                        stored = true;
                    }
                    self.icons.finish(id, stored);
                }
            }
            WorkerMessage::Failed(error) => {
                if matches!(self.scan, ScanState::Ready) {
                    // A rescan can fail simply because the shell is busy installing or removing
                    // software. The current list stays usable; the next summon retries after a
                    // backoff instead of showing an error the user cannot act on.
                    self.rescan_failures = self.rescan_failures.saturating_add(1);
                    crate::console::err(&format!("luma: 刷新应用列表失败：{error}"));
                    return;
                }
                self.apps.clear();
                self.id_index.clear();
                self.icons.reset();
                self.selected = 0;
                self.scan = ScanState::Failed(error);
                self.rebuild_rows();
                self.rebuild_filtered();
            }
        }
    }

    /// Called after every main-window frame with the app rows that were actually painted.
    /// Requests icons for rows that have none yet and keeps the resident icon cache bounded.
    fn track_visible_apps(&mut self, visible: &[usize]) {
        if !matches!(self.scan, ScanState::Ready) {
            return;
        }
        let mut wanted: Vec<(u64, String)> = Vec::new();
        let mut visible_ids: Vec<u64> = Vec::with_capacity(visible.len());
        for &index in visible {
            let Some(entry) = self.apps.get(index) else {
                continue;
            };
            let id = entry.info.id;
            visible_ids.push(id);
            if entry.icon.is_some() {
                self.icons.touch(id);
                continue;
            }
            if self.icons.wants(id) {
                self.icons.request(id);
                wanted.push((id, entry.info.launch_target.clone()));
            }
        }
        if !wanted.is_empty()
            && let Some(tx) = &self.icon_tx
            && let Err(mpsc::SendError(IndexRequest::Icons(returned))) =
                tx.send(IndexRequest::Icons(wanted))
        {
            for (id, _) in returned {
                self.icons.unrequest(id);
            }
        }
        let resident = self.apps.iter().filter(|entry| entry.icon.is_some()).count();
        if resident > ICON_CACHE_LIMIT {
            for id in self.icons.trim(resident, ICON_CACHE_LIMIT, &visible_ids) {
                if let Some(&index) = self.id_index.get(&id)
                    && let Some(entry) = self.apps.get_mut(index)
                {
                    entry.icon = None;
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn remember_hwnd(&self, ui: &Ui<'_>) {
        use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if ui.window() != Window::MAIN || self.hwnd.load(Ordering::Relaxed) != 0 {
            return;
        }
        if let Ok(handle) = ui.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            self.hwnd.store(win32.hwnd.get(), Ordering::Relaxed);
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn remember_hwnd(&self, _ui: &Ui<'_>) {}

    fn is_foreground(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
            let raw = self.hwnd.load(Ordering::Relaxed);
            if raw == 0 {
                return false;
            }
            let foreground = unsafe { GetForegroundWindow() };
            foreground.0 as isize == raw
        }
        #[cfg(not(target_os = "windows"))]
        {
            true
        }
    }

    fn move_selection(&mut self, delta: isize) {
        self.notice = None;
        let len = self.filtered.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(len - 1) as isize;
        self.selected = (current + delta).clamp(0, (len - 1) as isize) as usize;
    }

    /// Moves the selection across the pinned grid. `dx` steps along the row; `dy` steps between
    /// rows of `PINNED_GRID_COLS` columns, clamping to the shorter last row. The first step on
    /// an unselected grid only arms the highlight on the first pin.
    fn move_selection_grid(&mut self, dx: isize, dy: isize) {
        self.notice = None;
        if !self.pinned_selection_visible {
            self.pinned_selection_visible = true;
            self.selected = 0;
            return;
        }
        let len = self.filtered.len();
        self.selected = grid_target(len, PINNED_GRID_COLS, self.selected, dx, dy);
    }

    /// Row index in `self.rows` of the currently selected entry.
    fn selected_row_index(&self) -> Option<usize> {
        if self.pinned_grid_active() && !self.pinned_selection_visible {
            return None;
        }
        self.filtered.get(self.selected).copied()
    }

    /// Returns true when the pointer actually moved since the previous frame.
    fn pointer_moved(&mut self, ui: &Ui<'_>) -> bool {
        let pointer = ui.pointer();
        let moved = match (self.last_pointer, pointer) {
            (Some((px, py)), Some((x, y))) => (px - x).abs() > 0.5 || (py - y).abs() > 0.5,
            _ => false,
        };
        self.last_pointer = pointer;
        moved
    }

    // ----------------------------------------------------------------------------------------
    // View
    // ----------------------------------------------------------------------------------------

    fn header(&mut self, ui: &mut Ui<'_>) {
        let mut changed = false;
        ui.row()
            .w_fill()
            .h(HEADER_H)
            .px(22)
            .gap(13)
            .items_center()
            .drag_window()
            .children(|ui| {
                ui.icon(IconName::Search)
                    .size(21)
                    .text_color(PLACEHOLDER);

                let theme_timer = profile::start(Sec::HeaderTheme);
                let search_theme = theme::search_theme(&ui.theme());
                profile::stop(Sec::HeaderTheme, theme_timer);
                let input = ui.with_theme(search_theme, |ui| {
                    ui.text_input(&mut self.query)
                        .placeholder("搜索")
                        .unframed()
                        .w_fill()
                        .response()
                });

                if std::mem::take(&mut self.focus_input) {
                    ui.focus(&input);
                }
                changed = input.changed();

                if self.is_loading() {
                    ui.row().text_color(ACCENT).children(|ui| {
                        ui.spinner().size(22);
                    });
                } else {
                    // Keeps the text field's right edge stable when loading finishes.
                    ui.row().size(22, 22).children(|_| {});
                }

                if ui
                    .button("设置")
                    .ghost()
                    .small()
                    .icon(IconName::Gear)
                    .icon_only()
                    .tooltip("设置中心")
                    .clicked()
                {
                    self.open_settings();
                }
            });

        if changed {
            self.selected = 0;
            self.wheel_accum = 0.0;
            self.error = None;
            self.notice = None;
            self.candidate_selected = false;
            // The candidate row only appears when Everything is actually up, so a query refresh
            // is also the moment to re-check that.
            if self.config.file_search {
                self.refresh_files_ready();
            }
            self.rebuild_filtered();
        }
    }

    /// The trimmed query when it is non-empty; the input for the fallback web search.
    fn web_query(&self) -> Option<String> {
        web_fallback_query(&self.query).map(str::to_owned)
    }

    /// True when the list is currently showing the single fallback web-search row.
    fn web_fallback_active(&self) -> bool {
        self.filtered.is_empty() && self.web_query().is_some()
    }

    /// Renders the "search files" candidate that sits on top of the results. It keeps the accent
    /// tile so it reads as a different corpus from the app rows below, and shows Enter as its own
    /// keycap hint once the keyboard selection reaches it. Returns true when clicked.
    fn files_candidate_row(&self, ui: &mut Ui<'_>) -> bool {
        let selected = self.candidate_selected;
        let base_bg = if selected {
            ROW_SELECTED
        } else {
            Color::hex(0x000000).alpha(0.0)
        };
        let query = self.query.trim().to_owned();
        let (_, response) = ui
            .row()
            .w_fill()
            .h(ROW_H)
            .px(12)
            .gap(14)
            .items_center()
            .rounded(13)
            .bg(base_bg)
            .hover(move |style| {
                style.bg(if selected { ROW_SELECTED_HOVER } else { ROW_HOVER })
            })
            .children_with_response(|ui| {
                ui.row()
                    .size(ROW_ICON, ROW_ICON)
                    .center()
                    .rounded(10)
                    .bg(ACCENT.alpha(0.16))
                    .border(1, FALLBACK_TILE_BORDER)
                    .children(|ui| {
                        ui.icon(IconName::FileText).size(19).text_color(ACCENT);
                    });
                ui.text(format!("在文件中查找 “{query}”"))
                    .text_size(16.0)
                    .font_medium()
                    .text_color(if selected {
                        Color::hex(0xFFFFFF)
                    } else {
                        TEXT_PRIMARY
                    })
                    .truncate()
                    .w_fill();
                if selected {
                    hint(ui, "↵", "进入");
                } else {
                    ui.text("全盘文件")
                        .text_size(12.5)
                        .text_color(TEXT_TERTIARY);
                }
            });
        if response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        response.clicked()
    }

    /// Renders the single row offered when a non-empty query matches no ordinary entry.
    /// Returns true when the row was clicked.
    fn web_search_row(&self, ui: &mut Ui<'_>, query: &str) -> bool {
        let label = web_search_label(self.config.search_engine, query);
        let (_, response) = ui
            .row()
            .w_fill()
            .h(ROW_H)
            .px(12)
            .gap(14)
            .items_center()
            .rounded(13)
            .bg(ROW_SELECTED)
            .hover(|style| style.bg(ROW_SELECTED_HOVER))
            .children_with_response(|ui| {
                ui.row()
                    .size(ROW_ICON, ROW_ICON)
                    .center()
                    .rounded(10)
                    .bg(ACCENT.alpha(0.16))
                    .border(1, FALLBACK_TILE_BORDER)
                    .children(|ui| {
                        ui.icon(IconName::Search).size(19).text_color(ACCENT);
                    });
                ui.text(label)
                    .text_size(16.0)
                    .font_medium()
                    .text_color(Color::hex(0xFFFFFF))
                    .truncate()
                    .w_fill();
                ui.text("网页搜索")
                    .text_size(12.5)
                    .text_color(TEXT_SECONDARY);
            });
        if response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        response.clicked()
    }

    /// Opens the fallback engine's search URL in the default browser and hides the launcher.
    /// This is not a launch of a tracked entry, so nothing is written to `usage.json`.
    fn run_web_search(&mut self, ui: &mut Ui<'_>) {
        let Some(query) = self.web_query() else {
            return;
        };
        let engine = self.config.search_engine;
        let url = engine.search_url(&query);
        match apps::open_url(&url) {
            Ok(()) => {
                self.error = None;
                self.notice = None;
                ui.hide_window();
            }
            Err(error) => {
                self.notice = None;
                self.error = Some(format!("无法用 {} 搜索网页：{error}", engine.label()));
            }
        }
    }

    /// Centred placeholder for a view with nothing to list. `compact` is used by the empty
    /// query view, whose window is only as tall as the pinned grid and therefore gets a
    /// slightly smaller tile and tighter gaps so everything fits without clipping.
    fn empty_view(&self, ui: &mut Ui<'_>, compact: bool) {
        let empty_query = self.query.trim().is_empty();
        // `rows` always carries the settings catalogue, so "nothing to launch" must look at
        // applications and links only. Hidden-only inventories get their own explanation.
        let has_any_launchable = self
            .rows
            .iter()
            .any(|row| row.kind != EntryKind::Setting);
        let has_launchables = self
            .rows
            .iter()
            .any(|row| row.kind != EntryKind::Setting && !row.hidden);
        let (icon, title, description): (IconName, String, String) = match &self.scan {
            ScanState::Scanning => (
                IconName::Search,
                "正在索引已安装应用…".to_owned(),
                "首次启动需要几秒钟，请稍候".to_owned(),
            ),
            ScanState::Failed(error) => (
                IconName::Alert,
                "无法读取已安装应用".to_owned(),
                error.clone(),
            ),
            ScanState::Ready if !has_launchables && has_any_launchable => (
                IconName::EyeOff,
                "所有可启动条目均已隐藏".to_owned(),
                "可在设置中心的「条目管理」中重新显示".to_owned(),
            ),
            ScanState::Ready if !has_launchables => (
                IconName::Inbox,
                "没有发现可启动的应用".to_owned(),
                "请确认系统已安装桌面应用".to_owned(),
            ),
            ScanState::Ready if !empty_query => (
                IconName::Search,
                "没有找到匹配的应用、网址或设置".to_owned(),
                "试试更短的关键词、英文名或拼音首字母".to_owned(),
            ),
            ScanState::Ready => (
                IconName::Search,
                "输入关键词开始搜索".to_owned(),
                "按 Ctrl+D 固定常用条目，固定项会显示在这里".to_owned(),
            ),
        };

        let (tile, radius, icon_size) = if compact {
            (44, 14, 20)
        } else {
            (56, 18, 24)
        };
        ui.column()
            .fill()
            .items_center()
            .justify_center()
            .gap(if compact { 10 } else { 14 })
            .children(|ui| {
                ui.row()
                    .size(tile, tile)
                    .center()
                    .rounded(radius)
                    .bg(FALLBACK_TILE_BG)
                    .border(1, FALLBACK_TILE_BORDER)
                    .children(|ui| {
                        ui.icon(icon).size(icon_size).text_color(TEXT_TERTIARY);
                    });
                ui.column().items_center().gap(4).children(|ui| {
                    ui.text(title)
                        .text_size(if compact { 15.0 } else { 16.0 })
                        .font_medium()
                        .text_color(TEXT_PRIMARY);
                    ui.text(description)
                        .text_size(if compact { 12.5 } else { 13.0 })
                        .text_color(TEXT_TERTIARY);
                });
            });
    }

    /// True when the main window is showing the pinned grid: search view with an empty query
    /// and at least one pinned entry.
    fn pinned_grid_active(&self) -> bool {
        self.screen == Screen::Search
            && self.query.trim().is_empty()
            && !matches!(self.scan, ScanState::Scanning)
            && !self.filtered.is_empty()
    }

    /// True when the empty-query view has nothing to show in its body: scanning finished, no
/// pinned entry and at least one launchable item (so no scanning/failed/empty explanation
/// applies). The placeholder area is left out and the window shrinks to header + footer.
    fn empty_query_blank(&self) -> bool {
        self.query.trim().is_empty()
            && matches!(self.scan, ScanState::Ready)
            && self.filtered.is_empty()
            && self
                .rows
                .iter()
                .any(|row| row.kind != EntryKind::Setting && !row.hidden)
    }

    /// Pinned entries as a grid of tiles (icon above, name below, six equal columns). The
    /// empty-query window is sized to exactly this content, see [`Self::desired_window_height`].
    fn pinned_area(&mut self, ui: &mut Ui<'_>) -> Option<ListActivation> {
        if self.filtered.is_empty() {
            if self.empty_query_blank() {
                return None;
            }
            self.empty_view(ui, true);
            return None;
        }
        let selected = self
            .pinned_selection_visible
            .then(|| self.selected.min(self.filtered.len() - 1));
        let pointer_engaged = self.pointer_engaged;
        let rows = &self.rows;
        let apps = &self.apps;
        let panel = &self.panel;
        let filtered = &self.filtered;
        let mut clicked_filtered: Option<usize> = None;
        let mut visible_apps: Vec<usize> = Vec::new();

        ui.row()
            .w_fill()
            .h(PINNED_CAPTION_H)
            // Body already pads 10 on the left; align the caption with the first tile's icon.
            .pl(PINNED_ICON_INSET - 10.0)
            .items_center()
            .children(|ui| {
                ui.text("已固定")
                    .text_size(11.5)
                    .font_medium()
                    .text_color(TEXT_TERTIARY);
            });

        ui.grid_cols(PINNED_GRID_COLS as u32)
            .w(PINNED_GRID_WIDTH)
            // Aligned with the caption's left edge (caption uses px(8) inside the body's px(10)).
            .mx(8)
            .gap(PINNED_GRID_GAP)
            .children(|ui| {
                for (entry_index, &row_index) in filtered.iter().enumerate() {
                    let tile_timer = profile::start(Sec::ListRowBuild);
                    'tile: {
                        let Some(entry) = rows.get(row_index) else {
                            break 'tile;
                        };
                        if let RowSource::App(app_index) = entry.source {
                            visible_apps.push(app_index);
                        }
                        let is_selected = selected == Some(entry_index);
                        let base_bg = if is_selected {
                            ROW_SELECTED
                        } else {
                            Color::hex(0x000000).alpha(0.0)
                        };
                        let (_, response) = ui
                            .column()
                            .w_fill()
                            .h(PINNED_TILE_H)
                            .items_center()
                            .justify_center()
                            .gap(9)
                            .rounded(14)
                            .bg(base_bg)
                            .hover(move |style| {
                                if pointer_engaged {
                                    style.bg(if is_selected {
                                        ROW_SELECTED_HOVER
                                    } else {
                                        ROW_HOVER
                                    })
                                } else {
                                    style.bg(base_bg)
                                }
                            })
                            .children_with_response(|ui| {
                                let icon_timer = profile::start(Sec::ListIconSlot);
                                icon_slot(ui, entry, apps, panel, PINNED_TILE_ICON, 12.0);
                                profile::stop(Sec::ListIconSlot, icon_timer);
                                let name_color = if is_selected {
                                    Color::hex(0xFFFFFF)
                                } else {
                                    TEXT_PRIMARY
                                };
                                ui.column().w_fill().px(6).items_center().children(|ui| {
                                    ui.text(&entry.name)
                                        .text_size(13.0)
                                        .font_medium()
                                        .text_color(name_color)
                                        .text_align(Align::Center)
                                        .truncate()
                                        .w_fill();
                                });
                            });
                        if response.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if response.clicked() {
                            clicked_filtered = Some(entry_index);
                        }
                    }
                    profile::stop(Sec::ListRowBuild, tile_timer);
                }
            });

        let activated = clicked_filtered
            .and_then(|index| filtered.get(index).copied())
            .map(ListActivation::Row);
        self.track_visible_apps(&visible_apps);
        activated
    }

    fn list_area(&mut self, ui: &mut Ui<'_>) -> Option<ListActivation> {
        if self.query.trim().is_empty() && !matches!(self.scan, ScanState::Scanning) {
            self.candidate_selected = false;
            return self.pinned_area(ui);
        }
        // The whole-disk search candidate sits above everything the query matched, including the
        // "no match" and web-search states, because it is about a different corpus entirely.
        if self.files_candidate() {
            if self.files_candidate_row(ui) {
                return Some(ListActivation::Files);
            }
        } else {
            self.candidate_selected = false;
        }
        if self.filtered.is_empty() {
            if let Some(query) = self.web_query() {
                return self
                    .web_search_row(ui, &query)
                    .then_some(ListActivation::WebSearch);
            }
            self.empty_view(ui, false);
            return None;
        }

        let slots_timer = profile::start(Sec::ListSlots);
        let slots = build_slots(&self.zones);
        profile::stop(Sec::ListSlots, slots_timer);
        let selected = self.selected.min(self.filtered.len() - 1);
        let pointer_engaged = self.pointer_engaged;
        let rows = &self.rows;
        let apps = &self.apps;
        let panel = &self.panel;
        let usage = &self.usage;
        let filtered = &self.filtered;
        let mut clicked_filtered: Option<usize> = None;
        // Indexes of the app rows this frame actually paints; after the list is built they drive
        // lazy icon requests and keep those icons out of eviction.
        let mut visible_apps: Vec<usize> = Vec::new();

        let list = ui
            .list(slots.len())
            .estimated_row_height(ROW_H)
            .fill()
            .scroll_smooth()
            .scrollbar(Scrollbar::Never)
            .show(|ui, slot_index| {
                let row_timer = profile::start(Sec::ListRowBuild);
                'row: {
                    let Some(slot) = slots.get(slot_index) else {
                        break 'row;
                    };
                    match *slot {
                        ListSlot::Caption(label) => {
                            ui.row()
                                .w_fill()
                                .h(26.0)
                                .px(12)
                                .items_center()
                                .children(|ui| {
                                    ui.text(label)
                                        .text_size(11.5)
                                        .font_medium()
                                        .text_color(TEXT_TERTIARY);
                                });
                        }
                        ListSlot::Entry {
                            filtered: entry_index,
                        } => {
                            let Some(&row_index) = filtered.get(entry_index) else {
                                break 'row;
                            };
                            let Some(entry) = rows.get(row_index) else {
                                break 'row;
                            };
                        if let RowSource::App(app_index) = entry.source {
                            visible_apps.push(app_index);
                        }
                        let is_selected = entry_index == selected;
                        let base_bg = if is_selected {
                            ROW_SELECTED
                        } else {
                            Color::hex(0x000000).alpha(0.0)
                        };

                        let (_, response) = ui
                            .row()
                            .w_fill()
                            .h(ROW_H)
                            .px(12)
                            .gap(14)
                            .items_center()
                            .rounded(13)
                            .bg(base_bg)
                            .hover(move |style| {
                                if pointer_engaged {
                                    style.bg(if is_selected {
                                        ROW_SELECTED_HOVER
                                    } else {
                                        ROW_HOVER
                                    })
                                } else {
                                    style.bg(base_bg)
                                }
                            })
                            .children_with_response(|ui| {
                                let icon_timer = profile::start(Sec::ListIconSlot);
                            row_icon_slot(ui, entry, apps, panel);
                            profile::stop(Sec::ListIconSlot, icon_timer);

                                let name_color = if is_selected {
                                    Color::hex(0xFFFFFF)
                                } else {
                                    TEXT_PRIMARY
                                };
                                let tag_color = if is_selected {
                                    TEXT_SECONDARY
                                } else {
                                    TEXT_TERTIARY
                                };
                                if let Some(subtitle) = entry.subtitle() {
                                    ui.column().gap(0).w_fill().children(|ui| {
                                        ui.text(&entry.name)
                                            .text_size(16.0)
                                            .font_medium()
                                            .text_color(name_color)
                                            .truncate()
                                            .w_fill();
                                        ui.text(subtitle)
                                            .text_size(11.5)
                                            .text_color(tag_color)
                                            .truncate()
                                            .w_fill();
                                    });
                                } else {
                                    ui.text(&entry.name)
                                        .text_size(16.0)
                                        .font_medium()
                                        .text_color(name_color)
                                        .truncate()
                                        .w_fill();
                                }

                                let pinned = usage.is_pinned(&entry.stable_key());
                                ui.row().gap(6).items_center().children(|ui| {
                                    if pinned {
                                        ui.icon(IconName::Pin)
                                            .size(12)
                                            .text_color(if is_selected { TEXT_SECONDARY } else { ACCENT });
                                    }
                                    ui.text(entry.tag())
                                        .text_size(12.5)
                                        .text_color(tag_color);
                                });
                            });

                        if response.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if response.clicked() {
                            clicked_filtered = Some(entry_index);
                        }
                    }
                    }
                }
                profile::stop(Sec::ListRowBuild, row_timer);
            });

        if let Some(slot_index) = slots
            .iter()
            .position(|slot| matches!(slot, ListSlot::Entry { filtered } if *filtered == selected))
        {
            // Idles once the selected row is visible; glides when the selection leaves the view.
            ui.scroll_to_row(&list, slot_index);
        }

        let activated = clicked_filtered
            .and_then(|index| filtered.get(index).copied())
            .map(ListActivation::Row);
        self.track_visible_apps(&visible_apps);
        activated
    }

    /// Footer text for a query that matched no ordinary entry; mentions the fallback web search
    /// when the single suggestion row is shown.
    fn no_match_label(&self) -> String {
        if self.web_fallback_active() {
            format!(
                "没有匹配结果 · Enter 用 {} 搜索网页",
                self.config.search_engine.label()
            )
        } else {
            "没有匹配的应用、网址或设置".to_owned()
        }
    }

    fn footer_label(&self) -> String {
        let link_count = self.panel.book().active_card_count();
        let has_links = link_count > 0;
        let empty_query = self.query.trim().is_empty();
        let count = self.filtered.len();
        match &self.scan {
            ScanState::Scanning => "正在索引已安装应用…".to_owned(),
            ScanState::Failed(_) if empty_query && has_links => {
                format!("应用索引失败 · 仅显示 {link_count} 个网址")
            }
            ScanState::Failed(_) if empty_query => "索引失败".to_owned(),
            ScanState::Failed(_) if count == 0 => self.no_match_label(),
            ScanState::Failed(_) => format!("找到 {count} 个结果"),
            ScanState::Ready if empty_query => "输入关键词搜索".to_owned(),
            ScanState::Ready if count == 0 => self.no_match_label(),
            ScanState::Ready => format!("找到 {count} 个结果"),
        }
    }

    fn footer(&mut self, ui: &mut Ui<'_>) {
        ui.container(Style::row().w_fill().h(1).bg(HAIRLINE));

        let selected_pinned = self
            .selected_row_index()
            .and_then(|index| self.rows.get(index))
            .is_some_and(|row| self.usage.is_pinned(&row.stable_key()));
        let has_pins = !self.usage.pinned_keys().is_empty();
        let has_selection = self.selected_row_index().is_some();
        let web_fallback = self.web_fallback_active();
        let web_hint = format!("用 {} 搜索", self.config.search_engine.label());
        let esc_hint = if self.query.is_empty() { "关闭" } else { "清空" };
        // On the compact empty-query view the leading footer text lines up with the first
        // pinned tile's icon instead of the panel's usual 20px inset.
        let left_inset = if self.query.trim().is_empty() {
            PINNED_ICON_INSET
        } else {
            20.0
        };

        ui.row()
            .w_fill()
            .h(FOOTER_H)
            .pl(left_inset)
            .pr(20)
            .items_center()
            .gap(16)
            .children(|ui| {
                if let Some(error) = &self.error {
                    ui.text(error)
                        .text_size(13.0)
                        .text_color(Color::hex(0xFCA5A5))
                        .truncate()
                        .w_fill();
                } else if let Some(notice) = &self.notice {
                    ui.text(notice)
                        .text_size(13.0)
                        .text_color(ACCENT)
                        .truncate()
                        .w_fill();
                } else {
                    ui.text(self.footer_label())
                        .text_size(13.0)
                        .text_color(TEXT_TERTIARY)
                        .truncate()
                        .w_fill();
                }

                ui.row().gap(13).items_center().children(|ui| {
                    if hint_button(ui, "Ctrl+,", "网址") {
                        self.request_links_panel();
                        ui.open_window(links_window(), links_window_options());
                    }
                    if self.config.file_search && self.files_ready {
                        if hint_button(ui, "Ctrl+F", "文件") {
                            self.open_files();
                            ui.request_repaint();
                        }
                    }
                    if has_selection {
                        hint(ui, "Ctrl+D", if selected_pinned { "取消固定" } else { "固定" });
                    }
                    if has_pins {
                        hint(ui, "Ctrl+1…9", "直达");
                    }
                    if web_fallback {
                        hint(ui, "↵", &web_hint);
                    } else {
                        hint(ui, "↑↓", "选择");
                        hint(ui, "↵", "打开");
                    }
                    hint(ui, "Esc", esc_hint);
                });
            });
    }

    // ----------------------------------------------------------------------------------------
    // Files screen (whole-disk search)
    // ----------------------------------------------------------------------------------------

    /// One full Files frame: keys, header, result list, footer. Every piece of state here is
    /// separate from the search view, so Esc restores the search exactly as it was.
    fn render_files(&mut self, ui: &mut Ui<'_>) {
        let mut open_requested = false;
        let mut reveal_requested = false;

        if ui.input().preedit.is_empty() {
            if ui.take_key(Key::Escape) {
                self.close_files();
                ui.request_repaint();
                return;
            } else if ui.take_key(Key::Down) {
                self.move_files_selection(1);
            } else if ui.take_key(Key::Up) {
                self.move_files_selection(-1);
            } else if ui.take_key(Key::PageDown) {
                self.move_files_selection(VISIBLE_ROWS as isize);
            } else if ui.take_key(Key::PageUp) {
                self.move_files_selection(-(VISIBLE_ROWS as isize));
            } else if ui.take_key(Key::Enter) {
                if ui.input().command {
                    reveal_requested = true;
                } else {
                    open_requested = true;
                }
            }
        }

        let wheel = ui.input().scroll;
        if wheel != 0.0 {
            let steps = drain_wheel_steps(&mut self.files_wheel_accum, wheel);
            if steps != 0 {
                self.move_files_selection(steps);
            }
        }

        theme::panel_frame(ui, |ui| {
            self.files_header(ui);
            ui.container(Style::row().w_fill().h(1).bg(HAIRLINE));
            ui.column()
                .fill()
                .px(10)
                .py(BODY_PAD_Y)
                .children(|ui| {
                    if let Some(index) = self.files_body(ui) {
                        self.files_selected = index;
                        open_requested = true;
                    }
                });
            self.files_footer(ui);
        });

        if open_requested {
            self.open_selected_file(ui);
        } else if reveal_requested {
            self.reveal_selected_file();
        }
    }

    fn files_header(&mut self, ui: &mut Ui<'_>) {
        let mut changed = false;
        let mut back = false;
        let waiting = self.files_status == FilesStatus::Waiting;
        ui.row()
            .w_fill()
            .h(HEADER_H)
            .px(22)
            .gap(13)
            .items_center()
            .drag_window()
            .children(|ui| {
                ui.icon(IconName::FileText)
                    .size(21)
                    .text_color(PLACEHOLDER);

                let search_theme = theme::search_theme(&ui.theme());
                let input = ui.with_theme(search_theme, |ui| {
                    ui.text_input(&mut self.files_query)
                        .placeholder("在文件中查找")
                        .unframed()
                        .w_fill()
                        .response()
                });
                if std::mem::take(&mut self.files_focus) {
                    ui.focus(&input);
                }
                changed = input.changed();

                if waiting {
                    ui.row().text_color(ACCENT).children(|ui| {
                        ui.spinner().size(22);
                    });
                } else {
                    ui.row().size(22, 22).children(|_| {});
                }

                if ui
                    .button("返回")
                    .ghost()
                    .small()
                    .tooltip("回到应用与网址搜索")
                    .clicked()
                {
                    back = true;
                }
            });

        if back {
            self.close_files();
            return;
        }
        if !changed {
            return;
        }
        self.files_selected = 0;
        self.files_wheel_accum = 0.0;
        self.files_error = None;
        let trimmed = self.files_query.trim().to_owned();
        if trimmed.is_empty() {
            self.files_requested.clear();
            self.files_hits.clear();
            self.files_total = 0;
            self.files_elapsed = None;
            self.files_status = FilesStatus::Idle;
        } else if self.files_ready {
            self.files_status = FilesStatus::Waiting;
            self.request_files();
        } else {
            self.refresh_files_ready();
            if self.files_ready {
                self.files_status = FilesStatus::Waiting;
                self.request_files();
            } else {
                self.files_status = FilesStatus::Unavailable;
                self.files_error = Some("未检测到正在运行的 Everything".to_owned());
            }
        }
    }

    /// Draws the body and returns the index of a clicked row, if any.
    fn files_body(&mut self, ui: &mut Ui<'_>) -> Option<usize> {
        match self.files_status {
            FilesStatus::Idle => {
                self.files_idle_view(ui);
                None
            }
            FilesStatus::Waiting if self.files_hits.is_empty() => {
                files_notice(
                    ui,
                    IconName::Search,
                    "正在全盘查找…",
                    "在 Everything 的索引里按文件名匹配",
                );
                None
            }
            FilesStatus::Unavailable => {
                let detail = self
                    .files_error
                    .clone()
                    .unwrap_or_else(|| "安装或启动 Everything 后会自动恢复".to_owned());
                files_notice(ui, IconName::Alert, "需要正在运行的 Everything", &detail);
                None
            }
            _ if self.files_hits.is_empty() => {
                files_notice(
                    ui,
                    IconName::Search,
                    "没有找到匹配的文件",
                    "试试更短的文件名或扩展名，例如 .pdf",
                );
                None
            }
            _ => self.files_list(ui),
        }
    }

    fn files_list(&mut self, ui: &mut Ui<'_>) -> Option<usize> {
        let selected = self.files_selected.min(self.files_hits.len() - 1);
        let pointer_engaged = self.pointer_engaged;
        let hits = &self.files_hits;
        let icons = &self.files_icons;
        let mut clicked: Option<usize> = None;

        let list = ui
            .list(hits.len())
            .estimated_row_height(ROW_H)
            .fill()
            .scroll_smooth()
            .scrollbar(Scrollbar::Never)
            .show(|ui, index| {
                let Some(hit) = hits.get(index) else {
                    return;
                };
                let is_selected = index == selected;
                let base_bg = if is_selected {
                    ROW_SELECTED
                } else {
                    Color::hex(0x000000).alpha(0.0)
                };
                let (_, response) = ui
                    .row()
                    .w_fill()
                    .h(ROW_H)
                    .px(12)
                    .gap(14)
                    .items_center()
                    .rounded(13)
                    .bg(base_bg)
                    .hover(move |style| {
                        if pointer_engaged {
                            style.bg(if is_selected { ROW_SELECTED_HOVER } else { ROW_HOVER })
                        } else {
                            style.bg(base_bg)
                        }
                    })
                    .children_with_response(|ui| {
                        files_icon_slot(ui, hit, icons);
                        let name_color = if is_selected {
                            Color::hex(0xFFFFFF)
                        } else {
                            TEXT_PRIMARY
                        };
                        let tag_color = if is_selected {
                            TEXT_SECONDARY
                        } else {
                            TEXT_TERTIARY
                        };
                        let (parent, _) = files::split_parent(&hit.path);
                        ui.column().gap(0).w_fill().children(|ui| {
                            ui.text(&hit.name)
                                .text_size(16.0)
                                .font_medium()
                                .text_color(name_color)
                                .truncate()
                                .w_fill();
                            if !parent.is_empty() {
                                ui.text(parent)
                                    .text_size(11.5)
                                    .text_color(tag_color)
                                    .truncate()
                                    .w_fill();
                            }
                        });
                        if hit.is_dir {
                            ui.text("目录")
                                .text_size(12.5)
                                .text_color(tag_color);
                        }
                    });
                if response.hovered() {
                    ui.set_cursor(CursorIcon::Pointer);
                }
                if response.clicked() {
                    clicked = Some(index);
                }
            });
        ui.scroll_to_row(&list, selected);
        clicked
    }

    /// Shown before anything is typed: how the mode works plus the files opened last.
    fn files_idle_view(&mut self, ui: &mut Ui<'_>) {
        let recent = self.recent_files();
        if recent.is_empty() {
            files_notice(
                ui,
                IconName::FileText,
                "输入文件名，在整个硬盘中查找",
                "↑↓ 选择 · ↵ 打开 · Ctrl+↵ 在资源管理器中定位 · Esc 返回",
            );
            return;
        }
        ui.column().fill().gap(10).children(|ui| {
            ui.column().items_center().gap(3).children(|ui| {
                ui.text("输入文件名，在整个硬盘中查找")
                    .text_size(14.5)
                    .font_medium()
                    .text_color(TEXT_PRIMARY);
                ui.text("↑↓ 选择 · ↵ 打开 · Ctrl+↵ 在资源管理器中定位 · Esc 返回")
                    .text_size(12.0)
                    .text_color(TEXT_TERTIARY);
            });
            ui.row()
                .w_fill()
                .h(26.0)
                .px(12)
                .items_center()
                .children(|ui| {
                    ui.text("最近打开")
                        .text_size(11.5)
                        .font_medium()
                        .text_color(TEXT_TERTIARY);
                });
            for path in recent {
                let name = files::split_parent(&path).1.to_owned();
                let parent = files::split_parent(&path).0.to_owned();
                let (_, response) = ui
                    .row()
                    .w_fill()
                    .h(ROW_H)
                    .px(12)
                    .gap(14)
                    .items_center()
                    .rounded(13)
                    .hover(|style| style.bg(ROW_HOVER))
                    .children_with_response(|ui| {
                        ui.row()
                            .size(ROW_ICON, ROW_ICON)
                            .center()
                            .rounded(10)
                            .bg(FALLBACK_TILE_BG)
                            .border(1, FALLBACK_TILE_BORDER)
                            .children(|ui| {
                                ui.icon(IconName::FileText)
                                    .size(19)
                                    .text_color(TEXT_SECONDARY);
                            });
                        ui.column().gap(0).w_fill().children(|ui| {
                            ui.text(&name)
                                .text_size(16.0)
                                .font_medium()
                                .text_color(TEXT_PRIMARY)
                                .truncate()
                                .w_fill();
                            ui.text(&parent)
                                .text_size(11.5)
                                .text_color(TEXT_TERTIARY)
                                .truncate()
                                .w_fill();
                        });
                    });
                if response.hovered() {
                    ui.set_cursor(CursorIcon::Pointer);
                }
                if response.clicked() {
                    match apps::launch_app(&path) {
                        Ok(()) => {
                            let key = file_usage_key(&path);
                            self.usage.record(&key, links::now_unix());
                            self.trim_file_usage();
                            if let Err(error) = usage::save(&self.usage) {
                                crate::console::err(&format!("luma: {error}"));
                            }
                            ui.hide_window();
                        }
                        Err(error) => {
                            self.files_error = Some(format!("无法打开文件：{error}"));
                        }
                    }
                }
            }
        });
    }

    fn files_footer(&mut self, ui: &mut Ui<'_>) {
        ui.container(Style::row().w_fill().h(1).bg(HAIRLINE));
        let label = match self.files_status {
            FilesStatus::Idle => "文件搜索 · 无需事前索引".to_owned(),
            FilesStatus::Waiting => "正在查找…".to_owned(),
            FilesStatus::Unavailable => "Everything 未运行 · 启动后自动恢复".to_owned(),
            FilesStatus::Ready => {
                let shown = self.files_hits.len();
                let total = self.files_total;
                match self.files_elapsed {
                    Some(elapsed) => format!(
                        "显示 {shown} 项 · 共 {total} 项 · {:.1} ms",
                        elapsed.as_secs_f64() * 1000.0
                    ),
                    None => format!("显示 {shown} 项 · 共 {total} 项"),
                }
            }
        };

        ui.row()
            .w_fill()
            .h(FOOTER_H)
            .pl(20)
            .pr(20)
            .items_center()
            .gap(16)
            .children(|ui| {
                match &self.files_error {
                    Some(error) => {
                        ui.text(error)
                            .text_size(13.0)
                            .text_color(Color::hex(0xFCA5A5))
                            .truncate()
                            .w_fill();
                    }
                    None => {
                        ui.text(label)
                            .text_size(13.0)
                            .text_color(TEXT_TERTIARY)
                            .truncate()
                            .w_fill();
                    }
                }
                ui.row().gap(13).items_center().children(|ui| {
                    hint(ui, "↑↓", "选择");
                    hint(ui, "↵", "打开");
                    hint(ui, "Ctrl+↵", "定位");
                    hint(ui, "Esc", "返回");
                });
            });
    }

    // ----------------------------------------------------------------------------------------
    // Settings center (rendered inside the main window)
    // ----------------------------------------------------------------------------------------

    fn open_settings(&mut self) {
        self.screen = Screen::Settings;
        self.settings_section = SettingsSection::General;
        self.recording_hotkey = false;
        self.hotkey_released = None;
        self.hotkey_error = None;
        self.alias_editor = None;
        self.entries_filter.clear();
        self.entries_kind = EntriesKindFilter::All;
        self.entries_filter_focus = false;
        self.confirm_clear = false;
        self.settings_notice = None;
        self.settings_error = None;
    }

    /// Esc in the search view clears the typed query and returns to the overview. A second Esc
    /// hides the window.
    fn clear_query(&mut self, ui: &mut Ui<'_>) {
        self.query.clear();
        self.selected = 0;
        self.pinned_selection_visible = false;
        self.wheel_accum = 0.0;
        self.error = None;
        self.notice = None;
        self.rebuild_filtered();
        self.focus_input = true;
        ui.request_repaint();
    }

    fn back_to_search(&mut self) {
        self.screen = Screen::Search;
        self.alias_editor = None;
        self.confirm_clear = false;
        self.hotkey_error = None;
        self.settings_notice = None;
        self.settings_error = None;
        self.error = None;
        self.notice = None;
        self.focus_input = true;
        self.wheel_accum = 0.0;
        if self.query.trim().is_empty() {
            self.pinned_selection_visible = false;
        }
    }

    /// Processes keys that belong to the settings view before any widget sees them: recording
    /// captures the next key combination, otherwise Esc steps back one level (cancel recording,
    /// close the alias editor, dismiss the clear confirmation, return to search).
    fn handle_settings_keys(&mut self, ui: &mut Ui<'_>) {
        if self.recording_hotkey {
            let shortcuts: Vec<Shortcut> = ui.input().shortcuts.clone();
            if ui.input().preedit.is_empty() {
                for shortcut in shortcuts {
                    let plain = shortcut.mods == Mods::default();
                    if plain && shortcut.key == KeyCode::Named(Key::Escape) {
                        self.cancel_hotkey_recording();
                        break;
                    }
                    if plain && shortcut.key == KeyCode::Named(Key::Backspace) {
                        self.clear_hotkey_during_recording();
                        break;
                    }
                    if config::valid_hotkey(&shortcut) {
                        self.finish_hotkey_recording(shortcut);
                        break;
                    }
                    self.hotkey_error = Some(
                        "需要至少一个修饰键（Ctrl / Alt / Shift），或单独按 F1–F12".to_owned(),
                    );
                }
            }
            // Swallow every key while recording so focused widgets cannot react to the combo.
            let keys: Vec<Key> = ui.input().keys.clone();
            for key in keys {
                ui.take_key(key);
            }
            return;
        }

        if !ui.input().preedit.is_empty() {
            return;
        }
        if ui.take_key(Key::Escape) {
            if self.alias_editor.is_some() {
                self.alias_editor = None;
                self.settings_error = None;
            } else if self.confirm_clear {
                self.confirm_clear = false;
            } else {
                self.back_to_search();
            }
        }
    }

    fn render_settings(&mut self, ui: &mut Ui<'_>) {
        self.handle_settings_keys(ui);

        let mut back_clicked = false;
        let mut clicked_section: Option<SettingsSection> = None;
        let section = self.settings_section;

        theme::panel_frame(ui, |ui| {
                    ui.row()
                        .w_fill()
                        .h(HEADER_H)
                        .px(22)
                        .gap(12)
                        .items_center()
                        .drag_window()
                        .children(|ui| {
                            if ui
                                .button("返回")
                                .ghost()
                                .small()
                                .icon(IconName::ArrowLeft)
                                .tooltip("返回搜索（Esc）")
                                .clicked()
                            {
                                back_clicked = true;
                            }
                            ui.row().gap(10).items_center().children(|ui| {
                                ui.row()
                                    .size(30, 30)
                                    .center()
                                    .rounded(9)
                                    .bg(ACCENT.alpha(0.16))
                                    .children(|ui| {
                                        ui.icon(IconName::Gear).size(16).text_color(ACCENT);
                                    });
                                ui.text("设置")
                                    .text_size(17.0)
                                    .font_semibold()
                                    .text_color(TEXT_PRIMARY);
                            });
                        });
                    ui.container(Style::row().w_fill().h(1).bg(HAIRLINE));

                    ui.row().w_fill().fill().children(|ui| {
                        ui.column()
                            .w(158.0)
                            .h_fill()
                            .px(10)
                            .py(12)
                            .gap(4)
                            .children(|ui| {
                                for item in SettingsSection::ALL {
                                    let selected = section == item;
                                    let (_, resp) = ui
                                        .row()
                                        .w_fill()
                                        .h(38.0)
                                        .px(11.0)
                                        .gap(9.0)
                                        .items_center()
                                        .rounded(10)
                                        .bg(if selected {
                                            ACCENT.alpha(0.16)
                                        } else {
                                            Color::hex(0x000000).alpha(0.0)
                                        })
                                        .hover(move |style| {
                                            style.bg(if selected {
                                                ACCENT.alpha(0.20)
                                            } else {
                                                ROW_HOVER
                                            })
                                        })
                                        .children_with_response(|ui| {
                                            ui.icon(item.icon())
                                                .size(16)
                                                .text_color(if selected {
                                                    ACCENT
                                                } else {
                                                    TEXT_TERTIARY
                                                });
                                            ui.text(item.label())
                                                .text_size(14.0)
                                                .font_medium()
                                                .text_color(if selected {
                                                    Color::hex(0xFFFFFF)
                                                } else {
                                                    TEXT_SECONDARY
                                                });
                                        });
                                    if resp.hovered() {
                                        ui.set_cursor(CursorIcon::Pointer);
                                    }
                                    if resp.clicked() && !self.recording_hotkey {
                                        clicked_section = Some(item);
                                    }
                                }
                            });
                        ui.container(Style::row().w(1).h_fill().bg(HAIRLINE));
                        ui.column().fill().children(|ui| {
                            ui.scroll()
                                .fill()
                                .px(20)
                                .py(16)
                                .gap(12)
                                .scrollbar(Scrollbar::Auto)
                                .children(|ui| match section {
                                    SettingsSection::General => self.settings_general(ui),
                                    SettingsSection::Entries => self.settings_entries(ui),
                                    SettingsSection::Data => self.settings_data(ui),
                                    SettingsSection::About => self.settings_about(ui),
                                });
                        });
                    });

                    ui.container(Style::row().w_fill().h(1).bg(HAIRLINE));
                    self.settings_footer(ui);
        });

        if back_clicked {
            if self.recording_hotkey {
                self.cancel_hotkey_recording();
            } else if self.alias_editor.is_some() {
                self.alias_editor = None;
                self.settings_error = None;
            } else if self.confirm_clear {
                self.confirm_clear = false;
            } else {
                self.back_to_search();
            }
        }
        if let Some(section) = clicked_section
            && self.settings_section != section
        {
            self.settings_section = section;
            self.hotkey_error = None;
            self.settings_notice = None;
            self.settings_error = None;
            self.confirm_clear = false;
            self.alias_editor = None;
        }
    }

    fn settings_footer(&self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .h(FOOTER_H)
            .px(20)
            .items_center()
            .gap(16)
            .children(|ui| {
                if let Some(error) = &self.settings_error {
                    ui.text(error)
                        .text_size(13.0)
                        .text_color(DANGER_TEXT)
                        .truncate()
                        .w_fill();
                } else if let Some(notice) = &self.settings_notice {
                    ui.text(notice)
                        .text_size(13.0)
                        .text_color(ACCENT)
                        .truncate()
                        .w_fill();
                } else if self.recording_hotkey {
                    ui.text("正在录制热键：请按下新的组合键")
                        .text_size(13.0)
                        .text_color(ACCENT)
                        .truncate()
                        .w_fill();
                } else {
                    let text = match self.settings_section {
                        SettingsSection::General => "修改会立即保存到 config.json",
                        SettingsSection::Entries => "隐藏的条目不会出现在空查询与搜索结果中",
                        SettingsSection::Data => "使用记录保存在 usage.json，与网址和设置相互独立",
                        SettingsSection::About => "Luma 启动器 · 常驻后台、键盘优先",
                    };
                    ui.text(text)
                        .text_size(13.0)
                        .text_color(TEXT_TERTIARY)
                        .truncate()
                        .w_fill();
                }

                ui.row().gap(13).items_center().children(|ui| {
                    if self.settings_section == SettingsSection::Entries
                        && self.alias_editor.is_some()
                    {
                        hint(ui, "↵", "保存");
                        hint(ui, "Esc", "取消");
                    } else if self.recording_hotkey {
                        hint(ui, "Esc", "取消录制");
                        hint(ui, "Backspace", "清除热键");
                    } else {
                        hint(ui, "Esc", "返回搜索");
                    }
                });
            });
    }

    fn settings_general(&mut self, ui: &mut Ui<'_>) {
        let mut start_recording = false;
        let mut cancel_recording = false;
        let mut reset_default = false;
        let mut clear_requested = false;
        let mut autostart_change: Option<bool> = None;
        let mut engine_change: Option<SearchEngine> = None;
        let mut file_search_change: Option<bool> = None;
        // The switch greys out when Everything is missing, so the probe has to be fresh here.
        if self.config.file_search {
            self.refresh_files_ready();
        }

        let recording = self.recording_hotkey;
        let configured = self.config.hotkey.clone();
        let effective = self.shortcut.as_ref().map(|active| active.label.clone());
        let hotkey_error = self.hotkey_error.clone();
        let fallback_from = self.hotkey_fallback_from.clone();

        settings_card(ui, |ui| {
            ui.row().w_fill().gap(16).items_center().children(|ui| {
                let status = if recording {
                    "正在录制：请按下新的组合键…".to_owned()
                } else {
                    match (&configured, &effective) {
                        (HotkeySetting::Disabled, _) => "当前未绑定全局热键".to_owned(),
                        (_, Some(active)) => format!("当前生效：{active}"),
                        (_, None) => "当前未生效（可能被其他程序占用）".to_owned(),
                    }
                };
                // The whole label block is the recording trigger, so the card keeps the same
                // left-title/right-actions layout as the other general settings.
                let (_, area) = ui
                    .column()
                    .gap(6.0)
                    .w_fill()
                    .children_with_response(|ui| {
                        ui.text("唤起热键")
                            .text_size(14.5)
                            .font_medium()
                            .text_color(TEXT_PRIMARY);
                        ui.text(status)
                            .text_size(12.5)
                            .text_color(if recording { ACCENT } else { TEXT_TERTIARY })
                            .truncate()
                            .w_fill();
                    });
                if area.hovered() {
                    ui.set_cursor(CursorIcon::Pointer);
                }
                ui.tooltip(
                    &area,
                    if recording {
                        "点击取消录制（Esc）"
                    } else {
                        "点击录制新的热键"
                    },
                );
                if area.clicked() {
                    if recording {
                        cancel_recording = true;
                    } else {
                        start_recording = true;
                    }
                }
                ui.row().gap(8).items_center().children(|ui| {
                    if recording {
                        if ui
                            .button("取消录制")
                            .primary()
                            .tooltip("取消录制新的热键（Esc）")
                            .clicked()
                        {
                            cancel_recording = true;
                        }
                    } else {
                        if ui
                            .button("恢复默认")
                            .outline()
                            .tooltip("依次尝试 Alt+Space、Ctrl+Alt+Space、Ctrl+Shift+Space")
                            .clicked()
                        {
                            reset_default = true;
                        }
                        if ui
                            .button("清除热键")
                            .outline()
                            .tooltip("清除后可通过托盘图标打开")
                            .clicked()
                        {
                            clear_requested = true;
                        }
                    }
                });
            });
            if !recording
                && let Some(fallback) = &fallback_from
            {
                ui.text(format!(
                    "配置的热键 {fallback} 当前被占用，已临时使用默认热键"
                ))
                .text_size(12.0)
                .text_color(DANGER_TEXT)
                .truncate()
                .w_fill();
            }
            // Validation errors stay visible while recording so a rejected combination explains
            // itself and the user can retry or cancel.
            if let Some(error) = &hotkey_error {
                ui.text(error)
                    .text_size(12.0)
                    .text_color(DANGER_TEXT)
                    .truncate()
                    .w_fill();
            }
        });

        let mut autostart_on = autostart::is_enabled();
        settings_card(ui, |ui| {
            ui.row().w_fill().items_center().gap(16).children(|ui| {
                ui.column().gap(6.0).w_fill().children(|ui| {
                    ui.text("开机自动启动")
                        .text_size(14.5)
                        .font_medium()
                        .text_color(TEXT_PRIMARY);
                    ui.text("登录 Windows 后在后台自动运行，不弹出主窗口")
                        .text_size(12.0)
                        .text_color(TEXT_TERTIARY)
                        .truncate()
                        .w_fill();
                });
                if ui
                    .switch(&mut autostart_on, "")
                    .tooltip("写入当前用户的启动项")
                    .changed()
                {
                    autostart_change = Some(autostart_on);
                }
            });
        });

        let mut engine = self.config.search_engine;
        let engine_options: Vec<(SearchEngine, &'static str)> = SearchEngine::ALL
            .iter()
            .map(|engine| (*engine, engine.label()))
            .collect();
        let mut rescan_interval = self.config.rescan_interval;
        let rescan_options: Vec<(RescanInterval, &'static str)> = RescanInterval::ALL
            .iter()
            .map(|value| (*value, value.label()))
            .collect();
        let mut rescan_change: Option<RescanInterval> = None;
        settings_card(ui, |ui| {
            ui.row().w_fill().items_center().gap(16).children(|ui| {
                ui.column().gap(6.0).w_fill().children(|ui| {
                    ui.text("应用列表刷新")
                        .text_size(14.5)
                        .font_medium()
                        .text_color(TEXT_PRIMARY);
                    ui.text("呼出时检查是否有新安装的应用，结果没变就不重绘")
                        .text_size(12.0)
                        .text_color(TEXT_TERTIARY)
                        .truncate()
                        .w_fill();
                });
                if ui
                    .select(&mut rescan_interval, &rescan_options)
                    .w(130.0)
                    .changed()
                {
                    rescan_change = Some(rescan_interval);
                }
            });
        });
        settings_card(ui, |ui| {
            ui.row().w_fill().items_center().gap(16).children(|ui| {
                ui.column().gap(6.0).w_fill().children(|ui| {
                    ui.text("默认搜索引擎")
                        .text_size(14.5)
                        .font_medium()
                        .text_color(TEXT_PRIMARY);
                    ui.text("列表没有任何匹配结果时，按 Enter 用默认浏览器搜索")
                        .text_size(12.0)
                        .text_color(TEXT_TERTIARY)
                        .truncate()
                        .w_fill();
                });
                if ui
                    .select(&mut engine, &engine_options)
                    .w(130.0)
                    .changed()
                {
                    engine_change = Some(engine);
                }
            });
        });

        // Whole-disk search stays visible even when Everything is missing, so the feature is
        // discoverable; the switch is disabled and the caption says what to do about it.
        let mut file_search_on = self.config.file_search;
        let files_ready = self.files_ready;
        settings_card(ui, |ui| {
            ui.row().w_fill().items_center().gap(16).children(|ui| {
                ui.column().gap(6.0).w_fill().children(|ui| {
                    ui.text("全盘文件搜索")
                        .text_size(14.5)
                        .font_medium()
                        .text_color(if files_ready { TEXT_PRIMARY } else { TEXT_TERTIARY });
                    ui.text(if files_ready {
                        "搜索结果里多一行「在文件中查找」，回车进入独立模式，不索引、不常驻内存"
                    } else {
                        "需要正在运行的 Everything：安装并启动后会自动恢复"
                    })
                    .text_size(12.0)
                    .text_color(if files_ready { TEXT_TERTIARY } else { DANGER_TEXT })
                    .truncate()
                    .w_fill();
                });
                let mut toggled = false;
                ui.row().disabled(!files_ready).children(|ui| {
                    let tip = if files_ready {
                        "写入 config.json 的 file_search"
                    } else {
                        "未检测到 Everything"
                    };
                    if ui.switch(&mut file_search_on, "").tooltip(tip).changed() {
                        toggled = true;
                    }
                });
                if toggled {
                    file_search_change = Some(file_search_on);
                }
            });
        });

        if start_recording {
            self.begin_hotkey_recording();
        }
        if cancel_recording {
            self.cancel_hotkey_recording();
        }
        if reset_default {
            self.reset_hotkey_default();
        }
        if clear_requested {
            self.disable_hotkey();
        }
        if let Some(enabled) = autostart_change {
            match autostart::set_enabled(enabled) {
                Ok(()) => {
                    self.settings_error = None;
                    self.settings_notice = Some(if enabled {
                        "已开启开机自启".to_owned()
                    } else {
                        "已关闭开机自启".to_owned()
                    });
                }
                Err(error) => {
                    self.settings_notice = None;
                    self.settings_error = Some(format!("无法修改开机自启：{error}"));
                }
            }
        }
        if let Some(engine) = engine_change {
            self.set_search_engine(engine);
        }
        if let Some(interval) = rescan_change {
            self.set_rescan_interval(interval);
        }
        if let Some(enabled) = file_search_change {
            self.set_file_search(enabled);
        }
    }

    /// Persists the whole-disk search switch.
    fn set_file_search(&mut self, enabled: bool) {
        if self.config.file_search == enabled {
            return;
        }
        let before = self.config.clone();
        self.config.file_search = enabled;
        if let Err(error) = config::save(&self.config) {
            self.config = before;
            self.settings_notice = None;
            self.settings_error = Some(format!("无法保存设置：{error}"));
            return;
        }
        self.candidate_selected = false;
        self.settings_error = None;
        self.settings_notice = Some(if enabled {
            "已开启全盘文件搜索：搜索结果首行多出「在文件中查找」".to_owned()
        } else {
            "已关闭全盘文件搜索".to_owned()
        });
    }

    /// Persists the automatic rescan period chosen in the settings center.
    fn set_rescan_interval(&mut self, interval: RescanInterval) {
        if self.config.rescan_interval == interval {
            return;
        }
        let before = self.config.clone();
        self.config.rescan_interval = interval;
        if let Err(error) = config::save(&self.config) {
            self.config = before;
            self.settings_notice = None;
            self.settings_error = Some(format!("无法保存设置：{error}"));
            return;
        }
        self.settings_error = None;
        // Switching to a period is the moment the user expects the new behaviour to apply, so the
        // throttle window restarts instead of waiting out the old interval.
        self.last_rescan_request = None;
        self.rescan_failures = 0;
        self.settings_notice = Some(match interval.period() {
            Some(_) => format!("应用列表已设为呼出时检查，间隔 {}", interval.label()),
            None => "已关闭自动刷新，仅在启动和手动刷新时更新".to_owned(),
        });
    }

    fn set_search_engine(&mut self, engine: SearchEngine) {
        if self.config.search_engine == engine {
            return;
        }
        let before = self.config.clone();
        self.config.search_engine = engine;
        if let Err(error) = config::save(&self.config) {
            self.config = before;
            self.settings_notice = None;
            self.settings_error = Some(format!("无法保存设置：{error}"));
            return;
        }
        self.settings_error = None;
        self.settings_notice = Some(format!("默认搜索引擎已设为 {}", engine.label()));
    }

    fn settings_entries(&mut self, ui: &mut Ui<'_>) {
        if self.alias_editor.is_some() {
            self.alias_editor_view(ui);
            return;
        }

        let mut open_alias: Option<(String, String)> = None;
        let mut toggle_hide: Option<(String, String, bool)> = None;
        let mut clear_filter = false;
        let focus_filter = std::mem::take(&mut self.entries_filter_focus);

        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.row()
                .w_fill()
                .h(36.0)
                .rounded(10)
                .bg(theme::INPUT_BG)
                .border(1, HAIRLINE)
                .px(11)
                .gap(8)
                .items_center()
                .children(|ui| {
                    ui.icon(IconName::Search).size(15).text_color(PLACEHOLDER);
                    let input_theme = theme::panel_search_theme(&ui.theme());
                    let input = ui.with_theme(input_theme, |ui| {
                        ui.text_input(&mut self.entries_filter)
                            .unframed()
                            .w_fill()
                            .response()
                    });
                    if focus_filter {
                        ui.focus(&input);
                    }
                    if !self.entries_filter.is_empty() {
                        let (_, clear_resp) = ui
                            .row()
                            .size(20, 20)
                            .center()
                            .rounded(6)
                            .hover(|style| style.bg(ROW_HOVER))
                            .children_with_response(|ui| {
                                ui.icon(IconName::Close).size(11).text_color(TEXT_TERTIARY);
                            });
                        if clear_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if clear_resp.clicked() {
                            clear_filter = true;
                        }
                    }
                });
        });
        if clear_filter {
            self.entries_filter.clear();
            self.entries_filter_focus = true;
        }

        // The filter searches entry names only; the category dropdown narrows the list by
        // kind so typing a kind name is never needed to browse one category.
        let mut kind_filter = self.entries_kind;
        let kind_options: Vec<(EntriesKindFilter, &'static str)> = EntriesKindFilter::ALL
            .iter()
            .map(|kind| (*kind, kind.label()))
            .collect();
        let query = self.entries_filter.trim().to_lowercase();
        let indices: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                kind_filter.matches(row.kind)
                    && (query.is_empty() || row.name.to_lowercase().contains(&query))
            })
            .map(|(index, _)| index)
            .collect();
        let total = self
            .rows
            .iter()
            .filter(|row| kind_filter.matches(row.kind))
            .count();
        let hidden_count = self
            .rows
            .iter()
            .filter(|row| kind_filter.matches(row.kind) && row.hidden)
            .count();
        let alias_count = self
            .rows
            .iter()
            .filter(|row| {
                kind_filter.matches(row.kind)
                    && !self.config.aliases_for(&row.stable_key()).is_empty()
            })
            .count();
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            ui.text(format!(
                "共 {total} 项 · 已隐藏 {hidden_count} 项 · 已设别名 {alias_count} 项"
            ))
            .text_size(12.0)
            .text_color(TEXT_TERTIARY)
            .w_fill();
            ui.select(&mut kind_filter, &kind_options).w(118.0);
        });
        self.entries_kind = kind_filter;

        if indices.is_empty() {
            ui.column()
                .w_fill()
                .py(36)
                .items_center()
                .gap(8)
                .children(|ui| {
                    ui.icon(IconName::Search).size(22).text_color(TEXT_TERTIARY);
                    ui.text("没有匹配的条目")
                        .text_size(13.5)
                        .text_color(TEXT_TERTIARY);
                });
            return;
        }

        ui.scroll()
            .w_fill()
            .fill()
            .gap(2)
            .scrollbar(Scrollbar::Auto)
            .children(|ui| {
                for index in indices {
                    let Some(row) = self.rows.get(index) else {
                        continue;
                    };
                    let key = row.stable_key();
                    let hidden = row.hidden;
                    let aliases = self.config.aliases_for(&key);
                    let alias_count = aliases.len();
                    let alias_text = aliases.join("、");
                    ui.row()
                        .w_fill()
                        .h(46.0)
                        .px(10.0)
                        .gap(10.0)
                        .items_center()
                        .rounded(10.0)
                        .hover(|style| style.bg(ROW_HOVER))
                        .children(|ui| {
                            row_icon_slot(ui, row, &self.apps, &self.panel);
                            ui.column().gap(1).w_fill().children(|ui| {
                                ui.row().gap(6).items_center().w_fill().children(|ui| {
                                    ui.text(&row.name)
                                        .text_size(14.0)
                                        .font_medium()
                                        .text_color(if hidden {
                                            TEXT_TERTIARY
                                        } else {
                                            TEXT_PRIMARY
                                        })
                                        .truncate()
                                        .w_fill();
                                    if hidden {
                                        ui.text("已隐藏").text_size(11.0).text_color(ACCENT);
                                    }
                                });
                                let detail = if alias_count > 0 {
                                    format!("别名：{alias_text}")
                                } else if hidden {
                                    "不会出现在空查询与搜索结果中".to_owned()
                                } else {
                                    "未设置别名".to_owned()
                                };
                                ui.text(detail)
                                    .text_size(11.5)
                                    .text_color(TEXT_TERTIARY)
                                    .truncate()
                                    .w_fill();
                            });
                            // Match the small ghost buttons' 26 px height and 13 px type so the
                            // kind tag lines up with 别名 / 隐藏 on the right.
                            ui.row().h(26.0).items_center().children(|ui| {
                                ui.text(row.tag())
                                    .text_size(13.0)
                                    .text_color(PLACEHOLDER);
                            });
                            if ui
                                .button("别名")
                                .ghost()
                                .small()
                                .tooltip("编辑搜索别名")
                                .clicked()
                            {
                                open_alias = Some((key.to_owned(), row.name.clone()));
                            }
                            if ui
                                .button(if hidden { "显示" } else { "隐藏" })
                                .ghost()
                                .small()
                                .tooltip(if hidden {
                                    "重新显示该条目"
                                } else {
                                    "从搜索与空查询列表中隐藏"
                                })
                                .clicked()
                            {
                                toggle_hide = Some((key.to_owned(), row.name.clone(), !hidden));
                            }
                        });
                }
            });

        if let Some((key, name)) = open_alias {
            let text = self.config.aliases_for(&key).join(", ");
            self.alias_editor = Some(AliasEditor {
                key,
                name,
                text,
                error: None,
                focus: true,
            });
            self.settings_error = None;
            self.settings_notice = None;
        }
        if let Some((key, name, hidden)) = toggle_hide {
            self.toggle_entry_hidden(&key, &name, hidden);
        }
    }

    fn toggle_entry_hidden(&mut self, key: &str, name: &str, hidden: bool) {
        let before = self.config.clone();
        self.config.set_hidden(key, hidden);
        if let Err(error) = config::save(&self.config) {
            self.config = before;
            self.settings_notice = None;
            self.settings_error = Some(format!("无法保存设置：{error}"));
            return;
        }
        self.settings_error = None;
        self.rebuild_rows();
        self.rebuild_filtered();
        self.settings_notice = Some(if hidden {
            format!("已隐藏 {name}")
        } else {
            format!("已重新显示 {name}")
        });
    }

    fn alias_editor_view(&mut self, ui: &mut Ui<'_>) {
        let Some(mut editor) = self.alias_editor.take() else {
            return;
        };
        let mut save = false;
        let mut cancel = false;
        let mut focus = std::mem::take(&mut editor.focus);
        if ui.input().preedit.is_empty() && ui.take_key(Key::Enter) {
            save = true;
        }

        ui.column().w_fill().gap(12).children(|ui| {
            ui.row().w_fill().items_center().gap(10).children(|ui| {
                ui.icon(IconName::Tag).size(17).text_color(ACCENT);
                ui.column().gap(1).w_fill().children(|ui| {
                    ui.text(format!("编辑别名 · {}", editor.name))
                        .text_size(15.0)
                        .font_medium()
                        .text_color(TEXT_PRIMARY)
                        .truncate()
                        .w_fill();
                    ui.text("别名只追加为搜索关键词，不改变原名与显示顺序")
                        .text_size(12.0)
                        .text_color(TEXT_TERTIARY)
                        .truncate()
                        .w_fill();
                });
            });

            settings_card(ui, |ui| {
                ui.text("别名（用逗号分隔）")
                    .text_size(12.5)
                    .text_color(TEXT_SECONDARY);
                let input_theme = theme::panel_search_theme(&ui.theme());
                let input = ui.with_theme(input_theme, |ui| {
                    ui.text_input(&mut editor.text)
                        .placeholder("例如：浏览器, 上网, chrome")
                        .w_fill()
                        .response()
                });
                if focus {
                    ui.focus(&input);
                    focus = false;
                }
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(format!(
                        "最多 {} 个，每个不超过 {} 个字符",
                        config::MAX_ALIASES,
                        config::MAX_ALIAS_CHARS
                    ))
                    .text_size(11.5)
                    .text_color(TEXT_TERTIARY)
                    .w_fill();
                    ui.text(format!("{} 字符", editor.text.chars().count()))
                        .text_size(11.5)
                        .text_color(PLACEHOLDER);
                });
                if let Some(error) = &editor.error {
                    ui.text(error)
                        .text_size(12.0)
                        .text_color(DANGER_TEXT)
                        .w_fill();
                }
            });

            ui.row().w_fill().gap(10).items_center().children(|ui| {
                if ui
                    .button("保存")
                    .primary()
                    .small()
                    .icon(IconName::Check)
                    .clicked()
                {
                    save = true;
                }
                if ui.button("取消").ghost().small().clicked() {
                    cancel = true;
                }
            });
        });

        if save {
            self.alias_editor = Some(editor);
            self.save_alias_editor();
            return;
        }
        if cancel {
            self.settings_error = None;
            return;
        }
        editor.focus = focus;
        self.alias_editor = Some(editor);
    }

    fn save_alias_editor(&mut self) {
        let Some(editor) = self.alias_editor.as_mut() else {
            return;
        };
        let parsed = match config::parse_alias_text(&editor.text) {
            Ok(aliases) => aliases,
            Err(error) => {
                editor.error = Some(error.to_string());
                editor.focus = true;
                return;
            }
        };
        let key = editor.key.clone();
        let name = editor.name.clone();
        let before = self.config.clone();
        self.config.set_aliases(&key, parsed);
        if let Err(error) = config::save(&self.config) {
            self.config = before;
            if let Some(editor) = self.alias_editor.as_mut() {
                editor.error = Some(format!("无法保存设置：{error}"));
                editor.focus = true;
            }
            return;
        }
        self.alias_editor = None;
        self.rebuild_rows();
        self.rebuild_filtered();
        self.settings_error = None;
        self.settings_notice = Some(format!("已更新 {name} 的别名"));
    }

    fn clear_usage(&mut self) {
        let before = self.usage.clone();
        self.usage = UsageBook::default();
        if let Err(error) = usage::save(&self.usage) {
            self.usage = before;
            self.settings_notice = None;
            self.settings_error = Some(format!("无法清除使用记录：{error}"));
            return;
        }
        self.confirm_clear = false;
        self.settings_error = None;
        self.settings_notice = Some("已清除使用记录与固定项".to_owned());
        self.rebuild_filtered();
    }

    fn settings_data(&mut self, ui: &mut Ui<'_>) {
        let mut request_clear = false;
        let mut confirm_clear = false;
        let mut cancel_clear = false;
        let mut open_dir = false;

        let clearing = self.confirm_clear;
        let recorded = self.usage.recorded_count();
        let pinned = self
            .rows
            .iter()
            .filter(|row| !row.hidden && self.usage.is_pinned(&row.stable_key()))
            .count();
        let dir = links::config_dir();
        let portable = links::is_portable();
        let mode_label = if portable {
            "便携版 · 数据随程序目录保存"
        } else {
            "安装版 · 数据保存在用户配置目录"
        };

        settings_card(ui, |ui| {
            ui.text("使用记录与固定项")
                .text_size(14.5)
                .font_medium()
                .text_color(TEXT_PRIMARY);
            ui.text("记录每次成功启动的次数与时间用于排序；固定项显示在空查询页面顶部")
                .text_size(12.0)
                .text_color(TEXT_TERTIARY)
                .truncate()
                .w_fill();
            // Default (medium) size keeps the danger button a rounded rectangle (height 32,
            // radius 12); the small size at 24 px with the same radius rendered as a pill.
            ui.row().gap(16).items_center().children(|ui| {
                ui.text(format!("已记录 {recorded} 个条目 · 已固定 {pinned} 项"))
                    .text_size(12.5)
                    .text_color(TEXT_SECONDARY)
                    .w_fill();
                if ui
                    .button("清除使用记录与固定…")
                    .danger()
                    .icon(IconName::Trash)
                    .clicked()
                {
                    request_clear = true;
                }
            });
            if clearing {
                ui.container(
                    Style::column()
                        .w_fill()
                        .p(12)
                        .gap(8)
                        .rounded(10)
                        .bg(DANGER_TEXT.alpha(0.08))
                        .border(1, DANGER_TEXT.alpha(0.30)),
                )
                .children(|ui| {
                    ui.text("确定清除全部使用记录与固定项吗？此操作不可恢复，不影响网址、别名与隐藏设置。")
                        .text_size(12.5)
                        .text_color(DANGER_TEXT)
                        .truncate()
                        .w_fill();
                    ui.row().gap(8).children(|ui| {
                        if ui.button("确认清除").danger().small().clicked() {
                            confirm_clear = true;
                        }
                        if ui.button("取消").ghost().small().clicked() {
                            cancel_clear = true;
                        }
                    });
                });
            }
        });

        settings_card(ui, |ui| {
            ui.text("配置与数据文件")
                .text_size(14.5)
                .font_medium()
                .text_color(TEXT_PRIMARY);
            ui.text("链接数据、使用记录和设置分别保存，互不影响")
                .text_size(12.0)
                .text_color(TEXT_TERTIARY);
            for (name, file) in [
                ("网址数据", "links.json"),
                ("使用记录", "usage.json"),
                ("设置", "config.json"),
            ] {
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.text(name).text_size(12.5).text_color(TEXT_SECONDARY).w(66.0);
                    ui.text(dir.join(file).display().to_string())
                        .text_size(12.0)
                        .text_color(PLACEHOLDER)
                        .truncate()
                        .w_fill();
                });
            }
            ui.row().w_fill().gap(10).items_center().children(|ui| {
                ui.text("运行模式").text_size(12.5).text_color(TEXT_SECONDARY).w(66.0);
                ui.text(mode_label)
                    .text_size(12.0)
                    .text_color(PLACEHOLDER)
                    .truncate()
                    .w_fill();
            });
            ui.row().w_fill().gap(8).children(|ui| {
                if ui
                    .button("打开配置目录")
                    .outline()
                    .small()
                    .icon(IconName::FolderOpen)
                    .clicked()
                {
                    open_dir = true;
                }
            });
        });

        if request_clear {
            self.confirm_clear = true;
            self.settings_notice = None;
            self.settings_error = None;
        }
        if cancel_clear {
            self.confirm_clear = false;
        }
        if confirm_clear {
            self.clear_usage();
        }
        if open_dir {
            let directory = links::config_dir();
            let _ = std::fs::create_dir_all(&directory);
            if let Err(error) = settings::open_directory(&directory) {
                self.settings_notice = None;
                self.settings_error = Some(format!("无法打开配置目录：{error}"));
            }
        }
    }

    fn settings_about(&mut self, ui: &mut Ui<'_>) {
        let app_count = self
            .rows
            .iter()
            .filter(|row| row.kind == EntryKind::Application && !row.hidden)
            .count();
        let link_count = self
            .rows
            .iter()
            .filter(|row| row.kind == EntryKind::Link && !row.hidden)
            .count();
        let setting_count = settings::CATALOG.len();
        let effective = self.shortcut.as_ref().map(|active| active.label.clone());
        let autostart_on = autostart::is_enabled();
        let search_engine = self.config.search_engine;
        let dir = links::config_dir().display().to_string();
        let mode_label = if links::is_portable() { "便携版" } else { "安装版" };
        let icon = theme::app_icon();

        settings_card(ui, |ui| {
            ui.row().w_fill().gap(14).items_center().children(|ui| {
                ui.image(&icon).size(46, 46).alt("Luma");
                ui.column().gap(2).children(|ui| {
                    ui.text(APP_NAME)
                        .text_size(17.0)
                        .font_semibold()
                        .text_color(TEXT_PRIMARY);
                    ui.text(format!("版本 v{}", env!("CARGO_PKG_VERSION")))
                        .text_size(12.5)
                        .text_color(TEXT_TERTIARY);
                });
            });
            ui.text("常驻后台、键盘优先的桌面启动器：快速打开应用、自定义网址与系统设置。")
                .text_size(12.5)
                .text_color(TEXT_SECONDARY)
                .truncate()
                .w_fill();
            ui.row().w_fill().gap(10).children(|ui| {
                stat_chip(ui, "应用", app_count);
                stat_chip(ui, "网址", link_count);
                stat_chip(ui, "系统设置", setting_count);
            });
        });

        settings_card(ui, |ui| {
            ui.text("运行状态")
                .text_size(14.5)
                .font_medium()
                .text_color(TEXT_PRIMARY);
            info_line(ui, "唤起热键", effective.as_deref().unwrap_or("未设置"));
            info_line(
                ui,
                "开机自启",
                if autostart_on { "已开启" } else { "已关闭" },
            );
            info_line(ui, "默认搜索引擎", search_engine.label());
            info_line(ui, "运行模式", mode_label);
            info_line(ui, "配置目录", &dir);
        });

        settings_card(ui, |ui| {
            ui.text("快捷键")
                .text_size(14.5)
                .font_medium()
                .text_color(TEXT_PRIMARY);
            info_line(ui, "唤起热键", "唤起 / 隐藏启动器（可在「通用」中修改）");
            info_line(ui, "Ctrl + ,", "打开网址精灵");
            info_line(ui, "Ctrl + D", "固定 / 取消固定当前条目");
            info_line(ui, "Ctrl + 1…9", "打开第 N 个固定条目");
            info_line(ui, "Enter", "打开选中的条目");
        });
    }
}

/// Adds an entry's configured aliases to its search keywords and records its hidden state.
fn apply_config_to_row(row: &mut LauncherRow, config: &Config) {
    row.hidden = config.is_hidden(&row.key);
    let aliases: Vec<String> = config.aliases_for(&row.key).to_vec();
    let mut added = false;
    for alias in aliases {
        if !row
            .keywords
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&alias))
        {
            row.keywords.push(alias);
            added = true;
        }
    }
    if added {
        row.refresh_search();
    }
}

/// A card surface used by all settings sections.
fn settings_card<'a>(ui: &mut Ui<'a>, f: impl FnOnce(&mut Ui<'a>)) {
    ui.column()
        .w_fill()
        .p(16.0)
        .gap(9.0)
        .rounded(14.0)
        .bg(theme::CARD_BG)
        .border(1, theme::CARD_BORDER)
        .children(f);
}

fn info_line(ui: &mut Ui<'_>, label: &str, value: &str) {
    ui.row().w_fill().gap(10).items_center().children(|ui| {
        ui.text(label)
            .text_size(12.5)
            .text_color(TEXT_TERTIARY)
            .w(150.0);
        ui.text(value)
            .text_size(12.5)
            .text_color(TEXT_SECONDARY)
            .truncate()
            .w_fill();
    });
}

fn stat_chip(ui: &mut Ui<'_>, label: &str, count: usize) {
    ui.row()
        .gap(6)
        .items_center()
        .px(10)
        .py(5)
        .rounded(9)
        .bg(FALLBACK_TILE_BG)
        .border(1, FALLBACK_TILE_BORDER)
        .children(|ui| {
            ui.text(count.to_string())
                .text_size(14.0)
                .font_semibold()
                .text_color(TEXT_PRIMARY);
            ui.text(label).text_size(11.5).text_color(TEXT_TERTIARY);
        });
}

/// Toggles the pin on `rows[row_index]`. When pinning a new entry while the pinned list is
/// full, stale pins that no longer resolve to a row are dropped first so removed apps or links
/// cannot block the limit forever; otherwise stale pins are kept and return automatically.
fn toggle_row_pin(
    usage: &mut UsageBook,
    rows: &[LauncherRow],
    row_index: usize,
) -> Option<PinOutcome> {
    let key = rows.get(row_index)?.stable_key();
    if !usage.is_pinned(key) && usage.pinned_keys().len() >= PINNED_LIMIT {
        let live: Vec<String> = rows
            .iter()
            .filter(|row| !row.hidden)
            .map(|row| row.stable_key().to_owned())
            .collect();
        usage.retain_pinned(|pinned| live.iter().any(|candidate| candidate == pinned));
    }
    Some(usage.toggle_pin(key))
}

/// Trimmed query when it is non-empty; whitespace-only queries count as empty and never
/// trigger the fallback web search.
fn web_fallback_query(query: &str) -> Option<&str> {
    let trimmed = query.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Label of the single fallback row, e.g. `用 必应 搜索 “rust 异步”`.
fn web_search_label(engine: SearchEngine, query: &str) -> String {
    format!("用 {} 搜索 “{}”", engine.label(), query.trim())
}

/// Converts vertical wheel travel into whole selection steps, one row per [`WHEEL_ROW_STEP`]
/// logical pixels. Positive deltas scroll down toward later entries, negative ones up; partial
/// travel stays in `accum` so trackpads and slow wheels add up smoothly.
/// Outer window height the pinned grid needs, apart from the grid itself: shadow gutters,
/// header, hairline, body padding, pinned caption and footer.
fn compact_base_height() -> f32 {
    SHADOW_MARGIN * 2.0 + HEADER_H + 1.0 + BODY_PAD_Y * 2.0 + PINNED_CAPTION_H + 1.0 + FOOTER_H
}

/// Height of the pinned grid for `count` tiles; zero pins take no room.
fn pinned_grid_height(count: usize) -> f32 {
    let rows = count.div_ceil(PINNED_GRID_COLS) as f32;
    rows * PINNED_TILE_H + (rows - 1.0) * PINNED_GRID_GAP
}

/// Selection target in a left-to-right grid of `cols` columns holding `len` items.
fn grid_target(len: usize, cols: usize, current: usize, dx: isize, dy: isize) -> usize {
    if len == 0 || cols == 0 {
        return 0;
    }
    let current = current.min(len - 1);
    if dy != 0 {
        let rows = len.div_ceil(cols);
        let row = ((current / cols) as isize + dy).clamp(0, rows as isize - 1) as usize;
        let last_col = if row + 1 == rows { (len - 1) % cols } else { cols - 1 };
        let col = (current % cols).min(last_col);
        (row * cols + col).min(len - 1)
    } else if dx != 0 {
        (current as isize + dx).clamp(0, len as isize - 1) as usize
    } else {
        current
    }
}

fn drain_wheel_steps(accum: &mut f32, delta: f32) -> isize {
    *accum += delta;
    let mut steps = 0isize;
    while *accum >= WHEEL_ROW_STEP {
        *accum -= WHEEL_ROW_STEP;
        steps += 1;
    }
    while *accum <= -WHEEL_ROW_STEP {
        *accum += WHEEL_ROW_STEP;
        steps -= 1;
    }
    steps
}

/// Builds the selectable rows and their zones for `query`.
///
/// An empty query shows only the pinned zone, in pin order; the full inventory (applications,
/// links and settings) stays out of the default view and joins the list as soon as the user
/// types a query. Stale pins that match no visible row are skipped without being removed. A
/// non-empty query uses the shared relevance ranking, with usage only breaking ties inside one
/// score tier.
fn build_filtered(
    rows: &[LauncherRow],
    usage: &UsageBook,
    query: &str,
    now_unix: i64,
) -> (Vec<usize>, Vec<RowZone>) {
    if query.trim().is_empty() {
        let timer = profile::start(Sec::OverviewBuild);
        let pinned = pinned_rows(rows, usage);
        profile::stop(Sec::OverviewBuild, timer);
        return pinned;
    }
    let timer = profile::start(Sec::SearchFilter);
    let mut filtered = apps::filter_items_prepared(
        rows,
        |row| row.name.as_str(),
        |row| row.keywords.as_slice(),
        |row| &row.search,
        query,
        |index| {
            rows.get(index)
                .map_or(0.0, |row| usage.score(row.stable_key(), now_unix))
        },
    );
    // Hidden entries never take part in search ranking or results.
    filtered.retain(|&index| rows.get(index).is_some_and(|row| !row.hidden));
    let zones = vec![RowZone::Search; filtered.len()];
    profile::stop(Sec::SearchFilter, timer);
    (filtered, zones)
}

/// What a rescan result means relative to the live list.
#[derive(Debug, Default, PartialEq, Eq)]
struct ScanChanges {
    /// Same entries, same names, same keywords: the merge can be skipped entirely.
    unchanged: bool,
    added: usize,
    removed: usize,
    first_added: Option<String>,
}

/// Compares a rescan result with the live list by identity, ignoring order (the scan sorts by
/// name, so an unchanged set always arrives in the same order anyway).
fn scan_changes(old: &[AppEntry], new: &[AppInfo]) -> ScanChanges {
    let unchanged = new.len() == old.len()
        && new.iter().zip(old).all(|(fresh, current)| {
            fresh.id == current.info.id
                && fresh.name == current.info.name
                && fresh.keywords == current.info.keywords
        });
    if unchanged {
        return ScanChanges {
            unchanged: true,
            ..ScanChanges::default()
        };
    }
    let known: HashSet<u64> = old.iter().map(|entry| entry.info.id).collect();
    let fresh: HashSet<u64> = new.iter().map(|info| info.id).collect();
    ScanChanges {
        unchanged: false,
        added: fresh.difference(&known).count(),
        removed: known.difference(&fresh).count(),
        first_added: new
            .iter()
            .find(|info| !known.contains(&info.id))
            .map(|info| info.name.clone()),
    }
}

/// Wait before the next automatic rescan: the configured period, stretched to an exponential
/// backoff after consecutive failures (30 s → 2 min → 10 min, then capped).
fn rescan_delay(period: Duration, failures: u32) -> Duration {
    const BACKOFF: [Duration; 3] = [
        Duration::from_secs(30),
        Duration::from_secs(120),
        Duration::from_secs(600),
    ];
    if failures == 0 {
        return period;
    }
    let step = BACKOFF[(failures as usize - 1).min(BACKOFF.len() - 1)];
    period.max(step)
}

/// Footer notice for a rescan that changed the list.
fn rescan_notice(added: usize, removed: usize, first_added: Option<&str>) -> String {
    match (added, removed) {
        (added, 0) if added > 0 => match first_added {
            Some(name) => format!("已更新 {added} 项：{name}"),
            None => format!("已更新 {added} 项"),
        },
        (added, removed) => format!("已更新：+{added} −{removed}"),
    }
}

/// Pinned entries in pin order; stale keys match no row and are skipped without being removed.
fn pinned_rows(rows: &[LauncherRow], usage: &UsageBook) -> (Vec<usize>, Vec<RowZone>) {
    let mut indices = Vec::new();
    let mut zones = Vec::new();
    for key in usage.pinned_keys().iter().take(PINNED_LIMIT) {
        let Some(index) = rows
            .iter()
            .position(|row| !row.hidden && row.stable_key() == key)
        else {
            continue;
        };
        if indices.contains(&index) {
            continue;
        }
        indices.push(index);
        zones.push(RowZone::Pinned);
    }
    (indices, zones)
}

/// Expands the zone sequence into the pinned caption and selectable entry slots. Empty zones
/// produce no caption.
fn build_slots(zones: &[RowZone]) -> Vec<ListSlot> {
    let mut slots = Vec::new();
    let mut previous: Option<RowZone> = None;
    for (filtered, zone) in zones.iter().copied().enumerate() {
        if previous != Some(zone) {
            if zone == RowZone::Pinned {
                slots.push(ListSlot::Caption("固定"));
            }
            previous = Some(zone);
        }
        slots.push(ListSlot::Entry { filtered });
    }
    slots
}

/// Icon slot of a launcher row: scanned app icon, fetched favicon, a monogram gradient tile,
/// or the category icon of a Windows Settings page in a tinted rounded tile.
/// Icon slot of a list row.
fn row_icon_slot(ui: &mut Ui<'_>, entry: &LauncherRow, apps: &[AppEntry], panel: &LinksPanel) {
    icon_slot(ui, entry, apps, panel, ROW_ICON, 10.0);
}

/// Icon tile of one whole-disk hit: the icon extracted for its extension when the shell had one,
/// otherwise the extension text (or a folder glyph) on the neutral tile.
fn files_icon_slot(
    ui: &mut Ui<'_>,
    hit: &files::FileHit,
    icons: &std::collections::HashMap<u64, Option<Bitmap>>,
) {
    let id = apps::launch_id(&files::icon_key(hit));
    if let Some(Some(bitmap)) = icons.get(&id) {
        ui.image(bitmap).size(ROW_ICON, ROW_ICON).alt(&hit.name);
        return;
    }
    ui.row()
        .size(ROW_ICON, ROW_ICON)
        .center()
        .rounded(10)
        .bg(FALLBACK_TILE_BG)
        .border(1, FALLBACK_TILE_BORDER)
        .children(|ui| {
            if hit.is_dir {
                ui.icon(IconName::Folder)
                    .size(19)
                    .text_color(TEXT_SECONDARY);
                return;
            }
            let label = short_ext_label(&hit.name);
            let size = if label.chars().count() > 3 { 10.5 } else { 12.0 };
            ui.text(label)
                .text_size(size)
                .font_medium()
                .text_color(TEXT_SECONDARY);
        });
}

/// Up to four upper-case characters of the file's extension, used as the tile label.
fn short_ext_label(name: &str) -> String {
    let ext = name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    let label: String = ext.chars().take(4).collect::<String>().to_uppercase();
    if label.is_empty() {
        "FILE".to_owned()
    } else {
        label
    }
}

/// Centred notice with an icon tile, matching the search view's empty states.
fn files_notice(ui: &mut Ui<'_>, icon: IconName, title: &str, detail: &str) {
    ui.column()
        .fill()
        .items_center()
        .justify_center()
        .gap(14)
        .children(|ui| {
            ui.row()
                .size(56, 56)
                .center()
                .rounded(18)
                .bg(FALLBACK_TILE_BG)
                .border(1, FALLBACK_TILE_BORDER)
                .children(|ui| {
                    ui.icon(icon).size(24).text_color(TEXT_TERTIARY);
                });
            ui.column().items_center().gap(4).children(|ui| {
                ui.text(title)
                    .text_size(16.0)
                    .font_medium()
                    .text_color(TEXT_PRIMARY);
                ui.text(detail).text_size(13.0).text_color(TEXT_TERTIARY);
            });
        });
}

/// Icon of a launcher entry at `size` logical pixels: scanned app icon, fetched favicon, a
/// monogram gradient tile, or the category icon of a Windows Settings page in a tinted rounded
/// tile. `radius` is the tile rounding at [`ROW_ICON`]; larger sizes scale it with the size.
fn icon_slot(
    ui: &mut Ui<'_>,
    entry: &LauncherRow,
    apps: &[AppEntry],
    panel: &LinksPanel,
    size: f32,
    radius: f32,
) {
    let scale = size / ROW_ICON;
    if let RowSource::Setting(index) = entry.source {
        if let Some(item) = settings::CATALOG.get(index) {
            ui.row()
                .size(size, size)
                .center()
                .rounded(radius)
                .bg(FALLBACK_TILE_BG)
                .border(1, FALLBACK_TILE_BORDER)
                .children(|ui| {
                    ui.icon(item.icon).size((19.0 * scale).round() as u32).text_color(ACCENT);
                });
            return;
        }
    }

    let bitmap: Option<Bitmap> = match entry.source {
        RowSource::App(index) => apps.get(index).and_then(|app| app.icon.clone()),
        RowSource::Link(_) => entry
            .favicon_key
            .as_deref()
            .and_then(|key| panel.icon_for_key(key)),
        RowSource::Setting(_) => None,
    };
    if let Some(bitmap) = bitmap {
        ui.image(&bitmap).size(size, size).alt(&entry.name);
        return;
    }

    let (from, to) = theme::monogram_gradient(&entry.name);
    let label = if entry.kind == EntryKind::Link {
        monogram_label(&entry.name)
    } else {
        entry
            .name
            .chars()
            .find(|ch| !ch.is_whitespace())
            .and_then(|ch| ch.to_uppercase().next())
            .map(String::from)
            .unwrap_or_else(|| "?".to_owned())
    };
    let font_size = if entry.kind == EntryKind::Link {
        13.5 * scale
    } else {
        15.0 * scale
    };
    ui.row()
        .size(size, size)
        .center()
        .rounded(radius - 1.0)
        .bg_gradient(Gradient::linear(135.0, from, to))
        .children(|ui| {
            ui.text(label)
                .text_size(font_size)
                .font_semibold()
                .text_color(Color::hex(0xFFFFFF));
        });
}

fn hint(ui: &mut Ui<'_>, key: &str, label: &str) {
    ui.row().gap(6).items_center().children(|ui| {
        ui.row()
            .h(22)
            .min_w(22)
            .px(6)
            .center()
            .rounded(6)
            .bg(KEYCAP_BG)
            .border(1, KEYCAP_BORDER)
            .children(|ui| {
                ui.text(key)
                    .text_size(11.5)
                    .font_medium()
                    .text_color(KEYCAP_TEXT);
            });
        ui.text(label).text_size(13.0).text_color(HINT_TEXT);
    });
}

/// Clickable hint styled exactly like [`hint`]: keycap plus label. Used for the 网址精灵
/// entry in the footer so it shares the shortcut hints' palette.
fn hint_button(ui: &mut Ui<'_>, key: &str, label: &str) -> bool {
    let (_, response) = ui
        .row()
        .gap(6)
        .items_center()
        .rounded(6)
        .hover(|style| style.bg(ROW_HOVER))
        .children_with_response(|ui| {
            ui.row()
                .h(22)
                .min_w(22)
                .px(6)
                .center()
                .rounded(6)
                .bg(KEYCAP_BG)
                .border(1, KEYCAP_BORDER)
                .children(|ui| {
                    ui.text(key)
                        .text_size(11.5)
                        .font_medium()
                        .text_color(KEYCAP_TEXT);
                });
            ui.text(label).text_size(13.0).text_color(HINT_TEXT);
        });
    if response.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    response.clicked()
}

impl App for Launcher {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        profile::cpui_frame(ui);
        let frame = profile::frame_start();
        let kind = if ui.window() == links_window() {
            FrameKind::Panel
        } else if self.screen == Screen::Settings {
            FrameKind::Settings
        } else {
            FrameKind::Main
        };
        self.ui_frame(ui);
        profile::frame_end(kind, frame);
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        let timer = profile::start(Sec::Update);
        self.update_inner(app);
        profile::stop(Sec::Update, timer);
    }
}

impl Launcher {
    fn ui_frame(&mut self, ui: &mut Ui<'_>) {
        if ui.window() == links_window() {
            if self.panel.poll_icons() {
                ui.request_repaint();
            }
            self.panel.render(ui);
            if self.panel.take_return_to_main() {
                self.return_to_main_requested = true;
            }
            return;
        }

        self.sync_links();
        self.maybe_prefetch_icons();
        self.remember_hwnd(ui);
        if self.pointer_moved(ui) {
            self.pointer_engaged = true;
        }
        // Height follows the view: the empty-query pinned grid gets a compact window, the list
        // and settings screens the full height. Also returns a pending centre-preserving shift.
        self.sync_window_height(ui);

        if self.screen == Screen::Settings {
            let timer = profile::start(Sec::RenderSettings);
            self.render_settings(ui);
            profile::stop(Sec::RenderSettings, timer);
            return;
        }

        if self.screen == Screen::Files {
            let timer = profile::start(Sec::FileRender);
            self.render_files(ui);
            profile::stop(Sec::FileRender, timer);
            return;
        }

        if ui.shortcut_pressed(Shortcut::command(',')) {
            self.request_links_panel();
            self.open_links_requested = true;
            // Opens from the next `update`, where the new window can be focused explicitly.
            if let Some(waker) = &self.waker {
                waker.wake();
            }
            ui.request_repaint();
        }

        // Ctrl+F jumps straight into the Files screen, which is also the only way to reach its
        // empty state (how-to hints + recent files) without typing a query first.
        if self.config.file_search && ui.shortcut_pressed(Shortcut::command('f')) {
            self.open_files();
            ui.request_repaint();
            return;
        }

        let mut hide_after = false;
        let mut launch_row: Option<usize> = None;
        let mut web_search = false;

        // Pin toggling and direct launch of pinned slots work anywhere in the launcher, even
        // while the search field has focus or a query is typed.
        if ui.shortcut_pressed(Shortcut::command('d')) {
            self.toggle_pin_selected();
        }
        for slot in 0..PINNED_LIMIT {
            let Some(digit) = char::from_digit(slot as u32 + 1, 10) else {
                continue;
            };
            if ui.shortcut_pressed(Shortcut::command(digit))
                && let Some(index) = self.pinned_row_index(slot)
            {
                launch_row = Some(index);
            }
        }

        // The mouse wheel moves the selection like Up/Down, one entry per row height of wheel
        // travel; the list reveals the selection as it goes.
        let wheel = ui.input().scroll;
        if wheel != 0.0 {
            let steps = drain_wheel_steps(&mut self.wheel_accum, wheel);
            if steps != 0 {
                if self.pinned_grid_active() {
                    self.move_selection_grid(0, steps);
                } else {
                    self.move_selection(steps);
                }
            }
        }

        // Navigation keys are consumed before the text field is declared, so Up/Down move the
        // selection instead of the caret. While an IME composition is active the keys belong to
        // the input method (candidate selection), so Luma leaves them alone.
        let grid = self.pinned_grid_active();
        if ui.input().preedit.is_empty() {
            if ui.take_key(Key::Escape) {
                // Esc steps back one level: the typed query is cleared first, and only an
                // empty search view hides the launcher.
                if self.query.is_empty() {
                    hide_after = true;
                } else {
                    self.clear_query(ui);
                }
            } else if ui.take_key(Key::Down) {
                if self.candidate_selected {
                    // Stepping off the "search files" row arms the first ordinary entry.
                    self.candidate_selected = false;
                } else if grid {
                    self.move_selection_grid(0, 1);
                } else {
                    self.move_selection(1);
                }
            } else if ui.take_key(Key::Up) {
                if !self.candidate_selected && self.files_candidate() && self.selected == 0 {
                    self.candidate_selected = true;
                } else if grid {
                    self.move_selection_grid(0, -1);
                } else {
                    self.move_selection(-1);
                }
            } else if grid && ui.take_key(Key::Left) {
                self.move_selection_grid(-1, 0);
            } else if grid && ui.take_key(Key::Right) {
                self.move_selection_grid(1, 0);
            } else if ui.take_key(Key::PageDown) {
                self.move_selection(VISIBLE_ROWS as isize);
            } else if ui.take_key(Key::PageUp) {
                self.move_selection(-(VISIBLE_ROWS as isize));
            } else if ui.take_key(Key::Enter) {
                if self.candidate_selected && self.files_candidate() {
                    // The candidate row is on top of the results, so Enter over it opens the
                    // Files screen with the typed query instead of launching an app.
                    self.open_files();
                    ui.request_repaint();
                    return;
                }
                launch_row = self.selected_row_index();
                if launch_row.is_none() && self.web_fallback_active() {
                    web_search = true;
                }
            }
        }

        let mut clicked: Option<ListActivation> = None;
        let body_timer = profile::start(Sec::MainBody);
        theme::panel_frame(ui, |ui| {
                    let header_timer = profile::start(Sec::Header);
                    self.header(ui);
                    profile::stop(Sec::Header, header_timer);
                    ui.container(Style::row().w_fill().h(1).bg(HAIRLINE));

                    if !self.empty_query_blank() {
                        ui.column().fill().px(10).py(BODY_PAD_Y).children(|ui| {
                            let list_timer = profile::start(Sec::ListArea);
                            clicked = self.list_area(ui);
                            profile::stop(Sec::ListArea, list_timer);
                        });
                    }

                    let footer_timer = profile::start(Sec::Footer);
                    self.footer(ui);
                    profile::stop(Sec::Footer, footer_timer);
        });
        profile::stop(Sec::MainBody, body_timer);

        let clicked_row = match clicked {
            Some(ListActivation::Row(index)) => Some(index),
            Some(ListActivation::WebSearch) => {
                web_search = true;
                None
            }
            Some(ListActivation::Files) => {
                self.open_files();
                ui.request_repaint();
                None
            }
            None => None,
        };

        if let Some(row_index) = launch_row.or(clicked_row) {
            if let Some(row) = self.rows.get(row_index) {
                let target = row.launch_target.clone();
                let name = row.name.clone();
                let key = row.stable_key().to_owned();
                let verb = match row.kind {
                    EntryKind::Application => "启动",
                    EntryKind::Link => "打开网址",
                    EntryKind::Setting => "打开设置",
                };
                let result = match row.kind {
                    EntryKind::Application => apps::launch_app(&target),
                    EntryKind::Link => apps::open_url(&target),
                    EntryKind::Setting => settings::open_setting(&target),
                };
                match result {
                    Ok(()) => {
                        self.record_success(&key);
                        ui.hide_window();
                    }
                    Err(error) => {
                        self.notice = None;
                        self.error = Some(format!("无法{verb} {name}：{error}"));
                    }
                }
            }
        } else if web_search {
            self.run_web_search(ui);
        } else if hide_after {
            ui.hide_window();
        }
    }

    fn update_inner(&mut self, app: &mut AppControl<'_>) {
        if self.waker.is_none() {
            self.waker = Some(app.waker());
        }
        self.ensure_background(app);
        self.maybe_prefetch_icons();
        if self.panel.poll_icons() {
            self.sync_links();
        }
        if std::mem::take(&mut self.open_links_requested) {
            self.open_links_panel(app);
        }
        if std::mem::take(&mut self.return_to_main_requested) {
            self.summon(app);
        }

        // A second process launched by the user hands over to this instance and asks it to show.
        let mut activation_token: Option<String> = None;
        let mut activated = false;
        if let Some(instance) = &self.instance {
            instance.wake_with(app.waker());
            for activation in instance.activations() {
                activated = true;
                activation_token = activation.activation_token().map(str::to_owned);
            }
        }
        if activated {
            self.prepare_for_open();
            // Same refresh policy as a hotkey summon: a hand-off from another process is still a
            // summon from the user's point of view.
            self.maybe_rescan_on_summon(app.waker());
            if app.windows().contains(&Window::MAIN) {
                app.focus_window_with_token(Window::MAIN, activation_token.as_deref());
            } else {
                let options = self.window_options();
                app.open_window(Window::MAIN, options);
                app.focus_window_with_token(Window::MAIN, activation_token.as_deref());
            }
        }

        // Global shortcut events.
        let mut hotkey_pressed = false;
        if let Some(shortcuts) = &self.shortcuts {
            shortcuts.wake_with(app.waker());
            for event in shortcuts.events() {
                if matches!(event, ShortcutEvent::Pressed(_)) {
                    hotkey_pressed = true;
                }
            }
        }
        if hotkey_pressed && !self.recording_hotkey {
            self.toggle(app);
        }

        // Tray events.
        let tray_events: Vec<TrayEvent> = match &self.tray {
            Some(tray) => {
                tray.wake_with(app.waker());
                tray.events().collect()
            }
            None => Vec::new(),
        };
        for event in tray_events {
            match event {
                TrayEvent::Clicked => self.toggle(app),
                TrayEvent::Menu(id) => match id.as_str() {
                    "open" => self.summon(app),
                    "links" => {
                        self.request_links_panel();
                        self.open_links_panel(app);
                    }
                    "reload" => self.request_rescan(app.waker()),
                    "quit" => {
                        app.quit();
                        return;
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // Worker messages and the foreground watcher.
        let events: Vec<AppEvent> = self.events_rx.try_iter().collect();
        for event in events {
            match event {
                AppEvent::AutoHide => {
                    let recently_shown = self
                        .shown_at
                        .is_some_and(|at| at.elapsed() < AUTO_HIDE_GRACE);
                    if app.is_window_visible(Window::MAIN)
                        && !recently_shown
                        && !self.is_foreground()
                    {
                        // Losing focus mid-recording must not leave the old hotkey unregistered.
                        if self.recording_hotkey {
                            self.cancel_hotkey_recording();
                        }
                        app.hide_window(Window::MAIN);
                    }
                }
                AppEvent::Worker {
                    generation,
                    message,
                } if generation == self.generation => self.handle_worker(message),
                AppEvent::Worker { .. } => {}
                AppEvent::Files(reply) => self.handle_files_reply(reply),
            }
        }
        self.sync_links();

        if self.show_on_start {
            self.show_on_start = false;
            self.summon(app);
        }
    }
}

/// Entry point used by the binary. Runs without a window until the user summons it.
pub fn run(instance: Option<SingleInstance>, show_on_start: bool) -> Result<(), cpui::Error> {
    let options = Options::new(APP_NAME)
        .app_id(APP_ID)
        .appearance(Appearance::Dark)
        .theme(theme::theme())
        .icon(theme::app_icon());
    cpui::run_in_background(options, Launcher::new(instance, show_on_start))
}

/// Index worker: scans installed applications, reports the result, then stays parked on the
/// request channel serving repeat scans and on-demand icon extraction. Repeat scans let a newly
/// installed application appear without a restart; the UI asks only for icons of rows it is about
/// to paint, so the resident process never extracts (or keeps) icons nobody has looked at.
/// Dropping the sender on the next rescan or on exit lets the thread finish.
fn spawn_scan_worker(
    generation: u64,
    tx: Sender<AppEvent>,
    waker: Waker,
    request_rx: Receiver<IndexRequest>,
) {
    let worker_tx = tx.clone();
    let worker_waker = waker.clone();
    let spawn_result = thread::Builder::new()
        .name("luma-index".to_owned())
        .spawn(move || {
            apps::warmup_matcher();

            // A failed scan must not end the thread: the next rescan can still succeed, and the
            // same thread keeps serving icon requests either way.
            if !scan_and_report(generation, &tx, &waker) {
                return;
            }

            while let Ok(request) = request_rx.recv() {
                match request {
                    IndexRequest::Rescan => {
                        if !scan_and_report(generation, &tx, &waker) {
                            return;
                        }
                    }
                    // Icons arrive in small batches so visible rows fill in progressively instead
                    // of waiting for the slowest shell item.
                    IndexRequest::Icons(batch) => {
                        for chunk in batch.chunks(ICON_BATCH) {
                            let icons = apps::load_icons(chunk);
                            let ids: Vec<u64> = chunk.iter().map(|(id, _)| *id).collect();
                            if tx
                                .send(AppEvent::Worker {
                                    generation,
                                    message: WorkerMessage::Icons { ids, icons },
                                })
                                .is_err()
                            {
                                return;
                            }
                            waker.wake();
                        }
                    }
                }
            }
        });

    if let Err(error) = spawn_result {
        let _ = worker_tx.send(AppEvent::Worker {
            generation,
            message: WorkerMessage::Failed(format!("无法启动索引线程：{error}")),
        });
        worker_waker.wake();
    }
}

/// Usage key of a file opened from the Files screen.
fn file_usage_key(path: &str) -> String {
    format!("{FILE_PREFIX}{path}")
}

/// Starts the `luma-everything` thread and returns its request channel.
///
/// The thread owns the whole query pipeline so nothing on the UI thread ever blocks on IPC:
/// it waits for a request, then keeps draining the channel for [`FILES_COALESCE`] so a burst of
/// keystrokes collapses into the newest query, runs that one query, reports it, and parks again.
fn spawn_files_worker(events: Sender<AppEvent>, waker: Option<Waker>) -> Option<Sender<String>> {
    let (tx, rx) = mpsc::channel::<String>();
    let spawned = thread::Builder::new()
        .name("luma-everything".to_owned())
        .spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;

            let mut query = match rx.recv() {
                Ok(query) => query,
                Err(_) => return,
            };
            loop {
                // Typing coalescing: the last request of a burst wins, and the burst ends after a
                // short quiet window instead of a fixed delay from the first keystroke.
                loop {
                    match rx.recv_timeout(FILES_COALESCE) {
                        Ok(newer) => query = newer,
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                let result = run_files_query(&query);
                if events
                    .send(AppEvent::Files(FilesReply {
                        query: query.clone(),
                        result,
                    }))
                    .is_err()
                {
                    return;
                }
                if let Some(waker) = &waker {
                    waker.wake();
                }
                match rx.recv() {
                    Ok(newer) => query = newer,
                    Err(_) => return,
                }
            }
        });
    match spawned {
        Ok(_) => Some(tx),
        Err(error) => {
            crate::console::err(&format!("luma: 无法启动文件搜索线程：{error}"));
            None
        }
    }
}

/// One query, retried while Everything is not up yet: the service may be starting right after
/// login, and a grey "needs Everything" line for those seconds would be wrong. Gives up after
/// [`FILES_WAIT`] so a broken query cannot hang the thread.
fn run_files_query(query: &str) -> Result<files::Search, String> {
    let deadline = Instant::now() + FILES_WAIT;
    loop {
        let timer = profile::start(Sec::FileQuery);
        let answer = files::query(query, FILES_LIMIT, FILES_TIMEOUT);
        profile::stop(Sec::FileQuery, timer);
        match answer {
            Ok(search) => return Ok(search),
            Err(error) => {
                if !error.contains("未检测到") || Instant::now() >= deadline {
                    return Err(error);
                }
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

/// Runs one scan on the worker thread and reports it to the UI; false when the UI is gone.
fn scan_and_report(generation: u64, tx: &Sender<AppEvent>, waker: &Waker) -> bool {
    let timer = profile::start(Sec::Rescan);
    let scanned = apps::scan_installed_apps();
    profile::stop(Sec::Rescan, timer);
    let message = match scanned {
        Ok(scanned) => WorkerMessage::Scanned(scanned),
        Err(error) => WorkerMessage::Failed(error),
    };
    if tx
        .send(AppEvent::Worker {
            generation,
            message,
        })
        .is_err()
    {
        return false;
    }
    waker.wake();
    true
}

#[cfg(target_os = "windows")]
fn spawn_focus_watcher(hwnd: Arc<AtomicIsize>, tx: Sender<AppEvent>, waker: Waker) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindowVisible};

    let _ = thread::Builder::new()
        .name("luma-focus-watch".to_owned())
        .spawn(move || {
            let mut misses: u8 = 0;
            loop {
                thread::sleep(Duration::from_millis(100));
                let raw = hwnd.load(Ordering::Relaxed);
                if raw == 0 {
                    misses = 0;
                    continue;
                }
                let window = HWND(raw as *mut core::ffi::c_void);
                let visible = unsafe { IsWindowVisible(window).as_bool() };
                if !visible {
                    misses = 0;
                    continue;
                }
                let foreground = unsafe { GetForegroundWindow() };
                if foreground.0 as isize == raw {
                    misses = 0;
                    continue;
                }
                misses += 1;
                // Four consecutive misses (~0.4 s) mean the user moved on to another window.
                if misses >= 4 {
                    misses = 0;
                    if tx.send(AppEvent::AutoHide).is_ok() {
                        waker.wake();
                    } else {
                        break;
                    }
                }
            }
        });
}

#[cfg(not(target_os = "windows"))]
fn spawn_focus_watcher(_hwnd: Arc<AtomicIsize>, _tx: Sender<AppEvent>, _waker: Waker) {}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn setting_row(index: usize) -> LauncherRow {
        let item = settings::CATALOG.get(index).expect("catalogue index");
        LauncherRow::new(
            RowSource::Setting(index),
            item.name.to_owned(),
            item.uri.to_owned(),
            item.keywords.iter().map(|keyword| (*keyword).to_owned()).collect(),
            EntryKind::Setting,
        )
    }

    fn app_row(index: usize, name: &str, target: &str) -> LauncherRow {
        LauncherRow::new(
            RowSource::App(index),
            name.to_owned(),
            target.to_owned(),
            Vec::new(),
            EntryKind::Application,
        )
    }

    fn link_row(id: u32, name: &str, url: &str) -> LauncherRow {
        LauncherRow::new(
            RowSource::Link(id),
            name.to_owned(),
            url.to_owned(),
            vec!["网址".to_owned()],
            EntryKind::Link,
        )
    }

    fn bluetooth_index() -> usize {
        settings::CATALOG
            .iter()
            .position(|item| item.uri == "ms-settings:bluetooth")
            .expect("bluetooth entry")
    }

    fn app_entry(name: &str, target: &str) -> AppEntry {
        AppEntry {
            info: AppInfo {
                id: apps::launch_id(target),
                name: name.to_owned(),
                launch_target: target.to_owned(),
                keywords: Vec::new(),
                kind: EntryKind::Application,
            },
            icon: None,
        }
    }

    #[test]
    fn scan_changes_reports_identity_diff_and_unchanged() {
        let live = vec![
            app_entry("Firefox", "target:firefox"),
            app_entry("Zotero", "target:zotero"),
        ];
        let same = |name: &str, target: &str| {
            let entry = app_entry(name, target);
            entry.info
        };

        // Identical result: the merge is skipped entirely.
        let identical = vec![same("Firefox", "target:firefox"), same("Zotero", "target:zotero")];
        assert_eq!(
            scan_changes(&live, &identical),
            ScanChanges {
                unchanged: true,
                ..ScanChanges::default()
            }
        );

        // One new application installed.
        let inserted = vec![
            same("Firefox", "target:firefox"),
            same("Slack", "target:slack"),
            same("Zotero", "target:zotero"),
        ];
        let changes = scan_changes(&live, &inserted);
        assert!(!changes.unchanged);
        assert_eq!((changes.added, changes.removed), (1, 0));
        assert_eq!(changes.first_added.as_deref(), Some("Slack"));

        // One application uninstalled.
        let removed = vec![same("Firefox", "target:firefox")];
        let changes = scan_changes(&live, &removed);
        assert!(!changes.unchanged);
        assert_eq!((changes.added, changes.removed), (0, 1));
        assert_eq!(changes.first_added, None);

        // A renamed entry is a change without additions or removals: no notice, but the list and
        // the search forms are rebuilt.
        let renamed = vec![
            same("Firefox 浏览器", "target:firefox"),
            same("Zotero", "target:zotero"),
        ];
        let changes = scan_changes(&live, &renamed);
        assert!(!changes.unchanged);
        assert_eq!((changes.added, changes.removed), (0, 0));
    }

    #[test]
    fn rescan_delay_throttles_and_backs_off() {
        let period = Duration::from_secs(30);
        assert_eq!(rescan_delay(period, 0), period, "first attempt uses the period");
        assert_eq!(rescan_delay(period, 1), Duration::from_secs(30));
        assert_eq!(rescan_delay(period, 2), Duration::from_secs(120));
        assert_eq!(rescan_delay(period, 3), Duration::from_secs(600));
        assert_eq!(rescan_delay(period, 9), Duration::from_secs(600), "capped");
        // A long manual period is never shortened by the backoff table.
        let five = Duration::from_secs(300);
        assert_eq!(rescan_delay(five, 1), five);
        assert_eq!(rescan_delay(five, 3), Duration::from_secs(600));
    }

    #[test]
    fn rescan_notice_names_what_changed() {
        assert_eq!(rescan_notice(1, 0, Some("微信")), "已更新 1 项：微信");
        assert_eq!(rescan_notice(3, 0, Some("微信")), "已更新 3 项：微信");
        assert_eq!(rescan_notice(2, 1, Some("微信")), "已更新：+2 −1");
        assert_eq!(rescan_notice(0, 1, None), "已更新：+0 −1");
    }

    /// Seven rows: three applications, three active links and the 蓝牙 setting.
    fn fixture_rows() -> Vec<LauncherRow> {
        vec![
            app_row(0, "Zotero", r"C:\Zotero\zotero.exe"),
            app_row(1, "Visual Studio Code", r"C:\Code\Code.exe"),
            app_row(2, "Firefox", r"C:\Firefox\firefox.exe"),
            link_row(7, "GitHub", "https://github.com"),
            link_row(8, "Rust Book", "https://doc.rust-lang.org"),
            link_row(9, "MDN", "https://developer.mozilla.org"),
            setting_row(bluetooth_index()),
        ]
    }

    #[test]
    fn empty_query_lists_nothing_until_entries_are_pinned() {
        let mut rows = fixture_rows();
        let empty = UsageBook::default();
        // With no pins the empty view has no rows at all: applications, links and settings stay
        // behind the search field until the user types.
        let (filtered, zones) = build_filtered(&rows, &empty, "", NOW);
        assert!(filtered.is_empty());
        assert!(zones.is_empty());
        assert!(build_slots(&zones).is_empty());

        // Whitespace-only queries count as empty too.
        let (whitespace, whitespace_zones) = build_filtered(&rows, &empty, "   ", NOW);
        assert!(whitespace.is_empty());
        assert!(whitespace_zones.is_empty());

        // Pinning a setting is allowed and shows it in the pinned zone.
        let mut usage = UsageBook::default();
        usage.toggle_pin("setting:ms-settings:bluetooth");
        let (pinned, pinned_zones) = build_filtered(&rows, &usage, "", NOW);
        assert_eq!(pinned, vec![6]);
        assert_eq!(pinned_zones, vec![RowZone::Pinned]);
        let _ = &mut rows;
    }

    #[test]
    fn empty_query_shows_only_pins_in_pin_order_and_ignores_recent_usage() {
        let rows = fixture_rows();
        let mut usage = UsageBook::default();
        usage.toggle_pin("link:8"); // row 4
        usage.toggle_pin(r"app:C:\Code\Code.exe"); // row 1
        usage.record("link:8", NOW - 10); // pinned
        usage.record("link:7", NOW - 50); // recent, not pinned: stays out of the empty view
        usage.record(r"app:C:\Zotero\zotero.exe", NOW - 200);
        usage.record("setting:ms-settings:bluetooth", NOW - 500);

        let (filtered, zones) = build_filtered(&rows, &usage, "", NOW);
        assert_eq!(filtered, vec![4, 1]);
        assert_eq!(zones, vec![RowZone::Pinned, RowZone::Pinned]);

        // Slots: the pinned caption followed by the two entries, nothing else.
        let slots = build_slots(&zones);
        assert_eq!(slots[0], ListSlot::Caption("固定"));
        assert_eq!(slots[1], ListSlot::Entry { filtered: 0 });
        assert_eq!(slots[2], ListSlot::Entry { filtered: 1 });
        assert_eq!(slots.len(), 3);

        // Typed queries still see every entry, ranked by relevance with usage as tie-breaker.
        let (typed, typed_zones) = build_filtered(&rows, &usage, "github", NOW);
        assert_eq!(typed, vec![3]);
        assert_eq!(typed_zones, vec![RowZone::Search]);
        assert_eq!(build_slots(&typed_zones), vec![ListSlot::Entry { filtered: 0 }]);
    }

    #[test]
    fn stale_pinned_and_used_entries_are_hidden_but_kept() {
        let rows = fixture_rows();
        let mut usage = UsageBook::default();
        usage.toggle_pin("link:999");
        usage.toggle_pin("link:7");
        usage.record(r"app:C:\Gone\gone.exe", NOW - 5);

        let (filtered, zones) = build_filtered(&rows, &usage, "", NOW);
        // Only the live pin is listed; the stale pin and the recent record are skipped.
        assert_eq!(filtered, vec![3]);
        assert_eq!(zones, vec![RowZone::Pinned]);

        // Records stay so a restored entry gets its history back.
        assert!(usage.is_pinned("link:999"));
        assert_eq!(usage.last_used(r"app:C:\Gone\gone.exe"), Some(NOW - 5));
    }

    #[test]
    fn stale_pins_do_not_block_the_last_slot() {
        let rows = fixture_rows();
        let mut usage = UsageBook::default();
        usage.toggle_pin("setting:ms-settings:bluetooth");
        for index in 0..8 {
            usage.toggle_pin(&format!("app:C:\\Gone\\missing{index}.exe"));
        }
        assert_eq!(usage.pinned_keys().len(), PINNED_LIMIT);

        // The list is full, but the eight stale pins are reclaimed for a new valid pin.
        assert_eq!(toggle_row_pin(&mut usage, &rows, 0), Some(PinOutcome::Pinned));
        assert_eq!(usage.pinned_keys().len(), 2);
        assert!(usage.is_pinned("setting:ms-settings:bluetooth"));
        assert!(usage.is_pinned(r"app:C:\Zotero\zotero.exe"));

        // With nine live pins the limit is still enforced.
        let many: Vec<LauncherRow> = (0..10)
            .map(|index| app_row(index, &format!("App {index}"), &format!(r"C:\App\app{index}.exe")))
            .collect();
        let mut full = UsageBook::default();
        for index in 0..PINNED_LIMIT {
            assert_eq!(toggle_row_pin(&mut full, &many, index), Some(PinOutcome::Pinned));
        }
        assert_eq!(
            toggle_row_pin(&mut full, &many, PINNED_LIMIT),
            Some(PinOutcome::LimitReached)
        );
        assert_eq!(full.pinned_keys().len(), PINNED_LIMIT);
    }

    #[test]
    fn usage_boost_breaks_ties_inside_one_match_tier_only() {
        let rows = vec![
            app_row(0, "Code Alpha", r"C:\A\a.exe"),
            app_row(1, "Code Beta", r"C:\B\b.exe"),
            app_row(2, "My Code", r"C:\C\c.exe"),
        ];
        let mut usage = UsageBook::default();
        usage.record(r"app:C:\C\c.exe", NOW);
        usage.record(r"app:C:\B\b.exe", NOW);

        // Both "Code ..." entries share the prefix tier (100); Beta has usage history and
        // overtakes Alpha, while the substring tier (60) stays last despite its usage.
        let (filtered, zones) = build_filtered(&rows, &usage, "code", NOW);
        assert_eq!(filtered, vec![1, 0, 2]);
        assert!(zones.iter().all(|zone| *zone == RowZone::Search));

        let (unranked, _) = build_filtered(&rows, &UsageBook::default(), "code", NOW);
        assert_eq!(unranked, vec![0, 1, 2]);
    }

    #[test]
    fn typed_query_includes_matching_settings() {
        let rows = fixture_rows();
        let usage = UsageBook::default();
        let (filtered, zones) = build_filtered(&rows, &usage, "蓝牙", NOW);
        assert_eq!(filtered, vec![6]);
        assert_eq!(zones, vec![RowZone::Search]);
        let row = &rows[filtered[0]];
        assert_eq!(row.tag(), "设置");
        assert_eq!(row.subtitle().as_deref(), Some("蓝牙和其他设备"));
        // An application query still works as before and does not match a setting.
        let (github, _) = build_filtered(&rows, &usage, "github", NOW);
        assert_eq!(github, vec![3]);
        let (code, _) = build_filtered(&rows, &usage, "code", NOW);
        assert_eq!(code, vec![1]);
        let (missing, _) = build_filtered(&rows, &usage, "不存在的关键词", NOW);
        assert!(missing.is_empty());
    }

    #[test]
    fn hidden_entries_are_excluded_from_pins_and_search() {
        let mut rows = fixture_rows();
        rows[1].hidden = true; // Visual Studio Code
        rows[6].hidden = true; // 蓝牙 setting
        let mut usage = UsageBook::default();
        usage.toggle_pin(r"app:C:\Code\Code.exe");
        usage.toggle_pin("link:7");
        usage.record(r"app:C:\Code\Code.exe", NOW - 1);
        usage.record("link:7", NOW - 2);

        let (filtered, zones) = build_filtered(&rows, &usage, "", NOW);
        // The hidden pinned entry is skipped; the live pin is the only row shown.
        assert_eq!(filtered, vec![3]);
        assert_eq!(zones, vec![RowZone::Pinned]);

        let (search, _) = build_filtered(&rows, &usage, "code", NOW);
        assert!(search.is_empty());
        let (bluetooth, _) = build_filtered(&rows, &usage, "蓝牙", NOW);
        assert!(bluetooth.is_empty());
    }

    #[test]
    fn configured_aliases_are_searchable_and_hidden_flag_applies() {
        let mut rows = fixture_rows();
        let mut config = Config::default();
        config.set_aliases(
            r"app:C:\Zotero\zotero.exe",
            vec!["文献".to_owned(), "zot".to_owned()],
        );
        config.set_hidden("link:8", true);
        for row in &mut rows {
            apply_config_to_row(row, &config);
        }
        assert!(rows[4].hidden, "Rust Book link:8");
        let (by_alias, _) = build_filtered(&rows, &UsageBook::default(), "文献", NOW);
        assert_eq!(by_alias, vec![0]);
        let (by_latin_alias, _) = build_filtered(&rows, &UsageBook::default(), "zot", NOW);
        assert_eq!(by_latin_alias, vec![0]);
    }

    #[test]
    fn web_fallback_requires_a_non_blank_query_and_trims_it() {
        assert_eq!(web_fallback_query(""), None);
        assert_eq!(web_fallback_query("   "), None);
        assert_eq!(web_fallback_query("\t\n "), None);
        assert_eq!(web_fallback_query(" rust 异步 "), Some("rust 异步"));
        assert_eq!(web_fallback_query("a  b"), Some("a  b"));
    }

    #[test]
    fn web_search_label_uses_the_configured_engine_and_trimmed_query() {
        assert_eq!(
            web_search_label(SearchEngine::Bing, "  rust 异步 "),
            "用 必应 搜索 “rust 异步”"
        );
        assert_eq!(
            web_search_label(SearchEngine::Baidu, "天气"),
            "用 百度 搜索 “天气”"
        );
        assert_eq!(
            web_search_label(SearchEngine::Google, "a \"b\""),
            "用 Google 搜索 “a \"b\"”"
        );
        assert_eq!(
            web_search_label(SearchEngine::DuckDuckGo, "x"),
            "用 DuckDuckGo 搜索 “x”"
        );
    }

    #[test]
    fn lazy_icons_request_once_and_remember_failures() {
        let mut icons = LazyIcons::default();
        assert!(icons.wants(7));
        icons.request(7);
        assert!(!icons.wants(7), "a pending request must not be sent twice");
        // A failed extraction leaves the id unavailable instead of retrying every frame.
        assert!(!icons.finish(7, false));
        assert!(!icons.wants(7));
        // Undoing a request that never reached the worker makes the id eligible again.
        icons.request(9);
        icons.unrequest(9);
        assert!(icons.wants(9));
        // A successful answer clears pending and never marks the id unavailable; callers check the
        // stored bitmap before asking `wants` again.
        icons.request(8);
        assert!(icons.finish(8, true));
        assert!(!icons.pending.contains(&8));
        assert!(!icons.unavailable.contains(&8));
        // Reset starts a fresh index generation.
        icons.reset();
        assert!(icons.wants(7));
        assert!(icons.pending.is_empty());
        assert!(icons.unavailable.is_empty());
        assert!(icons.recent.is_empty());
    }

    #[test]
    fn lazy_icon_trim_drops_least_recent_entries_outside_the_viewport() {
        let mut icons = LazyIcons::default();
        for id in 0..6 {
            icons.request(id);
            assert!(icons.finish(id, true));
            icons.touch(id);
        }
        // Touching 0 and 1 again moves them to the back: recency order is now 2, 3, 4, 5, 0, 1.
        icons.touch(0);
        icons.touch(1);
        // Visible rows 5 and 0 are protected; the least recent non-visible entries go first.
        assert_eq!(icons.trim(6, 4, &[5, 0]), vec![2, 3]);
        assert_eq!(icons.trim(4, 3, &[5, 0]), vec![4]);
        // Nothing left outside the visible set: trimming stops instead of looping forever.
        assert!(icons.trim(2, 1, &[5, 0, 1]).is_empty());
        assert_eq!(icons.recent.iter().copied().collect::<Vec<_>>(), vec![5, 0, 1]);
    }

    #[test]
    fn wheel_notches_move_one_row_each_and_small_deltas_accumulate() {
        let mut accum = 0.0;
        // A full default notch scrolls down one row, the reverse scrolls up one row.
        assert_eq!(drain_wheel_steps(&mut accum, WHEEL_ROW_STEP), 1);
        assert_eq!(accum, 0.0);
        assert_eq!(drain_wheel_steps(&mut accum, -WHEEL_ROW_STEP), -1);
        assert_eq!(accum, 0.0);
        // Several notches arriving together (a fast wheel) step once per notch.
        assert_eq!(drain_wheel_steps(&mut accum, WHEEL_ROW_STEP * 3.0), 3);
        assert_eq!(accum, 0.0);
        // Fine trackpad deltas add up instead of being dropped.
        assert_eq!(drain_wheel_steps(&mut accum, 20.0), 0);
        assert_eq!(drain_wheel_steps(&mut accum, 20.0), 0);
        assert_eq!(drain_wheel_steps(&mut accum, 30.0), 1);
        assert!((accum - 1.0).abs() < f32::EPSILON);
        assert_eq!(drain_wheel_steps(&mut accum, -40.0), 0);
        assert_eq!(drain_wheel_steps(&mut accum, -55.0), -1);
        assert!((accum + 25.0).abs() < f32::EPSILON);
    }

    #[test]
    fn setting_rows_expose_their_tag_and_category() {
        let row = setting_row(0);
        assert_eq!(row.tag(), "设置");
        assert_eq!(row.subtitle().as_deref(), Some("系统"));
        assert_eq!(row.subtitle().as_deref(), Some(settings::CATALOG[0].category.label()));
        assert_eq!(row.launch_target, settings::CATALOG[0].uri);
    }

    #[test]
    fn pinned_grid_arrows_follow_columns_and_clamp_the_short_last_row() {
        // Seven columns, nine pins: rows are 0..6 and 7..8.
        let n = 9;
        let cols = PINNED_GRID_COLS;
        assert_eq!(cols, 7);
        // Down/Up keep the column.
        assert_eq!(grid_target(n, cols, 1, 0, 1), 8);
        assert_eq!(grid_target(n, cols, 8, 0, -1), 1);
        // Down from column 4 on the first row lands on the last item because row two is short.
        assert_eq!(grid_target(n, cols, 4, 0, 1), 8);
        // Up from the short last row keeps the column within the last row's width.
        assert_eq!(grid_target(n, cols, 8, 0, -1), 1);
        // Up on the first row and down on the last row stay put.
        assert_eq!(grid_target(n, cols, 3, 0, -1), 3);
        assert_eq!(grid_target(n, cols, 7, 0, 1), 7);
        // Left/Right walk linearly over all pins and stop at the ends.
        assert_eq!(grid_target(n, cols, 6, 1, 0), 7);
        assert_eq!(grid_target(n, cols, 7, -1, 0), 6);
        assert_eq!(grid_target(n, cols, 0, -1, 0), 0);
        assert_eq!(grid_target(n, cols, 8, 1, 0), 8);
        // Empty grids have nothing to select.
        assert_eq!(grid_target(0, cols, 4, 0, 1), 0);
    }

    #[test]
    fn compact_window_height_follows_the_number_of_pinned_rows() {
        // Two pins: header + caption + one tile row + footer inside the shadow gutters.
        assert_eq!(
            compact_base_height() + pinned_grid_height(2),
            196.0 + PINNED_TILE_H
        );
        // Tiles are square: a column of the grid is exactly one tile wide.
        assert_eq!(
            PINNED_GRID_WIDTH,
            PINNED_GRID_COLS as f32 * PINNED_TILE_H + (PINNED_GRID_COLS as f32 - 1.0) * PINNED_GRID_GAP
        );
        assert!(PINNED_GRID_WIDTH <= WINDOW_W - SHADOW_MARGIN * 2.0 - 20.0);
        assert_eq!(pinned_grid_height(0), 0.0);
        assert_eq!(pinned_grid_height(1), PINNED_TILE_H);
        // 7 pins fill one row; 8..9 pins take a second row, including the gap between rows.
        assert_eq!(pinned_grid_height(6), PINNED_TILE_H);
        assert_eq!(pinned_grid_height(7), PINNED_TILE_H);
        assert_eq!(
            pinned_grid_height(8),
            PINNED_TILE_H * 2.0 + PINNED_GRID_GAP
        );
        assert_eq!(pinned_grid_height(9), pinned_grid_height(8));
        // The compact window always stays shorter than the full list window.
        assert!(compact_base_height() + pinned_grid_height(9) < WINDOW_H);
    }
}
