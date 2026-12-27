//! Theme, accent color, and layout.

use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, px,
};
use retrace_config::{
    AccentColor, ClipsLayout, CornerRadiusStyle, ThemePreset, UiConfig, UiDensity,
};
use retrace_core::tr;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{key, note, option, option_group};

use super::rows::{change, field_row, section, setting_switch_row};

pub(super) fn render_appearance_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let ui = &app.settings.draft.ui;

    let theme_chips = [
        ThemePreset::Obsidian,
        ThemePreset::MidnightOled,
        ThemePreset::SlateDark,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, preset)| {
        option(
            ("ui-theme-preset", idx),
            preset.to_string(),
            ui.theme_preset == preset,
            change(cx, move |config| config.ui.theme_preset = preset),
        )
    })
    .collect::<Vec<_>>();

    let signal_options = [
        AccentColor::Signal,
        AccentColor::Emerald,
        AccentColor::Sky,
        AccentColor::Coral,
        AccentColor::Rose,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, accent)| {
        let selected = ui.accent_color == accent;
        div()
            .id(("ui-signal-color", idx))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .cursor_pointer()
            .on_click(change(cx, move |config| config.ui.accent_color = accent))
            .child(
                div()
                    .w(px(58.0))
                    .h(px(28.0))
                    .rounded(px(theme::radius()))
                    .bg(theme::hex(theme::signal_color(accent)))
                    .border_2()
                    .border_color(if selected {
                        theme::text_primary()
                    } else {
                        theme::hex(theme::signal_color(accent))
                    }),
            )
            .child(note(accent.to_string()).text_color(if selected {
                theme::text_primary()
            } else {
                theme::text_secondary()
            }))
    })
    .collect::<Vec<_>>();

    let density_chips = [UiDensity::Comfortable, UiDensity::Compact]
        .into_iter()
        .enumerate()
        .map(|(idx, density)| {
            option(
                ("ui-density-chip", idx),
                density.to_string(),
                ui.density == density,
                change(cx, move |config| config.ui.density = density),
            )
        })
        .collect::<Vec<_>>();

    let radius_chips = [
        CornerRadiusStyle::Sharp,
        CornerRadiusStyle::Standard,
        CornerRadiusStyle::Rounded,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, style)| {
        option(
            ("ui-radius-chip", idx),
            style.to_string(),
            ui.corner_radius == style,
            change(cx, move |config| config.ui.corner_radius = style),
        )
    })
    .collect::<Vec<_>>();

    let clips_options = [ClipsLayout::List, ClipsLayout::Grid]
        .into_iter()
        .enumerate()
        .map(|(idx, layout)| {
            option(
                ("ui-clips-layout", idx),
                layout.to_string(),
                ui.clips_layout == layout,
                change(cx, move |config| config.ui.clips_layout = layout),
            )
        })
        .collect::<Vec<_>>();
    let clips_card = section(tr("Clips page", "Klipler sayfası")).child(field_row(
        tr("Opens with", "Açılış"),
        Some(tr(
            "Clips open from the grid. The list has the player next to it.",
            "Klipler ızgaradan açılır. Listenin yanında oynatıcı bulunur.",
        )),
        None,
        option_group(clips_options),
    ));

    let theme_card = section(tr("Look", "Renk ve biçim"))
        .child(field_row(
            tr("Surface", "Zemin"),
            None,
            None,
            option_group(theme_chips),
        ))
        .child(field_row(
            tr("Signal color", "Kayıt rengi"),
            Some(tr(
                "Marks recording held in memory.",
                "Bellekteki kaydı gösterir.",
            )),
            None,
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::space_md()))
                .children(signal_options),
        ))
        .child(field_row(
            tr("Density", "Sıklık"),
            Some(tr(
                "Compact fits more on screen.",
                "Sıkı görünümde ekrana daha çok şey sığar.",
            )),
            None,
            option_group(density_chips),
        ))
        .child(field_row(
            tr("Corners", "Köşeler"),
            None,
            None,
            option_group(radius_chips),
        ))
        .child(
            div().flex().py(px(theme::space_md())).child(
                key(
                    "ui-reset-defaults",
                    tr("Reset appearance", "Görünümü sıfırla"),
                )
                .on_click(change(cx, |config| config.ui = UiConfig::default())),
            ),
        );

    let layout_card = section(tr("Dashboard", "Ana sayfa"))
        .child(setting_switch_row(
            "ui-show-badges",
            tr(
                "Show HDR and hybrid GPU status",
                "HDR ve hibrit GPU durumunu göster",
            ),
            tr(
                "Adds both to the details under the memory strip.",
                "İkisini de bellek şeridinin altındaki ayrıntılara ekler.",
            ),
            ui.show_telemetry_badges,
            cx,
            |config| &mut config.ui.show_telemetry_badges,
        ))
        .child(setting_switch_row(
            "ui-show-recent",
            tr("Show recent clips", "Son klipleri göster"),
            tr(
                "Shows the newest clips below the memory strip.",
                "En yeni klipleri bellek şeridinin altında gösterir.",
            ),
            ui.show_recent_clips,
            cx,
            |config| &mut config.ui.show_recent_clips,
        ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(theme_card)
        .child(clips_card)
        .child(layout_card)
}
