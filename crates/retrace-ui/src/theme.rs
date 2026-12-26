//! Cohesive dark design tokens and theme helpers for Retrace.
//!
//! Palette inspired by modern high-contrast desktop tools (Discord Phoenix / Zed GPUI):
//! deep charcoal surfaces, crisp subtle borders, vivid emerald for active replay buffering,
//! warm amber for recovery/conflicts, neutral slate when stopped, and clear red for danger actions.

use gpui_kit::{App, Rgba, rgb, rgba};

/// Window background canvas (deep charcoal obsidian).
pub const BG_WINDOW: u32 = 0x111216;
/// Elevated top navigation bar background.
pub const BG_NAV: u32 = 0x16181e;
/// Primary elevated card surface.
pub const BG_CARD: u32 = 0x1b1e26;
/// Card surface on pointer hover.
pub const BG_CARD_HOVER: u32 = 0x222631;
/// Secondary pill/chip/input surface.
pub const BG_ELEVATED: u32 = 0x242834;
/// Thumbnail placeholder background when a cached JPEG is missing.
pub const BG_THUMB_PLACEHOLDER: u32 = 0x14171f;

/// Subtle hairline border for cards and dividers.
pub const BORDER_SUBTLE: u32 = 0x2b303e;
/// Emphasized border for hovered cards and active pills.
pub const BORDER_STRONG: u32 = 0x3b4254;

/// Primary high-contrast foreground text.
pub const TEXT_PRIMARY: u32 = 0xf3f5f8;
/// Secondary descriptive text.
pub const TEXT_SECONDARY: u32 = 0x9aa3b2;
/// Muted caption/label text.
pub const TEXT_MUTED: u32 = 0x6b7485;

/// Retrace primary brand accent (electric indigo).
pub const ACCENT_BRAND: u32 = 0x5865f2;
/// Brand accent hover shade.
pub const ACCENT_BRAND_HOVER: u32 = 0x4752c4;
/// Translucent brand tint (RGBA).
pub const ACCENT_BRAND_BG: u32 = 0x5865f226;
/// Brand accent border (RGBA).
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

/// Standard spacing scale in logical pixels.
pub const SPACE_XS: f32 = 4.0;
/// Small spacing token in logical pixels.
pub const SPACE_SM: f32 = 8.0;
/// Medium spacing token in logical pixels.
pub const SPACE_MD: f32 = 12.0;
/// Large spacing token in logical pixels.
pub const SPACE_LG: f32 = 16.0;
/// Extra-large spacing token in logical pixels.
pub const SPACE_XL: f32 = 24.0;

/// Small corner radius in logical pixels.
pub const RADIUS_SM: f32 = 6.0;
/// Medium corner radius in logical pixels.
pub const RADIUS_MD: f32 = 10.0;
/// Large corner radius in logical pixels.
pub const RADIUS_LG: f32 = 14.0;
/// Pill corner radius in logical pixels.
pub const RADIUS_PILL: f32 = 999.0;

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

/// Configures `gpui-component`'s theme layer in dark mode to align bundled controls with Retrace.
pub fn apply_retrace_theme(cx: &mut App) {
    gpui_kit::component::theme::Theme::change(
        gpui_kit::component::theme::ThemeMode::Dark,
        None,
        cx,
    );
}
