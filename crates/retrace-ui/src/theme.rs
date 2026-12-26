//! Cohesive dark design tokens and runtime-customizable theme palette for Retrace.
//!
//! Default palette uses deep charcoal surfaces, subtle borders, electric indigo accents,
//! vivid emerald for active replay buffering, warm amber for recovery/conflicts,
//! neutral slate when stopped, and clear red for danger actions. Users can customize the
//! theme preset, accent color, UI density, and corner radius live from Settings (`Appearance`).

use std::sync::{LazyLock, RwLock};

use gpui_kit::{App, Rgba, rgb, rgba};
use retrace_config::{AccentColor, CornerRadiusStyle, ThemePreset, UiConfig, UiDensity};

/// Default window background canvas (deep charcoal obsidian).
pub const BG_WINDOW: u32 = 0x111216;
/// Default elevated top navigation bar background.
pub const BG_NAV: u32 = 0x16181e;
/// Default primary elevated card surface.
pub const BG_CARD: u32 = 0x1b1e26;
/// Default card surface on pointer hover.
pub const BG_CARD_HOVER: u32 = 0x222631;
/// Default secondary pill/chip/input surface.
pub const BG_ELEVATED: u32 = 0x242834;
/// Default thumbnail placeholder background when a cached JPEG is missing.
pub const BG_THUMB_PLACEHOLDER: u32 = 0x14171f;

/// Default subtle hairline border for cards and dividers.
pub const BORDER_SUBTLE: u32 = 0x2b303e;
/// Default emphasized border for hovered cards and active pills.
pub const BORDER_STRONG: u32 = 0x3b4254;

/// Default primary high-contrast foreground text.
pub const TEXT_PRIMARY: u32 = 0xf3f5f8;
/// Default secondary descriptive text.
pub const TEXT_SECONDARY: u32 = 0x9aa3b2;
/// Default muted caption/label text.
pub const TEXT_MUTED: u32 = 0x6b7485;

/// Default Retrace primary brand accent (electric indigo).
pub const ACCENT_BRAND: u32 = 0x5865f2;
/// Default brand accent hover shade.
pub const ACCENT_BRAND_HOVER: u32 = 0x4752c4;
/// Default translucent brand tint (RGBA).
pub const ACCENT_BRAND_BG: u32 = 0x5865f226;
/// Default translucent brand border (RGBA).
pub const ACCENT_BRAND_BORDER: u32 = 0x5865f280;

/// Emerald green for active replay buffering and success notices.
pub const STATUS_ACTIVE: u32 = 0x23a55a;
/// Translucent emerald background (RGBA).
pub const STATUS_ACTIVE_BG: u32 = 0x23a55a24;
/// Translucent emerald border (RGBA).
pub const STATUS_ACTIVE_BORDER: u32 = 0x23a55a66;

/// Warm amber for recovering state, hotkey conflicts, and encoder fallbacks.
pub const STATUS_RECOVERING: u32 = 0xf0b232;
/// Translucent amber background (RGBA).
pub const STATUS_RECOVERING_BG: u32 = 0xf0b23222;
/// Translucent amber border (RGBA).
pub const STATUS_RECOVERING_BORDER: u32 = 0xf0b23266;

/// Neutral slate gray for stopped/disconnected state.
pub const STATUS_STOPPED: u32 = 0x80848e;
/// Translucent slate background (RGBA).
pub const STATUS_STOPPED_BG: u32 = 0x80848e24;
/// Translucent slate border (RGBA).
pub const STATUS_STOPPED_BORDER: u32 = 0x80848e55;

/// Crisp red for error states and stop/delete actions.
pub const STATUS_ERROR: u32 = 0xf23f43;
/// Translucent red background (RGBA).
pub const STATUS_ERROR_BG: u32 = 0xf23f4324;
/// Translucent red border (RGBA).
pub const STATUS_ERROR_BORDER: u32 = 0xf23f4366;

/// Sky cyan badge accent for active HDR-to-SDR tone mapping.
pub const BADGE_HDR: u32 = 0x38bdf8;
/// Translucent cyan background (RGBA).
pub const BADGE_HDR_BG: u32 = 0x38bdf822;
/// Translucent cyan border (RGBA).
pub const BADGE_HDR_BORDER: u32 = 0x38bdf855;

/// Soft violet badge accent for active Optimus cross-adapter bridge.
pub const BADGE_OPTIMUS: u32 = 0xa78bfa;
/// Translucent violet background (RGBA).
pub const BADGE_OPTIMUS_BG: u32 = 0xa78bfa22;
/// Translucent violet border (RGBA).
pub const BADGE_OPTIMUS_BORDER: u32 = 0xa78bfa55;

/// Default small spacing scale in logical pixels.
pub const SPACE_XS: f32 = 4.0;
/// Default small spacing token in logical pixels.
pub const SPACE_SM: f32 = 8.0;
/// Default medium spacing token in logical pixels.
pub const SPACE_MD: f32 = 12.0;
/// Default large spacing token in logical pixels.
pub const SPACE_LG: f32 = 16.0;
/// Default extra-large spacing token in logical pixels.
pub const SPACE_XL: f32 = 24.0;

/// Default small corner radius in logical pixels.
pub const RADIUS_SM: f32 = 6.0;
/// Default medium corner radius in logical pixels.
pub const RADIUS_MD: f32 = 10.0;
/// Default large corner radius in logical pixels.
pub const RADIUS_LG: f32 = 14.0;
/// Pill corner radius in logical pixels.
pub const RADIUS_PILL: f32 = 999.0;

/// Resolved runtime colors, spacing, and corner radii derived from [`UiConfig`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub bg_window: u32,
    pub bg_nav: u32,
    pub bg_card: u32,
    pub bg_card_hover: u32,
    pub bg_elevated: u32,
    pub bg_thumb_placeholder: u32,
    pub border_subtle: u32,
    pub border_strong: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub accent_brand: u32,
    pub accent_brand_hover: u32,
    pub accent_brand_bg: u32,
    pub accent_brand_border: u32,
    pub space_scale: f32,
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
}

impl Default for ThemePalette {
    fn default() -> Self {
        Self::from_ui_config(&UiConfig::default())
    }
}

impl ThemePalette {
    /// Computes the resolved palette for the given [`UiConfig`].
    pub fn from_ui_config(cfg: &UiConfig) -> Self {
        let (
            bg_window,
            bg_nav,
            bg_card,
            bg_card_hover,
            bg_elevated,
            bg_thumb_placeholder,
            border_subtle,
            border_strong,
            text_primary,
            text_secondary,
            text_muted,
        ) = match cfg.theme_preset {
            ThemePreset::Obsidian => (
                BG_WINDOW,
                BG_NAV,
                BG_CARD,
                BG_CARD_HOVER,
                BG_ELEVATED,
                BG_THUMB_PLACEHOLDER,
                BORDER_SUBTLE,
                BORDER_STRONG,
                TEXT_PRIMARY,
                TEXT_SECONDARY,
                TEXT_MUTED,
            ),
            ThemePreset::MidnightOled => (
                0x07080a, 0x0c0e12, 0x111419, 0x171b22, 0x1b2029, 0x0a0c10, 0x222733, 0x32394a,
                0xf5f7fa, 0x9aa4b5, 0x677185,
            ),
            ThemePreset::SlateDark => (
                0x1b1f27, 0x212630, 0x272d38, 0x2e3542, 0x323a48, 0x1f242d, 0x3b4455, 0x4d596e,
                0xf4f6f9, 0xb0b9c8, 0x7e889b,
            ),
        };

        let (accent_brand, accent_brand_hover) = accent_colors(cfg.accent_color);
        let accent_brand_bg = (accent_brand << 8) | 0x26;
        let accent_brand_border = (accent_brand << 8) | 0x80;

        let space_scale = match cfg.density {
            UiDensity::Comfortable => 1.0,
            UiDensity::Compact => 0.78,
        };

        let (radius_sm, radius_md, radius_lg) = match cfg.corner_radius {
            CornerRadiusStyle::Sharp => (3.0, 5.0, 8.0),
            CornerRadiusStyle::Standard => (RADIUS_SM, RADIUS_MD, RADIUS_LG),
            CornerRadiusStyle::Rounded => (10.0, 16.0, 20.0),
        };

        Self {
            bg_window,
            bg_nav,
            bg_card,
            bg_card_hover,
            bg_elevated,
            bg_thumb_placeholder,
            border_subtle,
            border_strong,
            text_primary,
            text_secondary,
            text_muted,
            accent_brand,
            accent_brand_hover,
            accent_brand_bg,
            accent_brand_border,
            space_scale,
            radius_sm,
            radius_md,
            radius_lg,
        }
    }
}

/// Returns `(base_rgb, hover_rgb)` for a selectable [`AccentColor`] preset.
#[inline]
pub const fn accent_colors(accent: AccentColor) -> (u32, u32) {
    match accent {
        AccentColor::Indigo => (0x5865f2, 0x4752c4),
        AccentColor::Emerald => (0x23a55a, 0x1d8a4b),
        AccentColor::Sky => (0x0ea5e9, 0x0284c7),
        AccentColor::Violet => (0x8b5cf6, 0x7c3aed),
        AccentColor::Coral => (0xf97316, 0xea580c),
        AccentColor::Rose => (0xec4899, 0xdb2777),
    }
}

static ACTIVE_PALETTE: LazyLock<RwLock<ThemePalette>> =
    LazyLock::new(|| RwLock::new(ThemePalette::default()));

/// Updates the active runtime palette from the user's [`UiConfig`].
pub fn apply_ui_config(cfg: &UiConfig) {
    let next = ThemePalette::from_ui_config(cfg);
    if let Ok(mut guard) = ACTIVE_PALETTE.write() {
        *guard = next;
    }
}

/// Returns a snapshot copy of the active runtime [`ThemePalette`].
#[inline]
pub fn current() -> ThemePalette {
    ACTIVE_PALETTE.read().map(|p| *p).unwrap_or_default()
}

/// Converts an opaque `0xRRGGBB` hex token into a GPUI [`Rgba`] color.
#[inline]
pub fn hex(color: u32) -> Rgba {
    rgb(color)
}

/// Converts a translucent `0xRRGGBBAA` hex token into a GPUI [`Rgba`] color.
#[inline]
pub fn hexa(color: u32) -> Rgba {
    rgba(color)
}

#[inline]
pub fn bg_window() -> Rgba {
    hex(current().bg_window)
}

#[inline]
pub fn bg_nav() -> Rgba {
    hex(current().bg_nav)
}

#[inline]
pub fn bg_card() -> Rgba {
    hex(current().bg_card)
}

#[inline]
pub fn bg_card_hover() -> Rgba {
    hex(current().bg_card_hover)
}

#[inline]
pub fn bg_elevated() -> Rgba {
    hex(current().bg_elevated)
}

#[inline]
pub fn bg_thumb_placeholder() -> Rgba {
    hex(current().bg_thumb_placeholder)
}

#[inline]
pub fn border_subtle() -> Rgba {
    hex(current().border_subtle)
}

#[inline]
pub fn border_strong() -> Rgba {
    hex(current().border_strong)
}

#[inline]
pub fn text_primary() -> Rgba {
    hex(current().text_primary)
}

#[inline]
pub fn text_secondary() -> Rgba {
    hex(current().text_secondary)
}

#[inline]
pub fn text_muted() -> Rgba {
    hex(current().text_muted)
}

#[inline]
pub fn accent_brand() -> Rgba {
    hex(current().accent_brand)
}

#[inline]
pub fn accent_brand_hover() -> Rgba {
    hex(current().accent_brand_hover)
}

#[inline]
pub fn accent_brand_bg() -> Rgba {
    hexa(current().accent_brand_bg)
}

#[inline]
pub fn accent_brand_border() -> Rgba {
    hexa(current().accent_brand_border)
}

#[inline]
pub fn space_xs() -> f32 {
    (SPACE_XS * current().space_scale).round()
}

#[inline]
pub fn space_sm() -> f32 {
    (SPACE_SM * current().space_scale).round()
}

#[inline]
pub fn space_md() -> f32 {
    (SPACE_MD * current().space_scale).round()
}

#[inline]
pub fn space_lg() -> f32 {
    (SPACE_LG * current().space_scale).round()
}

#[inline]
pub fn space_xl() -> f32 {
    (SPACE_XL * current().space_scale).round()
}

#[inline]
pub fn radius_sm() -> f32 {
    current().radius_sm
}

#[inline]
pub fn radius_md() -> f32 {
    current().radius_md
}

#[inline]
pub fn radius_lg() -> f32 {
    current().radius_lg
}

/// Configures `gpui-component`'s theme layer in dark mode to align bundled controls with Retrace.
pub fn apply_retrace_theme(cx: &mut App) {
    gpui_kit::component::theme::Theme::change(
        gpui_kit::component::theme::ThemeMode::Dark,
        None,
        cx,
    );
}
