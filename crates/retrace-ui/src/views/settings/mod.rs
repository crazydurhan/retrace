//! Settings: a section list, Simple and Advanced modes, and one row per setting with its
//! description on the left and its control on the right.

mod appearance;
mod audio;
mod auto_clips;
mod general;
mod hotkeys;
mod notifications;
mod replay;
mod rows;
mod updates;
mod video;

pub use self::hotkeys::hotkey_recorder_row;
pub use self::updates::update_key;

use gpui_kit::component::Disableable;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, point, px,
};
use retrace_config::SettingsMode;
use retrace_core::tr;
use retrace_ui::settings::{SettingsEditorState, SettingsSection};
use retrace_ui::state::ConnectionStatus;
use retrace_ui::theme;
use retrace_ui::trouble::Remedy;

use self::appearance::render_appearance_section;
use self::audio::render_audio_section;
use self::auto_clips::render_auto_clips_section;
use self::general::render_general_section;
use self::hotkeys::render_hotkeys_section;
use self::notifications::render_notifications_section;
use self::replay::render_replay_section;
use self::updates::render_updates_section;
use self::video::{render_encoder_section, render_video_section};
use crate::app::RetraceApp;
use crate::views::motion::{self, Glide};
use crate::views::notices::{Notice, NoticeKind, notice, problem_notices};
use crate::views::scroll::scroll_area;
use crate::views::widgets::{Symbol, heading, key, note, option, option_group, text_key};

const RAIL_WIDTH_PX: f32 = 200.0;
/// Wider rows would put a label too far from its switch.
const CONTENT_WIDTH_PX: f32 = 1080.0;

/// Renders the settings page. It fits cleanly down to `920×620`.
pub fn render_settings(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(render_section_rail(&app.settings, &app.rail_glide, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(render_settings_header(app, cx))
                .child(render_section_scroll_body(app, cx)),
        )
}

fn notices(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Vec<Notice> {
    let mut notices = problem_notices(app, cx);
    if app.state.connection_status == ConnectionStatus::Off {
        let start = Remedy::StartEngine;
        notices.push(
            notice(
                "settings-engine-off",
                NoticeKind::Warning,
                tr(
                    "The engine is off. It uses your changes when it starts.",
                    "Kayıt motoru kapalı. Değişikliklerin motor açılınca geçerli olur.",
                ),
            )
            .child(
                key("settings-start-engine", start.label())
                    .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx))),
            ),
        );
    }
    notices
}

fn render_section_rail(
    editor: &SettingsEditorState,
    glide: &Glide,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let items = SettingsSection::ALL
        .into_iter()
        .map(|sec| {
            let active = editor.section == sec;
            let err_count = editor.section_error_count(sec);

            let mut row = div()
                .id(("settings-rail-item", sec as usize))
                .flex()
                .items_center()
                .justify_between()
                .w_full()
                .px(px(12.0))
                .h(px(if theme::space_lg() < 18.0 { 32.0 } else { 38.0 }))
                .rounded(px(theme::radius()))
                .text_sm()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .relative()
                .children(active.then(|| glide.target()))
                .cursor_pointer()
                .hover(|s| {
                    if active {
                        s
                    } else {
                        s.text_color(theme::text_primary())
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.section = sec;
                    cx.notify();
                }))
                .child(sec.label());

            if err_count > 0 {
                row = row.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::ERROR_TEXT))
                        .child(err_count.to_string()),
                );
            }

            row
        })
        .collect::<Vec<_>>();

    div()
        .flex()
        .flex_col()
        .justify_between()
        .w(px(RAIL_WIDTH_PX))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .p(px(theme::space_md()))
        .bg(theme::bg_panel())
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .child(glide.highlight(
                    editor.section as usize,
                    theme::bg_window(),
                    theme::radius(),
                ))
                .children(items),
        )
        .child(
            note(tr(
                "Changes are saved right away.",
                "Değişiklikler hemen kaydedilir.",
            ))
            .px(px(12.0)),
        )
}

fn render_settings_header(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let sec = app.settings.section;
    let is_adv = app.settings.is_advanced();
    let connected = app.state.connection_status.is_connected();
    let mode = |id: &'static str, mode: SettingsMode, selected: bool| {
        option(
            id,
            mode.to_string(),
            selected,
            cx.listener(move |this, _, _, cx| {
                this.settings.set_settings_mode(mode);
                cx.notify();
            }),
        )
    };
    let modes = option_group([
        mode("settings-mode-simple", SettingsMode::Simple, !is_adv),
        mode("settings-mode-advanced", SettingsMode::Advanced, is_adv),
    ]);

    let mut description = sec.description().to_string();
    if let Some(note) = sec.change_note() {
        description.push(' ');
        description.push_str(note);
    }

    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::space_md()))
        .flex_shrink_0()
        .w_full()
        .max_w(px(CONTENT_WIDTH_PX + 2.0 * theme::space_xl()))
        .mx_auto()
        .px(px(theme::space_xl()))
        .pt(px(theme::space_xl()))
        .pb(px(theme::space_md()))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(heading(sec.label()))
                .child(note(description)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .flex_shrink_0()
                // What these sections offer depends on what is plugged in.
                .children(sec.lists_devices().then(|| {
                    text_key(
                        "settings-refresh-hw-btn",
                        tr("Refresh devices", "Aygıtları yenile"),
                    )
                    .icon(Symbol::Refresh.icon())
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _, _, cx| this.request_hardware_inventory(cx)))
                }))
                .child(modes),
        )
}

fn render_section_scroll_body(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let section = app.settings.section;
    let body: AnyElement = match section {
        SettingsSection::General => render_general_section(app, cx).into_any_element(),
        SettingsSection::Appearance => render_appearance_section(app, cx).into_any_element(),
        SettingsSection::Video => render_video_section(app, cx).into_any_element(),
        SettingsSection::Encoder => render_encoder_section(app, cx).into_any_element(),
        SettingsSection::Audio => render_audio_section(app, cx).into_any_element(),
        SettingsSection::ReplayBuffer => render_replay_section(app, cx).into_any_element(),
        SettingsSection::AutoClips => render_auto_clips_section(app, cx).into_any_element(),
        SettingsSection::Hotkeys => render_hotkeys_section(app, cx).into_any_element(),
        SettingsSection::Notifications => render_notifications_section(app, cx).into_any_element(),
        SettingsSection::Updates => render_updates_section(app, cx).into_any_element(),
    };

    scroll_area(
        ("settings-body-scroll", section as usize),
        div()
            .flex()
            .flex_col()
            .px(px(theme::space_xl()))
            .pb(px(theme::space_xl()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::space_sm()))
                    .w_full()
                    .max_w(px(CONTENT_WIDTH_PX))
                    .mx_auto()
                    .children(app.settings_notices.render(
                        notices(app, cx),
                        app.page_settled(),
                        theme::space_sm(),
                    )),
            )
            .child(motion::page(
                "settings-section",
                point(0.0, app.section.1),
                div()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH_PX))
                    .mx_auto()
                    .child(body),
            )),
    )
}
