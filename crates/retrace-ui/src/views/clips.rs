//! Clips: searchable list, player, trim timeline, and export actions.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::Disableable;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, AppContext, Bounds, ClickEvent, Context, Corners, Div, Entity,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    ParentElement, Pixels, RenderImage, SharedString, SpringAnimation, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Window, canvas, div, img, px, relative,
};
use retrace_core::{decimal, tr};
use retrace_ui::drive;
use retrace_ui::layout;
use retrace_ui::player::{Mark, PlayerStatus, SPEEDS, TimelineView, format_timestamp_ms};
use retrace_ui::state::{
    clip_title, format_clip_subtitle, format_duration_ms, format_resolution, track_label,
};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::library::{clip_source, render_list};
use crate::views::motion::{self, PlaybackMark};
use crate::views::notices::{NoticeKind, dismiss_key, notice, problem_notice};
use crate::views::scroll::scroll_area;
use crate::views::trimming::{render_trim_progress, render_upload_progress};
use crate::views::widgets::{
    KeyExt, Symbol, group_title, key, main_key, note, option, option_group, quiet_symbol_key,
    symbol_key, text_key,
};

/// Below this height the page scrolls instead of shrinking the video.
const MIN_VIDEO_HEIGHT_PX: f32 = 200.0;
const LABEL_WIDTH_PX: f32 = 110.0;
const HANDLE_WIDTH_PX: f32 = 14.0;
const TIMELINE_HEIGHT_PX: f32 = 48.0;
/// How far the full-screen controls move out of view, at least their height.
const CONTROLS_TRAVEL_PX: f32 = 180.0;
/// Height of the bar for the whole match below the timeline.
const OVERVIEW_HEIGHT_PX: f32 = 18.0;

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
        .child(render_list(app, cx))
        .child(render_main_pane(app, cx))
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

    let pane = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_md()))
        .p(px(padding))
        .children(render_rename(app, cx))
        .children(render_notices(app, cx))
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
                .child(group_title(clip_title(clip).to_string()).truncate())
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

/// Asks for the name of a clip, above the player or the grid.
pub fn render_rename(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Option<impl IntoElement> {
    app.renaming.clip.as_ref()?;
    Some(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(theme::space_sm()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(420.0))
                    .child(Input::new(&app.renaming.input)),
            )
            .child(
                key("save-name-btn", tr("Save name", "Adı kaydet"))
                    .tooltip("Enter")
                    .on_click(cx.listener(|this, _, window, cx| this.finish_rename(window, cx))),
            )
            .child(
                text_key("cancel-name-btn", tr("Cancel", "Vazgeç"))
                    .tooltip("Esc")
                    .on_click(cx.listener(|this, _, window, cx| this.cancel_rename(window, cx))),
            ),
    )
}

/// What happened with the clips, above the player or the grid.
pub fn render_notices(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Vec<AnyElement> {
    let mut notices = Vec::new();
    // In the player, the message stands in place of the video.
    let in_player = app.player_problem.as_ref().filter(|_| !app.library.grid);
    if let Some(problem) = &app.folder_problem
        && in_player != Some(problem)
    {
        let dismiss = |app: &mut RetraceApp| app.folder_problem = None;
        notices.push(problem_notice("folder-problem", problem, dismiss, cx));
    }
    match &app.clips_notice {
        Some(Ok(done)) => notices.push(notice("clips-notice", NoticeKind::Info, done).child(
            dismiss_key("clips-notice-dismiss", |app| app.clips_notice = None, cx),
        )),
        Some(Err(problem)) => {
            let dismiss = |app: &mut RetraceApp| app.clips_notice = None;
            notices.push(problem_notice("clips-problem", problem, dismiss, cx));
        }
        None => {}
    }
    if app.sharing.ask.is_some() {
        let text = tr(
            "Connect your own Google Drive to share this clip by link. Google opens in your browser. Retrace can only see files that it uploaded, and anyone with the link can watch the clip.",
            "Bu klibi linkle paylaşmak için kendi Google Drive'ını bağla. Tarayıcında Google açılır. Retrace yalnızca kendi yüklediği dosyaları görebilir. Linke sahip olan herkes klibi izleyebilir.",
        );
        notices.push(
            notice("connect-drive", NoticeKind::Info, text)
                .child(
                    key(
                        "connect-drive-btn",
                        tr("Connect and upload", "Bağla ve yükle"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let clip = this.sharing.ask.take();
                        this.connect_drive(clip, cx);
                    })),
                )
                .child(dismiss_key(
                    "connect-drive-dismiss",
                    |app| app.sharing.ask = None,
                    cx,
                )),
        );
    }
    app.clips_notices
        .render(notices, app.page_settled(), theme::space_md())
}

/// The video, or what stands in its place while there is none.
fn video_content(app: &RetraceApp, corner_radius: f32, cx: &mut Context<RetraceApp>) -> AnyElement {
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
    let remedy = app.player_problem.as_ref().and_then(|problem| {
        let remedy = problem.remedy.clone()?;
        let label = remedy.label();
        Some(
            key("player-remedy-btn", label).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.apply_remedy(remedy.clone(), cx);
            })),
        )
    });
    let message = match (&app.selected_clip, &app.player_problem) {
        (None, _) => tr(
            "Select a clip to play and trim it.",
            "Oynatmak ve kırpmak için bir klip seç.",
        )
        .to_string(),
        (_, Some(problem)) => problem.text.clone(),
        _ => tr("Loading clip", "Klip yükleniyor").to_string(),
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(theme::space_md()))
        .size_full()
        .px(px(theme::space_lg()))
        .rounded(px(theme::radius()))
        .bg(theme::bg_well())
        .text_sm()
        .text_color(theme::text_secondary())
        .child(div().max_w(px(460.0)).text_center().child(message))
        .children(remedy)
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
    let video = div().id("clip-video");
    let video = match &app.selected_clip {
        Some(clip) => clip_source(video, clip, cx),
        None => video,
    };
    video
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
                .child(video_content(app, theme::radius(), cx)),
        )
        .children(app.playback_mark.and_then(PlaybackMark::render))
        .children(app.player_frame.is_some().then(|| {
            // In the corner of the video, which can be narrower than its area.
            let video = app.video_bounds.get().size;
            div()
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .invisible()
                .group_hover("clip-video", |s| s.visible())
                .child(
                    div()
                        .w(video.width)
                        .h(video.height)
                        .flex()
                        .items_end()
                        .justify_end()
                        .p(px(theme::space_md()))
                        .child(
                            symbol_key(
                                "player-fullscreen-btn",
                                Symbol::Enlarge,
                                tr("Full screen", "Tam ekran"),
                                tr("F, or double-click the video", "F ya da videoya çift tıkla"),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_player_fullscreen(window, cx);
                                },
                            )),
                        ),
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
                    div().size_full().child(video_content(app, 0.0, cx)),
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
                            quiet_symbol_key(
                                "leave-fullscreen-btn",
                                Symbol::Shrink,
                                tr("Leave full screen", "Tam ekrandan çık"),
                                "Esc",
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.toggle_player_fullscreen(window, cx);
                                },
                            )),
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

/// The clip, with the kept range between two drag handles and the playback position. Of a match, it
/// shows a part, with the whole match below.
fn render_timeline(
    app: &RetraceApp,
    height: f32,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let view = app.timeline_view();
    let overview = view.is_part().then(|| render_overview(app, view, cx));
    let height = match overview {
        Some(_) => (height - OVERVIEW_HEIGHT_PX).max(TIMELINE_HEIGHT_PX),
        None => height,
    };
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .gap(px(6.0))
        .child(render_visible_part(app, view, height, cx))
        .children(overview)
}

/// An empty bar that remembers its place.
fn timeline_bar(id: &'static str, height: f32, place: Rc<Cell<Bounds<Pixels>>>) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_shrink_0()
        .w_full()
        .h(px(height))
        .rounded(px(theme::radius()))
        .overflow_hidden()
        .bg(theme::bg_well())
        .child(
            canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
}

/// Something on a timeline between two places.
fn stretch(from: f32, to: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(relative(from))
        .w(relative((to - from).max(0.0)))
}

fn playhead(at: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(relative(at.min(0.998)))
        .w(px(2.0))
        .bg(theme::text_primary())
}

/// A marked moment at a place on a timeline. Kills are short, and the user's own marks go all the
/// way down.
fn mark_line(mark: Mark, at: f32, kill_height: f32) -> Div {
    let line = div().absolute().top_0();
    if mark.own {
        line.bottom_0()
    } else {
        line.h(px(kill_height))
    }
    .left(relative(at.min(0.998)))
    .w(px(2.0))
    .bg(theme::signal())
}

fn shown_position(app: &RetraceApp) -> u64 {
    app.scrub_preview_ms
        .unwrap_or(app.player_snapshot.position_ms)
        .min(app.clip_duration_ms())
}

fn render_visible_part(
    app: &RetraceApp,
    view: TimelineView,
    height: f32,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let bar = timeline_bar("clip-timeline", height, app.timeline_bounds.clone());
    let Some(trim) = app.trim_state.as_ref().filter(|_| view.span_ms > 0) else {
        return bar;
    };
    let (start, end) = (view.ratio(trim.start_ms), view.ratio(trim.end_ms));
    let position = view.ratio(shown_position(app));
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
    // An edge that lies outside has no handle here.
    let kept = (start < 1.0 && end > 0.0).then(|| {
        stretch(start.max(0.0), end.min(1.0))
            .bg(theme::key())
            .children((start >= 0.0).then(|| handle().left_0()))
            .children((end <= 1.0).then(|| handle().right_0()))
    });
    bar.cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.begin_timeline_drag(event.position.x, cx);
            }),
        )
        .children(kept)
        .children(app.marks().into_iter().filter_map(|mark| {
            let at = view.ratio(mark.at_ms);
            (0.0..=1.0).contains(&at).then(|| mark_line(mark, at, 14.0))
        }))
        .children((0.0..=1.0).contains(&position).then(|| playhead(position)))
}

/// The whole match, with the part that the timeline shows and the kept range.
fn render_overview(
    app: &RetraceApp,
    view: TimelineView,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let whole = |ms: u64| (ms as f64 / view.duration_ms as f64) as f32;
    timeline_bar(
        "match-overview",
        OVERVIEW_HEIGHT_PX,
        app.overview_bounds.clone(),
    )
    .cursor_pointer()
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, event: &MouseDownEvent, _, cx| {
            this.begin_overview_drag(event.position.x, cx);
        }),
    )
    .child(
        stretch(whole(view.start_ms), whole(view.start_ms + view.span_ms))
            .min_w(px(6.0))
            .bg(theme::key()),
    )
    .children(
        app.marks()
            .into_iter()
            .map(|mark| mark_line(mark, whole(mark.at_ms), 8.0)),
    )
    .children(app.trim_state.as_ref().map(|trim| {
        stretch(whole(trim.start_ms), whole(trim.end_ms))
            .min_w(px(3.0))
            .top_auto()
            .h(px(4.0))
            .bg(theme::hex(theme::BONE))
    }))
    .child(playhead(whole(shown_position(app))))
}

/// One playback speed.
#[derive(Clone)]
pub struct SpeedChoice(f32);

impl SelectItem for SpeedChoice {
    type Value = f32;

    fn title(&self) -> SharedString {
        let digits = match self.0 {
            speed if speed.fract() == 0.0 => 0,
            speed if (speed * 2.0).fract() == 0.0 => 1,
            _ => 2,
        };
        format!("{}x", decimal(self.0.into(), digits)).into()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

pub type SpeedSelect = SelectState<Vec<SpeedChoice>>;

/// Creates the control for the playback speed.
pub fn speed_select(window: &mut Window, cx: &mut Context<RetraceApp>) -> Entity<SpeedSelect> {
    cx.new(|cx| {
        let mut select = SelectState::new(SPEEDS.map(SpeedChoice).to_vec(), None, window, cx);
        select.set_selected_value(&1.0, window, cx);
        select
    })
}

/// Shows `speed` in the control, written in the current language.
pub fn show_speed(
    select: &Entity<SpeedSelect>,
    speed: f32,
    window: &mut Window,
    cx: &mut Context<RetraceApp>,
) {
    select.update(cx, |select, cx| {
        select.set_items(SPEEDS.map(SpeedChoice).to_vec(), window, cx);
        select.set_selected_value(&speed, window, cx);
    });
}

/// Play, position, volume, and speed.
fn render_playback(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let marks = app.marks();
    let snap = &app.player_snapshot;
    let duration_ms = app.clip_duration_ms();
    let position_ms = app
        .scrub_preview_ms
        .unwrap_or(snap.position_ms)
        .min(duration_ms);
    let silent = snap.muted || snap.effective_volume() <= 0.0;
    let (play_symbol, play_label) = if snap.is_playing() {
        (Symbol::Pause, tr("Pause", "Duraklat"))
    } else {
        (Symbol::Play, tr("Play", "Oynat"))
    };
    let (sound_symbol, mute_label) = if silent {
        (Symbol::Muted, tr("Unmute", "Sesi aç"))
    } else {
        (Symbol::Sound, tr("Mute", "Sesi kapat"))
    };

    div()
        .flex()
        .flex_wrap()
        .min_w_0()
        .items_center()
        .gap(px(theme::space_sm()))
        .child(
            symbol_key(
                "player-play-pause-btn",
                play_symbol,
                play_label,
                tr("Space", "Boşluk"),
            )
            .off_when(app.selected_clip.is_none() || matches!(snap.status, PlayerStatus::Error(_)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_playback(cx))),
        )
        .child(note(format!(
            "{} / {}",
            format_duration_ms(position_ms),
            format_duration_ms(duration_ms)
        )))
        .child(
            quiet_symbol_key("player-mute-btn", sound_symbol, mute_label, "M")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
        )
        .child(
            div()
                .w(px(64.0))
                .flex_shrink_0()
                .child(Slider::new(&app.volume_slider)),
        )
        .child(
            div()
                .w(px(76.0))
                .ml(px(theme::space_sm()))
                .flex_shrink_0()
                .child(
                    Select::new(&app.speed_select)
                        .accessibility_label(tr("Playback speed", "Oynatma hızı"))
                        .menu_width(px(110.0)),
                ),
        )
        .children((!marks.is_empty()).then(|| {
            let jump = |id, symbol, name, keys, forward| {
                quiet_symbol_key(id, symbol, name, keys)
                    .off_when(app.mark_to_jump_to(forward).is_none())
                    .on_click(cx.listener(move |this, _, _, cx| this.jump_to_mark(forward, cx)))
            };
            let (before, next) = if marks.iter().any(|mark| mark.own) {
                (
                    tr("Previous mark", "Önceki işaret"),
                    tr("Next mark", "Sonraki işaret"),
                )
            } else {
                (
                    tr("Previous kill", "Önceki leş"),
                    tr("Next kill", "Sonraki leş"),
                )
            };
            div()
                .flex()
                .child(jump(
                    "previous-mark-btn",
                    Symbol::Previous,
                    before,
                    "B",
                    false,
                ))
                .child(jump("next-mark-btn", Symbol::Next, next, "N", true))
        }))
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
                .child(trim_bound(
                    tr("Start", "Başlangıç"),
                    trim.start_ms,
                    true,
                    cx,
                ))
                .child(trim_bound(tr("End", "Bitiş"), trim.end_ms, false, cx))
        }))
}

/// One edge of the kept range. A click moves it to the playback position.
fn trim_bound(
    label: &'static str,
    value_ms: u64,
    is_start: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let id = if is_start { "trim-start" } else { "trim-end" };
    let explanation = if is_start {
        tr(
            "Start the clip at the current position (I)",
            "Klibi bulunduğun yerden başlat (I)",
        )
    } else {
        tr(
            "End the clip at the current position (O)",
            "Klibi bulunduğun yerde bitir (O)",
        )
    };
    text_key(id, label)
        .child(
            div()
                .min_w(px(58.0))
                .text_color(theme::text_primary())
                .child(format_timestamp_ms(value_ms)),
        )
        .tooltip(explanation)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.set_trim_bound_to_playhead(is_start, cx);
        }))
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
        let resolution = format_resolution(snap.width, snap.height);
        let codec = snap.codec_name.to_ascii_uppercase();
        let processor = if snap.hw_accel_active { "GPU" } else { "CPU" };
        tr!(
            "{resolution} {codec}, decoded on the {processor}",
            "{resolution} {codec}, {processor} çözüyor",
        )
    });
    let downmix = trim.downmix_to_stereo;

    let tracks = if trim.track_names.is_empty() {
        note(tr("This clip has no audio.", "Bu klipte ses yok.")).into_any_element()
    } else {
        div()
            .flex()
            .flex_wrap()
            .gap(px(18.0))
            .children(trim.track_names.iter().enumerate().map(|(idx, name)| {
                Checkbox::new(("audio-track-cb", idx))
                    .label(track_label(name))
                    .checked(trim.is_track_enabled(idx))
                    .on_click(cx.listener(move |this, next: &bool, _, cx| {
                        this.set_clip_track_enabled(idx, *next, cx);
                    }))
            }))
            .into_any_element()
    };

    let export_label = tr("Export as", "Dışa aktarma");
    let export = match trim.enabled_track_indices().len() {
        0 if trim.track_names.is_empty() => None,
        0 => {
            let silent = note(tr(
                "The trimmed clip will have no audio.",
                "Kırpılan klipte ses olmayacak.",
            ));
            Some(row(export_label, silent.into_any_element()))
        }
        1 => None,
        _ => {
            let options = option_group([
                option(
                    "export-downmix",
                    tr("One track", "Tek parça"),
                    downmix,
                    cx.listener(|this, _, _, cx| this.set_trim_downmix(true, cx)),
                ),
                option(
                    "export-separate",
                    tr("Separate tracks", "Ayrı parçalar"),
                    !downmix,
                    cx.listener(|this, _, _, cx| this.set_trim_downmix(false, cx)),
                ),
            ]);
            Some(row(export_label, options.into_any_element()))
        }
    };

    let start = row(
        tr("Start at", "Başlangıç yeri"),
        option_group([
            option(
                "trim-keyframe",
                tr(
                    "Nearest keyframe, no quality loss",
                    "En yakın anahtar kare, kayıpsız",
                ),
                !trim.exact,
                cx.listener(|this, _, _, cx| this.set_trim_exact(false, cx)),
            ),
            option(
                "trim-exact",
                tr("Exact frame, re-encoded", "Tam kare, yeniden kodlanır"),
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
            .children(source.map(|text| row(tr("Video", "Video"), note(text).into_any_element())))
            .child(row(tr("Audio tracks", "Ses parçaları"), tracks))
            .children(export)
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
                .child(row(tr("Audio tracks", "Ses parçaları"), tracks))
                .children(export),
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
        && app.trim_job.is_none()
        && app.player_problem.is_none()
        && app.trim_state.as_ref().is_some_and(|t| t.duration_ms > 0);
    let trim_label = match app.trim_state.as_ref() {
        Some(trim) if trim.duration_ms > 0 => {
            let length = format_duration_ms(trim.selected_duration_ms());
            if selected.is_some_and(|clip| clip.full_match) {
                tr!("Cut a {length} clip", "{length} klip çıkar")
            } else {
                tr!("Trim to {length}", "{length} olarak kırp")
            }
        }
        _ => tr("Trim", "Kırp").to_string(),
    };
    let trim = match render_trim_progress(app, cx) {
        Some(progress) => progress.into_any_element(),
        None => main_key("trim-clip-btn", trim_label)
            .when(narrow, |button| button.w_full())
            .off_when(!can_trim)
            .on_click(cx.listener(|this, _, _, cx| this.start_trim(cx)))
            .into_any_element(),
    };

    let delete = quiet_symbol_key(
        "delete-clip-btn",
        Symbol::Delete,
        tr("Delete", "Sil"),
        "Del",
    )
    .disabled(!has_clip)
    .on_click(cx.listener(|this, _, _, cx| {
        this.delete_clips(this.selected_clip.iter().map(|clip| clip.id).collect(), cx);
    }));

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
                .child(trim)
                // The progress takes its place as well.
                .children(app.trimmed_percent().is_none().then(|| {
                    key("discord-btn", tr("Fit for Discord", "Discord'a sığdır"))
                        .off_when(!can_trim)
                        .tooltip(tr(
                            "Makes a copy of the marked part under 20 MB, ready to paste",
                            "İşaretli kısmın 20 MB altı bir kopyasını yapar, yapıştırman yeter",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.fit_for_discord(cx)))
                }))
                .children(render_upload_progress(app, cx))
                .children((drive::is_available() && !app.sharing.is_active()).then(|| {
                    key("drive-btn", tr("Share by link", "Linkle paylaş"))
                        .off_when(!has_clip)
                        .tooltip(tr(
                            "Uploads a copy of the marked part to your Google Drive and copies a link that plays in Discord and in the browser. Anyone with the link can watch it.",
                            "İşaretli kısmın bir kopyasını Google Drive'ına yükler, Discord'da ve tarayıcıda oynayan bir link kopyalar. Linke sahip olan herkes izleyebilir.",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.share_selected_clip(cx)))
                }))
                .child(
                    key("copy-clip-btn", tr("Copy file", "Dosyayı kopyala"))
                        .off_when(!has_clip)
                        .tooltip(tr(
                            "Ctrl+C. You can also drag the clip into another app.",
                            "Ctrl+C. Klibi başka bir uygulamaya da sürükleyebilirsin.",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_clips(
                                this.selected_clip.iter().map(|clip| clip.id).collect(),
                                cx,
                            );
                        })),
                )
                .child(
                    quiet_symbol_key(
                        "reveal-clip-btn",
                        Symbol::Folder,
                        tr("Show in folder", "Klasörde göster"),
                        "",
                    )
                    .disabled(!has_clip)
                    .on_click(cx.listener(|this, _, _, cx| this.reveal_selected_clip(cx))),
                )
                .child(
                    quiet_symbol_key(
                        "rename-clip-btn",
                        Symbol::Rename,
                        tr("Rename", "Ad ver"),
                        "F2",
                    )
                    .disabled(!has_clip || app.trim_job.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx))),
                )
                .children(selected.filter(|clip| app.can_keep(clip)).map(|clip| {
                    let label = if clip.kept {
                        tr("Stop keeping", "Saklama")
                    } else {
                        tr("Always keep", "Hep sakla")
                    };
                    let id = clip.id;
                    text_key("keep-clip-btn", label)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_keep(vec![id], cx)))
                })),
        )
        .child(delete)
}
