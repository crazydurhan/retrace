//! Clip Gallery, D3D11VA Video Player, Multi-Track Preview & Lossless Trimmer (`Klipler`) view.

use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::slider::Slider;
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ObjectFit, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, StyledImage, div, img, px, relative,
};
use retrace_gallery::ClipRecord;
use retrace_ui::player::{PlayerStatus, format_clip_created_time, format_timestamp_ms};
use retrace_ui::state::{format_clip_subtitle, format_duration_ms, format_resolution};
use retrace_ui::theme;

use crate::app::RetraceApp;

/// Viewport height chosen so video + playback/trim/action controls fit comfortably on 1120×740
/// while scrolling cleanly inside the 920×620 minimum window size.
const VIEWPORT_HEIGHT_PX: f32 = 300.0;
const SIDEBAR_WIDTH_PX: f32 = 256.0;
const TRIM_STEP_MS: u64 = 1_000;

/// Renders the full Clip Gallery, video player, multi-track selector, and lossless GOP trimmer.
pub fn render_clips(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(render_sidebar(app, cx))
        .child(render_main_pane(app, cx))
}

fn render_sidebar(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let selected_id = app.selected_clip.as_ref().map(|c| c.id);
    let active_app = app.clips_filter.selected_app.as_deref();

    let mut app_chips = Vec::with_capacity(app.clips_app_names.len() + 1);
    app_chips.push(render_app_filter_chip(
        gpui_kit::ElementId::from("filter-app-all"),
        "Tümü".to_string(),
        active_app.is_none(),
        None,
        cx,
    ));
    for (idx, name) in app.clips_app_names.iter().enumerate() {
        let is_selected = active_app.is_some_and(|a| a.eq_ignore_ascii_case(name));
        app_chips.push(render_app_filter_chip(
            gpui_kit::ElementId::from(("filter-app", idx)),
            name.clone(),
            is_selected,
            Some(name.clone()),
            cx,
        ));
    }

    let list_body = if app.clips_loading && app.clips_list.is_empty() {
        sidebar_empty_message("Klipler yükleniyor...")
    } else if app.clips_list.is_empty() {
        let has_filter = !app.clips_filter.search_query.trim().is_empty()
            || app.clips_filter.selected_app.is_some();
        if has_filter {
            sidebar_empty_message("Filtreyle eşleşen klip yok")
        } else {
            sidebar_empty_message("Henüz kaydedilmiş klip yok")
        }
    } else {
        let rows = app
            .clips_list
            .iter()
            .map(|clip| render_clip_row(clip, selected_id == Some(clip.id), cx))
            .collect::<Vec<_>>();
        div()
            .id("clips-sidebar-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(theme::SPACE_XS))
            .overflow_y_scrollbar()
            .children(rows)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .w(px(SIDEBAR_WIDTH_PX))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .p(px(theme::SPACE_MD))
        .gap(px(theme::SPACE_SM))
        .bg(theme::hex(theme::BG_NAV))
        .border_r_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .child(format!("Klipler ({})", app.clips_list.len())),
                )
                .child(
                    Button::new("clips-refresh-btn")
                        .ghost()
                        .label("⟳")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_gallery(true, cx);
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_XS))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::hex(theme::TEXT_MUTED))
                        .child("Arama:"),
                )
                .child(Input::new(&app.clips_search_input).cleanable(true)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::SPACE_XS))
                .children(app_chips),
        )
        .child(list_body)
}

fn render_app_filter_chip(
    id: gpui_kit::ElementId,
    label: String,
    selected: bool,
    target_app: Option<String>,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let (bg, border, fg) = if selected {
        (
            theme::hexa(theme::ACCENT_BRAND_BG),
            theme::hexa(theme::ACCENT_BRAND_BORDER),
            theme::hex(theme::TEXT_PRIMARY),
        )
    } else {
        (
            theme::hex(theme::BG_ELEVATED),
            theme::hex(theme::BORDER_SUBTLE),
            theme::hex(theme::TEXT_SECONDARY),
        )
    };

    div()
        .id(id)
        .px(px(theme::SPACE_SM))
        .py(px(3.0))
        .rounded(px(theme::RADIUS_PILL))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_xs()
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .hover(|s| s.border_color(theme::hex(theme::BORDER_STRONG)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.set_clips_app_filter(target_app.clone(), cx);
        }))
        .child(label)
}

fn sidebar_empty_message(text: &'static str) -> gpui_kit::AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(theme::SPACE_LG))
        .text_xs()
        .text_color(theme::hex(theme::TEXT_MUTED))
        .child(text)
        .into_any_element()
}

fn render_clip_row(
    clip: &ClipRecord,
    selected: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let clip_clone = clip.clone();
    let (bg, border) = if selected {
        (
            theme::hexa(theme::ACCENT_BRAND_BG),
            theme::hexa(theme::ACCENT_BRAND_BORDER),
        )
    } else {
        (theme::hex(theme::BG_CARD), theme::hex(theme::BORDER_SUBTLE))
    };

    let created_hhmm = format_clip_created_time(&clip.file_name);
    let title = if created_hhmm.is_empty() {
        clip.app_name.clone()
    } else {
        format!("{}  {}", clip.app_name, created_hhmm)
    };
    let subtitle = format_clip_subtitle(clip);

    let thumb = match clip.thumbnail_path.as_ref() {
        Some(path) if path.is_file() => img(path.clone())
            .w_full()
            .h_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        _ => div()
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h_full()
            .text_xs()
            .text_color(theme::hex(theme::TEXT_MUTED))
            .child("▶")
            .into_any_element(),
    };

    div()
        .id(("gallery-clip-row", clip.id as usize))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_SM))
        .w_full()
        .p(px(6.0))
        .rounded(px(theme::RADIUS_SM))
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(|s| {
            if selected {
                s
            } else {
                s.bg(theme::hex(theme::BG_CARD_HOVER))
                    .border_color(theme::hex(theme::BORDER_STRONG))
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_gallery_clip(clip_clone.clone(), cx);
        }))
        .child(
            div()
                .w(px(56.0))
                .h(px(34.0))
                .flex_shrink_0()
                .rounded(px(4.0))
                .bg(theme::hex(theme::BG_THUMB_PLACEHOLDER))
                .overflow_hidden()
                .child(thumb),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::hex(theme::TEXT_SECONDARY))
                        .truncate()
                        .child(subtitle),
                ),
        )
}

fn render_main_pane(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let mut pane = div()
        .id("clips-main-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .gap(px(theme::SPACE_MD))
        .p(px(theme::SPACE_LG))
        .overflow_y_scrollbar();

    if let Some((is_error, ref message)) = app.clips_status_banner {
        let (fg, bg, border) = if is_error {
            (
                theme::hex(theme::STATUS_ERROR),
                theme::hexa(theme::STATUS_ERROR_BG),
                theme::hexa(theme::STATUS_ERROR_BORDER),
            )
        } else {
            (
                theme::hex(theme::STATUS_ACTIVE),
                theme::hexa(theme::STATUS_ACTIVE_BG),
                theme::hexa(theme::STATUS_ACTIVE_BORDER),
            )
        };
        pane = pane.child(status_banner(fg, bg, border, message.clone(), cx));
    }

    pane = pane
        .child(render_viewport(app))
        .child(render_playback_controls(app, cx))
        .child(render_trim_and_audio_panel(app, cx))
        .child(render_action_bar(app, cx));

    pane
}

fn status_banner(
    fg: Rgba,
    bg: Rgba,
    border: Rgba,
    text: String,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_SM))
        .px(px(theme::SPACE_MD))
        .py(px(theme::SPACE_SM))
        .rounded(px(theme::RADIUS_MD))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(fg)
                .child(text),
        )
        .child(
            Button::new("clips-banner-dismiss")
                .ghost()
                .label("×")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.clips_status_banner = None;
                    cx.notify();
                })),
        )
}

fn render_viewport(app: &RetraceApp) -> impl IntoElement {
    let snap = &app.player_snapshot;
    let body = if let Some(frame_img) = &app.player_frame {
        img(frame_img.clone())
            .w_full()
            .h_full()
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        let message = match (&app.selected_clip, &snap.status) {
            (None, _) => "Önizlemek için soldaki listeden bir klip seçin.".to_string(),
            (Some(_), PlayerStatus::Loading) => "Video yükleniyor...".to_string(),
            (Some(_), PlayerStatus::Error(err)) => format!("Oynatılamadı: {err}"),
            (Some(_), PlayerStatus::Idle) => "Video oynatıcı hazır.".to_string(),
            (Some(_), PlayerStatus::Playing | PlayerStatus::Paused | PlayerStatus::Ended) => {
                "Video karesi bekleniyor...".to_string()
            }
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h_full()
            .px(px(theme::SPACE_LG))
            .text_sm()
            .text_color(theme::hex(theme::TEXT_SECONDARY))
            .child(message)
            .into_any_element()
    };

    let mut container = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(VIEWPORT_HEIGHT_PX))
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(0x090a0d))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .overflow_hidden()
        .child(body);

    if snap.width > 0 && snap.height > 0 {
        let decode_tag = if snap.hw_accel_active {
            "D3D11VA"
        } else {
            "SW"
        };
        let codec_tag = snap.codec_name.to_ascii_uppercase();
        let badge_text = if codec_tag.is_empty() {
            format!(
                "{decode_tag} • {}",
                format_resolution(snap.width, snap.height)
            )
        } else {
            format!(
                "{decode_tag} • {} {codec_tag}",
                format_resolution(snap.width, snap.height)
            )
        };
        container = container.child(
            div()
                .absolute()
                .top(px(theme::SPACE_SM))
                .right(px(theme::SPACE_SM))
                .px(px(theme::SPACE_SM))
                .py(px(3.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(theme::hexa(0x111216cc))
                .border_1()
                .border_color(theme::hex(theme::BORDER_STRONG))
                .text_xs()
                .text_color(theme::hex(theme::TEXT_SECONDARY))
                .child(badge_text),
        );
    }

    container
}

fn render_playback_controls(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let snap = &app.player_snapshot;
    let has_clip = app.selected_clip.is_some();
    let duration_ms = snap
        .duration_ms
        .max(app.selected_clip.as_ref().map_or(0, |c| c.duration_ms));
    let display_pos_ms = app
        .scrub_preview_ms
        .unwrap_or(snap.position_ms)
        .min(duration_ms);
    let play_label = if snap.is_playing() { "⏸" } else { "▶" };
    let mute_label = if snap.muted || snap.effective_volume() <= 0.0 {
        "🔇"
    } else {
        "🔊"
    };

    let trim_bar = render_trim_range_bar(app, display_pos_ms, duration_ms);

    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_SM))
        .p(px(theme::SPACE_MD))
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(theme::BG_CARD))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .child(
                    Button::new("player-play-pause-btn")
                        .primary()
                        .label(play_label)
                        .disabled(!has_clip || matches!(snap.status, PlayerStatus::Error(_)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.player.toggle_play_pause();
                            this.player_snapshot = this.player.snapshot();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::hex(theme::TEXT_SECONDARY))
                        .child(format!(
                            "{} / {}",
                            format_duration_ms(display_pos_ms),
                            format_duration_ms(duration_ms)
                        )),
                )
                .child(
                    div().flex_1().min_w_0().px(px(theme::SPACE_XS)).child(
                        Slider::new(&app.scrub_slider).disabled(!has_clip || duration_ms == 0),
                    ),
                )
                .child(
                    Button::new("player-mute-btn")
                        .ghost()
                        .label(mute_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.player.toggle_mute();
                            this.player_snapshot = this.player.snapshot();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .w(px(76.0))
                        .flex_shrink_0()
                        .child(Slider::new(&app.volume_slider)),
                ),
        )
        .child(trim_bar)
}

fn render_trim_range_bar(app: &RetraceApp, position_ms: u64, duration_ms: u64) -> impl IntoElement {
    let (start_ratio, end_ratio) = app
        .trim_state
        .as_ref()
        .map_or((0.0, 1.0), |t| (t.start_ratio(), t.end_ratio()));
    let width_ratio = (end_ratio - start_ratio).clamp(0.01, 1.0);
    let playhead_ratio = if duration_ms == 0 {
        0.0
    } else {
        (position_ms as f64 / duration_ms as f64).clamp(0.0, 1.0) as f32
    };

    div()
        .relative()
        .w_full()
        .h(px(8.0))
        .rounded(px(theme::RADIUS_PILL))
        .bg(theme::hex(theme::BG_ELEVATED))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(start_ratio))
                .w(relative(width_ratio))
                .rounded(px(theme::RADIUS_PILL))
                .bg(theme::hexa(theme::ACCENT_BRAND_BORDER)),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(playhead_ratio.min(0.99)))
                .w(px(3.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(theme::hex(theme::TEXT_PRIMARY)),
        )
}

fn render_trim_and_audio_panel(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let Some(trim) = app.trim_state.as_ref() else {
        return div()
            .p(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_LG))
            .bg(theme::hex(theme::BG_CARD))
            .border_1()
            .border_color(theme::hex(theme::BORDER_SUBTLE))
            .text_xs()
            .text_color(theme::hex(theme::TEXT_MUTED))
            .child("Kırpma ve ses kanalı seçenekleri bir klip seçildiğinde etkinleşir.");
    };

    let start_label = format_timestamp_ms(trim.start_ms);
    let end_label = format_timestamp_ms(trim.end_ms);
    let summary_label = format!("(~{}, GOP)", trim.format_selected_duration_tr());
    let downmix = trim.downmix_to_stereo;
    let enabled_count = trim.enabled_track_indices().len();

    let track_controls = if trim.track_names.is_empty() {
        vec![
            div()
                .text_xs()
                .text_color(theme::hex(theme::TEXT_MUTED))
                .child("Ses kanalı yok")
                .into_any_element(),
        ]
    } else {
        trim.track_names
            .iter()
            .enumerate()
            .map(|(idx, name)| {
                let checked = trim.is_track_enabled(idx);
                let label = format!("T{}: {}", idx + 1, name);
                Checkbox::new(("audio-track-cb", idx))
                    .label(label)
                    .checked(checked)
                    .on_click(cx.listener(move |this, next_checked: &bool, _, cx| {
                        this.set_clip_track_enabled(idx, *next_checked, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    };

    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_SM))
        .p(px(theme::SPACE_MD))
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(theme::BG_CARD))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .child("Kırpma:"),
                )
                .child(trim_handle_group(
                    "trim-start",
                    "Baş",
                    start_label,
                    true,
                    cx,
                ))
                .child(trim_handle_group("trim-end", "Son", end_label, false, cx))
                .child(
                    div()
                        .px(px(theme::SPACE_SM))
                        .py(px(3.0))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(theme::hex(theme::BG_ELEVATED))
                        .border_1()
                        .border_color(theme::hex(theme::BORDER_SUBTLE))
                        .text_xs()
                        .text_color(theme::hex(theme::TEXT_SECONDARY))
                        .child(summary_label),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_MD))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .child("Ses Kanalları:"),
                )
                .children(track_controls),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_MD))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .child("Ses Çıktısı:"),
                )
                .child(
                    Radio::new("export-downmix-radio")
                        .label("Tek Kanal Birleştir (Discord)")
                        .checked(downmix)
                        .disabled(enabled_count == 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_trim_downmix(true, cx);
                        })),
                )
                .child(
                    Radio::new("export-separate-radio")
                        .label("Ayrı Koru")
                        .checked(!downmix)
                        .disabled(enabled_count == 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_trim_downmix(false, cx);
                        })),
                )
                .children((enabled_count == 0).then(|| {
                    div()
                        .text_xs()
                        .text_color(theme::hex(theme::TEXT_MUTED))
                        .child("(Sessiz dışa aktarma)")
                })),
        )
}

fn trim_handle_group(
    id_prefix: &'static str,
    label: &'static str,
    value: String,
    is_start: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .text_xs()
                .text_color(theme::hex(theme::TEXT_SECONDARY))
                .child(label),
        )
        .child(
            Button::new((id_prefix, 0usize))
                .ghost()
                .label("−1s")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.nudge_trim_bound(is_start, -(TRIM_STEP_MS as i64), cx);
                })),
        )
        .child(
            div()
                .px(px(theme::SPACE_SM))
                .py(px(3.0))
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::hex(theme::BG_ELEVATED))
                .border_1()
                .border_color(theme::hex(theme::BORDER_STRONG))
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme::hex(theme::TEXT_PRIMARY))
                .child(value),
        )
        .child(
            Button::new((id_prefix, 1usize))
                .ghost()
                .label("+1s")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.nudge_trim_bound(is_start, TRIM_STEP_MS as i64, cx);
                })),
        )
        .child(
            Button::new((id_prefix, 2usize))
                .outline()
                .label(if is_start {
                    "Burayı Baş"
                } else {
                    "Burayı Son"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_trim_bound_to_playhead(is_start, cx);
                })),
        )
}

fn render_action_bar(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let selected = app.selected_clip.as_ref();
    let has_clip = selected.is_some();
    let can_trim = has_clip
        && !app.trim_in_flight
        && app.trim_state.as_ref().is_some_and(|t| t.duration_ms > 0);
    let awaiting_delete_confirm =
        selected.is_some_and(|clip| app.delete_confirm_id == Some(clip.id));

    let delete_controls = if awaiting_delete_confirm {
        div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_XS))
            .child(
                Button::new("confirm-delete-clip-btn")
                    .danger()
                    .label("Emin misiniz? Sil")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_delete_selected_clip(cx);
                    })),
            )
            .child(
                Button::new("cancel-delete-clip-btn")
                    .ghost()
                    .label("İptal")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.delete_confirm_id = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    } else {
        Button::new("delete-clip-btn")
            .danger()
            .label("Sil")
            .disabled(!has_clip)
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(clip) = &this.selected_clip {
                    this.delete_confirm_id = Some(clip.id);
                    cx.notify();
                }
            }))
            .into_any_element()
    };

    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_SM))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .child(
                    Button::new("trim-clip-btn")
                        .primary()
                        .label(if app.trim_in_flight {
                            "Kırpılıyor..."
                        } else {
                            "✂ Kayıpsız Kırp (Anında)"
                        })
                        .disabled(!can_trim)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_lossless_trim(cx);
                        })),
                )
                .child(
                    Button::new("copy-clip-btn")
                        .outline()
                        .label("Dosyayı Kopyala")
                        .disabled(!has_clip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_selected_clip(cx);
                        })),
                )
                .child(
                    Button::new("reveal-clip-btn")
                        .outline()
                        .label("Klasörde Göster")
                        .disabled(!has_clip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reveal_selected_clip(cx);
                        })),
                ),
        )
        .child(delete_controls)
}
