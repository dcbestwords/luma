//! Visual tokens and the embedded brand mark for Luma.

use std::sync::OnceLock;

use cpui::{Bitmap, BoxShadow, Color, Gradient, Style, Theme, Ui};

/// Outer window size in logical pixels. A transparent margin around the panel leaves room for
/// the drop shadow.
pub const WINDOW_W: f32 = 848.0;
pub const WINDOW_H: f32 = 592.0;
/// Transparent gutter on every side of the window that hosts the soft shadow.
pub const SHADOW_MARGIN: f32 = 24.0;
pub const PANEL_RADIUS: f32 = 22.0;

pub const HEADER_H: f32 = 64.0;
pub const FOOTER_H: f32 = 44.0;
pub const ROW_H: f32 = 54.0;
pub const ROW_ICON: f32 = 36.0;
/// How many rows fit in the list viewport; used by Page Up / Page Down.
pub const VISIBLE_ROWS: usize = 7;

// Pinned grid of the empty-query view: icon on top, name underneath, seven equal columns.
// Tiles are square and packed without a gap; the grid is centred in the body and sized to
// exactly one tile per column.
pub const PINNED_GRID_COLS: usize = 7;
pub const PINNED_GRID_GAP: f32 = 0.0;
pub const PINNED_TILE_H: f32 = 96.0;
pub const PINNED_GRID_WIDTH: f32 = PINNED_GRID_COLS as f32 * PINNED_TILE_H
    + (PINNED_GRID_COLS as f32 - 1.0) * PINNED_GRID_GAP;
pub const PINNED_TILE_ICON: f32 = 46.0;
/// Left edge of the first pinned tile's icon inside the panel: body padding (10) + grid
/// side margin (8) + the space the square tile leaves around its centred icon. The "已固定"
/// caption and the compact footer's leading text align to it.
pub const PINNED_ICON_INSET: f32 =
    10.0 + 8.0 + (PINNED_TILE_H - PINNED_TILE_ICON) / 2.0;
pub const PINNED_CAPTION_H: f32 = 26.0;
/// Vertical padding of the body column between the header hairline and the footer.
pub const BODY_PAD_Y: f32 = 6.0;

pub const TEXT_PRIMARY: Color = Color::hex(0xF3F4F7);
pub const TEXT_SECONDARY: Color = Color::hex(0xB8BBC5);
pub const TEXT_TERTIARY: Color = Color::hex(0x8F93A0);
pub const PLACEHOLDER: Color = Color::hex(0x7C808C);
pub const ACCENT: Color = Color::hex(0x7FA7FF);

pub const PANEL_TOP: Color = Color::hex(0x1B1D24).alpha(0.935);
pub const PANEL_BOTTOM: Color = Color::hex(0x101117).alpha(0.945);
pub const PANEL_BORDER: Color = Color::hex(0xFFFFFF).alpha(0.105);
/// Modal dim layer painted inside the panel's own bounds so it never covers the transparent
/// gutter around the window (the CPUI dialog scrim, disabled in [`theme`], fills the whole window).
pub const PANEL_SCRIM: Color = Color::hex(0x000000).alpha(0.32);
pub const HAIRLINE: Color = Color::hex(0xFFFFFF).alpha(0.075);

pub const ROW_SELECTED: Color = Color::hex(0xFFFFFF).alpha(0.085);
pub const ROW_HOVER: Color = Color::hex(0xFFFFFF).alpha(0.045);
pub const ROW_SELECTED_HOVER: Color = Color::hex(0xFFFFFF).alpha(0.105);

pub const KEYCAP_BG: Color = Color::hex(0xFFFFFF).alpha(0.07);
pub const KEYCAP_BORDER: Color = Color::hex(0xFFFFFF).alpha(0.085);
pub const KEYCAP_TEXT: Color = Color::hex(0xC7CAD3);
pub const HINT_TEXT: Color = Color::hex(0x8F93A0);
pub const FALLBACK_TILE_BG: Color = Color::hex(0xFFFFFF).alpha(0.055);
pub const FALLBACK_TILE_BORDER: Color = Color::hex(0xFFFFFF).alpha(0.06);

/// Status colour shared by inline feedback lines.
pub const DANGER_TEXT: Color = Color::hex(0xFCA5A5);

// ------------------------------------------------------------------------------------------
// 网址精灵 card panel (1000 × 780). The panel keeps the launcher's blue accent and my-glass
// surface, only its internal layout follows the card-manager reference.
// ------------------------------------------------------------------------------------------
pub const LINKS_WINDOW_W: f32 = 1000.0;
pub const LINKS_WINDOW_H: f32 = 780.0;
pub const LINKS_TOPBAR_H: f32 = 62.0;
pub const LINKS_TABBAR_H: f32 = 50.0;
pub const LINKS_SIDEBAR_W: f32 = 132.0;
pub const LINKS_CONTENT_PAD_X: f32 = 18.0;
/// Three columns of 252 px with 14 px gaps fit the 784 px content width exactly.
pub const LINKS_CARD_W: f32 = 252.0;
pub const LINKS_CARD_H: f32 = 92.0;
pub const LINKS_CARD_GAP: f32 = 14.0;
pub const LINKS_GRID_ROW_H: f32 = 106.0;
pub const LINKS_CARD_RADIUS: f32 = 14.0;
pub const LINKS_TRASH_SIZE: f32 = 50.0;

pub const CARD_BG: Color = Color::hex(0xFFFFFF).alpha(0.05);
pub const CARD_BG_HOVER: Color = Color::hex(0xFFFFFF).alpha(0.085);
pub const CARD_BORDER: Color = Color::hex(0xFFFFFF).alpha(0.06);
pub const CARD_BORDER_HOVER: Color = Color::hex(0xFFFFFF).alpha(0.14);
pub const INPUT_BG: Color = Color::hex(0x000000).alpha(0.22);
pub const CARD_ACTION_BG: Color = Color::hex(0x000000).alpha(0.45);

/// Search field inside the card panel: 15.5 px borderless input with the shared blue caret.
pub fn panel_search_theme(base: &Theme) -> Theme {
    Theme {
        foreground: TEXT_PRIMARY,
        muted_foreground: PLACEHOLDER,
        accent: ACCENT,
        accent_hover: ACCENT,
        accent_active: ACCENT,
        ring: ACCENT.alpha(0.30),
        selection: ACCENT.alpha(0.30),
        ..base.with_font_size(15.5)
    }
}

/// The application theme. Only dark is used: the launcher is a smoked-glass overlay regardless of
/// the system appearance.
/// Shadow extent stays inside [`SHADOW_MARGIN`] on every side (`blur + offset <= margin`), so the
/// blur never ends in a hard cut at the window's transparent edge.
const PANEL_SHADOW_BLUR: f32 = 18.0;
const PANEL_SHADOW_OFFSET_Y: f32 = 4.0;
const PANEL_SHADOW: Color = Color::hex(0x000000).alpha(0.50);

/// Renders the shared panel shell: transparent gutter, smoked-glass fill, soft shadow and a 1 px
/// rim. The rim is a transparent overlay child rather than the fill's own border: a border on a
/// gradient box is painted onto the transparent canvas instead of over the gradient, which made
/// its translucent white show as a light gap when the window sat over a light background.
pub fn panel_frame<'a>(ui: &mut Ui<'a>, body: impl FnOnce(&mut Ui<'a>)) {
    ui.column().fill().p(SHADOW_MARGIN).children(|ui| {
        ui.column()
            .fill()
            .rounded(PANEL_RADIUS)
            .bg_gradient(Gradient::linear(145.0, PANEL_TOP, PANEL_BOTTOM))
            .box_shadow(
                BoxShadow::new(PANEL_SHADOW_BLUR, PANEL_SHADOW).offset(0, PANEL_SHADOW_OFFSET_Y),
            )
            .children(|ui| {
                body(ui);
                ui.container(
                    Style::row()
                        .absolute()
                        .inset(0)
                        .rounded(PANEL_RADIUS)
                        .border(1, PANEL_BORDER),
                );
            });
    });
}

pub fn theme() -> Theme {
    let base = Theme::dark()
        .with_accent(ACCENT)
        .with_font_size(15.0)
        .with_radius(12.0);
    Theme {
        motion: motion_seconds(),
        background: Color::hex(0x101117),
        foreground: TEXT_PRIMARY,
        surface: Color::hex(0x1B1D24),
        muted: Color::hex(0x272A34),
        muted_foreground: TEXT_TERTIARY,
        border: Color::hex(0xFFFFFF).alpha(0.10),
        border_strong: Color::hex(0xFFFFFF).alpha(0.17),
        accent: ACCENT,
        accent_hover: Color::hex(0x95B6FF),
        accent_active: Color::hex(0x6B95F5),
        accent_foreground: Color::hex(0x0B1020),
        ring: ACCENT.alpha(0.35),
        selection: ACCENT.alpha(0.30),
        shadow: Color::hex(0x000000).alpha(0.50),
        // The built-in dialog scrim fills the entire window, including the transparent shadow
        // gutter; panels draw their own scrim inside the rounded panel instead.
        scrim: Color::hex(0x000000).alpha(0.0),
        tooltip: Color::hex(0x232630),
        tooltip_foreground: TEXT_PRIMARY,
        ..base
    }
}

/// Duration of cpui's hover / selection / button transitions in seconds.
///
/// Every transition keeps requesting frames until it settles, so a short or zero duration cuts
/// the trailing frames each hover or selection change produces. `LUMA_MOTION=0` (or `off`)
/// turns transitions off entirely; any other number overrides the default 0.12 s.
fn motion_seconds() -> f32 {
    const DEFAULT: f32 = 0.12;
    match std::env::var("LUMA_MOTION") {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" => 0.0,
            other => other
                .parse::<f32>()
                .ok()
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .unwrap_or(DEFAULT),
        },
        Err(_) => DEFAULT,
    }
}

/// Local theme handed to the search field so it renders as borderless 20 px type with a soft blue
/// caret, without changing the rest of the panel.
pub fn search_theme(base: &Theme) -> Theme {
    Theme {
        foreground: TEXT_PRIMARY,
        muted_foreground: PLACEHOLDER,
        accent: ACCENT,
        accent_hover: ACCENT,
        accent_active: ACCENT,
        ring: ACCENT.alpha(0.30),
        selection: ACCENT.alpha(0.30),
        ..base.with_font_size(20.0)
    }
}

/// Embedded brand mark, shared by the window icon and the tray icon.
pub fn app_icon() -> Bitmap {
    static ICON: OnceLock<Bitmap> = OnceLock::new();
    ICON.get_or_init(|| {
        Bitmap::from_png(include_bytes!("../assets/icon.png")).expect("embedded icon.png is valid")
    })
    .clone()
}

/// Gradient for the monogram tile shown while an app icon is still loading (or unavailable).
pub fn monogram_gradient(name: &str) -> (Color, Color) {
    // FNV-1a keeps the palette choice stable across runs.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    const PALETTES: [(u32, u32); 6] = [
        (0x5B6CFF, 0x8B5CF6),
        (0x0EA5A5, 0x0F766E),
        (0xF59E0B, 0xEA580C),
        (0xEC4899, 0xBE185D),
        (0x0EA5E9, 0x2563EB),
        (0x65A30D, 0x15803D),
    ];
    let (from, to) = PALETTES[(hash as usize) % PALETTES.len()];
    (Color::hex(from), Color::hex(to))
}
