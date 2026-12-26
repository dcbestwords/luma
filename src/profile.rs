//! Optional runtime profiling, enabled with the `LUMA_PROFILE` environment variable.
//!
//! While enabled, the UI callbacks record how long each named section takes and the duration of
//! every `App::ui` frame. A compact text report is rewritten a few times a second to
//! `LUMA_PROFILE_OUT` (default: `luma-profile.txt` in the system temp directory) so an external
//! harness can read it while the process keeps running. When disabled (the default) every hook
//! is a single cached boolean check: no clock reads, no allocation, no file writes.
//!
//! Report format (one record per line, fields are `key=value`):
//!
//! ```text
//! # luma profile pid=1234 uptime_s=12.345
//! sec.list_area n=120 total_ms=310.250 avg_us=2585.42
//! frames.main n=120 avg_ms=2.604 p50_ms=2.510 p95_ms=3.400 p99_ms=4.100 max_ms=9.800 sum_ms=312.500
//! ```

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A timed section of the UI callbacks; reported as `sec.<name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Sec {
    MainBody,
    Header,
    HeaderTheme,
    ListArea,
    ListSlots,
    ListRowBuild,
    ListIconSlot,
    Footer,
    PrepareForOpen,
    RebuildFiltered,
    /// One background rescan of the application index (worker thread).
    Rescan,
    /// Merging a rescan result into the live list (UI thread).
    Merge,
    OverviewBuild,
    SearchFilter,
    SyncLinks,
    Update,
    RenderSettings,
    /// Whole Files screen frame: header, result list and footer.
    FileRender,
    /// Sending one whole-disk query to Everything and waiting for the reply (worker thread).
    FileQuery,
    PanelRender,
    PanelTopBar,
    PanelTabBar,
    PanelSidebar,
    PanelContent,
    PanelContentBuild,
    PanelList,
    PanelSyncIcons,
    Count,
}

const SEC_COUNT: usize = Sec::Count as usize;

const SEC_NAMES: [&str; SEC_COUNT] = [
    "main_body",
    "header",
    "header_theme",
    "list_area",
    "list_slots",
    "list_row_build",
    "list_icon_slot",
    "footer",
    "prepare_for_open",
    "rebuild_filtered",
    "rescan",
    "merge",
    "overview_build",
    "search_filter",
    "sync_links",
    "update",
    "render_settings",
    "file_render",
    "file_query",
    "panel_render",
    "panel_top_bar",
    "panel_tab_bar",
    "panel_sidebar",
    "panel_content",
    "panel_content_build",
    "panel_list",
    "panel_sync_icons",
];

/// Kinds of `App::ui` frames; reported as `frames.<name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum FrameKind {
    Main,
    Panel,
    Settings,
}

const FRAME_KIND_COUNT: usize = 3;
const FRAME_NAMES: [&str; FRAME_KIND_COUNT] = ["main", "panel", "settings"];
/// Upper bound on retained frame samples per kind; past this, new samples are not recorded.
const MAX_FRAME_SAMPLES: usize = 200_000;
/// How often the writer thread checks for new samples.
const WRITE_INTERVAL: Duration = Duration::from_millis(150);

static NANOS: [AtomicU64; SEC_COUNT] = [const { AtomicU64::new(0) }; SEC_COUNT];
static CALLS: [AtomicU64; SEC_COUNT] = [const { AtomicU64::new(0) }; SEC_COUNT];
static DIRTY: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();

/// CPUI's own per-frame phase timings (see `Ui::frame_times`), summed over the frames this
/// process has drawn. `layout` includes our `App::ui` callback; `paint` is everything CPUI does
/// after it (paint commands, rasterization, presentation).
struct CpuiTimings {
    frames: u64,
    input_ns: u64,
    layout_ns: u64,
    paint_ns: u64,
    total_ns: u64,
    /// The last frame counted per window (each window keeps its own timing ring).
    last: Vec<(cpui::Window, (u128, u128, u128))>,
}

static CPUI: Mutex<CpuiTimings> = Mutex::new(CpuiTimings {
    frames: 0,
    input_ns: 0,
    layout_ns: 0,
    paint_ns: 0,
    total_ns: 0,
    last: Vec::new(),
});

/// Collects CPUI's frame timings. Call at the top of `App::ui`: `App::ui` runs at least once per
/// drawn frame (once per rebuild pass), and on the single UI thread at most one frame of a given
/// window is drawn between two calls for that window, so the newest entry counts when it differs
/// from the one counted before.
pub fn cpui_frame(ui: &mut cpui::Ui<'_>) {
    if !enabled() {
        return;
    }
    ui.profile_frames(true);
    let window = ui.window();
    let times = ui.frame_times();
    let Some(last) = times.last() else {
        return;
    };
    let key = (
        last.total.as_nanos(),
        last.paint.as_nanos(),
        last.layout.as_nanos(),
    );
    let mut guard = CPUI.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match guard.last.iter_mut().find(|(w, _)| *w == window) {
        Some((_, seen)) if *seen == key => return,
        Some((_, seen)) => *seen = key,
        None => guard.last.push((window, key)),
    }
    guard.frames += 1;
    guard.input_ns += last.input.as_nanos() as u64;
    guard.layout_ns += last.layout.as_nanos() as u64;
    guard.paint_ns += last.paint.as_nanos() as u64;
    guard.total_ns += last.total.as_nanos() as u64;
    DIRTY.store(true, Ordering::Relaxed);
}

struct FrameSamples {
    kinds: [Vec<f32>; FRAME_KIND_COUNT],
}

static FRAMES: OnceLock<Mutex<FrameSamples>> = OnceLock::new();

/// True when `LUMA_PROFILE` is set to something other than empty or `0`.
#[inline]
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LUMA_PROFILE")
            .is_some_and(|value| !value.is_empty() && value != "0");
        if on {
            let _ = START.get_or_init(Instant::now);
            let _ = FRAMES.get_or_init(|| {
                Mutex::new(FrameSamples {
                    kinds: std::array::from_fn(|_| Vec::new()),
                })
            });
            // Writes the report off the UI thread so a busy frame never waits on the disk and
            // the report is at most one interval stale even when frames stop arriving.
            let _ = std::thread::Builder::new()
                .name("luma-profile".to_owned())
                .spawn(|| {
                    loop {
                        std::thread::sleep(WRITE_INTERVAL);
                        if DIRTY.swap(false, Ordering::Relaxed)
                            && let Some(start) = START.get()
                        {
                            write_report(start.elapsed().as_secs_f64());
                        }
                    }
                });
        }
        on
    })
}

/// Starts timing `sec`; returns `None` when profiling is off so callers only pay the check.
#[inline]
pub fn start(_sec: Sec) -> Option<Instant> {
    if enabled() { Some(Instant::now()) } else { None }
}

/// Stops a timer started by [`start`] and adds its duration to `sec`.
#[inline]
pub fn stop(sec: Sec, started: Option<Instant>) {
    if let Some(at) = started {
        add(sec, at.elapsed().as_nanos() as u64);
    }
}

/// Adds one completed duration (nanoseconds) to `sec`.
#[inline]
pub fn add(sec: Sec, nanos: u64) {
    NANOS[sec as usize].fetch_add(nanos, Ordering::Relaxed);
    CALLS[sec as usize].fetch_add(1, Ordering::Relaxed);
    DIRTY.store(true, Ordering::Relaxed);
}

/// Starts timing an `App::ui` frame.
#[inline]
pub fn frame_start() -> Option<Instant> {
    if enabled() { Some(Instant::now()) } else { None }
}

/// Ends an `App::ui` frame: records its duration under `kind`. The writer thread picks it up.
#[inline]
pub fn frame_end(kind: FrameKind, started: Option<Instant>) {
    let Some(at) = started else {
        return;
    };
    let ms = at.elapsed().as_secs_f64() * 1000.0;
    if let Some(frames) = FRAMES.get() {
        let mut guard = frames.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let samples = &mut guard.kinds[kind as usize];
        if samples.len() < MAX_FRAME_SAMPLES {
            samples.push(ms as f32);
        }
    }
    DIRTY.store(true, Ordering::Relaxed);
}

fn report_path() -> std::path::PathBuf {
    match std::env::var_os("LUMA_PROFILE_OUT") {
        Some(path) if !path.is_empty() => std::path::PathBuf::from(path),
        _ => std::env::temp_dir().join("luma-profile.txt"),
    }
}

fn write_report(uptime_s: f64) {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "# luma profile pid={} uptime_s={:.3}",
        std::process::id(),
        uptime_s
    );
    for index in 0..SEC_COUNT {
        let calls = CALLS[index].load(Ordering::Relaxed);
        if calls == 0 {
            continue;
        }
        let total_ms = NANOS[index].load(Ordering::Relaxed) as f64 / 1e6;
        let _ = writeln!(
            out,
            "sec.{} n={} total_ms={:.3} avg_us={:.2}",
            SEC_NAMES[index],
            calls,
            total_ms,
            total_ms * 1000.0 / calls as f64
        );
    }
    if let Some(frames) = FRAMES.get() {
        let guard = frames.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for (kind, samples) in guard.kinds.iter().enumerate() {
            if samples.is_empty() {
                continue;
            }
            let mut sorted: Vec<f32> = samples.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let count = sorted.len();
            let sum: f64 = sorted.iter().map(|&ms| ms as f64).sum();
            let pick = |quantile: f64| -> f64 {
                let index = ((count as f64 * quantile).ceil() as usize).clamp(1, count) - 1;
                sorted[index] as f64
            };
            let _ = writeln!(
                out,
                "frames.{} n={} avg_ms={:.3} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} sum_ms={:.3}",
                FRAME_NAMES[kind],
                count,
                sum / count as f64,
                pick(0.50),
                pick(0.95),
                pick(0.99),
                pick(1.0),
                sum
            );
        }
    }
    {
        let guard = CPUI.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.frames > 0 {
            let n = guard.frames as f64;
            let _ = writeln!(
                out,
                "cpui.frames n={} input_ms={:.3} layout_ms={:.3} paint_ms={:.3} total_ms={:.3} avg_input_ms={:.3} avg_layout_ms={:.3} avg_paint_ms={:.3} avg_total_ms={:.3}",
                guard.frames,
                guard.input_ns as f64 / 1e6,
                guard.layout_ns as f64 / 1e6,
                guard.paint_ns as f64 / 1e6,
                guard.total_ns as f64 / 1e6,
                guard.input_ns as f64 / 1e6 / n,
                guard.layout_ns as f64 / 1e6 / n,
                guard.paint_ns as f64 / 1e6 / n,
                guard.total_ns as f64 / 1e6 / n,
            );
        }
    }
    let path = report_path();
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, out.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::write(&path, out.as_bytes());
        }
    } else {
        let _ = std::fs::write(&path, out.as_bytes());
    }
}