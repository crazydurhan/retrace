//! Root GPUI application view (`RetraceApp`), top navigation bar, gallery/player orchestration,
//! and IPC polling loop.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{
    AppContext, Bounds, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollStrategy, Size,
    StatefulInteractiveElement, Styled, Subscription, Task, UniformListScrollHandle, Window,
    WindowBounds, div, point, px,
};
use retrace_gallery::ClipRecord;
use retrace_ipc::{IpcRequest, IpcResponse};
use retrace_ui::ipc_client::{IpcBridge, IpcIncoming};
use retrace_ui::layout;
use retrace_ui::player::{
    ClipPlayerController, ClipsFilterState, PlayerSnapshot, PlayerStatus, TrimRangeState,
    copy_file_to_clipboard, delete_clip_from_store, load_gallery_snapshot, reveal_in_file_manager,
    set_clip_kept, trim_and_register_clip,
};
use retrace_ui::settings::{
    HardwareInventory, HotkeyAvailabilityState, HotkeyCaptureOutcome, HotkeyCaptureSlot,
    SettingsEditorState, SettingsSection, format_keystroke_chord,
};
use retrace_ui::state::{
    AppTab, ConnectionStatus, UiAppState, default_data_dir, format_bytes, format_duration_ms,
    load_recent_clips_from_store,
};
use retrace_ui::theme;
use retrace_ui::window_state::WindowState;

use crate::views::clips::{AppChoices, app_choices, render_clips, render_fullscreen_player};
use crate::views::dashboard::render_dashboard;
use crate::views::motion::{self, Flight, Glide, PlaybackMark, Shift, Thumbnails};
use crate::views::notices::NoticeBoard;
use crate::views::scroll::WheelGlide;
use crate::views::settings::render_settings;
use crate::views::widgets::mark;

/// Interval used to drain incoming IPC messages onto the GPUI loop.
const IPC_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// Active player frame polling cadence (~60 FPS) while playing or loading on the Clips tab.
const PLAYER_POLL_ACTIVE: Duration = Duration::from_millis(16);

/// Relaxed idle poll cadence when paused or on another tab to keep CPU usage near zero.
const PLAYER_POLL_IDLE: Duration = Duration::from_millis(120);

/// How long the full-screen controls stay after the pointer stops.
const CONTROLS_HIDE_DELAY: Duration = Duration::from_millis(2500);

/// How long the window must stay in place before its place is saved.
const WINDOW_SAVE_DELAY: Duration = Duration::from_millis(500);

/// Part of the clip timeline being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimelineDrag {
    /// Left edge of the kept range.
    Start,
    /// Right edge of the kept range.
    End,
    /// Playback position.
    Playhead,
}

/// Root GPUI view hosting the navigation chrome, background IPC bridge, clip gallery/player,
/// and active tab view.
pub struct RetraceApp {
    /// Decoupled view-model state driving all views.
    pub state: UiAppState,
    ipc: Option<IpcBridge>,
    data_dir: PathBuf,
    _ipc_poller: Option<Task<()>>,
    _player_poller: Option<Task<()>>,
    _gallery_task: Option<Task<()>>,
    _clips_query_task: Option<Task<()>>,
    _trim_task: Option<Task<()>>,
    _delete_task: Option<Task<()>>,
    /// Set once this window has looked for a new version.
    _update_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,

    // Clip Gallery, D3D11VA Player & Trimmer state
    pub(crate) clips_filter: ClipsFilterState,
    pub(crate) clips_list: Vec<ClipRecord>,
    /// Every app with clips and how many it has.
    pub(crate) clips_apps: Vec<(String, u64)>,
    pub(crate) clips_app_select: Entity<SelectState<AppChoices>>,
    /// Whether [`Self::clips_app_select`] still has to take over the apps or the filter.
    clips_app_select_stale: bool,
    pub(crate) clips_scroll: UniformListScrollHandle,
    pub(crate) clips_wheel: WheelGlide,
    pub(crate) clips_glide: Glide,
    pub(crate) clips_shift: Option<Shift>,
    pub(crate) clips_notices: NoticeBoard,
    pub(crate) clips_loading: bool,
    pub(crate) selected_clip: Option<ClipRecord>,
    pub(crate) trim_state: Option<TrimRangeState>,
    pub(crate) player: ClipPlayerController,
    pub(crate) player_snapshot: PlayerSnapshot,
    pub(crate) player_frame: Option<Arc<RenderImage>>,
    /// When the first frame of the selected clip came.
    pub(crate) player_frame_since: Option<Instant>,
    pending_drop_images: Vec<Arc<RenderImage>>,
    /// The page on screen, and whether it is the full-screen player.
    page: (AppTab, bool),
    page_since: Instant,
    /// The side that the page came from, see [`motion::page`].
    page_from: f32,
    nav_glide: Glide,
    /// The settings section on screen and the side that it came from.
    pub(crate) section: (SettingsSection, f32),
    pub(crate) rail_glide: Glide,
    pub(crate) dashboard_notices: NoticeBoard,
    pub(crate) recent_shift: Option<Shift>,
    pub(crate) thumbnails: Thumbnails,
    /// The thumbnail on its way to the player.
    flight: Option<Flight>,
    pub(crate) playback_mark: Option<PlaybackMark>,
    /// Counts motions, so that each has its own id.
    motions: usize,
    /// Window bounds of the video, recorded on every layout.
    pub(crate) video_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Whether the video fills the window.
    pub(crate) player_fullscreen: bool,
    /// Whether the controls are on the full-screen video. They hide during playback.
    pub(crate) player_controls_shown: bool,
    player_pointer: Point<Pixels>,
    _controls_task: Option<Task<()>>,
    /// Size of the window's content, updated before every render.
    pub(crate) viewport: Size<Pixels>,
    window_state: Option<WindowState>,
    _window_state_task: Option<Task<()>>,
    pub(crate) clips_status_banner: Option<(bool, String)>,
    pub(crate) trim_in_flight: bool,
    pub(crate) delete_confirm_id: Option<i64>,
    pub(crate) clips_search_input: Entity<InputState>,
    pub(crate) volume_slider: Entity<SliderState>,
    pub(crate) scrub_preview_ms: Option<u64>,
    pub(crate) timeline_drag: Option<TimelineDrag>,
    /// Window bounds of the clip timeline, recorded on every layout for hit testing.
    pub(crate) timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    clips_synced_once: bool,
    /// When set, the next gallery reload automatically selects and loads this clip ID.
    pending_select_clip_id: Option<i64>,

    // Settings Editor state, text inputs, and interactive hotkey capture
    pub(crate) settings: SettingsEditorState,
    pub(crate) settings_inputs_need_sync: bool,
    pub(crate) settings_clear_app_input_pending: bool,
    pub(crate) settings_output_dir_input: Entity<InputState>,
    pub(crate) settings_filename_template_input: Entity<InputState>,
    pub(crate) settings_duration_input: Entity<InputState>,
    pub(crate) settings_max_memory_input: Entity<InputState>,
    pub(crate) settings_output_width_input: Entity<InputState>,
    pub(crate) settings_output_height_input: Entity<InputState>,
    pub(crate) settings_cqp_input: Entity<InputState>,
    pub(crate) settings_bitrate_input: Entity<InputState>,
    pub(crate) settings_max_bitrate_input: Entity<InputState>,
    pub(crate) settings_notif_duration_input: Entity<InputState>,
    pub(crate) settings_app_include_input: Entity<InputState>,
    pub(crate) settings_desktop_exclude_input: Entity<InputState>,
    pub(crate) active_hotkey_capture: Option<HotkeyCaptureSlot>,
    pub(crate) hotkey_focus_handle: FocusHandle,
    pub(crate) hotkey_capture_error: Option<(HotkeyCaptureSlot, String)>,
    pub(crate) hotkey_availability: HashMap<HotkeyCaptureSlot, (String, HotkeyAvailabilityState)>,
}

impl RetraceApp {
    /// Constructs the root application view, connects the background IPC worker, initializes
    /// gallery/player widgets, and schedules initial asynchronous gallery loads.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = UiAppState::new_disconnected();
        let data_dir = default_data_dir();

        let ipc = match IpcBridge::spawn_default() {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                tracing::error!(error = %err, "failed to spawn background IPC worker");
                state.set_connection_status(ConnectionStatus::Error(err.to_string()));
                None
            }
        };

        let clips_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search clips"));
        let volume_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.01)
                .default_value(1.0)
        });

        let search_sub = cx.subscribe(
            &clips_search_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = input.read(cx).value().to_string();
                    if query != this.clips_filter.search_query {
                        this.clips_scroll.scroll_to_item(0, ScrollStrategy::Top);
                        this.clips_filter.set_search_query(query);
                        this.refresh_gallery(false, cx);
                    }
                }
            },
        );

        let clips_app_select =
            cx.new(|cx| SelectState::new(app_choices(&[]), None, window, cx).searchable(true));
        let app_select_sub = cx.subscribe(
            &clips_app_select,
            |this, _, event: &SelectEvent<AppChoices>, cx| {
                let SelectEvent::Confirm(app) = event;
                this.set_clips_app_filter(app.clone().flatten(), cx);
            },
        );

        let vol_sub = cx.subscribe(&volume_slider, |this, _, event: &SliderEvent, cx| {
            let (SliderEvent::Change(val) | SliderEvent::Release(val)) = event;
            let vol = val.end().clamp(0.0, 1.0);
            this.player.set_volume(vol);
            if vol > 0.0 && this.player.snapshot().muted {
                this.player.set_muted(false);
            }
            this.player_snapshot = this.player.snapshot();
            cx.notify();
        });

        let settings = SettingsEditorState::new(state.config.clone(), false);
        let settings_output_dir_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("C:\\Users\\...\\Videos\\Retrace"));
        let settings_filename_template_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("{date}_{time}_{app}"));
        let settings_duration_input = cx.new(|cx| InputState::new(window, cx).placeholder("60"));
        let settings_max_memory_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("1024"));
        let settings_output_width_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Native"));
        let settings_output_height_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Native"));
        let settings_cqp_input = cx.new(|cx| InputState::new(window, cx).placeholder("20"));
        let settings_bitrate_input = cx.new(|cx| InputState::new(window, cx).placeholder("20000"));
        let settings_max_bitrate_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Default"));
        let settings_notif_duration_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("2500"));
        let settings_app_include_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Chat.exe"));
        let settings_desktop_exclude_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Music.exe"));
        let hotkey_focus_handle = cx.focus_handle();

        let mut subscriptions = vec![search_sub, app_select_sub, vol_sub];
        subscriptions.push(cx.observe_window_bounds(window, |this, window, cx| {
            this.remember_window(window, cx);
        }));
        subscriptions.push(cx.observe_window_activation(window, |_, window, cx| {
            motion::follow_window(window, cx);
        }));
        motion::follow_window(window, cx);
        let app = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = app.update(cx, |app, _| app.save_window_state());
            true
        });
        hotkey_focus_handle.focus(window, cx);
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_output_dir_input,
            |s, val| s.draft.replay.output_dir = PathBuf::from(val),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_filename_template_input,
            |s, val| s.draft.replay.filename_template = val,
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_duration_input,
            |s, val| s.draft.replay.duration_secs = val.trim().parse::<u32>().unwrap_or(0),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_max_memory_input,
            |s, val| s.draft.replay.max_memory_mb = val.trim().parse::<u32>().unwrap_or(0),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_output_width_input,
            |s, val| s.draft.video.output_width = parse_optional_u32(&val),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_output_height_input,
            |s, val| s.draft.video.output_height = parse_optional_u32(&val),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_cqp_input,
            |s, val| s.draft.encoder.cqp = val.trim().parse::<u8>().unwrap_or(0),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_bitrate_input,
            |s, val| s.draft.encoder.bitrate_kbps = val.trim().parse::<u32>().unwrap_or(0),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_max_bitrate_input,
            |s, val| s.draft.encoder.max_bitrate_kbps = parse_optional_u32(&val),
        ));
        subscriptions.push(subscribe_setting_change(
            cx,
            &settings_notif_duration_input,
            |s, val| s.draft.notifications.duration_ms = val.trim().parse::<u32>().unwrap_or(0),
        ));

        let player = ClipPlayerController::new();
        let player_snapshot = player.snapshot();

        let clips_scroll = UniformListScrollHandle::new();
        let clips_wheel = WheelGlide::new(clips_scroll.0.borrow().base_handle.clone());
        let mut app = Self {
            state,
            ipc,
            data_dir,
            _ipc_poller: None,
            _player_poller: None,
            _gallery_task: None,
            _clips_query_task: None,
            _trim_task: None,
            _delete_task: None,
            _update_task: None,
            _subscriptions: subscriptions,
            clips_filter: ClipsFilterState::default(),
            clips_list: Vec::new(),
            clips_apps: Vec::new(),
            clips_app_select,
            clips_app_select_stale: false,
            clips_wheel,
            clips_scroll,
            clips_glide: Glide::default(),
            clips_shift: None,
            clips_notices: NoticeBoard::default(),
            clips_loading: false,
            selected_clip: None,
            trim_state: None,
            player,
            player_snapshot,
            player_frame: None,
            player_frame_since: None,
            page: (AppTab::Dashboard, false),
            page_since: Instant::now(),
            page_from: 0.0,
            nav_glide: Glide::default(),
            section: (SettingsSection::General, 0.0),
            rail_glide: Glide::default(),
            dashboard_notices: NoticeBoard::default(),
            recent_shift: None,
            thumbnails: Thumbnails::default(),
            flight: None,
            playback_mark: None,
            motions: 0,
            video_bounds: Rc::default(),
            pending_drop_images: Vec::new(),
            player_fullscreen: false,
            player_controls_shown: true,
            player_pointer: Point::default(),
            _controls_task: None,
            viewport: window.viewport_size(),
            window_state: None,
            _window_state_task: None,
            clips_status_banner: None,
            trim_in_flight: false,
            delete_confirm_id: None,
            clips_search_input,
            volume_slider,
            scrub_preview_ms: None,
            timeline_drag: None,
            timeline_bounds: Rc::default(),
            clips_synced_once: false,
            pending_select_clip_id: None,
            settings,
            settings_inputs_need_sync: true,
            settings_clear_app_input_pending: false,
            settings_output_dir_input,
            settings_filename_template_input,
            settings_duration_input,
            settings_max_memory_input,
            settings_output_width_input,
            settings_output_height_input,
            settings_cqp_input,
            settings_bitrate_input,
            settings_max_bitrate_input,
            settings_notif_duration_input,
            settings_app_include_input,
            settings_desktop_exclude_input,
            active_hotkey_capture: None,
            hotkey_focus_handle,
            hotkey_capture_error: None,
            hotkey_availability: HashMap::new(),
        };

        app.refresh_recent_clips(cx);
        if app.ipc.is_some() {
            app.start_ipc_poller(cx);
        }
        app.start_player_poller(cx);
        app
    }

    fn start_ipc_poller(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(IPC_POLL_INTERVAL).await;
                let keep_running = this
                    .update(cx, |app, cx| {
                        let mut changed = false;
                        let prev_saved_seq = app.state.last_saved_seq;
                        let prev_output_dir = app
                            .state
                            .config_loaded
                            .then(|| app.state.config.replay.output_dir.clone());

                        let Some(ipc) = app.ipc.as_mut() else {
                            return false;
                        };
                        let mut drained = Vec::new();
                        while let Some(msg) = ipc.try_recv() {
                            drained.push(msg);
                        }
                        for msg in drained {
                            app.handle_ipc_incoming(msg);
                            changed = true;
                        }

                        let output_dir_changed = prev_output_dir.as_deref().is_some_and(|prev| {
                            prev != app.state.config.replay.output_dir.as_path()
                        });
                        if app.state.config_loaded {
                            app.look_for_update(cx);
                        }
                        if output_dir_changed {
                            app.clips_synced_once = false;
                            app.refresh_gallery(true, cx);
                        }

                        if app.state.last_saved_seq != prev_saved_seq && !output_dir_changed {
                            app.refresh_recent_clips(cx);
                            if app.state.active_tab == AppTab::Clips || app.clips_synced_once {
                                app.refresh_gallery(false, cx);
                            }
                        }

                        if changed {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);

                if !keep_running {
                    break;
                }
            }
        });
        self._ipc_poller = Some(task);
    }

    fn start_player_poller(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            loop {
                let interval = this
                    .update(cx, |app, _| {
                        let active = app.state.active_tab == AppTab::Clips
                            && matches!(
                                app.player_snapshot.status,
                                PlayerStatus::Playing | PlayerStatus::Loading
                            );
                        if active {
                            PLAYER_POLL_ACTIVE
                        } else {
                            PLAYER_POLL_IDLE
                        }
                    })
                    .unwrap_or(PLAYER_POLL_IDLE);

                cx.background_executor().timer(interval).await;

                let keep_running = this
                    .update(cx, |app, cx| {
                        let mut changed = false;
                        let next_snap = app.player.snapshot();
                        if next_snap != app.player_snapshot {
                            // Refine trim metadata if decoder discovered better duration or tracks.
                            if let (Some(clip), Some(trim)) =
                                (&app.selected_clip, app.trim_state.as_mut())
                                && next_snap.loaded_path.as_deref()
                                    == Some(clip.file_path.as_path())
                                && trim.duration_ms == 0
                                && next_snap.duration_ms > 0
                            {
                                let names = if trim.track_names.is_empty() {
                                    next_snap
                                        .audio_tracks
                                        .iter()
                                        .map(|t| t.name.clone())
                                        .collect()
                                } else {
                                    trim.track_names.clone()
                                };
                                *trim = TrimRangeState::for_clip(next_snap.duration_ms, names);
                            }
                            app.player_snapshot = next_snap;
                            changed = true;
                        }

                        if let Some(frame) = app.player.take_latest_frame() {
                            let old = app.player_frame.replace(frame);
                            if old.is_none() {
                                app.player_frame_since = Some(Instant::now());
                            }
                            app.drop_image(old);
                            changed = true;
                        }

                        if changed {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);

                if !keep_running {
                    break;
                }
            }
        });
        self._player_poller = Some(task);
    }

    /// Notes the window's place and saves it once it stops changing.
    fn remember_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (bounds, maximized) = match window.window_bounds() {
            _ if self.player_fullscreen => return,
            WindowBounds::Windowed(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) => (bounds, true),
            WindowBounds::Fullscreen(_) => return,
        };
        self.window_state = Some(WindowState {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
            maximized,
            display: window
                .display(cx)
                .and_then(|display| display.uuid().ok())
                .map(|id| id.to_string()),
        });
        self._window_state_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WINDOW_SAVE_DELAY).await;
            let _ = this.update(cx, |app, _| app.save_window_state());
        }));
    }

    fn save_window_state(&mut self) {
        if let Some(state) = self.window_state.take()
            && let Err(err) = state.save(&self.data_dir)
        {
            tracing::warn!(error = %err, "failed to save the window's place");
        }
    }

    /// Proportions of the selected clip's video, 16:9 until they are known.
    pub(crate) fn video_aspect(&self) -> f32 {
        let snap = &self.player_snapshot;
        let clip = self.selected_clip.as_ref();
        [
            (snap.width, snap.height),
            clip.map_or((0, 0), |clip| (clip.width, clip.height)),
        ]
        .into_iter()
        .find(|&(width, height)| width > 0 && height > 0)
        .map_or(16.0 / 9.0, |(width, height)| width as f32 / height as f32)
    }

    /// Whether the page has been open long enough for new elements to arrive on it.
    pub(crate) fn page_settled(&self) -> bool {
        self.page_since.elapsed() > motion::PAGE_SETTLED
    }

    /// The thumbnail on its way to the player, if it has not arrived.
    pub(crate) fn flight(&self) -> Option<&Flight> {
        self.flight
            .as_ref()
            .filter(|flight| Instant::now() < flight.lands())
    }

    /// Since when the first frame of the selected clip can be seen.
    pub(crate) fn video_since(&self) -> Option<Instant> {
        let landed = self.flight.as_ref().map(Flight::lands);
        self.player_frame_since
            .map(|since| landed.map_or(since, |landed| landed.max(since)))
    }

    fn next_motion(&mut self) -> usize {
        self.motions += 1;
        self.motions
    }

    /// Lets the clip's thumbnail grow into the player from where it is on screen.
    fn fly_to_player(&mut self, clip: &ClipRecord, cx: &Context<Self>) {
        self.end_flight();
        if cx.reduce_motion() {
            return;
        }
        if let (Some(thumbnail), Some(from)) =
            (self.thumbnails.file(clip), self.thumbnails.place(clip.id))
        {
            self.flight = Some(Flight {
                thumbnail,
                from,
                since: Instant::now(),
                seq: self.next_motion(),
                replaces: None,
            });
        }
    }

    fn end_flight(&mut self) {
        let replaced = self.flight.take().and_then(|flight| flight.replaces);
        self.drop_image(replaced);
    }

    /// Frees the frame's memory on the graphics card before the next render.
    fn drop_image(&mut self, frame: Option<Arc<RenderImage>>) {
        // The cap is for a window that does not repaint.
        if self.pending_drop_images.len() < 8 {
            self.pending_drop_images.extend(frame);
        }
    }

    pub(crate) fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        let plays = !self.player_snapshot.is_playing();
        self.player.toggle_play_pause();
        self.player_snapshot = self.player.snapshot();
        if self.player_frame.is_some() && !cx.reduce_motion() {
            self.playback_mark = Some(PlaybackMark {
                plays,
                since: Instant::now(),
                seq: self.next_motion(),
            });
        }
        if self.player_fullscreen {
            self.show_player_controls(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_player_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.player_fullscreen && self.player_frame.is_none() {
            return;
        }
        self.player_fullscreen = !self.player_fullscreen;
        if window.is_fullscreen() != self.player_fullscreen {
            window.toggle_fullscreen();
        }
        // The control that had the focus is gone, and the keys must keep working.
        self.hotkey_focus_handle.focus(window, cx);
        self.end_timeline_drag(cx);
        self.show_player_controls(cx);
    }

    /// Shows the full-screen controls when the pointer moves.
    pub(crate) fn player_pointer_moved(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        // Windows also reports the pointer when only the content below it changed.
        if self.player_pointer != to {
            self.player_pointer = to;
            self.show_player_controls(cx);
        }
    }

    fn show_player_controls(&mut self, cx: &mut Context<Self>) {
        self.player_controls_shown = true;
        self._controls_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CONTROLS_HIDE_DELAY).await;
            let _ = this.update(cx, |app, cx| {
                if app.player_snapshot.is_playing() && app.timeline_drag.is_none() {
                    app.player_controls_shown = false;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Player keys: F for full screen, Esc to leave it, and Space to play or pause.
    fn handle_player_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typing = window
            .context_stack()
            .iter()
            .any(|context| context.contains("Input"));
        if self.state.active_tab != AppTab::Clips
            || self.selected_clip.is_none()
            || typing
            || event.is_held
            || event.keystroke.modifiers.modified()
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "f" => self.toggle_player_fullscreen(window, cx),
            "escape" if self.player_fullscreen => self.toggle_player_fullscreen(window, cx),
            // A focused button takes Space for itself.
            "space" if self.hotkey_focus_handle.is_focused(window) => self.toggle_playback(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Length of the selected clip, preferring what the decoder reports.
    pub(crate) fn clip_duration_ms(&self) -> u64 {
        self.player_snapshot
            .duration_ms
            .max(self.selected_clip.as_ref().map_or(0, |c| c.duration_ms))
    }

    /// Starts dragging the trim edge under the pointer, or the playhead elsewhere.
    pub(crate) fn begin_timeline_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        const GRAB_PX: f32 = 18.0;
        let bounds = self.timeline_bounds.get();
        let width = f32::from(bounds.size.width);
        let duration_ms = self.clip_duration_ms();
        let Some(trim) = self
            .trim_state
            .as_ref()
            .filter(|_| width > 0.0 && duration_ms > 0)
        else {
            return;
        };
        let offset = f32::from(x - bounds.origin.x);
        // Handles sit inside the kept range, so each is grabbed from its inner side.
        let from_start = offset - trim.start_ratio() * width;
        let from_end = trim.end_ratio() * width - offset;
        self.timeline_drag = Some(if (-4.0..=GRAB_PX).contains(&from_start) {
            TimelineDrag::Start
        } else if (-4.0..=GRAB_PX).contains(&from_end) {
            TimelineDrag::End
        } else {
            TimelineDrag::Playhead
        });
        self.update_timeline_drag(x, cx);
    }

    /// Moves whatever [`Self::begin_timeline_drag`] picked up to the pointer.
    pub(crate) fn update_timeline_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = self.timeline_drag else {
            return;
        };
        let bounds = self.timeline_bounds.get();
        let ratio = f32::from(x - bounds.origin.x) / f32::from(bounds.size.width).max(1.0);
        let ms = (f64::from(ratio.clamp(0.0, 1.0)) * self.clip_duration_ms() as f64).round() as u64;
        match (drag, self.trim_state.as_mut()) {
            (TimelineDrag::Start, Some(trim)) => trim.set_start_ms(ms),
            (TimelineDrag::End, Some(trim)) => trim.set_end_ms(ms),
            // Seeking decodes, so only preview the position until the pointer is released.
            _ => self.scrub_preview_ms = Some(ms),
        }
        cx.notify();
    }

    /// Finishes a timeline drag, seeking if the playhead was moved.
    pub(crate) fn end_timeline_drag(&mut self, cx: &mut Context<Self>) {
        if self.timeline_drag.take().is_none() {
            return;
        }
        if let Some(target_ms) = self.scrub_preview_ms.take() {
            self.player.seek_ms(target_ms);
            self.player_snapshot = self.player.snapshot();
        }
        cx.notify();
    }

    fn handle_ipc_incoming(&mut self, msg: IpcIncoming) {
        match msg {
            IpcIncoming::Status(status) => {
                let became_connected =
                    !self.state.connection_status.is_connected() && status.is_connected();
                let disconnected = !status.is_connected();
                self.state.set_connection_status(status);
                if became_connected {
                    self.state.last_error_banner = None;
                    if let Some(ipc) = &self.ipc {
                        ipc.send_request(IpcRequest::ListHardware);
                    }
                } else if disconnected {
                    self.settings.save_in_flight = false;
                }
            }
            IpcIncoming::Event(event) => {
                self.state.apply_event(event);
            }
            IpcIncoming::Response { request, response } => {
                self.handle_ipc_response(*request, *response);
            }
            IpcIncoming::RequestFailed { request, error } => {
                match *request {
                    IpcRequest::SaveReplay { .. } => self.state.save_in_flight = false,
                    IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                        self.state.finish_buffer_toggle();
                    }
                    IpcRequest::UpdateConfig(_) => {
                        self.settings
                            .mark_save_failed(format!("Save failed: {error}"));
                    }
                    _ => {}
                }
                self.state.last_error_banner = Some(error);
            }
        }
    }

    fn handle_ipc_response(&mut self, request: IpcRequest, response: IpcResponse) {
        match response {
            IpcResponse::Ok => match request {
                IpcRequest::UpdateConfig(cfg) => {
                    self.state.apply_config(cfg.clone());
                    if self.settings.save_in_flight {
                        self.settings.mark_saved(cfg);
                    } else {
                        self.settings.hydrate_from_engine(cfg);
                    }
                    if !self.settings.dirty {
                        self.settings_inputs_need_sync = true;
                    }
                    self.state.last_error_banner = None;
                }
                IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                    self.state.finish_buffer_toggle();
                    self.state.last_error_banner = None;
                }
                _ => {}
            },
            IpcResponse::Status(tel) => {
                self.state
                    .apply_event(retrace_ipc::EngineEvent::TelemetryTick(tel));
            }
            IpcResponse::Config(cfg) => {
                self.state.apply_config(cfg.clone());
                let was_dirty = self.settings.dirty;
                self.settings.hydrate_from_engine(cfg);
                if !was_dirty {
                    self.settings_inputs_need_sync = true;
                }
            }
            IpcResponse::ReplaySaved { .. } => {
                self.state.save_in_flight = false;
                self.state.last_error_banner = None;
            }
            IpcResponse::Hardware {
                adapters,
                encoders,
                monitors,
                audio_devices,
                process_loopback_supported,
            } => {
                self.settings.apply_hardware(HardwareInventory::from_ipc(
                    adapters,
                    encoders,
                    monitors,
                    audio_devices,
                    process_loopback_supported,
                ));
            }
            IpcResponse::HotkeyAvailability {
                hotkey,
                available,
                reason,
            } => {
                let next_state = if available {
                    HotkeyAvailabilityState::Available
                } else {
                    HotkeyAvailabilityState::Conflict(reason.unwrap_or_else(|| {
                        "This hotkey is already used by another application.".to_string()
                    }))
                };
                for (slot, (candidate, state)) in self.hotkey_availability.iter_mut() {
                    if candidate.eq_ignore_ascii_case(&hotkey) {
                        *state = next_state.clone();
                        let _ = slot;
                    }
                }
            }
            IpcResponse::Error { code, message } => {
                match request {
                    IpcRequest::SaveReplay { .. } => self.state.save_in_flight = false,
                    IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                        self.state.finish_buffer_toggle();
                    }
                    IpcRequest::UpdateConfig(_) => {
                        self.settings
                            .mark_save_failed(format!("Save rejected: {message} ({code})"));
                    }
                    _ => {}
                }
                self.state.last_error_banner = Some(format!("{message} ({code})"));
            }
        }
    }

    pub(crate) fn refresh_recent_clips(&mut self, cx: &mut Context<Self>) {
        let data_dir = self.data_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_recent_clips_from_store(&data_dir) })
                .await;

            match result {
                Ok(clips) => {
                    let _ = this.update(cx, |app, cx| {
                        let before = clip_ids(&app.state.recent_clips);
                        app.state.set_recent_clips(clips);
                        let after = clip_ids(&app.state.recent_clips);
                        if before != after {
                            app.recent_shift = Shift::between(&before, &after, app.next_motion());
                        }
                        app.thumbnails.forget_files();
                        cx.notify();
                    });
                }
                Err(err) => {
                    tracing::debug!(error = %err, "could not load recent clips from gallery.db");
                }
            }
        });
        self._gallery_task = Some(task);
    }

    pub(crate) fn refresh_gallery(&mut self, sync_dir: bool, cx: &mut Context<Self>) {
        let data_dir = self.data_dir.clone();
        let filter = self.clips_filter.to_gallery_filter();
        let output_dir = if sync_dir && self.state.config_loaded {
            Some(self.state.config.replay.output_dir.clone())
        } else {
            None
        };
        self.clips_loading = true;
        self.clips_synced_once = true;
        cx.notify();

        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { load_gallery_snapshot(&data_dir, &filter, output_dir.as_deref()) },
                )
                .await;

            let _ = this.update(cx, |app, cx| {
                app.clips_loading = false;
                match result {
                    Ok(snapshot) => {
                        let before = clip_ids(&app.clips_list);
                        app.clips_list = snapshot.clips;
                        let after = clip_ids(&app.clips_list);
                        if before != after {
                            app.clips_shift = Shift::between(&before, &after, app.next_motion());
                        }
                        app.thumbnails.forget_files();
                        app.set_clips_apps(snapshot.apps, cx);
                        if sync_dir {
                            app.refresh_recent_clips(cx);
                        }

                        if let Some(target_id) = app.pending_select_clip_id.take() {
                            if let Some(found) =
                                app.clips_list.iter().find(|c| c.id == target_id).cloned()
                            {
                                app.select_gallery_clip(found, cx);
                            }
                        } else if app.selected_clip.is_none()
                            && let Some(first) = app.clips_list.first().cloned()
                        {
                            app.select_gallery_clip(first, cx);
                        }
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "failed to load clips gallery");
                        app.clips_status_banner =
                            Some((true, format!("Could not load the gallery: {err}")));
                    }
                }
                cx.notify();
            });
        });
        self._clips_query_task = Some(task);
    }

    pub(crate) fn open_clips_tab(&mut self, target_clip_id: Option<i64>, cx: &mut Context<Self>) {
        self.state.set_active_tab(AppTab::Clips);
        if let Some(id) = target_clip_id {
            self.state.selected_clip_id = Some(id);
            if let Some(found) = self
                .clips_list
                .iter()
                .find(|c| c.id == id)
                .or_else(|| self.state.recent_clips.iter().find(|c| c.id == id))
                .cloned()
            {
                self.select_gallery_clip(found, cx);
            } else {
                self.pending_select_clip_id = Some(id);
            }
        }
        self.refresh_gallery(!self.clips_synced_once, cx);
        cx.notify();
    }

    /// Takes over the apps in the gallery and drops the app filter if its last clip is gone.
    fn set_clips_apps(&mut self, apps: Vec<(String, u64)>, cx: &mut Context<Self>) {
        if self.clips_apps == apps {
            return;
        }
        self.clips_apps = apps;
        self.clips_app_select_stale = true;
        let gone = self.clips_filter.selected_app.as_ref().is_some_and(|app| {
            !self
                .clips_apps
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(app))
        });
        if gone {
            self.set_clips_app_filter(None, cx);
        }
    }

    pub(crate) fn set_clips_app_filter(
        &mut self,
        app_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.clips_filter.selected_app == app_name {
            return;
        }
        self.clips_filter.set_selected_app(app_name);
        self.clips_app_select_stale = true;
        self.clips_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.refresh_gallery(false, cx);
    }

    pub(crate) fn select_gallery_clip(&mut self, clip: ClipRecord, cx: &mut Context<Self>) {
        self.state.selected_clip_id = Some(clip.id);
        self.delete_confirm_id = None;
        self.timeline_drag = None;
        self.scrub_preview_ms = None;
        let same_path = self
            .selected_clip
            .as_ref()
            .is_some_and(|c| c.file_path == clip.file_path);

        if !same_path || self.page.0 != AppTab::Clips {
            self.fly_to_player(&clip, cx);
        }
        self.trim_state = Some(TrimRangeState::for_clip(
            clip.duration_ms,
            clip.audio_track_names.clone(),
        ));
        let path = clip.file_path.clone();
        self.selected_clip = Some(clip);

        if !same_path {
            let old = self.player_frame.take();
            match &mut self.flight {
                Some(flight) if self.page.0 == AppTab::Clips => flight.replaces = old,
                _ => self.drop_image(old),
            }
            self.player.load(path);
            self.player_snapshot = self.player.snapshot();
        }
        cx.notify();
    }

    pub(crate) fn set_clip_track_enabled(
        &mut self,
        idx: usize,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(trim) = self.trim_state.as_mut() {
            trim.set_track_enabled(idx, enabled);
            let tracks = trim.enabled_track_indices();
            self.player.set_enabled_tracks(tracks);
            self.player_snapshot = self.player.snapshot();
            cx.notify();
        }
    }

    pub(crate) fn set_trim_downmix(&mut self, downmix: bool, cx: &mut Context<Self>) {
        if let Some(trim) = self.trim_state.as_mut() {
            trim.set_downmix_to_stereo(downmix);
            cx.notify();
        }
    }

    /// Looks for a new version once per window, if the user allows it.
    fn look_for_update(&mut self, cx: &mut Context<Self>) {
        if self._update_task.is_some() || !self.state.config.general.check_for_updates {
            return;
        }
        self._update_task = Some(cx.spawn(async move |this, cx| {
            let newer = cx
                .background_executor()
                .spawn(async { retrace_ui::updates::newer_version() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.state.available_update = newer;
                cx.notify();
            });
        }));
    }

    pub(crate) fn set_trim_exact(&mut self, exact: bool, cx: &mut Context<Self>) {
        if let Some(trim) = self.trim_state.as_mut() {
            trim.exact = exact;
            cx.notify();
        }
    }

    pub(crate) fn nudge_trim_bound(
        &mut self,
        is_start: bool,
        delta_ms: i64,
        cx: &mut Context<Self>,
    ) {
        if let Some(trim) = self.trim_state.as_mut() {
            if is_start {
                let next = (trim.start_ms as i128 + delta_ms as i128).max(0) as u64;
                trim.set_start_ms(next);
            } else {
                let next = (trim.end_ms as i128 + delta_ms as i128).max(0) as u64;
                trim.set_end_ms(next);
            }
            cx.notify();
        }
    }

    pub(crate) fn set_trim_bound_to_playhead(&mut self, is_start: bool, cx: &mut Context<Self>) {
        let pos_ms = self.player_snapshot.position_ms;
        if let Some(trim) = self.trim_state.as_mut() {
            if is_start {
                trim.set_start_ms(pos_ms);
            } else {
                trim.set_end_ms(pos_ms);
            }
            cx.notify();
        }
    }

    pub(crate) fn start_trim(&mut self, cx: &mut Context<Self>) {
        if self.trim_in_flight {
            return;
        }
        let (Some(clip), Some(trim)) = (&self.selected_clip, &self.trim_state) else {
            return;
        };
        let data_dir = self.data_dir.clone();
        let src = clip.file_path.clone();
        let app_name = clip.app_name.clone();
        let start_us = trim.start_us();
        let end_us = trim.end_us();
        let audio_mode = trim.export_audio_mode();
        let exact = trim.exact;

        self.trim_in_flight = true;
        let progress = if exact {
            "Trimming to the exact frame. Long clips take a while..."
        } else {
            "Trimming without quality loss..."
        };
        self.clips_status_banner = Some((false, progress.to_string()));
        cx.notify();

        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_and_register_clip(
                        &data_dir, &src, &app_name, start_us, end_us, audio_mode, exact,
                    )
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.trim_in_flight = false;
                match res {
                    Ok((trim_result, new_record)) => {
                        app.clips_status_banner = Some((
                            false,
                            format!(
                                "Trimmed clip saved: {}, {}, {}",
                                new_record.file_name,
                                format_duration_ms(trim_result.duration_ms),
                                format_bytes(trim_result.size_bytes)
                            ),
                        ));
                        app.pending_select_clip_id = Some(new_record.id);
                        app.refresh_gallery(false, cx);
                        app.refresh_recent_clips(cx);
                    }
                    Err(err) => {
                        app.clips_status_banner = Some((true, format!("Trim failed: {err}")));
                    }
                }
                cx.notify();
            });
        });
        self._trim_task = Some(task);
    }

    pub(crate) fn copy_selected_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = &self.selected_clip else {
            return;
        };
        match copy_file_to_clipboard(&clip.file_path) {
            Ok(()) => {
                self.clips_status_banner = Some((
                    false,
                    format!("Copied {}. Paste it anywhere with Ctrl+V.", clip.file_name),
                ));
            }
            Err(err) => {
                self.clips_status_banner = Some((true, err.to_string()));
            }
        }
        cx.notify();
    }

    pub(crate) fn reveal_selected_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = &self.selected_clip else {
            return;
        };
        if let Err(err) = reveal_in_file_manager(&clip.file_path) {
            self.clips_status_banner = Some((true, err.to_string()));
            cx.notify();
        }
    }

    /// Protects the selected clip from automatic deletion, or stops protecting it.
    pub(crate) fn toggle_keep_selected_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = &mut self.selected_clip else {
            return;
        };
        match set_clip_kept(&self.data_dir, clip.id, !clip.kept) {
            Ok(()) => {
                clip.kept = !clip.kept;
                let (id, kept) = (clip.id, clip.kept);
                for listed in self.clips_list.iter_mut().filter(|c| c.id == id) {
                    listed.kept = kept;
                }
            }
            Err(err) => {
                self.clips_status_banner = Some((true, format!("Could not keep the clip: {err}")));
            }
        }
        cx.notify();
    }

    pub(crate) fn confirm_delete_selected_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.selected_clip.clone() else {
            return;
        };
        self.delete_confirm_id = None;
        if self.pending_select_clip_id == Some(clip.id) {
            self.pending_select_clip_id = None;
        }
        if let Some(old) = self.player_frame.take()
            && self.pending_drop_images.len() < 8
        {
            self.pending_drop_images.push(old);
        }
        self.timeline_drag = None;
        self.scrub_preview_ms = None;
        self.selected_clip = None;
        self.trim_state = None;

        let data_dir = self.data_dir.clone();
        let clip_id = clip.id;
        let clip_name = clip.file_name;
        // Enqueue `StopAndAck` synchronously on the UI thread so if the user immediately clicks
        // another clip before the background task runs, `Load(B)` stays strictly behind the stop
        // barrier in the FIFO command queue and is never killed by clip A's deletion.
        let stop_ack = self.player.enqueue_stop();

        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if let Some(ack_rx) = stop_ack {
                        let _ = ack_rx.recv();
                    }
                    delete_clip_from_store(&data_dir, clip_id)
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.player_snapshot = app.player.snapshot();
                match res {
                    Ok(()) => {
                        app.clips_status_banner = Some((false, deleted_clip_message(&clip_name)));
                        app.refresh_gallery(false, cx);
                        app.refresh_recent_clips(cx);
                    }
                    Err(err) => {
                        app.clips_status_banner =
                            Some((true, format!("Could not delete the clip: {err}")));
                    }
                }
                cx.notify();
            });
        });
        self._delete_task = Some(task);
    }

    pub(crate) fn save_replay(&mut self, cx: &mut Context<Self>) {
        if self.state.save_in_flight {
            return;
        }
        if let Some(ipc) = &self.ipc
            && ipc.send_request(IpcRequest::SaveReplay {
                duration_override_secs: None,
            })
        {
            self.state.save_in_flight = true;
            cx.notify();
        }
    }

    pub(crate) fn toggle_buffer(&mut self, cx: &mut Context<Self>) {
        if !self.state.connection_status.is_connected() || self.state.buffer_toggle_in_flight {
            return;
        }
        let (req, target) = match self.state.telemetry.state {
            retrace_core::ReplayState::Buffering | retrace_core::ReplayState::Recovering => {
                (IpcRequest::StopBuffer, retrace_core::ReplayState::Stopped)
            }
            retrace_core::ReplayState::Stopped | retrace_core::ReplayState::Error => (
                IpcRequest::StartBuffer,
                retrace_core::ReplayState::Buffering,
            ),
        };
        if let Some(ipc) = &self.ipc
            && ipc.send_request(req)
        {
            self.state.begin_buffer_toggle(target);
            cx.notify();
        }
    }

    pub(crate) fn set_quick_duration(&mut self, secs: u32, cx: &mut Context<Self>) {
        if !self.state.can_edit_quick_settings() {
            return;
        }
        let mut updated = self.state.config.clone();
        updated.replay.duration_secs = secs;
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::UpdateConfig(updated));
        }
        cx.notify();
    }

    pub(crate) fn set_memory_limit(&mut self, max_memory_mb: u32, cx: &mut Context<Self>) {
        if !self.state.can_edit_quick_settings() {
            return;
        }
        let mut updated = self.state.config.clone();
        updated.replay.max_memory_mb = max_memory_mb;
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::UpdateConfig(updated));
        }
        cx.notify();
    }

    pub(crate) fn open_clips_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::OpenClipsFolder);
        }
        cx.notify();
    }

    pub(crate) fn request_hardware_inventory(&mut self, cx: &mut Context<Self>) {
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::ListHardware);
        }
        cx.notify();
    }

    pub(crate) fn open_settings_tab(&mut self, cx: &mut Context<Self>) {
        if self.state.active_tab == AppTab::Clips {
            self.player.pause();
        }
        self.state.set_active_tab(AppTab::Settings);
        self.settings_inputs_need_sync = true;
        if let Some(ipc) = &self.ipc
            && self.state.connection_status.is_connected()
        {
            ipc.send_request(IpcRequest::ListHardware);
            if !self.state.config_loaded {
                ipc.send_request(IpcRequest::GetConfig);
            }
        }
        cx.notify();
    }

    pub(crate) fn revert_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.reset_draft();
        self.active_hotkey_capture = None;
        self.hotkey_capture_error = None;
        self.hotkey_availability.clear();
        self.settings_inputs_need_sync = true;
        theme::apply_ui_config(&self.settings.draft.ui, cx);
        cx.notify();
    }

    pub(crate) fn open_hotkeys_and_capture(
        &mut self,
        slot: HotkeyCaptureSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_tab(cx);
        self.settings.section = SettingsSection::Hotkeys;
        self.begin_hotkey_capture(slot, window, cx);
    }

    pub(crate) fn begin_hotkey_capture(
        &mut self,
        slot: HotkeyCaptureSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_hotkey_capture = Some(slot);
        self.hotkey_capture_error = None;
        window.focus(&self.hotkey_focus_handle, cx);
        cx.notify();
    }

    pub(crate) fn cancel_hotkey_capture(&mut self, cx: &mut Context<Self>) {
        self.active_hotkey_capture = None;
        self.hotkey_capture_error = None;
        cx.notify();
    }

    pub(crate) fn apply_hotkey_chord(
        &mut self,
        slot: HotkeyCaptureSlot,
        chord: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match slot {
            HotkeyCaptureSlot::SaveReplay => {
                if let Some(c) = chord.clone() {
                    self.settings.draft.hotkeys.save_replay = c;
                }
            }
            HotkeyCaptureSlot::SaveLast30
            | HotkeyCaptureSlot::SaveLast60
            | HotkeyCaptureSlot::SaveLast300 => {
                if let Some(secs) = slot.save_last_secs() {
                    self.settings
                        .draft
                        .hotkeys
                        .set_save_last_hotkey(secs, chord.clone());
                }
            }
            HotkeyCaptureSlot::ToggleBuffer => {
                self.settings.draft.hotkeys.toggle_buffer = chord.clone();
            }
            HotkeyCaptureSlot::ToggleMicMute => {
                self.settings.draft.hotkeys.toggle_mic_mute = chord.clone();
            }
        }
        self.active_hotkey_capture = None;
        self.hotkey_capture_error = None;
        self.settings.refresh_validation();
        if let Some(c) = chord {
            self.probe_hotkey_slot(slot, c, cx);
        } else {
            self.hotkey_availability.remove(&slot);
        }
        cx.notify();
    }

    pub(crate) fn probe_hotkey_slot(
        &mut self,
        slot: HotkeyCaptureSlot,
        chord: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(ipc) = &self.ipc
            && self.state.connection_status.is_connected()
        {
            self.hotkey_availability
                .insert(slot, (chord.clone(), HotkeyAvailabilityState::Checking));
            ipc.send_request(IpcRequest::CheckHotkeyAvailability { hotkey: chord });
        } else {
            self.hotkey_availability.remove(&slot);
        }
        cx.notify();
    }

    pub(crate) fn handle_hotkey_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.active_hotkey_capture else {
            return;
        };
        cx.stop_propagation();
        let ks = &event.keystroke;
        match format_keystroke_chord(
            &ks.key,
            ks.modifiers.control,
            ks.modifiers.alt,
            ks.modifiers.shift,
            ks.modifiers.platform,
        ) {
            HotkeyCaptureOutcome::IgnoreModifierOnly => {}
            HotkeyCaptureOutcome::Cancel => {
                self.cancel_hotkey_capture(cx);
            }
            HotkeyCaptureOutcome::Clear => {
                if slot.is_optional() {
                    self.apply_hotkey_chord(slot, None, cx);
                } else {
                    self.hotkey_capture_error = Some((
                        slot,
                        "The Save Clip hotkey cannot be empty. Press a different key, or Esc to cancel."
                            .to_string(),
                    ));
                    cx.notify();
                }
            }
            HotkeyCaptureOutcome::Captured(chord) => {
                self.apply_hotkey_chord(slot, Some(chord), cx);
            }
            HotkeyCaptureOutcome::Unrecognized(raw) => {
                self.hotkey_capture_error = Some((
                    slot,
                    format!("The '{raw}' key is not supported. Try a different key."),
                ));
                cx.notify();
            }
        }
    }

    pub(crate) fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let connected = self.state.connection_status.is_connected();
        let config_loaded = self.state.config_loaded;
        if !self.settings.can_save_to_engine(connected, config_loaded) {
            return;
        }
        let cfg = match self.settings.validate_before_apply() {
            Ok(valid) => valid.clone(),
            Err(errs) => {
                self.settings.status_notice = Some((
                    true,
                    format!("Validation errors: {}. Fix them before saving.", errs.len()),
                ));
                cx.notify();
                return;
            }
        };

        if let Some(ipc) = &self.ipc
            && ipc.send_request(IpcRequest::UpdateConfig(cfg))
        {
            self.settings.save_in_flight = true;
            self.settings.status_notice = None;
        } else {
            self.settings
                .mark_save_failed("The engine connection is unavailable.");
        }
        cx.notify();
    }

    fn sync_settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_clear_app_input_pending {
            self.settings_clear_app_input_pending = false;
            self.settings_app_include_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
        }
        if !self.settings_inputs_need_sync {
            return;
        }
        self.settings_inputs_need_sync = false;

        let d = &self.settings.draft;
        let out_dir = d.replay.output_dir.to_string_lossy().to_string();
        let template = d.replay.filename_template.clone();
        let duration = d.replay.duration_secs.to_string();
        let max_mem = d.replay.max_memory_mb.to_string();
        let width = d
            .video
            .output_width
            .map_or_else(String::new, |v| v.to_string());
        let height = d
            .video
            .output_height
            .map_or_else(String::new, |v| v.to_string());
        let cqp = d.encoder.cqp.to_string();
        let bitrate = d.encoder.bitrate_kbps.to_string();
        let max_bitrate = d
            .encoder
            .max_bitrate_kbps
            .map_or_else(String::new, |v| v.to_string());
        let notif_dur = d.notifications.duration_ms.to_string();
        let exclude_proc = self
            .settings
            .desktop_exclude_process()
            .unwrap_or("")
            .to_string();

        self.settings_output_dir_input
            .update(cx, |i, cx| i.set_value(out_dir, window, cx));
        self.settings_filename_template_input
            .update(cx, |i, cx| i.set_value(template, window, cx));
        self.settings_duration_input
            .update(cx, |i, cx| i.set_value(duration, window, cx));
        self.settings_max_memory_input
            .update(cx, |i, cx| i.set_value(max_mem, window, cx));
        self.settings_output_width_input
            .update(cx, |i, cx| i.set_value(width, window, cx));
        self.settings_output_height_input
            .update(cx, |i, cx| i.set_value(height, window, cx));
        self.settings_cqp_input
            .update(cx, |i, cx| i.set_value(cqp, window, cx));
        self.settings_bitrate_input
            .update(cx, |i, cx| i.set_value(bitrate, window, cx));
        self.settings_max_bitrate_input
            .update(cx, |i, cx| i.set_value(max_bitrate, window, cx));
        self.settings_notif_duration_input
            .update(cx, |i, cx| i.set_value(notif_dur, window, cx));
        self.settings_desktop_exclude_input
            .update(cx, |i, cx| i.set_value(exclude_proc, window, cx));
    }

    fn render_top_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = [AppTab::Dashboard, AppTab::Clips, AppTab::Settings]
            .into_iter()
            .map(|tab| {
                let active = self.state.active_tab == tab;
                div()
                    .id(("nav-tab", tab as usize))
                    .flex()
                    .items_center()
                    .h_full()
                    .px(px(16.0))
                    .text_sm()
                    .font_weight(if active {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::NORMAL
                    })
                    .text_color(if active {
                        theme::text_primary()
                    } else {
                        theme::text_secondary()
                    })
                    .relative()
                    .children(active.then(|| self.nav_glide.target()))
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.text_color(theme::text_primary())
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| match tab {
                        AppTab::Clips => {
                            this.cancel_hotkey_capture(cx);
                            this.open_clips_tab(this.state.selected_clip_id, cx);
                        }
                        AppTab::Settings => {
                            this.open_settings_tab(cx);
                        }
                        AppTab::Dashboard => {
                            this.cancel_hotkey_capture(cx);
                            if this.state.active_tab == AppTab::Clips {
                                this.player.pause();
                            }
                            this.state.set_active_tab(tab);
                            cx.notify();
                        }
                    }))
                    .child(tab.label())
            })
            .collect::<Vec<_>>();

        let status = &self.state.connection_status;
        let status_color = if matches!(status, ConnectionStatus::Error(_)) {
            theme::hex(theme::ERROR_TEXT)
        } else {
            theme::text_secondary()
        };

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .w_full()
            .h(px(layout::NAV_HEIGHT))
            .px(px(theme::space_xl()))
            .bg(theme::bg_panel())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .mr(px(28.0))
                    .child(mark(24.0))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_base()
                            .child("Retrace"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .h_full()
                    .child(self.nav_glide.highlight(
                        self.state.active_tab as usize,
                        theme::bg_window(),
                        0.0,
                    ))
                    .children(tabs),
            )
            .child(
                div()
                    .ml_auto()
                    .text_size(px(13.0))
                    .text_color(status_color)
                    .child(status.label().to_string()),
            )
    }
}

impl Render for RetraceApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::apply_ui_config(&self.settings.draft.ui, cx);
        self.viewport = window.viewport_size();

        if self.flight().is_none() {
            let replaced = self
                .flight
                .as_mut()
                .and_then(|flight| flight.replaces.take());
            self.drop_image(replaced);
        }
        for stale in self.pending_drop_images.drain(..) {
            let _ = window.drop_image(stale);
        }
        if self.state.active_tab == AppTab::Settings {
            self.sync_settings_inputs(window, cx);
        }
        if std::mem::take(&mut self.clips_app_select_stale) {
            let choices = app_choices(&self.clips_apps);
            let chosen = self.clips_filter.selected_app.clone();
            self.clips_app_select.update(cx, |select, cx| {
                select.set_items(choices, window, cx);
                select.set_selected_value(&chosen, window, cx);
            });
        }

        // Anything that leaves the clip, such as a notification, also leaves full screen.
        if self.player_fullscreen
            && (self.state.active_tab != AppTab::Clips || self.selected_clip.is_none())
        {
            self.player_fullscreen = false;
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        }
        let fullscreen = self.player_fullscreen;

        let page = (self.state.active_tab, fullscreen);
        if self.page != page {
            self.page_from = (page.0 as i32 - self.page.0 as i32).signum() as f32;
            self.page = page;
            // Highlights of a page that opens are in place.
            self.clips_glide.forget();
            self.rail_glide.forget();
            self.page_since = Instant::now();
        }
        let section = self.settings.section;
        if self.section.0 != section {
            let from = (section as i32 - self.section.0 as i32).signum() as f32;
            self.section = (section, from);
        }
        self.thumbnails.begin_frame();
        let page_id = ("page", page.0 as usize);

        let content = match self.state.active_tab {
            _ if fullscreen => render_fullscreen_player(self, cx).into_any_element(),
            AppTab::Dashboard => render_dashboard(self, cx).into_any_element(),
            AppTab::Clips => render_clips(self, cx).into_any_element(),
            AppTab::Settings => render_settings(self, cx).into_any_element(),
        };

        div()
            .id("retrace-root")
            .track_focus(&self.hotkey_focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.active_hotkey_capture.is_some() {
                    this.handle_hotkey_capture_key_down(event, cx);
                } else {
                    this.handle_player_key(event, window, cx);
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg_window())
            .font_family(theme::FONT)
            .font_features(theme::tabular_digits())
            .text_color(theme::text_primary())
            .children((!fullscreen).then(|| self.render_top_nav(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(if fullscreen {
                        content
                    } else {
                        motion::page(
                            page_id,
                            point(self.page_from, 0.0),
                            div().flex().flex_col().size_full().child(content),
                        )
                        .into_any_element()
                    }),
            )
            .children(
                self.flight()
                    .map(|flight| flight.render(self.video_bounds.clone(), theme::radius())),
            )
    }
}

fn subscribe_setting_change(
    cx: &mut Context<RetraceApp>,
    entity: &Entity<InputState>,
    apply: impl Fn(&mut SettingsEditorState, String) + 'static,
) -> Subscription {
    cx.subscribe(entity, move |this, input, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            let val = input.read(cx).value().to_string();
            apply(&mut this.settings, val);
            this.settings.refresh_validation();
            cx.notify();
        }
    })
}

fn parse_optional_u32(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        // Invalid non-empty input maps to `Some(0)` so `validate_config` flags it clearly.
        Some(trimmed.parse::<u32>().unwrap_or(0))
    }
}

fn clip_ids(clips: &[ClipRecord]) -> Vec<i64> {
    clips.iter().map(|clip| clip.id).collect()
}

/// Tells the user where a deleted clip went.
fn deleted_clip_message(clip_name: &str) -> String {
    if cfg!(windows) {
        format!("Deleted {clip_name}. You can restore it from the Recycle Bin.")
    } else {
        format!("Deleted {clip_name}.")
    }
}
