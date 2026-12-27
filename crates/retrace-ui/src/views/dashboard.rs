//! Dashboard: the memory strip, the save action, live telemetry, and recent clips.

use std::time::Duration;

use gpui_kit::component::Disableable;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, SpringAnimation, Stateful, StatefulInteractiveElement, Styled,
    StyledImage, div, ease_out_quint, img, px, relative,
};
use retrace_core::ReplayState;
use retrace_gallery::ClipRecord;
use retrace_ui::layout::{self, ClipGrid};
use retrace_ui::settings::HotkeyCaptureSlot;
use retrace_ui::state::{UiAppState, format_clip_subtitle};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::motion::{self, arrival, notice_arrival};
use crate::views::widgets::{
    KeyExt, NoticeKind, group_title, heading, key, main_key, note, notice, text_key,
};

const FLYBACK: Duration = Duration::from_millis(420);
/// Share of the strip that is too small to see.
const STRIP_EPSILON: f32 = 0.0005;

/// Renders the dashboard.
pub fn render_dashboard(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let state = &app.state;
    let ui = &app.settings.draft.ui;
    let grid = layout::clip_grid(
        app.viewport.width.into(),
        app.viewport.height.into(),
        theme::space_xl(),
    );

    div()
        .id("dashboard-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(theme::space_xl()))
        .p(px(theme::space_xl()))
        .overflow_y_scrollbar()
        .children(render_notices(state, app.page_settled(), cx))
        .child(render_recorder(
            state,
            layout::strip_height(app.viewport.height.into()),
            cx,
        ))
        .child(render_facts(state, ui.show_telemetry_badges))
        .children(
            ui.show_recent_clips.then(|| {
                render_recent_clips(state, grid, app.page_settled(), cx).into_any_element()
            }),
        )
}

fn render_notices(
    state: &UiAppState,
    page_settled: bool,
    cx: &mut Context<RetraceApp>,
) -> Vec<AnyElement> {
    let mut notices: Vec<(&'static str, AnyElement)> = Vec::new();

    if let Some(err) = state.last_error_banner.as_deref() {
        notices.push((
            "error-notice",
            notice("error-notice", NoticeKind::Error, err.to_string())
                .child(text_key("dismiss-error", "Dismiss").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.state.dismiss_error();
                        cx.notify();
                    },
                )))
                .into_any_element(),
        ));
    }

    if let Some(conflict) = state.hotkey_conflict_banner() {
        notices.push((
            "hotkey-conflict-notice",
            notice(
                "hotkey-conflict-notice",
                NoticeKind::Warning,
                format!("Another app uses this hotkey. {conflict}"),
            )
            .child(
                key("rebind-conflict-hotkey-btn", "Change hotkey").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.open_hotkeys_and_capture(HotkeyCaptureSlot::SaveReplay, window, cx);
                    },
                )),
            )
            .into_any_element(),
        ));
    }

    if let Some(fallback) = state.encoder_fallback_banner() {
        notices.push((
            "encoder-fallback-notice",
            notice(
                "encoder-fallback-notice",
                NoticeKind::Warning,
                fallback.to_string(),
            )
            .child(
                text_key("dismiss-fallback", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                    this.state.dismiss_encoder_fallback();
                    cx.notify();
                })),
            )
            .into_any_element(),
        ));
    }

    if let Some(limit) = state.memory_limit_notice() {
        notices.push((
            "memory-limit-notice",
            notice("memory-limit-notice", NoticeKind::Warning, limit.message)
                .children(limit.suggested_mb.map(|mb| {
                    key("raise-memory-limit-btn", format!("Allow {mb} MB"))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_memory_limit(mb, cx)))
                }))
                .into_any_element(),
        ));
    }

    if let Some(saved) = state.last_saved_clip_notice.as_deref() {
        notices.push((
            "clip-saved-notice",
            notice("clip-saved-notice", NoticeKind::Info, saved.to_string())
                .child(text_key("dismiss-saved", "Dismiss").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.state.dismiss_saved_notice();
                        cx.notify();
                    },
                )))
                .into_any_element(),
        ));
    }

    if let Some(version) = state.available_update.as_deref() {
        notices.push((
            "update-notice",
            notice(
                "update-notice",
                NoticeKind::Info,
                format!("Retrace {version} is available."),
            )
            .child(
                key("open-release-btn", "Open download page")
                    .on_click(|_, _, cx| cx.open_url(retrace_ui::updates::RELEASE_PAGE)),
            )
            .child(
                text_key("dismiss-update", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                    this.state.available_update = None;
                    cx.notify();
                })),
            )
            .into_any_element(),
        ));
    }

    notices
        .into_iter()
        .map(|(id, notice)| {
            notice_arrival((id, 0usize), page_settled, theme::space_xl(), notice).into_any_element()
        })
        .collect()
}

fn render_recorder(
    state: &UiAppState,
    strip_height: f32,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let connected = state.connection_status.is_connected();
    let running = connected
        && matches!(
            state.telemetry.state,
            ReplayState::Buffering | ReplayState::Recovering
        );
    let can_save = connected && !state.save_in_flight && state.buffered_secs() > 0;
    let toggle_label = if running {
        "Stop recording"
    } else {
        "Start recording"
    };

    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(theme::space_lg()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(heading(state.status_headline()))
                        .child(note(state.status_detail()).text_sm()),
                )
                .child(
                    key("toggle-buffer-btn", toggle_label)
                        .off_when(!connected || state.buffer_toggle_in_flight)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_buffer(cx))),
                ),
        )
        .child(render_strip_scale(state, cx).mt(px(theme::space_xl())))
        .child(render_strip(state, strip_height, !cx.reduce_motion()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .mt(px(theme::space_lg()))
                .child(
                    main_key("save-replay-btn", state.save_label())
                        .h(px(44.0))
                        .px(px(20.0))
                        .children(can_save.then(|| {
                            div()
                                .ml(px(6.0))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(theme::hex(0x4b5552))
                                .child(state.save_hotkey().to_string())
                        }))
                        .off_when(!can_save)
                        .on_click(cx.listener(|this, _, _, cx| this.save_replay(cx))),
                )
                .child(
                    text_key("open-clips-folder-btn", "Open folder")
                        .disabled(!connected)
                        .on_click(cx.listener(|this, _, _, cx| this.open_clips_folder(cx))),
                ),
        )
}

/// Selectable lengths, each placed where that much recording ends on the strip below.
fn render_strip_scale(state: &UiAppState, cx: &mut Context<RetraceApp>) -> gpui_kit::Div {
    const LABEL_WIDTH: f32 = 84.0;
    let editable = state.can_edit_quick_settings();
    let current = state.config.replay.duration_secs;

    let stops = state.strip_stops().into_iter().map(|(secs, label)| {
        let left = 1.0 - state.strip_position(secs);
        let selected = state.config_loaded && secs == current;
        let slot = div().absolute().bottom_0().left(relative(left)).flex();
        // The longest length sits at the strip's edge, so its label starts there.
        let slot = if left < 0.02 {
            slot.justify_start()
        } else {
            slot.w(px(LABEL_WIDTH))
                .ml(px(-LABEL_WIDTH / 2.0))
                .justify_center()
        };
        let button = text_key(("strip-stop", secs as usize), label)
            .h(px(26.0))
            .px(px(if left < 0.02 { 0.0 } else { 6.0 }))
            .toggled(selected)
            .disabled(!editable)
            .on_click(cx.listener(move |this, _, _, cx| this.set_quick_duration(secs, cx)));
        slot.child(if selected {
            button
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_primary())
        } else {
            button
        })
    });

    div()
        .relative()
        .w_full()
        .h(px(28.0))
        .children(stops.collect::<Vec<_>>())
        .child(
            div()
                .absolute()
                .right_0()
                .bottom(px(2.0))
                .text_sm()
                .text_color(theme::text_secondary())
                .child("now"),
        )
}

/// Recording held in memory. The right edge is now, and older recording extends to the left.
fn render_strip(state: &UiAppState, height: f32, moves: bool) -> impl IntoElement {
    let live = state.is_buffering();
    let held = if state.connection_status.is_connected() {
        state.buffered_secs()
    } else {
        0
    };
    let target = if state.config_loaded {
        state.config.replay.duration_secs
    } else {
        state.telemetry.target_secs
    };
    let step = if held > 120 { 30 } else { 10 };

    let ticks = (1..)
        .map(|n| n * step)
        .take_while(|&secs| secs < held)
        .map(|secs| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(relative(state.strip_position(secs)))
                .w(px(1.0))
                .bg(gpui_kit::rgba((theme::INK << 8) | 0x59))
        })
        .collect::<Vec<_>>();

    let mut strip = div()
        .relative()
        .w_full()
        .h(px(height))
        .rounded(px(theme::radius()))
        .overflow_hidden()
        .bg(theme::bg_well())
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .bg(theme::bg_panel())
                .border_l_2()
                .border_color(theme::text_primary())
                .with_spring(
                    "strip-target",
                    SpringAnimation::new(motion::SLIDE)
                        .to(state.strip_position(target))
                        .with_epsilon(STRIP_EPSILON),
                    |part, width| part.w(relative(width)),
                ),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .bg(if live {
                    theme::signal()
                } else {
                    theme::hex(theme::IDLE)
                })
                .with_spring(
                    "strip-held",
                    SpringAnimation::new(motion::FILL)
                        .to(state.strip_position(held))
                        .with_epsilon(STRIP_EPSILON),
                    |part, width| part.w(relative(width.max(0.0))),
                ),
        )
        .children(ticks);

    // The flyback: one sweep from now back to the start of the clip that was just saved.
    if moves && state.last_saved_at.is_some_and(|at| at.elapsed() < FLYBACK) {
        let end = state.strip_position(held);
        strip = strip.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(3.0))
                .bg(gpui_kit::white())
                .with_animation(
                    ("strip-flyback", state.last_saved_seq as usize),
                    Animation::new(FLYBACK).with_easing(ease_out_quint()),
                    move |line, progress| line.right(relative(end * progress)),
                ),
        );
    }

    strip
}

fn render_facts(state: &UiAppState, show_pipeline: bool) -> impl IntoElement {
    let mut facts = if state.connection_status.is_connected() {
        state.telemetry_facts()
    } else {
        Vec::new()
    };
    if show_pipeline && state.show_hdr_tonemap_badge() {
        facts.push(("HDR".to_string(), "converted to SDR".to_string()));
    }
    if show_pipeline && state.show_optimus_bridge_badge() {
        facts.push(("Hybrid GPU".to_string(), "in use".to_string()));
    }

    div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .gap_x(px(28.0))
        .gap_y(px(4.0))
        .pt(px(theme::space_md()))
        .border_t_1()
        .border_color(theme::line())
        .text_sm()
        .children(facts.into_iter().map(|(value, detail)| {
            div()
                .flex()
                .gap(px(5.0))
                .child(div().font_weight(FontWeight::MEDIUM).child(value))
                .child(div().text_color(theme::text_secondary()).child(detail))
        }))
}

fn render_recent_clips(
    state: &UiAppState,
    grid: ClipGrid,
    page_settled: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(group_title("Recent clips"))
        .child(
            text_key("see-all-clips-btn", "View all").on_click(cx.listener(|this, _, _, cx| {
                this.open_clips_tab(this.state.selected_clip_id, cx);
            })),
        );

    let body = if state.recent_clips.is_empty() {
        note(format!(
            "No clips yet. Press {} at any time to save what just happened.",
            state.save_hotkey()
        ))
        .text_sm()
        .into_any_element()
    } else {
        let rows = state
            .recent_clips
            .chunks(grid.columns)
            .take(grid.rows)
            .map(|clips| {
                // Keep thumbnails the same size in a row that is not full.
                let empty = grid.columns - clips.len();
                div()
                    .flex()
                    .w_full()
                    .gap(px(layout::CARD_GAP))
                    .children(clips.iter().map(|clip| {
                        arrival(
                            ("recent-clip", clip.id as usize),
                            page_settled,
                            render_clip_card(clip, grid.thumbnail_height, cx),
                        )
                    }))
                    .children((0..empty).map(|_| div().flex_1()))
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap(px(layout::CARD_GAP))
            .children(rows)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(theme::space_sm()))
        .child(header)
        .child(body)
}

fn render_clip_card(
    clip: &ClipRecord,
    thumbnail_height: f32,
    cx: &mut Context<RetraceApp>,
) -> Stateful<Div> {
    let clip_id = clip.id;

    div()
        .id(("recent-clip-card", clip_id as usize))
        .group("clip-card")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_clips_tab(Some(clip_id), cx);
        }))
        .child(
            div()
                .w_full()
                .h(px(thumbnail_height))
                .rounded(px(theme::radius()))
                .bg(theme::bg_well())
                .overflow_hidden()
                .child(clip_thumbnail(clip)),
        )
        .child(
            div()
                .mt(px(8.0))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .group_hover("clip-card", |s| s.underline())
                .child(clip.app_name.clone()),
        )
        .child(note(format_clip_subtitle(clip)).truncate())
}

/// Cached thumbnail filling its parent, or nothing but the parent's well when it is missing.
pub fn clip_thumbnail(clip: &ClipRecord) -> AnyElement {
    match clip.thumbnail_path.as_ref() {
        Some(path) if path.is_file() => img(path.clone())
            .size_full()
            .rounded(px(theme::radius()))
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        _ => div().size_full().into_any_element(),
    }
}
