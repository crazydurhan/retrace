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
use retrace_ui::settings::HotkeyCaptureSlot;
use retrace_ui::state::{UiAppState, format_clip_subtitle};
use retrace_ui::theme;

use crate::app::RetraceApp;

/// Renders the Control Center (`Kontrol`) dashboard.
pub fn render_dashboard(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let state = &app.state;
    let show_badges = app.settings.draft.ui.show_telemetry_badges;
    let show_recent = app.settings.draft.ui.show_recent_clips;

    let mut root = div()
        .id("dashboard-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(theme::space_lg()))
        .p(px(theme::space_xl()))
        .overflow_y_scrollbar()
        .children(render_banners(state, cx))
        .child(render_status_hero(state, cx))
        .child(render_telemetry_strip(state, show_badges))
        .child(render_quick_settings(state, cx));

    if show_recent {
        root = root.child(render_recent_clips(state, cx));
    }

    root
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
            div()
                .id("hotkey-conflict-banner")
                .flex()
                .items_center()
                .justify_between()
                .gap(px(theme::space_md()))
                .px(px(theme::space_lg()))
                .py(px(theme::space_md()))
                .rounded(px(theme::radius_md()))
                .bg(theme::hexa(theme::STATUS_RECOVERING_BG))
                .border_1()
                .border_color(theme::hexa(theme::STATUS_RECOVERING_BORDER))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::hex(theme::STATUS_RECOVERING))
                        .child(format!(
                            "⚠ Kısayol Çakışması ({conflict}) — Bu tuş kombinasyonu şu anda başka bir uygulama tarafından kullanılıyor."
                        )),
                )
                .child(
                    Button::new("rebind-conflict-hotkey-btn")
                        .label("Farklı Tuş Ata")
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_hotkeys_and_capture(
                                HotkeyCaptureSlot::SaveReplay,
                                window,
                                cx,
                            );
                        })),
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
        .gap(px(theme::space_md()))
        .px(px(theme::space_lg()))
        .py(px(theme::space_sm() + 2.0))
        .rounded(px(theme::radius_md()))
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
        .gap(px(theme::space_lg()))
        .p(px(theme::space_xl()))
        .rounded(px(theme::radius_lg()))
        .bg(theme::bg_card())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::space_sm()))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::space_md()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(theme::space_sm()))
                                .px(px(theme::space_md()))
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
                        .text_color(theme::text_secondary())
                        .child(sub_text),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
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

fn render_telemetry_strip(state: &UiAppState, show_badges: bool) -> impl IntoElement {
    let (bar_color, _, _) = if state.connection_status.is_connected() {
        status_colors(state.telemetry.state)
    } else {
        status_colors(ReplayState::Stopped)
    };
    let fill_ratio = state.buffer_fill_ratio();

    let mut chips = vec![
        metric_pill(
            format!("Kayıp Kare: {}", state.telemetry.dropped_frames),
            theme::text_primary(),
            theme::bg_elevated(),
            theme::border_subtle(),
        ),
        metric_pill(
            state.active_monitor_label(),
            theme::text_primary(),
            theme::bg_elevated(),
            theme::border_subtle(),
        ),
        metric_pill(
            format!("Ses: {}", state.audio_mode_label()),
            theme::text_primary(),
            theme::bg_elevated(),
            theme::border_subtle(),
        ),
    ];

    if show_badges && state.show_hdr_tonemap_badge() {
        chips.push(metric_pill(
            "HDR→SDR Aktif".to_string(),
            theme::hex(theme::BADGE_HDR),
            theme::hexa(theme::BADGE_HDR_BG),
            theme::hexa(theme::BADGE_HDR_BORDER),
        ));
    }

    if show_badges && state.show_optimus_bridge_badge() {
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
        .gap(px(theme::space_md()))
        .p(px(theme::space_lg()))
        .rounded(px(theme::radius_lg()))
        .bg(theme::bg_card())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme::text_primary())
                .child(state.formatted_hardware_line()),
        )
        .child(
            div()
                .w_full()
                .h(px(5.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(theme::bg_elevated())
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
                .gap(px(theme::space_sm()))
                .children(chips),
        )
}

fn metric_pill(label: String, fg: Rgba, bg: Rgba, border: Rgba) -> impl IntoElement {
    div()
        .px(px(theme::space_md()))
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
                    theme::bg_elevated(),
                    theme::border_subtle(),
                    theme::text_muted(),
                )
            } else if selected {
                (
                    theme::accent_brand_bg(),
                    theme::accent_brand_border(),
                    theme::text_primary(),
                )
            } else {
                (
                    theme::bg_elevated(),
                    theme::border_subtle(),
                    theme::text_secondary(),
                )
            };

            let mut chip = div()
                .id(("duration-chip", secs as usize))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(theme::space_md()))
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
                        .bg(theme::accent_brand()),
                );
            }

            if editable {
                chip = chip
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme::border_strong()))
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
        .gap(px(theme::space_md()))
        .p(px(theme::space_lg()))
        .rounded(px(theme::radius_lg()))
        .bg(theme::bg_card())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(theme::space_sm()))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::text_primary())
                        .mr(px(theme::space_sm()))
                        .child("Hızlı Ayarlar"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child("Süre:"),
                )
                .children(duration_chips),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child("Kısayol:"),
                )
                .child(metric_pill(
                    state.save_hotkey().to_string(),
                    theme::text_primary(),
                    theme::bg_elevated(),
                    theme::border_strong(),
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
                .text_color(theme::text_primary())
                .child("Son Klipler"),
        )
        .child(
            Button::new("see-all-clips-btn")
                .ghost()
                .label("Tümünü Gör →")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_clips_tab(this.state.selected_clip_id, cx);
                })),
        );

    let body = if state.recent_clips.is_empty() {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(theme::space_sm()))
            .py(px(36.0))
            .px(px(theme::space_xl()))
            .rounded(px(theme::radius_lg()))
            .bg(theme::bg_card())
            .border_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme::text_secondary())
                    .child("Henüz kaydedilmiş klip yok"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_muted())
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
            .gap(px(theme::space_md()))
            .children(cards)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_md()))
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
            .bg(theme::bg_thumb_placeholder())
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(theme::text_muted())
            .child("▶ ÖNİZLEME YOK")
            .into_any_element(),
    };

    div()
        .id(("recent-clip-card", clip_id as usize))
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .rounded(px(theme::radius_lg()))
        .bg(theme::bg_card())
        .border_1()
        .border_color(theme::border_subtle())
        .overflow_hidden()
        .cursor_pointer()
        .hover(|s| {
            s.bg(theme::bg_card_hover())
                .border_color(theme::border_strong())
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_clips_tab(Some(clip_id), cx);
        }))
        .child(
            div()
                .w_full()
                .h(px(118.0))
                .bg(theme::bg_thumb_placeholder())
                .overflow_hidden()
                .child(thumb_element),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(px(theme::space_md()))
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::text_primary())
                        .truncate()
                        .child(clip.app_name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .truncate()
                        .child(subtitle),
                ),
        )
}
