//! Language, start, and the settings mode.

use gpui_kit::component::Disableable;
use gpui_kit::component::switch::Switch;
use gpui_kit::{Context, IntoElement, ParentElement, Styled, div, px};
use retrace_core::tr;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{key, option, option_group};

use super::rows::{change, field_row, section, setting_switch_row, switch, switch_row};

pub(super) fn render_general_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let cfg = &app.settings.draft.general;

    let record_options = [
        (tr("Always", "Her zaman"), true, false),
        (tr("While a game runs", "Oyun açıkken"), true, true),
        (
            tr("Only when I start it", "Yalnızca ben başlatınca"),
            false,
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (label, auto_start, in_games))| {
        let selected =
            cfg.record_in_games == in_games && (in_games || cfg.auto_start_buffer == auto_start);
        option(
            ("gen-record-when", idx),
            label,
            selected,
            change(cx, move |config| {
                config.general.record_in_games = in_games;
                config.general.auto_start_buffer = auto_start;
            }),
        )
    })
    .collect::<Vec<_>>();

    let languages = [
        ("auto", tr("Same as Windows", "Windows ile aynı")),
        ("en", "English"),
        ("tr", "Türkçe"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (code, label))| {
        option(
            ("gen-language", idx),
            label,
            cfg.language == code,
            change(cx, move |config| config.general.language = code.to_string()),
        )
    })
    .collect::<Vec<_>>();
    let language = section(tr("Language", "Dil")).child(field_row(
        tr("App language", "Uygulama dili"),
        Some(tr(
            "Also in the tray and in notifications.",
            "Sistem tepsisinde ve bildirimlerde de geçerlidir.",
        )),
        None,
        option_group(languages),
    ));

    let card = section(tr("Startup", "Başlangıç"))
        .child(switch_row(
            tr("Start in the background when Windows starts", "Windows açılınca arka planda başlat"),
            tr("Does not need administrator rights.", "Yönetici izni gerekmez."),
            // Windows keeps this one, and only the engine changes it.
            Switch::new("gen-start-with-windows")
                .checked(cfg.start_with_windows)
                .disabled(!app.state.connection_status.is_connected())
                .on_click(switch(cx, |config| &mut config.general.start_with_windows)),
        ))
        .child(field_row(
            tr("Record", "Kaydet"),
            Some(tr(
                "While a game runs: recording starts with the game and ends a minute after it closes.",
                "Oyun açıkken: kayıt oyunla başlar, oyun kapandıktan bir dakika sonra biter.",
            )),
            None,
            option_group(record_options),
        ))
        .child(setting_switch_row(
            "gen-start-minimized",
            tr("Start hidden in the system tray", "Sistem tepsisinde gizli başlat"),
            tr("Turn this off to open this window whenever the engine starts.", "Kapatırsan motor her başladığında bu pencere açılır."),
            cfg.start_minimized,
            cx, |config| &mut config.general.start_minimized,
        ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(language)
        .child(card)
        .child(
            section(tr("First steps", "İlk adımlar")).child(field_row(
                tr("Test clip", "Deneme klibi"),
                Some(tr(
                    "Checks that your shortcut saves what just happened.",
                    "Kısayolunun az önce olanı kaydettiğini gösterir.",
                )),
                None,
                div().flex().child(
                    key("gen-open-setup", tr("Try it", "Dene"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_setup(cx))),
                ),
            )),
        )
}
