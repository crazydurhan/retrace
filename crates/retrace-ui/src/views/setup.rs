//! The first steps in a new installation: the shortcut, the folder, and a clip to try both.

use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::{Context, FontWeight, IntoElement, ParentElement, Styled, div, px};
use retrace_core::{Language, ReplayState, language, tr};
use retrace_ui::layout;
use retrace_ui::settings::HotkeyCaptureSlot;
use retrace_ui::state::ConnectionStatus;
use retrace_ui::theme;
use retrace_ui::trouble::Remedy;

use crate::app::RetraceApp;
use crate::views::dashboard::render_strip;
use crate::views::motion::thumbnail;
use crate::views::notices::{NoticeKind, notice, problem_notices};
use crate::views::scroll::scroll_area;
use crate::views::settings::{field_row, folder_control, hotkey_recorder_row};
use crate::views::widgets::{KeyExt, heading, key, main_key, mark, note, option, option_group};

const CONTENT_WIDTH_PX: f32 = 820.0;
const STRIP_HEIGHT_PX: f32 = 56.0;

/// Renders the first steps on the whole window.
pub fn render_setup(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let state = &app.state;
    let mut notices = problem_notices(app, cx);
    notices.extend(
        state
            .hotkey_conflict_banner()
            .map(|conflict| notice("setup-hotkey-conflict", NoticeKind::Warning, conflict)),
    );
    let hotkey = &app.settings.draft.hotkeys.save_replay;
    let status = if state.is_buffering() {
        state.status_detail()
    } else {
        format!("{}. {}", state.status_headline(), state.status_detail())
    };

    let rows = div()
        .flex()
        .flex_col()
        .child(hotkey_recorder_row(
            app,
            HotkeyCaptureSlot::SaveReplay,
            tr("Shortcut", "Kısayol"),
            tr(
                "Works in every game. Click the box to change it.",
                "Her oyunda çalışır. Değiştirmek için kutuya tıkla.",
            ),
            Some(hotkey.as_str()),
            cx,
        ))
        .child(field_row(
            tr("Clips folder", "Klip klasörü"),
            Some(tr(
                "A drive with free space is best.",
                "Boş yeri olan bir sürücü en iyisi.",
            )),
            None,
            folder_control(app, "setup-folder", cx),
        ))
        .child(field_row(
            tr("Try it", "Dene"),
            Some(tr(
                "Saves what your screen just showed.",
                "Ekranında az önce olanı kaydeder.",
            )),
            None,
            render_trial(app, cx),
        ));

    let page = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .w_full()
        .max_w(px(CONTENT_WIDTH_PX))
        .mx_auto()
        .px(px(theme::space_xl()))
        .py(px(theme::space_xl()))
        .children(
            app.dashboard_notices
                .render(notices, app.page_settled(), theme::space_xl()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(heading(tr(
                    "What just happened is already recorded",
                    "Az önce olan zaten kayıtta",
                )))
                .child(
                    note(tr(
                        "Retrace keeps the newest part of your screen recording in memory. Press the shortcut after a good moment, and it becomes a clip.",
                        "Retrace ekranının son anlarını bellekte tutar. Güzel bir andan sonra kısayola bas, klip olsun.",
                    ))
                    .max_w(px(620.0)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::space_sm()))
                .child(render_strip(state, STRIP_HEIGHT_PX, !cx.reduce_motion()))
                .child(note(status)),
        )
        .child(rows)
        .child(
            div().flex().child(
                main_key(
                    "finish-setup-btn",
                    tr("Start using Retrace", "Retrace'i kullanmaya başla"),
                )
                .h(px(44.0))
                .px(px(20.0))
                .on_click(cx.listener(|this, _, _, cx| this.finish_setup(cx))),
            ),
        );

    div()
        .flex()
        .flex_col()
        .size_full()
        .child(render_bar(cx))
        .child(scroll_area("setup-scroll", page))
}

/// The name and the language, where the tabs are later.
fn render_bar(cx: &mut Context<RetraceApp>) -> impl IntoElement + use<> {
    let languages = [
        (Language::English, "en", "English"),
        (Language::Turkish, "tr", "Türkçe"),
    ]
    .into_iter()
    .map(|(each, code, name)| {
        option(
            ("setup-language", each as usize),
            name,
            language() == each,
            cx.listener(move |this, _, _, cx| {
                this.edit_settings(|config| config.general.language = code.to_string(), cx);
            }),
        )
    })
    .collect::<Vec<_>>();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .w_full()
        .h(px(layout::NAV_HEIGHT))
        .px(px(theme::space_xl()))
        .bg(theme::bg_panel())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(mark(24.0))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_base()
                        .child("Retrace"),
                ),
        )
        .child(option_group(languages))
}

/// What to do for a first clip, and the clip once it is there.
fn render_trial(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement + use<> {
    let state = &app.state;
    let line = || {
        div()
            .flex()
            .items_center()
            .min_h(px(36.0))
            .gap(px(theme::space_sm()))
            .text_sm()
    };
    let remedy = |remedy: Remedy, off: bool, cx: &mut Context<RetraceApp>| {
        key("setup-remedy-btn", remedy.label())
            .off_when(off)
            .on_click(cx.listener(move |this, _, _, cx| this.apply_remedy(remedy.clone(), cx)))
    };
    if let Some(saved) = &state.last_saved_clip {
        let clip = saved.describe();
        let recent = state.recent_clips.iter();
        let picture = { recent }.find(|recent| recent.file_path == saved.path);
        return line()
            .gap(px(theme::space_md()))
            .children(picture.map(|clip| {
                thumbnail(
                    &app.thumbnails,
                    clip,
                    div().w(px(128.0)).h(px(72.0)).flex_shrink_0(),
                )
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(Icon::new(IconName::Check).small())
                            .child(tr("It works", "Çalışıyor")),
                    )
                    .child(note(clip)),
            );
    }
    match state.connection_status {
        ConnectionStatus::Connecting => {
            return line().child(note(state.status_headline()));
        }
        ConnectionStatus::Off => return line().child(remedy(Remedy::StartEngine, false, cx)),
        ConnectionStatus::Connected => {}
    }
    if matches!(
        state.telemetry.state,
        ReplayState::Stopped | ReplayState::Error
    ) {
        return line().child(remedy(
            Remedy::StartRecording,
            state.buffer_toggle_in_flight,
            cx,
        ));
    }
    if state.save_in_flight {
        return line().child(note(tr("Saving", "Kaydediliyor")));
    }
    if state.buffered_secs() == 0 {
        return line().child(note(tr("Ready in a moment", "Birazdan hazır")));
    }
    let hotkey = &app.settings.draft.hotkeys.save_replay;
    line().child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .child(tr!("Press {hotkey} now", "Şimdi {hotkey} tuşlarına bas")),
    )
}
