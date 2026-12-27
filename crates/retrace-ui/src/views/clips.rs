//! Clips: searchable list, player, trim timeline, and export actions.

use gpui_kit::component::Disableable;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{ScrollableElement, Scrollbar};
use gpui_kit::component::select::{SearchableVec, Select, SelectItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, canvas, div, img, px, relative,
    uniform_list,
};
use retrace_gallery::ClipRecord;
use retrace_ui::player::{PlayerStatus, format_clip_created_time, format_timestamp_ms};
use retrace_ui::state::{format_clip_subtitle, format_duration_ms, format_resolution};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::dashboard::clip_thumbnail;
use crate::views::widgets::{
    KeyExt, NoticeKind, danger_key, group_title, key, main_key, note, notice, option, option_group,
    text_key,
};

/// Viewport height chosen so the video and every control below it fit on 1120×740 while
/// scrolling cleanly inside the 920×620 minimum window size.
const VIEWPORT_HEIGHT_PX: f32 = 336.0;
const SIDEBAR_WIDTH_PX: f32 = 270.0;
/// Every row has the same height, as [`uniform_list`] requires. Includes the gap below.
const CLIP_ROW_HEIGHT_PX: f32 = 76.0;
const CLIP_ROW_GAP_PX: f32 = 4.0;
const LABEL_WIDTH_PX: f32 = 110.0;
const HANDLE_WIDTH_PX: f32 = 14.0;
const TRIM_STEP_MS: i64 = 1_000;

/// Choices of the app filter.
pub type AppChoices = SearchableVec<AppChoice>;

/// One app in the filter, or all of them.
#[derive(Clone)]
pub struct AppChoice {
    app: Option<String>,
    clips: u64,
}

impl SelectItem for AppChoice {
    type Value = Option<String>;

    fn title(&self) -> SharedString {
        self.app.clone().unwrap_or("All apps".to_string()).into()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .flex()
            .w_full()
            .min_w_0()
            .gap(px(theme::space_md()))
            .child(div().flex_1().min_w_0().truncate().child(self.title()))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme::text_secondary())
                    .child(self.clips.to_string()),
            )
    }

    fn value(&self) -> &Self::Value {
        &self.app
    }
}

/// Builds the filter's choices from every app and its number of clips.
pub fn app_choices(apps: &[(String, u64)]) -> AppChoices {
    let all = AppChoice {
        app: None,
        clips: apps.iter().map(|(_, clips)| clips).sum(),
    };
    let each = apps.iter().map(|(name, clips)| AppChoice {
        app: Some(name.clone()),
        clips: *clips,
    });
    SearchableVec::new(std::iter::once(all).chain(each).collect::<Vec<_>>())
}

/// Renders the clip list next to the player and trimmer.
pub fn render_clips(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        // Listening here keeps a timeline drag alive when the pointer leaves the bar.
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            if this.timeline_drag.is_none() {
                return;
            }
            if event.dragging() {
                this.update_timeline_drag(event.position.x, cx);
            } else {
                this.end_timeline_drag(cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.end_timeline_drag(cx)),
        )
        .child(render_sidebar(app, cx))
        .child(render_main_pane(app, cx))
}

fn render_sidebar(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    // One app needs no filter.
    let filter = (app.clips_apps.len() > 1).then(|| {
        Select::new(&app.clips_app_select)
            .accessibility_label("App")
            .search_placeholder("Search apps")
            .menu_width(px(320.0))
            .empty(|_, _| note("No app with this name.").p(px(theme::space_md())))
    });

    let list_body = if app.clips_loading && app.clips_list.is_empty() {
        sidebar_empty_message("Loading clips")
    } else if app.clips_list.is_empty() {
        let has_filter = !app.clips_filter.search_query.trim().is_empty()
            || app.clips_filter.selected_app.is_some();
        if has_filter {
            sidebar_empty_message("No clips match your search.")
        } else {
            sidebar_empty_message("No clips yet. Saved clips appear here.")
        }
    } else {
        // Only the rows on screen are built, so the list stays fast with thousands of clips.
        let rows = uniform_list(
            "clips-list",
            app.clips_list.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let selected_id = this.selected_clip.as_ref().map(|clip| clip.id);
                this.clips_list[range]
                    .iter()
                    .map(|clip| render_clip_row(clip, selected_id == Some(clip.id), cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&app.clips_scroll)
        .absolute()
        .inset_0();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(rows)
            .child(Scrollbar::vertical(&app.clips_scroll))
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .w(px(SIDEBAR_WIDTH_PX))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .p(px(theme::space_md()))
        .gap(px(theme::space_md()))
        .bg(theme::bg_panel())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pl(px(6.0))
                .child(group_title(match app.clips_list.len() {
                    1 => "1 clip".to_string(),
                    count => format!("{count} clips"),
                }))
                .child(
                    text_key("clips-refresh-btn", "Refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_gallery(true, cx))),
                ),
        )
        .child(Input::new(&app.clips_search_input).cleanable(true))
        // A select fills its parent, so it needs one of its own next to the list.
        .children(filter.map(|select| div().flex_shrink_0().child(select)))
        .child(list_body)
}

fn sidebar_empty_message(text: &'static str) -> AnyElement {
    note(text).px(px(6.0)).into_any_element()
}

fn render_clip_row(
    clip: &ClipRecord,
    selected: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let clip_clone = clip.clone();
    let created = format_clip_created_time(&clip.file_name);

    let row = div()
        .id(("gallery-clip-row", clip.id as usize))
        .flex()
        .items_center()
        .gap(px(12.0))
        .size_full()
        .px(px(theme::space_sm()))
        .rounded(px(theme::radius()))
        .cursor_pointer()
        .bg(if selected {
            theme::bg_window()
        } else {
            theme::bg_panel()
        })
        .hover(|s| if selected { s } else { s.bg(theme::key()) })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_gallery_clip(clip_clone.clone(), cx);
        }))
        .child(
            div()
                .w(px(80.0))
                .h(px(45.0))
                .flex_shrink_0()
                .rounded(px(theme::radius()))
                .bg(theme::bg_well())
                .overflow_hidden()
                .child(clip_thumbnail(clip)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(clip.app_name.clone()),
                )
                .children((!created.is_empty()).then(|| note(created).truncate()))
                .child(note(format_clip_subtitle(clip)).truncate()),
        );

    div()
        .w_full()
        .h(px(CLIP_ROW_HEIGHT_PX))
        .pb(px(CLIP_ROW_GAP_PX))
        .child(row)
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
        .gap(px(theme::space_md()))
        .p(px(theme::space_lg()))
        .overflow_y_scrollbar();

    if let Some((is_error, ref message)) = app.clips_status_banner {
        let kind = if is_error {
            NoticeKind::Error
        } else {
            NoticeKind::Info
        };
        pane = pane.child(notice("clips-notice", kind, message.clone()).child(
            text_key("clips-notice-dismiss", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                this.clips_status_banner = None;
                cx.notify();
            })),
        ));
    }

    pane = pane
        .child(render_viewport(app))
        .child(render_timeline(app, cx))
        .child(render_transport(app, cx))
        .child(render_export_options(app, cx))
        .child(render_actions(app, cx));

    pane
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
            (None, _) => "Select a clip to play and trim it.".to_string(),
            (Some(_), PlayerStatus::Loading) => "Loading clip".to_string(),
            (Some(_), PlayerStatus::Error(err)) => format!("Playback failed: {err}"),
            (Some(_), PlayerStatus::Idle) => "Ready to play.".to_string(),
            (Some(_), PlayerStatus::Playing | PlayerStatus::Paused | PlayerStatus::Ended) => {
                "Loading clip".to_string()
            }
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h_full()
            .px(px(theme::space_lg()))
            .text_sm()
            .text_color(theme::text_secondary())
            .child(message)
            .into_any_element()
    };

    div()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(VIEWPORT_HEIGHT_PX))
        .flex_shrink_0()
        .rounded(px(theme::radius()))
        .bg(theme::bg_well())
        .overflow_hidden()
        .child(body)
}

/// The whole clip, with the kept range between two drag handles and the playback position.
fn render_timeline(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let duration_ms = app.clip_duration_ms();
    let position_ms = app
        .scrub_preview_ms
        .unwrap_or(app.player_snapshot.position_ms)
        .min(duration_ms);
    let bounds_cell = app.timeline_bounds.clone();

    let mut bar = div()
        .id("clip-timeline")
        .relative()
        .flex_shrink_0()
        .w_full()
        .h(px(48.0))
        .rounded(px(theme::radius()))
        .overflow_hidden()
        .bg(theme::bg_well())
        .child(
            canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                .absolute()
                .size_full(),
        );

    if let Some(trim) = app.trim_state.as_ref().filter(|_| duration_ms > 0) {
        let (start, end) = (trim.start_ratio(), trim.end_ratio());
        let playhead = (position_ms as f64 / duration_ms as f64) as f32;
        let handle = || {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(HANDLE_WIDTH_PX))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::hex(theme::BONE))
                .cursor_ew_resize()
                .child(div().w(px(2.0)).h(px(16.0)).bg(theme::hex(theme::INK)))
        };
        bar = bar
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.begin_timeline_drag(event.position.x, cx);
                }),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(start))
                    .w(relative((end - start).max(0.0)))
                    .bg(theme::key())
                    .child(handle().left_0())
                    .child(handle().right_0()),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(playhead.min(0.998)))
                    .w(px(2.0))
                    .bg(theme::text_primary()),
            );
    }
    bar
}

fn render_transport(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let snap = &app.player_snapshot;
    let duration_ms = app.clip_duration_ms();
    let position_ms = app
        .scrub_preview_ms
        .unwrap_or(snap.position_ms)
        .min(duration_ms);
    let play_label = if snap.is_playing() { "Pause" } else { "Play" };
    let silent = snap.muted || snap.effective_volume() <= 0.0;

    div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(theme::space_sm()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .child(
                    key("player-play-pause-btn", play_label)
                        .w(px(72.0))
                        .off_when(
                            app.selected_clip.is_none()
                                || matches!(snap.status, PlayerStatus::Error(_)),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.player.toggle_play_pause();
                            this.player_snapshot = this.player.snapshot();
                            cx.notify();
                        })),
                )
                .child(note(format!(
                    "{} / {}",
                    format_duration_ms(position_ms),
                    format_duration_ms(duration_ms)
                )))
                .child(
                    text_key("player-mute-btn", if silent { "Unmute" } else { "Mute" })
                        .w(px(72.0))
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
        .children(app.trim_state.as_ref().map(|trim| {
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_md()))
                .child(trim_bound("Start", trim.start_ms, true, cx))
                .child(trim_bound("End", trim.end_ms, false, cx))
        }))
}

/// One edge of the kept range: nudge it by a second, or move it to the playback position.
fn trim_bound(
    label: &'static str,
    value_ms: u64,
    is_start: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let id = if is_start { "trim-start" } else { "trim-end" };
    let nudge = |slot: usize, text: &'static str, delta_ms: i64| {
        text_key((id, slot), text)
            .h(px(30.0))
            .px(px(8.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.nudge_trim_bound(is_start, delta_ms, cx);
            }))
    };

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            text_key((id, 2usize), label)
                .h(px(30.0))
                .px(px(6.0))
                .tooltip(if is_start {
                    "Start the clip at the current position"
                } else {
                    "End the clip at the current position"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_trim_bound_to_playhead(is_start, cx);
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .p(px(3.0))
                .rounded(px(theme::radius()))
                .bg(theme::bg_well())
                .child(nudge(0, "−1 s", -TRIM_STEP_MS))
                .child(
                    div()
                        .w(px(62.0))
                        .flex()
                        .justify_center()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(format_timestamp_ms(value_ms)),
                )
                .child(nudge(1, "+1 s", TRIM_STEP_MS)),
        )
}

fn render_export_options(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let row = |label: &'static str, control: AnyElement| {
        div()
            .flex()
            .items_center()
            .gap(px(theme::space_md()))
            .min_h(px(36.0))
            .child(
                div()
                    .w(px(LABEL_WIDTH_PX))
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(theme::text_secondary())
                    .child(label),
            )
            .child(control)
    };

    let Some(trim) = app.trim_state.as_ref() else {
        return div();
    };
    let snap = &app.player_snapshot;
    let source = (snap.width > 0 && snap.height > 0).then(|| {
        format!(
            "{} {}, decoded on the {}",
            format_resolution(snap.width, snap.height),
            snap.codec_name.to_ascii_uppercase(),
            if snap.hw_accel_active { "GPU" } else { "CPU" }
        )
    });
    let has_audio = !trim.enabled_track_indices().is_empty();
    let downmix = trim.downmix_to_stereo;

    let tracks = if trim.track_names.is_empty() {
        note("This clip has no audio.").into_any_element()
    } else {
        div()
            .flex()
            .flex_wrap()
            .gap(px(18.0))
            .children(trim.track_names.iter().enumerate().map(|(idx, name)| {
                Checkbox::new(("audio-track-cb", idx))
                    .label(name.clone())
                    .checked(trim.is_track_enabled(idx))
                    .on_click(cx.listener(move |this, next: &bool, _, cx| {
                        this.set_clip_track_enabled(idx, *next, cx);
                    }))
            }))
            .into_any_element()
    };

    let export = if has_audio {
        option_group([
            option(
                "export-downmix",
                "One track",
                downmix,
                cx.listener(|this, _, _, cx| this.set_trim_downmix(true, cx)),
            ),
            option(
                "export-separate",
                "Separate tracks",
                !downmix,
                cx.listener(|this, _, _, cx| this.set_trim_downmix(false, cx)),
            ),
        ])
        .into_any_element()
    } else {
        note("The trimmed clip will have no audio.").into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(2.0))
        .children(source.map(|text| row("Video", note(text).into_any_element())))
        .child(row("Audio tracks", tracks))
        .child(row("Export as", export))
        .child(row(
            "Start at",
            option_group([
                option(
                    "trim-keyframe",
                    "Nearest keyframe, no quality loss",
                    !trim.exact,
                    cx.listener(|this, _, _, cx| this.set_trim_exact(false, cx)),
                ),
                option(
                    "trim-exact",
                    "Exact frame, re-encoded",
                    trim.exact,
                    cx.listener(|this, _, _, cx| this.set_trim_exact(true, cx)),
                ),
            ])
            .into_any_element(),
        ))
}

fn render_actions(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let selected = app.selected_clip.as_ref();
    let has_clip = selected.is_some();
    let can_trim = has_clip
        && !app.trim_in_flight
        && app.trim_state.as_ref().is_some_and(|t| t.duration_ms > 0);
    let confirming = selected.is_some_and(|clip| app.delete_confirm_id == Some(clip.id));
    let trim_label = match app.trim_state.as_ref() {
        _ if app.trim_in_flight => "Trimming".to_string(),
        Some(trim) if trim.duration_ms > 0 => {
            format!(
                "Trim to {}",
                format_duration_ms(trim.selected_duration_ms())
            )
        }
        _ => "Trim".to_string(),
    };

    let delete = if confirming {
        div()
            .flex()
            .items_center()
            .gap(px(theme::space_xs()))
            .child(
                danger_key("confirm-delete-clip-btn", "Delete clip").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.confirm_delete_selected_clip(cx);
                    },
                )),
            )
            .child(
                text_key("cancel-delete-clip-btn", "Cancel").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.delete_confirm_id = None;
                        cx.notify();
                    },
                )),
            )
            .into_any_element()
    } else {
        text_key("delete-clip-btn", "Delete")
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
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(theme::space_sm()))
        .pt(px(theme::space_md()))
        .border_t_1()
        .border_color(theme::line())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .child(
                    main_key("trim-clip-btn", trim_label)
                        .off_when(!can_trim)
                        .on_click(cx.listener(|this, _, _, cx| this.start_trim(cx))),
                )
                .child(
                    key("copy-clip-btn", "Copy file")
                        .off_when(!has_clip)
                        .on_click(cx.listener(|this, _, _, cx| this.copy_selected_clip(cx))),
                )
                .child(
                    text_key("reveal-clip-btn", "Show in folder")
                        .disabled(!has_clip)
                        .on_click(cx.listener(|this, _, _, cx| this.reveal_selected_clip(cx))),
                )
                .children(
                    // Only meaningful for clips that could be deleted automatically.
                    selected
                        .filter(|clip| {
                            clip.kept
                                || (clip.recorded && app.state.config.replay.max_clips_gb.is_some())
                        })
                        .map(|clip| {
                            let label = if clip.kept {
                                "Stop keeping"
                            } else {
                                "Always keep"
                            };
                            text_key("keep-clip-btn", label).on_click(
                                cx.listener(|this, _, _, cx| this.toggle_keep_selected_clip(cx)),
                            )
                        }),
                ),
        )
        .child(delete)
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::IndexPath;
    use gpui_kit::component::searchable_list::SearchableListDelegate;

    use super::*;

    #[test]
    fn all_apps_come_first_with_the_total() {
        let choices = app_choices(&[("Apex".to_string(), 3), ("Valorant".to_string(), 4)]);
        let rows: Vec<_> = (0..choices.items_count(0))
            .filter_map(|row| choices.item(IndexPath::default().row(row)))
            .map(|choice| (choice.title().to_string(), choice.app.clone(), choice.clips))
            .collect();
        assert_eq!(
            rows,
            [
                ("All apps".to_string(), None, 7),
                ("Apex".to_string(), Some("Apex".to_string()), 3),
                ("Valorant".to_string(), Some("Valorant".to_string()), 4),
            ]
        );
    }
}
