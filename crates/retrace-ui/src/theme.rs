//! Design tokens and the runtime palette for Retrace. See `docs/DESIGN.md`.
//!
//! Surfaces are green-grey equipment panels, controls are flat keys, and the selected or
//! primary control is bone with dark ink. One signal color marks recording held in memory and
//! is never used on controls. Red appears only for errors and for confirming a delete.

use std::borrow::Cow;
use std::sync::{LazyLock, RwLock};

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, BoxShadow, FontFeatures, Hsla, Rgba, px, rgb, rgba};
use retrace_config::{AccentColor, CornerRadiusStyle, ThemePreset, UiConfig, UiDensity};

/// UI font bundled with the application.
pub const FONT_BODY: &str = "Archivo";
/// Wider cut of the UI font, used for the product name and page headings.
pub const FONT_HEADING: &str = "Archivo Expanded";

/// Fill of primary keys and of the selected option.
pub const BONE: u32 = 0xd9ddd3;
/// [`BONE`] on pointer hover.
pub const BONE_HOVER: u32 = 0xe8ebe3;
/// Lower edge of a [`BONE`] key.
pub const BONE_EDGE: u32 = 0xa4aa9d;
/// Text on [`BONE`] and marks on the signal color.
pub const INK: u32 = 0x1f2625;

/// Delete confirmation key.
pub const DANGER: u32 = 0xc8463a;
/// Lower edge of the [`DANGER`] key.
pub const DANGER_EDGE: u32 = 0x93302a;
/// Error text on dark surfaces.
pub const ERROR_TEXT: u32 = 0xf0897d;
/// Warning text on dark surfaces.
pub const WARNING_TEXT: u32 = 0xe9a05c;
/// Fill of the memory strip while recording is not running.
pub const IDLE: u32 = 0x7d8781;

const SPACE_XS: f32 = 4.0;
const SPACE_SM: f32 = 8.0;
const SPACE_MD: f32 = 12.0;
const SPACE_LG: f32 = 18.0;
const SPACE_XL: f32 = 28.0;

/// Resolved runtime colors, spacing, and corner radius derived from [`UiConfig`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    /// Window body.
    pub bg_window: u32,
    /// Navigation, side panels, and bars.
    pub bg_panel: u32,
    /// Recessed areas: inputs, option groups, video, and the memory strip.
    pub bg_well: u32,
    /// Secondary key fill, also used for hovered rows.
    pub key: u32,
    /// Secondary key on pointer hover.
    pub key_hover: u32,
    /// Lower edge of a secondary key.
    pub key_edge: u32,
    /// Dividers.
    pub line: u32,
    /// Main text.
    pub text_primary: u32,
    /// Descriptions and unselected options.
    pub text_secondary: u32,
    /// Color marking recording held in memory.
    pub signal: u32,
    /// Multiplier applied to the spacing scale.
    pub space_scale: f32,
    /// Corner radius of keys, wells, and thumbnails in logical pixels.
    pub radius: f32,
}

impl Default for ThemePalette {
    fn default() -> Self {
        Self::from_ui_config(&UiConfig::default())
    }
}

impl ThemePalette {
    /// Computes the resolved palette for the given [`UiConfig`].
    pub fn from_ui_config(cfg: &UiConfig) -> Self {
        let signal = signal_color(cfg.accent_color);
        let space_scale = match cfg.density {
            UiDensity::Comfortable => 1.0,
            UiDensity::Compact => 0.72,
        };
        let radius = match cfg.corner_radius {
            CornerRadiusStyle::Sharp => 0.0,
            CornerRadiusStyle::Standard => 4.0,
            CornerRadiusStyle::Rounded => 9.0,
        };

        match cfg.theme_preset {
            ThemePreset::Obsidian => Self {
                bg_window: 0x1f2625,
                bg_panel: 0x2a3332,
                bg_well: 0x151a19,
                key: 0x3c4745,
                key_hover: 0x475451,
                key_edge: 0x2f3937,
                line: 0x3f4a48,
                text_primary: 0xe6e9e1,
                text_secondary: 0xa3aea7,
                signal,
                space_scale,
                radius,
            },
            ThemePreset::MidnightOled => Self {
                bg_window: 0x000000,
                bg_panel: 0x121514,
                bg_well: 0x0b0d0d,
                key: 0x2a302f,
                key_hover: 0x353d3b,
                key_edge: 0x1c2120,
                line: 0x2b3130,
                text_primary: 0xe6e9e1,
                text_secondary: 0xa3aea7,
                signal,
                space_scale,
                radius,
            },
            ThemePreset::SlateDark => Self {
                bg_window: 0x333d3b,
                bg_panel: 0x3e4947,
                bg_well: 0x262e2c,
                key: 0x55615e,
                key_hover: 0x616e6b,
                key_edge: 0x434e4b,
                line: 0x56625f,
                text_primary: 0xeef0ea,
                text_secondary: 0xb8c2bb,
                signal,
                space_scale,
                radius,
            },
        }
    }
}

/// Returns the RGB value of a selectable signal color.
#[inline]
pub const fn signal_color(accent: AccentColor) -> u32 {
    match accent {
        AccentColor::Signal => 0xf2c230,
        AccentColor::Emerald => 0x6cbd8c,
        AccentColor::Sky => 0x74b6d4,
        AccentColor::Coral => 0xe88a5e,
        AccentColor::Rose => 0xdd8ea7,
    }
}

static ACTIVE_PALETTE: LazyLock<RwLock<ThemePalette>> =
    LazyLock::new(|| RwLock::new(ThemePalette::default()));

/// Registers the bundled fonts and styles the component library to match.
pub fn init(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Archivo-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Archivo-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Archivo-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/ArchivoExpanded-SemiBold.ttf"
        )),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(error = %err, "failed to load bundled fonts, using the system font");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    style_components(&current(), cx);
}

/// Applies the user's [`UiConfig`], restyling the component library only when it changed.
pub fn apply_ui_config(cfg: &UiConfig, cx: &mut App) {
    let next = ThemePalette::from_ui_config(cfg);
    if next == current() {
        return;
    }
    if let Ok(mut guard) = ACTIVE_PALETTE.write() {
        *guard = next;
    }
    style_components(&next, cx);
}

fn style_components(p: &ThemePalette, cx: &mut App) {
    let solid = |color: u32| -> Hsla { rgb(color).into() };
    Theme::update(cx, |theme| {
        theme.font_family = FONT_BODY.into();
        theme.radius = px(p.radius);
        theme.radius_lg = px(p.radius);
        theme.shadow = false;

        let c = &mut theme.colors;
        c.background = solid(p.bg_window);
        c.foreground = solid(p.text_primary);
        c.border = solid(p.line);
        c.input = solid(p.line);
        c.ring = solid(BONE);
        c.caret = solid(p.text_primary);
        c.selection = rgba((BONE << 8) | 0x40).into();
        c.muted = solid(p.bg_well);
        c.muted_foreground = solid(p.text_secondary);
        c.accent = solid(p.key);
        c.accent_foreground = solid(p.text_primary);
        c.popover = solid(p.bg_well);
        c.popover_foreground = solid(p.text_primary);

        c.primary = solid(BONE);
        c.primary_hover = solid(BONE_HOVER);
        c.primary_active = solid(BONE_EDGE);
        c.primary_foreground = solid(INK);
        c.button_primary = solid(BONE);
        c.button_primary_hover = solid(BONE_HOVER);
        c.button_primary_active = solid(BONE);
        c.button_primary_foreground = solid(INK);

        c.secondary = solid(p.key);
        c.secondary_hover = solid(p.key_hover);
        c.secondary_active = solid(p.key);
        c.secondary_foreground = solid(p.text_primary);
        c.button_secondary = solid(p.key);
        c.button_secondary_hover = solid(p.key_hover);
        c.button_secondary_active = solid(p.key);
        c.button_secondary_foreground = solid(p.text_primary);

        c.danger = solid(DANGER);
        c.danger_hover = solid(DANGER);
        c.danger_active = solid(DANGER_EDGE);
        c.danger_foreground = solid(0xffffff);
        c.button_danger = solid(DANGER);
        c.button_danger_hover = solid(DANGER);
        c.button_danger_active = solid(DANGER);
        c.button_danger_foreground = solid(0xffffff);

        // The thumb has one color for both states, so it must read on the bone "on" track and
        // on the grey "off" track.
        c.switch = solid(IDLE);
        c.switch_thumb = solid(INK);
        c.slider_bar = solid(BONE);
        c.slider_thumb = solid(BONE);
        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = solid(p.key);
        c.scrollbar_thumb_hover = solid(p.key_hover);
    });
}

/// Returns a snapshot copy of the active runtime [`ThemePalette`].
#[inline]
pub fn current() -> ThemePalette {
    ACTIVE_PALETTE.read().map(|p| *p).unwrap_or_default()
}

/// Converts an opaque `0xRRGGBB` token into a GPUI [`Rgba`] color.
#[inline]
pub fn hex(color: u32) -> Rgba {
    rgb(color)
}

/// Flat lower edge that gives a key its height.
pub fn key_edge(color: u32) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(-2.0), rgb(color).into()).inset()]
}

/// The same edge along the top, shown while a key is held down.
pub fn key_edge_pressed(color: u32) -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(2.0), rgb(color).into()).inset()]
}

/// Equal-width digits, so running counters do not shift the text around them.
pub fn tabular_digits() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]))
}

macro_rules! palette_colors {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        $($(#[$doc])* #[inline] pub fn $name() -> Rgba { hex(current().$name) })*
    };
}

palette_colors! {
    /// Window body.
    bg_window,
    /// Navigation, side panels, and bars.
    bg_panel,
    /// Recessed areas.
    bg_well,
    /// Secondary key fill and hovered rows.
    key,
    /// Dividers.
    line,
    /// Main text.
    text_primary,
    /// Descriptions and unselected options.
    text_secondary,
    /// Recording held in memory.
    signal,
}

macro_rules! spacing {
    ($($(#[$doc:meta])* $name:ident = $base:ident),* $(,)?) => {
        $($(#[$doc])* #[inline] pub fn $name() -> f32 { ($base * current().space_scale).round() })*
    };
}

spacing! {
    /// Gap between tightly related items.
    space_xs = SPACE_XS,
    /// Gap between controls in a row.
    space_sm = SPACE_SM,
    /// Gap between a label and its content.
    space_md = SPACE_MD,
    /// Gap between rows.
    space_lg = SPACE_LG,
    /// Page padding and gap between groups.
    space_xl = SPACE_XL,
}

/// Corner radius of keys, wells, and thumbnails.
#[inline]
pub fn radius() -> f32 {
    current().radius
}
