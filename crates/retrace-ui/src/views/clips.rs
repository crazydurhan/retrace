//! Clips: searchable list, player, trim timeline, and export actions.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::Disableable;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::select::{SearchableVec, Select, SelectItem};
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, ClickEvent, Context, Corners, Div, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    ParentElement, RenderImage, SharedString, SpringAnimation, StatefulInteractiveElement, Styled,
    StyledImage, Window, canvas, div, img, point, px, relative, uniform_list,
};
use retrace_ui::layout;
use retrace_ui::player::{PlayerStatus, format_clip_created_time, format_timestamp_ms};
use retrace_ui::state::{format_clip_subtitle, format_duration_ms, format_resolution};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::motion::{self, PlaybackMark, arrival, hover_fill, thumbnail};
use crate::views::notices::{NoticeKind, notice};
use crate::views::scroll::{WheelLayer, scroll_area};
use crate::views::widgets::{
    KeyExt, danger_key, group_title, key, main_key, note, option, option_group, text_key,
};

/// Below this height the page scrolls instead of shrinking the video.
const MIN_VIDEO_HEIGHT_PX: f32 = 200.0;
/// Every row has the same height, as [`uniform_list`] requires. Includes the gap below.
const CLIP_ROW_HEIGHT_PX: f32 = 76.0;
const CLIP_ROW_GAP_PX: f32 = 4.0;
const LABEL_WIDTH_PX: f32 = 110.0;
const HANDLE_WIDTH_PX: f32 = 14.0;
const TIMELINE_HEIGHT_PX: f32 = 48.0;
/// How far the full-screen controls move out of view, at least their height.
const CONTROLS_TRAVEL_PX: f32 = 180.0;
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
                let first = range.start;
                range
                    .map(|index| render_clip_row(this, index, index - first, cx))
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
            .overflow_hidden()
            .child(WheelLayer(app.clips_wheel.clone()))
            .children(app.selected_clip.as_ref().map(|clip| {
                app.clips_glide
                    .highlight(clip.id as usize, theme::bg_window(), theme::radius())
            }))
            .child(rows)
            .child(Scrollbar::vertical(&app.clips_scroll))
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .w(px(layout::clip_list_width(app.viewport.width.into())))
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

/// `order` is the row's place on screen when the list opens.
fn render_clip_row(
    app: &RetraceApp,
    index: usize,
    order: usize,
    cx: &mut Context<RetraceApp>,
) -> AnyElement {
    let clip = &app.clips_list[index];
    let selected = app.selected_clip.as_ref().is_some_and(|c| c.id == clip.id);
    let clip_clone = clip.clone();
    let created = format_clip_created_time(&clip.file_name);

    let row = div()
        .id(("gallery-clip-row", clip.id as usize))
        .relative()
        .flex()
        .items_center()
        .gap(px(12.0))
        .size_full()
        .px(px(theme::space_sm()))
        .cursor_pointer()
        .children(selected.then(|| app.clips_glide.target()))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_gallery_clip(clip_clone.clone(), cx);
        }))
        .child(thumbnail(
            &app.thumbnails,
            clip,
            div().w(px(80.0)).h(px(45.0)).flex_shrink_0(),
        ))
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
    let lit = if selected {
        gpui_kit::rgba(0)
    } else {
        theme::key()
    };
    let row = hover_fill(
        ("gallery-clip-fill", clip.id as usize),
        lit,
        theme::radius(),
        row,
    );

    let added = app.clips_shift.is_some_and(|shift| shift.added(index));
    let delay = if !app.page_settled() {
        Some(motion::staggered(order))
    } else {
        added.then(|| motion::staggered(3))
    };
    let slot = div()
        .w_full()
        .h(px(CLIP_ROW_HEIGHT_PX))
        .pb(px(CLIP_ROW_GAP_PX))
        .child(arrival(
            ("gallery-clip", clip.id as usize),
            delay,
            div().size_full().child(row),
        ));
    let step = point(0.0, CLIP_ROW_HEIGHT_PX);
    motion::shifted(app.clips_shift, index, 1, step, slot)
}

fn render_main_pane(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> AnyElement {
    let padding = theme::space_lg();
    let window_width = f32::from(app.viewport.width);
    let width = window_width - layout::clip_list_width(window_width);
    let height = f32::from(app.viewport.height) - layout::NAV_HEIGHT;
    let beside = layout::options_beside_video(width, height, app.video_aspect(), padding);
    let options_width = if beside { layout::OPTIONS_WIDTH } else { 0.0 };
    // The tallest the video gets, so nothing opens up between it and the timeline.
    let video_height = (width - options_width - 2.0 * padding) / app.video_aspect();

    let notices = app
        .clips_status_banner
        .iter()
        .map(|(is_error, message)| {
            let kind = if *is_error {
                NoticeKind::Error
            } else {
                NoticeKind::Info
            };
            notice("clips-notice", kind, message).child(
                text_key("clips-notice-dismiss", "Dismiss").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.clips_status_banner = None;
                        cx.notify();
                    },
                )),
            )
        })
        .collect();
    let pane = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_md()))
        .p(px(padding))
        .children(
            app.clips_notices
                .render(notices, app.page_settled(), theme::space_md()),
        )
        .child(render_video(app, video_height, cx))
        .child(render_timeline(
            app,
            if beside {
                layout::timeline_height(height, video_height)
            } else {
                TIMELINE_HEIGHT_PX
            },
            cx,
        ))
        .child(render_transport(app, cx));

    if !beside {
        let pane = pane
            .child(render_export_options(app, false, cx))
            .child(render_actions(app, false, cx));
        return scroll_area("clips-main-scroll", pane).into_any_element();
    }
    let options = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .p(px(padding))
        .children(app.selected_clip.as_ref().map(|clip| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(group_title(clip.app_name.clone()).truncate())
                .child(note(clip.file_name.clone()))
                .child(note(format_clip_subtitle(clip)))
        }))
        .child(render_export_options(app, true, cx))
        .child(render_actions(app, true, cx));
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .child(scroll_area("clips-main-scroll", pane))
        .child(
            div()
                .flex()
                .flex_col()
                .h_full()
                .w(px(options_width))
                .flex_shrink_0()
                .bg(theme::bg_panel())
                .child(scroll_area("clips-options-scroll", options)),
        )
        .into_any_element()
}

/// The video, or what stands in its place while there is none.
fn video_content(app: &RetraceApp, corner_radius: f32) -> AnyElement {
    if let Some(flight) = app.flight() {
        // The clip's thumbnail is on the way here.
        let before = flight.replaces.clone();
        let before = before.map(|frame| div().size_full().child(video_frame(frame, corner_radius)));
        return match before {
            Some(before) => motion::clip_leaving(flight.seq, before).into_any_element(),
            None => div().into_any_element(),
        };
    }
    if let Some(frame) = &app.player_frame {
        let video = video_frame(frame.clone(), corner_radius);
        let opening = app
            .video_since()
            .is_some_and(|since| since.elapsed() < 2 * motion::CLIP_OPENING);
        // Changing to full screen must not open the clip again.
        return match &app.selected_clip {
            Some(clip) if opening && !app.player_fullscreen => {
                let thumbnail = app.thumbnails.file(clip);
                motion::clip_opening(
                    clip.id,
                    move || thumbnail.clone().map(poster),
                    div().relative().size_full().child(video),
                )
                .into_any_element()
            }
            _ => video.into_any_element(),
        };
    }
    if let (Some(clip), PlayerStatus::Loading) = (&app.selected_clip, &app.player_snapshot.status)
        && let Some(thumbnail) = app.thumbnails.file(clip)
    {
        return poster(thumbnail).into_any_element();
    }
    let message = match (&app.selected_clip, &app.player_snapshot.status) {
        (None, _) => "Select a clip to play and trim it.".to_string(),
        (Some(_), PlayerStatus::Error(err)) => format!("Playback failed: {err}"),
        (Some(_), PlayerStatus::Idle) => "Ready to play.".to_string(),
        (Some(_), _) => "Loading clip".to_string(),
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .size_full()
        .px(px(theme::space_lg()))
        .rounded(px(theme::radius()))
        .bg(theme::bg_well())
        .text_sm()
        .text_color(theme::text_secondary())
        .child(div().min_w_0().text_center().child(message))
        .into_any_element()
}

/// One frame of the video, as large as its parent allows.
fn video_frame(frame: Arc<RenderImage>, corner_radius: f32) -> impl IntoElement {
    // An `img` would insist on its own proportions and grow past the space there is.
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let place = ObjectFit::Contain.get_bounds(bounds, frame.size(0));
            let corners = Corners::all(px(corner_radius));
            let drawn = window.paint_image(place, place, corners, frame, 0, false);
            if let Err(err) = drawn {
                tracing::warn!(error = %err, "failed to draw a video frame");
            }
        },
    )
    .size_full()
}

/// The clip's thumbnail in place of the video, until the first frame is there.
fn poster(thumbnail: PathBuf) -> Div {
    div().absolute().inset_0().overflow_hidden().child(
        img(thumbnail)
            .absolute()
            .inset_0()
            .size_full()
            .rounded(px(theme::radius()))
            .object_fit(ObjectFit::Contain),
    )
}

/// Tells the player how many pixels the video has, so frames are neither blurry nor wasted.
fn measure_video(app: &RetraceApp) -> impl IntoElement {
    let player = app.player.handle();
    let video_bounds = app.video_bounds.clone();
    let aspect = app.video_aspect();
    canvas(
        move |bounds, window, _| {
            video_bounds.set(layout::contain(bounds, aspect));
            let scale = window.scale_factor();
            let pixels = |length| (f32::from(length) * scale).round() as u32;
            player.set_frame_size(pixels(bounds.size.width), pixels(bounds.size.height));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// Click to play or pause, double-click for full screen.
fn on_video_click(
    this: &mut RetraceApp,
    event: &ClickEvent,
    window: &mut Window,
    cx: &mut Context<RetraceApp>,
) {
    if this.player_frame.is_none() {
        return;
    }
    // The second click undoes the first one's play or pause.
    this.toggle_playback(cx);
    if event.click_count() == 2 {
        this.toggle_player_fullscreen(window, cx);
    }
}

fn render_video(
    app: &RetraceApp,
    max_height: f32,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    div()
        .id("clip-video")
        .group("clip-video")
        .relative()
        .w_full()
        .flex_1()
        .flex_basis(px(MIN_VIDEO_HEIGHT_PX))
        .min_h(px(MIN_VIDEO_HEIGHT_PX))
        .max_h(px(max_height.max(MIN_VIDEO_HEIGHT_PX)))
        .on_click(cx.listener(on_video_click))
        .child(measure_video(app))
        .child(
            div()
                .absolute()
                .size_full()
                .child(video_content(app, theme::radius())),
        )
        .children(app.playback_mark.and_then(PlaybackMark::render))
        .children(app.player_frame.is_some().then(|| {
            div()
                .absolute()
                .right(px(theme::space_md()))
                .bottom(px(theme::space_md()))
                .invisible()
                .group_hover("clip-video", |s| s.visible())
                .child(
                    key("player-fullscreen-btn", "Full screen")
                        .tooltip("F, or double-click the video")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_player_fullscreen(window, cx);
                        })),
                )
        }))
}

/// The video alone on the whole screen, with controls while the pointer moves.
pub fn render_fullscreen_player(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let shown = app.player_controls_shown || !app.player_snapshot.is_playing();
    div()
        .id("fullscreen-player")
        .relative()
        .size_full()
        .bg(gpui_kit::black())
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            if this.timeline_drag.is_some() && event.dragging() {
                this.update_timeline_drag(event.position.x, cx);
            } else {
                this.end_timeline_drag(cx);
            }
            this.player_pointer_moved(event.position, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.end_timeline_drag(cx)),
        )
        .child(measure_video(app))
        .child(
            div()
                .id("fullscreen-video")
                .size_full()
                .on_click(cx.listener(on_video_click))
                .child(motion::fullscreen_opening(
                    div().size_full().child(video_content(app, 0.0)),
                )),
        )
        .children(app.playback_mark.and_then(PlaybackMark::render))
        .child(
            div()
                .id("fullscreen-controls")
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .gap(px(theme::space_md()))
                .p(px(theme::space_lg()))
                .bg(theme::bg_panel())
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if this.timeline_drag.is_some() && event.dragging() {
                        this.update_timeline_drag(event.position.x, cx);
                    }
                    this.player_pointer_moved(event.position, cx);
                }))
                .child(render_timeline(app, TIMELINE_HEIGHT_PX, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(render_playback(app, cx))
                        .child(
                            text_key("leave-fullscreen-btn", "Leave full screen")
                                .tooltip("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_player_fullscreen(window, cx);
                                })),
                        ),
                )
                .with_spring(
                    "fullscreen-controls-slide",
                    SpringAnimation::new(motion::SLIDE).to(if shown { 1.0 } else { 0.0 }),
                    |controls, shown: f32| {
                        controls
                            .bottom(px(CONTROLS_TRAVEL_PX * (shown - 1.0)))
                            .opacity(shown.clamp(0.0, 1.0))
                    },
                ),
        )
}

/// The whole clip, with the kept range between two drag handles and the playback position.
fn render_timeline(
    app: &RetraceApp,
    height: f32,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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
        .h(px(height))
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

/// Play, position, and volume.
fn render_playback(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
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
        .items_center()
        .gap(px(theme::space_sm()))
        .child(
            key("player-play-pause-btn", play_label)
                .w(px(72.0))
                .off_when(
                    app.selected_clip.is_none() || matches!(snap.status, PlayerStatus::Error(_)),
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_playback(cx))),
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
        )
}

fn render_transport(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(theme::space_sm()))
        .child(render_playback(app, cx))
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

/// What the trimmed clip contains. `narrow` puts labels above their controls.
fn render_export_options(
    app: &RetraceApp,
    narrow: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let row = |label: &'static str, control: AnyElement| {
        let row = div().flex().min_h(px(36.0));
        let row = if narrow {
            row.flex_col().gap(px(6.0))
        } else {
            row.items_center().gap(px(theme::space_md()))
        };
        row.child(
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

    let start = row(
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
    );
    let options = div().flex().flex_col().flex_shrink_0();
    if narrow {
        return options
            .gap(px(theme::space_md()))
            .children(source.map(|text| row("Video", note(text).into_any_element())))
            .child(row("Audio tracks", tracks))
            .child(row("Export as", export))
            .child(start);
    }
    // Two rows leave the height to the video.
    let pair = || {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x(px(theme::space_xl()))
    };
    options
        .gap(px(2.0))
        .child(
            pair()
                .child(row("Audio tracks", tracks))
                .child(row("Export as", export)),
        )
        .child(
            pair()
                .child(start)
                // It would take a row of its own in a small window.
                .children(
                    source
                        .filter(|_| f32::from(app.viewport.width) > 1100.0)
                        .map(note),
                ),
        )
}

fn render_actions(
    app: &RetraceApp,
    narrow: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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
                .flex_wrap()
                .items_center()
                .gap(px(theme::space_sm()))
                .child(
                    main_key("trim-clip-btn", trim_label)
                        .when(narrow, |button| button.w_full())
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
