//! Control Center (`Kontrol`) dashboard view.

use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ObjectFit, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, StyledImage, div, img, px,
};
use retrace_core::ReplayState;
use retrace_gallery::ClipRecord;
use retrace_ui::state::{AppTab, UiAppState, format_clip_subtitle};
use retrace_ui::theme;

use crate::app::RetraceApp;

/// Renders the Control Center (`Kontrol`) dashboard matching design spec section 5.7.
pub fn render_dashboard(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let state = &app.state;

    div()
        .id("dashboard-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(theme::SPACE_LG))
        .p(px(theme::SPACE_XL))
        .overflow_y_scrollbar()
        .children(render_banners(state, cx))
        .child(render_status_hero(state, cx))
        .child(render_telemetry_strip(state))
        .child(render_quick_settings(state, cx))
        .child(render_recent_clips(state, cx))
}

fn render_banners(state: &UiAppState, cx: &mut Context<RetraceApp>) -> Vec<gpui_kit::AnyElement> {
    let mut banners = Vec::new();

    if let Some(err) = state.last_error_banner.as_deref() {
        banners.push(
            alert_banner(
                "error-banner",
                theme::hex(theme::STATUS_ERROR),
                theme::hexa(theme::STATUS_ERROR_BG),
                theme::hexa(theme::STATUS_ERROR_BORDER),
                format!("Hata: {err}"),
                Some(cx.listener(|this, _, _, cx| {
                    this.state.dismiss_error();
                    cx.notify();
                })),
            )
            .into_any_element(),
        );
    }

    if let Some(conflict) = state.hotkey_conflict_banner() {
        banners.push(
            alert_banner(
                "hotkey-conflict-banner",
                theme::hex(theme::STATUS_RECOVERING),
                theme::hexa(theme::STATUS_RECOVERING_BG),
                theme::hexa(theme::STATUS_RECOVERING_BORDER),
                format!(
                    "⚠ Kısayol Çakışması ({conflict}) — NVIDIA App veya AMD ReLive gibi başka bir uygulama bu kısayolu tutuyor olabilir."
                ),
                None::<fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App)>,
            )
            .into_any_element(),
        );
    }

    if let Some(fallback) = state.encoder_fallback_banner() {
        banners.push(
            alert_banner(
                "encoder-fallback-banner",
                theme::hex(theme::STATUS_RECOVERING),
                theme::hexa(theme::STATUS_RECOVERING_BG),
                theme::hexa(theme::STATUS_RECOVERING_BORDER),
                format!("⚠ {fallback}"),
                Some(cx.listener(|this, _, _, cx| {
                    this.state.dismiss_encoder_fallback();
                    cx.notify();
                })),
            )
            .into_any_element(),
        );
    }

    if let Some(notice) = state.last_saved_clip_notice.as_deref() {
        banners.push(
            alert_banner(
                "clip-saved-banner",
                theme::hex(theme::STATUS_ACTIVE),
                theme::hexa(theme::STATUS_ACTIVE_BG),
                theme::hexa(theme::STATUS_ACTIVE_BORDER),
                notice.to_string(),
                Some(cx.listener(|this, _, _, cx| {
                    this.state.dismiss_saved_notice();
                    cx.notify();
                })),
            )
            .into_any_element(),
        );
    }

    banners
}

fn alert_banner(
    id: &'static str,
    accent: Rgba,
    bg: Rgba,
    border: Rgba,
    text: String,
    on_dismiss: Option<
        impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    >,
) -> impl IntoElement {
    let mut row = div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_MD))
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_SM + 2.0))
        .rounded(px(theme::RADIUS_MD))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(accent)
                .child(text),
        );

    if let Some(handler) = on_dismiss {
        row = row.child(
            Button::new((id, 1usize))
                .ghost()
                .label("×")
                .on_click(handler),
        );
    }

    row
}

fn status_colors(state: ReplayState) -> (Rgba, Rgba, Rgba) {
    match state {
        ReplayState::Buffering => (
            theme::hex(theme::STATUS_ACTIVE),
            theme::hexa(theme::STATUS_ACTIVE_BG),
            theme::hexa(theme::STATUS_ACTIVE_BORDER),
        ),
        ReplayState::Recovering => (
            theme::hex(theme::STATUS_RECOVERING),
            theme::hexa(theme::STATUS_RECOVERING_BG),
            theme::hexa(theme::STATUS_RECOVERING_BORDER),
        ),
        ReplayState::Error => (
            theme::hex(theme::STATUS_ERROR),
            theme::hexa(theme::STATUS_ERROR_BG),
            theme::hexa(theme::STATUS_ERROR_BORDER),
        ),
        ReplayState::Stopped => (
            theme::hex(theme::STATUS_STOPPED),
            theme::hexa(theme::STATUS_STOPPED_BG),
            theme::hexa(theme::STATUS_STOPPED_BORDER),
        ),
    }
}

fn render_status_hero(state: &UiAppState, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let connected = state.connection_status.is_connected();
    let (dot_color, pill_bg, pill_border) = if connected {
        status_colors(state.telemetry.state)
    } else {
        status_colors(ReplayState::Stopped)
    };
    let is_active_or_recovering = connected
        && matches!(
            state.telemetry.state,
            ReplayState::Buffering | ReplayState::Recovering
        );

    let sub_text = if !connected {
        format!(
            "Arka plan motoru bekleniyor ({})",
            state.connection_status.label()
        )
    } else if let Some(detail) = state.last_recovery_detail.as_deref() {
        detail.to_string()
    } else if state.is_buffering() {
        "Arka planda kesintisiz RAM tamponu aktif — SSD aşınması yok".to_string()
    } else {
        "Tamponu başlatarak anlık klip kaydını etkinleştirebilirsiniz".to_string()
    };

    let save_label = format!("ŞİMDİ KAYDET ({})", state.save_hotkey());
    let toggle_label = if is_active_or_recovering {
        "DURDUR"
    } else {
        "BAŞLAT"
    };

    let toggle_btn = {
        let base = Button::new("toggle-buffer-btn")
            .label(toggle_label)
            .disabled(!connected || state.buffer_toggle_in_flight)
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_buffer(cx);
            }));
        if is_active_or_recovering {
            base.danger()
        } else {
            base.secondary()
        }
    };

    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_LG))
        .p(px(theme::SPACE_XL))
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(theme::BG_CARD))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_SM))
                .min_w_0()
                .child(
                    div().flex().items_center().gap(px(theme::SPACE_MD)).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(theme::SPACE_SM))
                            .px(px(theme::SPACE_MD))
                            .py(px(6.0))
                            .rounded(px(theme::RADIUS_PILL))
                            .bg(pill_bg)
                            .border_1()
                            .border_color(pill_border)
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h(px(10.0))
                                    .rounded(px(theme::RADIUS_PILL))
                                    .bg(dot_color),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(dot_color)
                                    .child(state.status_headline()),
                            ),
                    ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::hex(theme::TEXT_SECONDARY))
                        .child(sub_text),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .flex_shrink_0()
                .child(
                    Button::new("save-replay-btn")
                        .primary()
                        .label(save_label)
                        .disabled(!connected || state.save_in_flight)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_replay(cx);
                        })),
                )
                .child(toggle_btn),
        )
}

fn render_telemetry_strip(state: &UiAppState) -> impl IntoElement {
    let (bar_color, _, _) = if state.connection_status.is_connected() {
        status_colors(state.telemetry.state)
    } else {
        status_colors(ReplayState::Stopped)
    };
    let fill_ratio = state.buffer_fill_ratio();

    let mut chips = vec![
        metric_pill(
            format!("Kayıp Kare: {}", state.telemetry.dropped_frames),
            theme::hex(theme::TEXT_PRIMARY),
            theme::hex(theme::BG_ELEVATED),
            theme::hex(theme::BORDER_SUBTLE),
        ),
        metric_pill(
            state.active_monitor_label(),
            theme::hex(theme::TEXT_PRIMARY),
            theme::hex(theme::BG_ELEVATED),
            theme::hex(theme::BORDER_SUBTLE),
        ),
        metric_pill(
            format!("Ses: {}", state.audio_mode_label()),
            theme::hex(theme::TEXT_PRIMARY),
            theme::hex(theme::BG_ELEVATED),
            theme::hex(theme::BORDER_SUBTLE),
        ),
    ];

    if state.show_hdr_tonemap_badge() {
        chips.push(metric_pill(
            "HDR→SDR Aktif".to_string(),
            theme::hex(theme::BADGE_HDR),
            theme::hexa(theme::BADGE_HDR_BG),
            theme::hexa(theme::BADGE_HDR_BORDER),
        ));
    }

    if state.show_optimus_bridge_badge() {
        chips.push(metric_pill(
            "Optimus Köprüsü".to_string(),
            theme::hex(theme::BADGE_OPTIMUS),
            theme::hexa(theme::BADGE_OPTIMUS_BG),
            theme::hexa(theme::BADGE_OPTIMUS_BORDER),
        ));
    }

    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_MD))
        .p(px(theme::SPACE_LG))
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(theme::BG_CARD))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme::hex(theme::TEXT_PRIMARY))
                .child(state.formatted_hardware_line()),
        )
        .child(
            div()
                .w_full()
                .h(px(5.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(theme::hex(theme::BG_ELEVATED))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui_kit::relative(fill_ratio))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(bar_color),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .children(chips),
        )
}

fn metric_pill(label: String, fg: Rgba, bg: Rgba, border: Rgba) -> impl IntoElement {
    div()
        .px(px(theme::SPACE_MD))
        .py(px(5.0))
        .rounded(px(theme::RADIUS_PILL))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_xs()
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(fg)
        .child(label)
}

fn render_quick_settings(state: &UiAppState, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let active_duration = state.config.replay.duration_secs;
    let connected = state.connection_status.is_connected();
    let editable = state.can_edit_quick_settings();

    let duration_chips = UiAppState::quick_duration_chips()
        .iter()
        .map(|&(secs, label)| {
            let selected = state.config_loaded && active_duration == secs;
            let (bg, border, fg) = if !editable {
                (
                    theme::hex(theme::BG_ELEVATED),
                    theme::hex(theme::BORDER_SUBTLE),
                    theme::hex(theme::TEXT_MUTED),
                )
            } else if selected {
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

            let mut chip = div()
                .id(("duration-chip", secs as usize))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(theme::SPACE_MD))
                .py(px(6.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(fg);

            if selected && editable {
                chip = chip.child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(theme::hex(theme::ACCENT_BRAND)),
                );
            }

            if editable {
                chip = chip
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme::hex(theme::BORDER_STRONG)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_quick_duration(secs, cx);
                    }));
            }

            chip.child(label)
        })
        .collect::<Vec<_>>();

    div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(px(theme::SPACE_MD))
        .p(px(theme::SPACE_LG))
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(theme::BG_CARD))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(theme::SPACE_SM))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .mr(px(theme::SPACE_SM))
                        .child("Hızlı Ayarlar"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::hex(theme::TEXT_MUTED))
                        .child("Süre:"),
                )
                .children(duration_chips),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::hex(theme::TEXT_MUTED))
                        .child("Kısayol:"),
                )
                .child(metric_pill(
                    state.save_hotkey().to_string(),
                    theme::hex(theme::TEXT_PRIMARY),
                    theme::hex(theme::BG_ELEVATED),
                    theme::hex(theme::BORDER_STRONG),
                ))
                .child(
                    Button::new("open-clips-folder-btn")
                        .outline()
                        .label("Klasörü Aç")
                        .disabled(!connected)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_clips_folder(cx);
                        })),
                ),
        )
}

fn render_recent_clips(state: &UiAppState, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_base()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme::hex(theme::TEXT_PRIMARY))
                .child("Son Klipler"),
        )
        .child(
            Button::new("see-all-clips-btn")
                .ghost()
                .label("Tümünü Gör →")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state.set_active_tab(AppTab::Clips);
                    cx.notify();
                })),
        );

    let body = if state.recent_clips.is_empty() {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(theme::SPACE_SM))
            .py(px(36.0))
            .px(px(theme::SPACE_XL))
            .rounded(px(theme::RADIUS_LG))
            .bg(theme::hex(theme::BG_CARD))
            .border_1()
            .border_color(theme::hex(theme::BORDER_SUBTLE))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme::hex(theme::TEXT_SECONDARY))
                    .child("Henüz kaydedilmiş klip yok"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::hex(theme::TEXT_MUTED))
                    .child(format!(
                        "Anlık klip almak için {} tuşuna basın veya yukarıdaki 'ŞİMDİ KAYDET' düğmesini kullanın.",
                        state.save_hotkey()
                    )),
            )
            .into_any_element()
    } else {
        let mut cards = Vec::with_capacity(state.recent_clips.len());
        for clip in &state.recent_clips {
            cards.push(render_clip_card(clip, cx));
        }

        div()
            .flex()
            .w_full()
            .gap(px(theme::SPACE_MD))
            .children(cards)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_MD))
        .child(header)
        .child(body)
}

fn render_clip_card(clip: &ClipRecord, cx: &mut Context<RetraceApp>) -> impl IntoElement + use<> {
    let clip_id = clip.id;
    let subtitle = format_clip_subtitle(clip);
    let thumb_element = match clip.thumbnail_path.as_ref() {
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
            .bg(theme::hex(theme::BG_THUMB_PLACEHOLDER))
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(theme::hex(theme::TEXT_MUTED))
            .child("▶ ÖNİZLEME YOK")
            .into_any_element(),
    };

    div()
        .id(("recent-clip-card", clip_id as usize))
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .rounded(px(theme::RADIUS_LG))
        .bg(theme::hex(theme::BG_CARD))
        .border_1()
        .border_color(theme::hex(theme::BORDER_SUBTLE))
        .overflow_hidden()
        .cursor_pointer()
        .hover(|s| {
            s.bg(theme::hex(theme::BG_CARD_HOVER))
                .border_color(theme::hex(theme::BORDER_STRONG))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.state.select_clip_and_open_gallery(clip_id);
            cx.notify();
        }))
        .child(
            div()
                .w_full()
                .h(px(118.0))
                .bg(theme::hex(theme::BG_THUMB_PLACEHOLDER))
                .overflow_hidden()
                .child(thumb_element),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(px(theme::SPACE_MD))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::TEXT_PRIMARY))
                        .truncate()
                        .child(clip.app_name.clone()),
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
