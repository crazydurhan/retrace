//! Dashboard: the memory strip, the save action, live telemetry, and recent clips.

use std::time::Duration;

use gpui_kit::component::Disableable;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SpringAnimation, StatefulInteractiveElement, Styled, div, point, px, relative,
};
use retrace_core::{ReplayState, tr};
use retrace_gallery::ClipRecord;
use retrace_ui::layout::{self, ClipGrid};
use retrace_ui::settings::HotkeyCaptureSlot;
use retrace_ui::state::{
    ConnectionStatus, UiAppState, clip_title, format_clip_subtitle, strip_share,
};
use retrace_ui::theme;
use retrace_ui::trouble::Remedy;
use retrace_ui::updates::{self, LastUpdate};

use crate::app::RetraceApp;
use crate::updating::UpdateDownload;
use crate::views::library::clip_source;
use crate::views::motion::{self, arrival, thumbnail};
use crate::views::notices::{Notice, NoticeKind, dismiss_key, notice, problem_notices};
use crate::views::scroll::scroll_area;
use crate::views::settings::update_key;
use crate::views::widgets::{KeyExt, Symbol, group_title, heading, key, main_key, note, text_key};

const FLYBACK: Duration = Duration::from_millis(720);
/// Frames a second for the marks on the memory strip, which move slowly but all the time.
const STRIP_FPS: f32 = 30.0;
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

    scroll_area(
        "dashboard-scroll",
        div()
            .flex()
            .flex_col()
            .gap(px(theme::space_xl()))
            .p(px(theme::space_xl()))
            .children(app.dashboard_notices.render(
                notices(app, cx),
                app.page_settled(),
                theme::space_xl(),
            ))
            .child(render_recorder(
                state,
                layout::strip_height(app.viewport.height.into()),
                cx,
            ))
            .child(render_facts(state, ui.show_telemetry_badges))
            .children(
                ui.show_recent_clips
                    .then(|| render_recent_clips(app, grid, cx)),
            ),
    )
}

fn notices(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Vec<Notice> {
    let state = &app.state;
    let mut notices = problem_notices(app, cx);

    if let Some(conflict) = state.hotkey_conflict_banner() {
        notices.push(
            notice("hotkey-conflict-notice", NoticeKind::Warning, conflict).child(
                key(
                    "rebind-conflict-hotkey-btn",
                    tr("Change shortcut", "Kısayolu değiştir"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_hotkeys_and_capture(HotkeyCaptureSlot::SaveReplay, window, cx);
                })),
            ),
        );
    }

    if state.is_mic_muted() {
        let text = tr(
            "The microphone is muted. New clips do not have your voice.",
            "Mikrofon kapalı. Yeni kliplerde sesin olmaz.",
        );
        notices.push(
            notice("mic-muted-notice", NoticeKind::Warning, text).child(
                key("unmute-mic-btn", tr("Turn on", "Aç"))
                    .on_click(cx.listener(|this, _, _, _| this.toggle_mic_mute())),
            ),
        );
    }

    if let Some(fallback) = state.encoder_fallback_banner() {
        notices.push(
            notice("encoder-fallback-notice", NoticeKind::Warning, fallback).child(dismiss_key(
                "dismiss-fallback",
                |app| app.state.dismiss_encoder_fallback(),
                cx,
            )),
        );
    }

    if let Some(limit) = state.memory_limit_notice() {
        notices.push(
            notice("memory-limit-notice", NoticeKind::Warning, limit.message).children(
                limit.suggested_mb.map(|mb| {
                    let label = tr!("Allow {mb} MB", "{mb} MB'a çıkar");
                    key("raise-memory-limit-btn", label)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_memory_limit(mb, cx)))
                }),
            ),
        );
    }

    if let Some(clip) = state.last_saved_clip.as_ref().map(|clip| clip.describe()) {
        let text = tr!("Saved {clip}", "Kaydedildi: {clip}");
        notices.push(
            notice("clip-saved-notice", NoticeKind::Info, text).child(dismiss_key(
                "dismiss-saved",
                |app| app.state.dismiss_saved_notice(),
                cx,
            )),
        );
    }

    if app.last_update == Some(LastUpdate::Installed) {
        let version = env!("CARGO_PKG_VERSION");
        let text = tr!(
            "Retrace was updated to {version}.",
            "Retrace {version} sürümüne güncellendi.",
        );
        notices.push(
            notice("updated-notice", NoticeKind::Info, text)
                .child(
                    key("updated-notes-btn", tr("What's new", "Yenilikler"))
                        .on_click(|_, _, cx| cx.open_url(&updates::notes_of_this_version())),
                )
                .child(dismiss_key(
                    "dismiss-updated",
                    |app| app.last_update = None,
                    cx,
                )),
        );
    }

    // While it is downloaded or installed, there is nothing to do.
    if let Some(version) = state.available_update.as_deref()
        && app.update_download.percent().is_none()
        && !matches!(app.update_download, UpdateDownload::Installing)
    {
        let ready = app.update_download.is_ready();
        let text = match app.update_download.describe(version) {
            Some(text) if ready => text,
            _ => tr!(
                "Retrace {version} is available.",
                "Retrace {version} çıktı.",
            ),
        };
        let action = if ready {
            update_key("install-update-btn", app, cx)
        } else {
            key(
                "open-release-btn",
                tr("Open download page", "İndirme sayfasını aç"),
            )
            .on_click(|_, _, cx| cx.open_url(updates::RELEASE_PAGE))
        };
        notices.push(
            notice("update-notice", NoticeKind::Info, text)
                .child(action)
                .child(dismiss_key(
                    "dismiss-update",
                    |app| app.state.available_update = None,
                    cx,
                )),
        );
    }

    notices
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
    let action = if state.connection_status == ConnectionStatus::Off {
        main_key("start-engine-btn", Remedy::StartEngine.label())
            .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx)))
    } else {
        let label = if running {
            tr("Stop recording", "Kaydı durdur")
        } else {
            Remedy::StartRecording.label()
        };
        key("toggle-buffer-btn", label)
            .off_when(!connected || state.buffer_toggle_in_flight)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_buffer(cx)))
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
                .child(action),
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
                    text_key("open-clips-folder-btn", tr("Open folder", "Klasörü aç"))
                        .icon(Symbol::Folder.icon())
                        .disabled(!connected)
                        .on_click(cx.listener(|this, _, _, cx| this.open_clips_folder(cx))),
                ),
        )
}

/// Selectable lengths, each placed where that much recording ends on the strip below.
fn render_strip_scale(state: &UiAppState, cx: &mut Context<RetraceApp>) -> gpui_kit::Div {
    const LABEL_WIDTH: f32 = 84.0;
    let editable = state.can_save_settings();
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
                .child(tr("now", "şimdi")),
        )
}

/// Recording held in memory. The right edge is now, and older recording extends to the left.
pub fn render_strip(state: &UiAppState, height: f32, moves: bool) -> impl IntoElement {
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
    let step: u64 = if held > 120 { 30 } else { 10 };

    // Marks in the recording, so they move away from now together with it.
    let scale = state.strip_scale_secs() as f32;
    let ticks = move |layer: Div, shift: f32| {
        let ages = (0..).map(|n| (n as f32 + shift) * step as f32);
        layer.children(
            ages.take_while(|&secs| secs < held as f32)
                .map(|secs| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(relative(strip_share(secs, scale)))
                        .w(px(1.0))
                        .bg(gpui_kit::rgba((theme::INK << 8) | 0x59))
                })
                .collect::<Vec<_>>(),
        )
    };
    let layer = div().absolute().inset_0();
    let ticks = if live && moves {
        layer
            .with_animation(
                ("strip-ticks", step as usize),
                Animation::new(Duration::from_secs(step))
                    .repeat()
                    .with_max_fps(STRIP_FPS),
                ticks,
            )
            .into_any_element()
    } else {
        ticks(layer, 1.0).into_any_element()
    };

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
        .child(ticks);

    // The flyback: one sweep from now back to the start of the clip that was just saved, which
    // lights up what is in the clip.
    if moves && state.last_saved_at.is_some_and(|at| at.elapsed() < FLYBACK) {
        let end = state.strip_position(held);
        strip = strip.child(div().absolute().inset_0().with_animation(
            ("strip-flyback", state.last_saved_seq as usize),
            Animation::new(FLYBACK),
            move |layer, t| {
                let front = end * motion::settle(t * 1.6);
                let light = || {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .bg(theme::hex(theme::BONE))
                };
                layer
                    .child(
                        light()
                            .right_0()
                            .w(relative(front))
                            .opacity(0.85 * (1.0 - t).powi(2)),
                    )
                    .child(
                        light()
                            .right(relative(front))
                            .w(px(4.0))
                            .opacity(1.0 - t * t),
                    )
            },
        ));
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
        facts.push((
            "HDR".to_string(),
            tr("converted to SDR", "SDR'ye çevriliyor").to_string(),
        ));
    }
    if show_pipeline && state.show_optimus_bridge_badge() {
        facts.push((
            tr("Hybrid GPU", "Hibrit GPU").to_string(),
            tr("in use", "kullanımda").to_string(),
        ));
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
    app: &RetraceApp,
    grid: ClipGrid,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let state = &app.state;
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(group_title(tr("Recent clips", "Son klipler")))
        .child(
            text_key("see-all-clips-btn", tr("View all", "Hepsini gör"))
                .on_click(cx.listener(|this, _, _, cx| this.open_clips_tab(None, cx))),
        );

    let body = if state.recent_clips.is_empty() {
        let hotkey = state.save_hotkey();
        note(tr!(
            "No clips yet. Press {hotkey} at any time to save what just happened.",
            "Henüz klip yok. Az önce olanı kaydetmek için istediğin an {hotkey} tuşlarına bas.",
        ))
        .text_sm()
        .into_any_element()
    } else {
        let rows = state
            .recent_clips
            .chunks(grid.columns)
            .take(grid.rows)
            .enumerate()
            .map(|(row, clips)| {
                // Keep thumbnails the same size in a row that is not full.
                let empty = grid.columns - clips.len();
                let first = row * grid.columns;
                div()
                    .flex()
                    .w_full()
                    .gap(px(layout::CARD_GAP))
                    .children(
                        (first..)
                            .zip(clips)
                            .map(|(index, clip)| render_clip_card(app, index, clip, grid, cx)),
                    )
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
    app: &RetraceApp,
    index: usize,
    clip: &ClipRecord,
    grid: ClipGrid,
    cx: &mut Context<RetraceApp>,
) -> AnyElement {
    let clip_id = clip.id;

    let card = clip_source(div().id(("recent-clip-card", clip_id as usize)), clip, cx)
        .flex()
        .flex_col()
        .size_full()
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.open_clips_tab(Some(clip_id), cx);
        }))
        .child(thumbnail(
            &app.thumbnails,
            clip,
            div().w_full().h(px(grid.thumbnail_height)),
        ))
        .child(
            div()
                .mt(px(8.0))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(clip_title(clip).to_string()),
        )
        .child(note(format_clip_subtitle(clip)).truncate());

    let added = app.recent_shift.is_some_and(|shift| shift.added(index));
    let delay = if !app.page_settled() {
        Some(motion::staggered(index))
    } else {
        // The clips next to it make room first.
        added.then(|| motion::staggered(3))
    };
    let slot =
        div()
            .flex_1()
            .min_w_0()
            .child(arrival(("recent-clip", clip_id as usize), delay, card));
    let step = point(
        grid.thumbnail_height * 16.0 / 9.0 + layout::CARD_GAP,
        grid.row_height(),
    );
    motion::shifted(app.recent_shift, index, grid.columns, step, slot)
}
