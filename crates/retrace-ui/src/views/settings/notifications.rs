//! Notices and sounds.

use gpui_kit::{Context, IntoElement, ParentElement, Styled, div, px};
use retrace_config::NotificationCorner;
use retrace_core::{percent, tr};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{option, option_group};

use super::rows::{change, field_row, input_field_box, section, setting_switch_row};

pub(super) fn render_notifications_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let notif = &app.settings.draft.notifications;
    let adv = app.settings.is_advanced();

    let corner_chips = [
        (NotificationCorner::TopLeft, tr("Top left", "Sol üst")),
        (NotificationCorner::TopRight, tr("Top right", "Sağ üst")),
        (NotificationCorner::BottomLeft, tr("Bottom left", "Sol alt")),
        (
            NotificationCorner::BottomRight,
            tr("Bottom right", "Sağ alt"),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (corner, label))| {
        option(
            ("notif-corner-chip", idx),
            label,
            notif.corner == corner,
            change(cx, move |config| config.notifications.corner = corner),
        )
    })
    .collect::<Vec<_>>();

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section(tr("When a clip is saved", "Klip kaydedilince"))
            .child(setting_switch_row(
                "notif-overlay",
                tr("Show a corner notification", "Köşede bildirim göster"),
                tr(
                    "Clicks pass through it, and it never takes focus.",
                    "Tıklamalar içinden geçer, odağı da almaz.",
                ),
                notif.overlay_enabled,
                cx,
                |config| &mut config.notifications.overlay_enabled,
            ))
            .child(field_row(
                tr("Corner", "Köşe"),
                None,
                None,
                option_group(corner_chips),
            ))
            .child(setting_switch_row(
                "notif-chime",
                tr("Play a sound", "Ses çal"),
                tr(
                    "Three quick notes, or two falling ones if something goes wrong.",
                    "Üç kısa nota. Bir sorun olursa alçalan iki nota.",
                ),
                notif.chime_enabled,
                cx,
                |config| &mut config.notifications.chime_enabled,
            )),
    );

    if adv {
        let vol_chips = [0.2f32, 0.4, 0.6, 0.8, 1.0]
            .into_iter()
            .enumerate()
            .map(|(idx, vol)| {
                option(
                    ("notif-vol-chip", idx),
                    percent((vol * 100.0).round() as u32),
                    (notif.chime_volume - vol).abs() < 0.05,
                    change(cx, move |config| config.notifications.chime_volume = vol),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section(tr("Advanced", "Gelişmiş"))
                .child(input_field_box(
                    tr("Duration (500 to 10000 ms)", "Süre (500 - 10000 ms)"),
                    &app.inputs.notification_ms,
                    app.settings.field_error("notifications.duration_ms"),
                    200.0,
                ))
                .child(field_row(
                    tr("Sound volume", "Ses düzeyi"),
                    None,
                    app.settings.field_error("notifications.chime_volume"),
                    option_group(vol_chips),
                )),
        );
    }

    out
}
