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
    Animation, AnimationExt, AnyWindowHandle, AppContext, Bounds, Context, DismissEvent, Entity,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseMoveEvent, ParentElement,
    Pixels, Point, Render, RenderImage, Size, SpringAnimation, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, WindowBounds, div, point, px, relative,
};
use retrace_config::RetraceConfig;
use retrace_core::{ReplayState, tr};
use retrace_gallery::ClipRecord;
use retrace_ipc::{IpcRequest, IpcResponse};
use retrace_ui::ipc_client::{IpcBridge, IpcIncoming};
use retrace_ui::layout;
use retrace_ui::library::LibraryView;
use retrace_ui::player::{
    ClipPlayerController, ClipsFilterState, Mark, PlayerSnapshot, PlayerStatus, TimelineView,
    TrimRangeState,
};
use retrace_ui::settings::{
    HardwareInventory, HotkeyAvailabilityState, HotkeyCaptureSlot, SettingsEditorState,
    SettingsSection,
};
use retrace_ui::state::{AppTab, ConnectionStatus, UiAppState, default_data_dir};
use retrace_ui::theme;
use retrace_ui::trouble::{Problem, Remedy};
use retrace_ui::updates::LastUpdate;
use retrace_ui::window_state::WindowState;

use crate::clip_actions::{Trash, UNDO_TIME, Undo};
use crate::renaming::Renaming;
use crate::settings_actions::{ReplacedSettings, SettingsInputs};
use crate::trimming::TrimJob;
use crate::updating::UpdateDownload;
use crate::views::clips::{
    SpeedChoice, SpeedSelect, render_clips, render_fullscreen_player, speed_select,
};
use crate::views::dashboard::render_dashboard;
use crate::views::library::{
    Browser, DragOut, GroupChoices, SortChoice, group_choices, render_grid,
};
use crate::views::motion::{self, Flight, Glide, PlaybackMark, Shift, Thumbnails};
use crate::views::notices::NoticeBoard;
use crate::views::settings::render_settings;
use crate::views::setup::render_setup;
use crate::views::trimming::{render_closing, render_trim_status};
use crate::views::widgets::{mark, text_key};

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

/// How long the window waits for the engine to take over the last changes when it closes.
const CLOSE_PATIENCE: Duration = Duration::from_millis(500);

/// Part of the clip timeline being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimelineDrag {
    /// Left edge of the kept range.
    Start,
    /// Right edge of the kept range.
    End,
    /// Playback position.
    Playhead,
    /// Playback position on the bar for the whole match.
    Overview,
}

/// What fills the window below the tabs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Page {
    pub tab: AppTab,
    /// Whether the player fills the window and hides the tabs.
    pub fullscreen: bool,
    /// Whether the Clips page shows the grid.
    pub grid: bool,
}

/// Root GPUI view hosting the navigation chrome, background IPC bridge, clip gallery/player,
/// and active tab view.
pub struct RetraceApp {
    /// Decoupled view-model state driving all views.
    pub state: UiAppState,
    pub(crate) window: AnyWindowHandle,
    /// The language setting that the texts on screen follow.
    pub(crate) language: String,
    /// Whether the first steps are on screen instead of everything else.
    pub(crate) setup_open: bool,
    /// Whether the window closes once the clip is trimmed.
    pub(crate) closing: bool,
    pub(crate) ipc: Option<IpcBridge>,
    pub(crate) data_dir: PathBuf,
    _ipc_poller: Option<Task<()>>,
    _player_poller: Option<Task<()>>,
    pub(crate) _gallery_task: Option<Task<()>>,
    pub(crate) _clips_query_task: Option<Task<()>>,
    /// Set once this window has looked for a new version.
    pub(crate) update_task: Option<Task<()>>,
    pub(crate) update_download: UpdateDownload,
    /// How the last update went, until the user has read it.
    pub(crate) last_update: Option<LastUpdate>,
    _subscriptions: Vec<Subscription>,

    // Clip Gallery, D3D11VA Player & Trimmer state
    pub(crate) clips_filter: ClipsFilterState,
    pub(crate) library: Browser,
    /// Every app with clips and how many it has.
    pub(crate) clips_apps: Vec<(String, u64)>,
    /// How many clips were saved without a key press.
    pub(crate) clips_automatic: u64,
    /// How many matches there are.
    pub(crate) clips_matches: u64,
    pub(crate) clips_group_select: Entity<SelectState<GroupChoices>>,
    /// Whether [`Self::clips_group_select`] still has to take over the clips or the filter.
    pub(crate) clips_group_select_stale: bool,
    pub(crate) clips_notices: NoticeBoard,
    pub(crate) clips_loading: bool,
    pub(crate) selected_clip: Option<ClipRecord>,
    pub(crate) trim_state: Option<TrimRangeState>,
    pub(crate) player: ClipPlayerController,
    pub(crate) player_snapshot: PlayerSnapshot,
    /// Why the selected clip does not play.
    pub(crate) player_problem: Option<Problem>,
    pub(crate) player_frame: Option<Arc<RenderImage>>,
    /// When the first frame of the selected clip came.
    pub(crate) player_frame_since: Option<Instant>,
    pending_drop_images: Vec<Arc<RenderImage>>,
    pub(crate) page: Page,
    page_since: Instant,
    /// The side that the page came from, see [`motion::page`].
    page_from: f32,
    nav_glide: Glide,
    /// The settings section on screen and the side that it came from.
    pub(crate) section: (SettingsSection, f32),
    pub(crate) rail_glide: Glide,
    pub(crate) dashboard_notices: NoticeBoard,
    pub(crate) settings_notices: NoticeBoard,
    pub(crate) recent_shift: Option<Shift>,
    pub(crate) thumbnails: Thumbnails,
    /// The thumbnail on its way to the player.
    pub(crate) flight: Option<Flight>,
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
    /// What the last action with clips did, or why it did not work.
    pub(crate) clips_notice: Option<Result<String, Problem>>,
    /// Set while the clips folder cannot be reached and there are clips in it.
    pub(crate) folder_problem: Option<Problem>,
    pub(crate) trim_job: Option<TrimJob>,
    /// Deleted clips that can still come back.
    pub(crate) trash: Option<Trash>,
    /// Clips whose files are on their way to the Recycle Bin.
    pub(crate) deleting: Vec<ClipRecord>,
    /// What could be undone last and its motion, kept while the way back leaves.
    last_undoable: Cell<(Undo, usize)>,
    /// The clip under the pressed pointer.
    pub(crate) drag_out: Option<DragOut>,
    /// When the last arrow key moved the playback position, and where to.
    pub(crate) last_seek: Option<(Instant, u64)>,
    /// The mark that was jumped to last.
    pub(crate) last_mark: Option<Mark>,
    pub(crate) clips_search_input: Entity<InputState>,
    pub(crate) renaming: Renaming,
    pub(crate) volume_slider: Entity<SliderState>,
    pub(crate) speed_select: Entity<SpeedSelect>,
    pub(crate) scrub_preview_ms: Option<u64>,
    pub(crate) timeline_drag: Option<TimelineDrag>,
    /// Whether playback goes on when the playhead is let go.
    scrub_resumes: bool,
    /// Where the visible part of a match starts on the timeline.
    pub(crate) timeline_start_ms: u64,
    /// Place of the bar for the whole match.
    pub(crate) overview_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Window bounds of the clip timeline, recorded on every layout for hit testing.
    pub(crate) timeline_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) clips_synced_once: bool,
    /// When set, the next gallery reload automatically selects and loads this clip ID.
    pub(crate) pending_select_clip_id: Option<i64>,

    // Settings Editor state, text inputs, and interactive hotkey capture
    pub(crate) settings: SettingsEditorState,
    pub(crate) settings_inputs_need_sync: bool,
    /// A field that is empty from the next frame on.
    pub(crate) input_to_clear: Option<Entity<InputState>>,
    pub(crate) inputs: SettingsInputs,
    pub(crate) replaced_settings: Option<ReplacedSettings>,
    /// Whether the next save only brings back what there was.
    pub(crate) undoing_settings: bool,
    pub(crate) active_hotkey_capture: Option<HotkeyCaptureSlot>,
    pub(crate) hotkey_focus_handle: FocusHandle,
    pub(crate) hotkey_capture_error: Option<(HotkeyCaptureSlot, String)>,
    pub(crate) hotkey_availability: HashMap<HotkeyCaptureSlot, (String, HotkeyAvailabilityState)>,
}

impl RetraceApp {
    /// Constructs the root application view, connects the background IPC worker, initializes
    /// gallery/player widgets, and schedules initial asynchronous gallery loads.
    ///
    /// `config` has the settings from their file, if it is there and can be read.
    pub fn new(config: Option<RetraceConfig>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut state = UiAppState::new();
        if let Some(config) = config {
            state.apply_config(config);
        }
        let data_dir = default_data_dir();

        let ipc = match IpcBridge::spawn_default() {
            Ok(bridge) => Some(bridge),
            Err(err) => {
                tracing::error!(error = %err, "failed to spawn background IPC worker");
                state.set_connection_status(ConnectionStatus::Off);
                None
            }
        };

        let clips_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("Search", "Ara")));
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
                        this.clips_filter.set_search_query(query);
                        this.apply_filter(cx);
                    }
                }
            },
        );

        let clips_group_select = cx.new(|cx| {
            SelectState::new(group_choices(&[], 0, false), None, window, cx).searchable(true)
        });
        let group_select_sub = cx.subscribe(
            &clips_group_select,
            |this, _, event: &SelectEvent<GroupChoices>, cx| {
                let SelectEvent::Confirm(group) = event;
                this.set_clips_group(group.clone().unwrap_or_default(), cx);
            },
        );

        let view = LibraryView::load(&data_dir);
        let sort_select = Browser::sort_select(view.sort, window, cx);
        let sort_sub = cx.subscribe(
            &sort_select,
            |this, _, event: &SelectEvent<Vec<SortChoice>>, cx| {
                if let SelectEvent::Confirm(Some(sort)) = event {
                    this.set_clips_sort(*sort, cx);
                }
            },
        );

        let speed_select = speed_select(window, cx);
        let speed_sub = cx.subscribe(
            &speed_select,
            |this, _, event: &SelectEvent<Vec<SpeedChoice>>, cx| {
                if let SelectEvent::Confirm(Some(speed)) = event {
                    this.set_speed(*speed, cx);
                }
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
        let inputs = SettingsInputs::new(window, cx);
        let hotkey_focus_handle = cx.focus_handle();

        let mut subscriptions = vec![search_sub, group_select_sub, sort_sub, speed_sub, vol_sub];
        // After a choice, keys go to the page again.
        subscriptions.push(cx.subscribe_in(
            &clips_group_select,
            window,
            |this, _, _: &DismissEvent, window, cx| this.hotkey_focus_handle.focus(window, cx),
        ));
        subscriptions.push(cx.subscribe_in(
            &sort_select,
            window,
            |this, _, _: &DismissEvent, window, cx| this.hotkey_focus_handle.focus(window, cx),
        ));
        subscriptions.push(cx.subscribe_in(
            &speed_select,
            window,
            |this, _, _: &DismissEvent, window, cx| this.hotkey_focus_handle.focus(window, cx),
        ));
        subscriptions.push(cx.observe_window_bounds(window, |this, window, cx| {
            this.remember_window(window, cx);
        }));
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            motion::follow_window(window, cx);
            // The files may have changed while the user was in another program.
            if window.is_window_active() && this.state.active_tab != AppTab::Settings {
                this.refresh_gallery(true, cx);
            }
        }));
        motion::follow_window(window, cx);
        let app = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            app.update(cx, |app, cx| app.may_close(cx)).unwrap_or(true)
        });
        hotkey_focus_handle.focus(window, cx);
        subscriptions.extend(inputs.subscribe(cx));

        let player = ClipPlayerController::new();
        let player_snapshot = player.snapshot();

        let mut app = Self {
            window: window.window_handle(),
            language: state.config.general.language.clone(),
            setup_open: !state.config.general.setup_done,
            closing: false,
            state,
            ipc,
            data_dir,
            _ipc_poller: None,
            _player_poller: None,
            _gallery_task: None,
            _clips_query_task: None,
            update_task: None,
            update_download: UpdateDownload::default(),
            last_update: retrace_ui::updates::last_update(),
            _subscriptions: subscriptions,
            clips_filter: ClipsFilterState::default(),
            library: Browser::new(view, sort_select),
            clips_apps: Vec::new(),
            clips_automatic: 0,
            clips_matches: 0,
            clips_group_select,
            clips_group_select_stale: false,
            clips_notices: NoticeBoard::default(),
            clips_loading: false,
            selected_clip: None,
            trim_state: None,
            player,
            player_snapshot,
            player_problem: None,
            player_frame: None,
            player_frame_since: None,
            page: Page::default(),
            page_since: Instant::now(),
            page_from: 0.0,
            nav_glide: Glide::default(),
            section: (SettingsSection::General, 0.0),
            rail_glide: Glide::default(),
            dashboard_notices: NoticeBoard::default(),
            settings_notices: NoticeBoard::default(),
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
            clips_notice: None,
            folder_problem: None,
            trim_job: None,
            trash: None,
            deleting: Vec::new(),
            last_undoable: Cell::new((Undo::Settings, 0)),
            drag_out: None,
            last_seek: None,
            last_mark: None,
            clips_search_input,
            renaming: Renaming::new(window, cx),
            volume_slider,
            speed_select,
            scrub_preview_ms: None,
            timeline_drag: None,
            scrub_resumes: false,
            timeline_start_ms: 0,
            overview_bounds: Rc::default(),
            timeline_bounds: Rc::default(),
            clips_synced_once: false,
            pending_select_clip_id: None,
            settings,
            settings_inputs_need_sync: true,
            input_to_clear: None,
            inputs,
            replaced_settings: None,
            undoing_settings: false,
            active_hotkey_capture: None,
            hotkey_focus_handle,
            hotkey_capture_error: None,
            hotkey_availability: HashMap::new(),
        };

        app.refresh_recent_clips(cx);
        // The user may have deleted or added files while this window was closed.
        app.refresh_gallery(true, cx);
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
                        let prev_output_dir = app.state.config.replay.output_dir.clone();

                        let Some(ipc) = app.ipc.as_mut() else {
                            return false;
                        };
                        let mut drained = Vec::new();
                        while let Some(msg) = ipc.try_recv() {
                            drained.push(msg);
                        }
                        for msg in drained {
                            app.handle_ipc_incoming(msg, cx);
                            changed = true;
                        }
                        app.save_due_settings(cx);

                        let output_dir_changed =
                            prev_output_dir != app.state.config.replay.output_dir;
                        if app.state.config_loaded {
                            app.keep_up_to_date(cx);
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
                            && (app.timeline_drag.is_some()
                                || matches!(
                                    app.player_snapshot.status,
                                    PlayerStatus::Playing | PlayerStatus::Loading
                                ));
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
                                *trim = TrimRangeState::new(
                                    next_snap.duration_ms,
                                    names,
                                    clip.full_match,
                                );
                            }
                            app.player_snapshot = next_snap;
                            app.explain_playback();
                            if app.timeline_drag.is_none() {
                                app.follow_playhead();
                            }
                            changed = true;
                        }
                        // It shows how far it is.
                        changed |= app.trim_job.is_some();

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

    /// Does what must not get lost when the window closes.
    pub(crate) fn finish_before_close(&mut self) {
        self.save_window_state();
        self.empty_trash_now();
        self.save_settings_before_close();
        if let Some(ipc) = &mut self.ipc {
            ipc.close(CLOSE_PATIENCE);
        }
    }

    /// Looks for the reason if the selected clip does not play.
    pub(crate) fn explain_playback(&mut self) {
        let clip = self.selected_clip.as_ref();
        self.player_problem = match (&self.player_snapshot.status, clip) {
            (PlayerStatus::Error(text), Some(clip)) => {
                let missing = Problem::missing_files([clip]);
                Some(missing.unwrap_or_else(|| Problem::new(text.clone())))
            }
            _ => None,
        };
    }

    /// Asks the engine for something. Returns whether it was sent.
    pub(crate) fn request(&self, request: IpcRequest) -> bool {
        self.state.connection_status.is_connected()
            && self
                .ipc
                .as_ref()
                .is_some_and(|ipc| ipc.send_request(request))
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

    pub(crate) fn next_motion(&mut self) -> usize {
        self.motions += 1;
        self.motions
    }

    /// Lets the clip's thumbnail grow into the player from where it is on screen.
    pub(crate) fn fly_to_player(&mut self, clip: &ClipRecord, cx: &Context<Self>) {
        self.end_flight();
        if cx.reduce_motion() {
            return;
        }
        if let (Some(thumbnail), Some(from)) =
            (self.thumbnails.file(clip), self.thumbnails.place(clip.id))
        {
            self.flight = Some(Flight {
                thumbnail,
                thumbnails: self.thumbnails.clone(),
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
    pub(crate) fn drop_image(&mut self, frame: Option<Arc<RenderImage>>) {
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

    pub(crate) fn show_player_controls(&mut self, cx: &mut Context<Self>) {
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
        let view = self.timeline_view();
        let Some(trim) = self
            .trim_state
            .as_ref()
            .filter(|_| width > 0.0 && view.span_ms > 0)
        else {
            return;
        };
        let offset = f32::from(x - bounds.origin.x);
        // Handles sit inside the kept range, so each is grabbed from its inner side.
        let from_start = offset - view.ratio(trim.start_ms) * width;
        let from_end = view.ratio(trim.end_ms) * width - offset;
        let drag = if (-4.0..=GRAB_PX).contains(&from_start) {
            TimelineDrag::Start
        } else if (-4.0..=GRAB_PX).contains(&from_end) {
            TimelineDrag::End
        } else {
            TimelineDrag::Playhead
        };
        self.begin_drag(drag, x, cx);
    }

    /// Starts moving the playback position over the whole match.
    pub(crate) fn begin_overview_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.clip_duration_ms() > 0 {
            self.begin_drag(TimelineDrag::Overview, x, cx);
        }
    }

    fn begin_drag(&mut self, drag: TimelineDrag, x: Pixels, cx: &mut Context<Self>) {
        self.timeline_drag = Some(drag);
        let moves_playhead = matches!(drag, TimelineDrag::Playhead | TimelineDrag::Overview);
        self.scrub_resumes = moves_playhead && self.player_snapshot.is_playing();
        if self.scrub_resumes {
            self.player.pause();
        }
        self.update_timeline_drag(x, cx);
    }

    /// Moves whatever [`Self::begin_timeline_drag`] picked up to the pointer.
    pub(crate) fn update_timeline_drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(drag) = self.timeline_drag else {
            return;
        };
        let (bounds, view) = if drag == TimelineDrag::Overview {
            let whole = TimelineView::new(self.clip_duration_ms(), false, 0);
            (self.overview_bounds.get(), whole)
        } else {
            (self.timeline_bounds.get(), self.timeline_view())
        };
        let ratio = f32::from(x - bounds.origin.x) / f32::from(bounds.size.width).max(1.0);
        let ms = view.at(ratio);
        match (drag, self.trim_state.as_mut()) {
            (TimelineDrag::Start, Some(trim)) => trim.set_start_ms(ms),
            (TimelineDrag::End, Some(trim)) => trim.set_end_ms(ms),
            _ if self.scrub_preview_ms == Some(ms) => {}
            _ => {
                self.scrub_preview_ms = Some(ms);
                // The player skips places that it has no time for.
                self.player.seek_ms(ms);
                if drag == TimelineDrag::Overview {
                    self.follow_playhead();
                }
            }
        }
        cx.notify();
    }

    /// Finishes a timeline drag. The player goes on if it was playing.
    pub(crate) fn end_timeline_drag(&mut self, cx: &mut Context<Self>) {
        if self.timeline_drag.take().is_none() {
            return;
        }
        if self.scrub_preview_ms.take().is_some() {
            if std::mem::take(&mut self.scrub_resumes) {
                self.player.play();
            }
            self.player_snapshot = self.player.snapshot();
        }
        cx.notify();
    }

    fn handle_ipc_incoming(&mut self, msg: IpcIncoming, cx: &mut Context<Self>) {
        match msg {
            IpcIncoming::Status(status) => {
                self.state.set_connection_status(status);
                if status.is_connected() {
                    self.request(IpcRequest::ListHardware);
                } else {
                    self.hotkey_availability.clear();
                }
            }
            IpcIncoming::Event(event) => {
                self.state.apply_event(event);
            }
            IpcIncoming::Response { request, response } => {
                self.handle_ipc_response(*request, *response, cx);
            }
            // The page says that the engine is off, so only what was lost needs a message.
            IpcIncoming::RequestFailed { request } => match *request {
                IpcRequest::SaveReplay { .. } => {
                    self.state.save_in_flight = false;
                    self.state.problem = Some(Problem {
                        text: tr(
                            "The engine stopped before it saved the clip.",
                            "Kayıt motoru klibi kaydedemeden kapandı.",
                        )
                        .to_string(),
                        remedy: Some(Remedy::StartEngine),
                    });
                }
                IpcRequest::UpdateConfig(_) => self.settings.mark_save_lost(),
                _ => {}
            },
            IpcIncoming::LaunchFailed => self.engine_missing(),
        }
    }

    fn handle_ipc_response(
        &mut self,
        request: IpcRequest,
        response: IpcResponse,
        cx: &mut Context<Self>,
    ) {
        match response {
            IpcResponse::Ok => match request {
                IpcRequest::UpdateConfig(config) => self.settings_saved(config, cx),
                IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                    self.state.finish_buffer_toggle();
                    self.state.problem = None;
                }
                _ => {}
            },
            IpcResponse::Status(tel) => {
                self.state
                    .apply_event(retrace_ipc::EngineEvent::TelemetryTick(tel));
            }
            IpcResponse::Config(config) => {
                self.state.apply_config(config.clone());
                self.state.config_synced = true;
                self.settings_inputs_need_sync |= !self.settings.dirty;
                self.settings.hydrate_from_engine(config);
            }
            IpcResponse::ReplaySaved { .. } => {
                self.state.save_in_flight = false;
                self.state.problem = None;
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
                        tr(
                            "Another program already uses this shortcut.",
                            "Bu kısayolu zaten başka bir program kullanıyor.",
                        )
                        .to_string()
                    }))
                };
                for (candidate, state) in self.hotkey_availability.values_mut() {
                    if candidate.eq_ignore_ascii_case(&hotkey) {
                        *state = next_state.clone();
                    }
                }
            }
            IpcResponse::Error { code, message } => {
                tracing::warn!(code, message, "the engine refused a request");
                match request {
                    IpcRequest::UpdateConfig(config) => {
                        self.settings_rejected(config, message);
                        return;
                    }
                    IpcRequest::SaveReplay { .. } => self.state.save_in_flight = false,
                    IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                        self.state.finish_buffer_toggle();
                    }
                    IpcRequest::OpenClipsFolder | IpcRequest::ToggleMicMute => {}
                    // The user did not ask for the rest.
                    _ => return,
                }
                self.state.problem = Some(Problem::from_engine(&code, message));
            }
        }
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
                trim.mark_start(pos_ms);
            } else {
                trim.mark_end(pos_ms);
            }
            cx.notify();
        }
    }

    pub(crate) fn save_replay(&mut self, cx: &mut Context<Self>) {
        if self.state.save_in_flight {
            return;
        }
        self.state.save_in_flight = self.request(IpcRequest::SaveReplay {
            duration_override_secs: None,
        });
        cx.notify();
    }

    pub(crate) fn toggle_buffer(&mut self, cx: &mut Context<Self>) {
        if self.state.buffer_toggle_in_flight {
            return;
        }
        let (request, target) = match self.state.telemetry.state {
            ReplayState::Buffering | ReplayState::Recovering => {
                (IpcRequest::StopBuffer, ReplayState::Stopped)
            }
            ReplayState::Stopped | ReplayState::Error => {
                (IpcRequest::StartBuffer, ReplayState::Buffering)
            }
        };
        if self.request(request) {
            self.state.begin_buffer_toggle(target);
            cx.notify();
        }
    }

    pub(crate) fn open_clips_folder(&mut self, cx: &mut Context<Self>) {
        self.request(IpcRequest::OpenClipsFolder);
        cx.notify();
    }

    pub(crate) fn toggle_mic_mute(&mut self) {
        self.request(IpcRequest::ToggleMicMute);
    }

    /// The way back after deleting clips or changing settings, in the bar at the top where it covers nothing.
    fn render_undo(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let undoable = self.undoable();
        if let Some(undoable) = undoable {
            self.last_undoable.set(undoable);
        }
        let (done, seq) = self.last_undoable.get();
        let label = match done {
            Undo::Clips(1) => tr("Clip deleted", "Klip silindi").to_string(),
            Undo::Clips(count) => tr!("{count} clips deleted", "{count} klip silindi"),
            Undo::Matches(1) => tr("Match deleted", "Maç silindi").to_string(),
            Undo::Matches(count) => tr!("{count} matches deleted", "{count} maç silindi"),
            Undo::Settings => tr("Saved", "Kaydedildi").to_string(),
        };
        let time_left = div()
            .absolute()
            .left_0()
            .bottom_0()
            .h(px(2.0))
            .bg(theme::text_secondary());
        let bar = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(theme::space_sm()))
            .h(px(36.0))
            .pl(px(14.0))
            .pr(px(1.0))
            .rounded(px(theme::radius()))
            .overflow_hidden()
            .bg(theme::bg_window())
            .child(div().text_sm().child(label))
            .child(
                text_key("undo-btn", tr("Undo", "Geri al"))
                    .tooltip("Ctrl+Z")
                    .text_color(theme::text_primary())
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .children(undoable.map(|_| {
                time_left.with_animation(
                    ("undo-time", seq),
                    Animation::new(UNDO_TIME).with_max_fps(30.0),
                    |line, t| line.w(relative(1.0 - t)),
                )
            }));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_end()
            .pr(px(theme::space_lg()))
            .overflow_hidden()
            .child(bar.with_spring(
                "undo-slide",
                SpringAnimation::new(motion::SLIDE).to(if undoable.is_some() { 1.0 } else { 0.0 }),
                |bar, shown: f32| bar.top(px(layout::NAV_HEIGHT * (shown - 1.0))),
            ))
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
                            this.open_clips_tab(None, cx);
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

        let off = self.state.connection_status == ConnectionStatus::Off;
        // The other pages have this key next to what they say about the engine.
        let status = if off && self.state.active_tab == AppTab::Clips {
            text_key("nav-start-engine", Remedy::StartEngine.label())
                .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx)))
                .into_any_element()
        } else {
            div()
                .text_size(px(13.0))
                .text_color(theme::text_secondary())
                .child(self.state.status_word())
                .into_any_element()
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
            .child(self.render_undo(cx))
            .children(render_trim_status(self, cx))
            .child(div().flex_shrink_0().child(status))
    }
}

impl Render for RetraceApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::apply_ui_config(&self.settings.draft.ui, cx);
        self.follow_language(window, cx);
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
        if std::mem::take(&mut self.clips_group_select_stale) {
            let choices = group_choices(
                &self.clips_apps,
                self.clips_automatic,
                self.clips_filter.matches,
            );
            let chosen = self.clips_filter.group.clone();
            self.clips_group_select.update(cx, |select, cx| {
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

        let page = Page {
            tab: self.state.active_tab,
            fullscreen,
            grid: self.state.active_tab == AppTab::Clips && self.library.grid,
        };
        if self.page != page {
            self.page_from = (page.tab as i32 - self.page.tab as i32).signum() as f32;
            self.page = page;
            // Highlights of a page that opens are in place.
            self.library.forget_highlight();
            self.rail_glide.forget();
            self.page_since = Instant::now();
        }
        if page.tab == AppTab::Clips && self.library.advance_scroll() {
            window.request_animation_frame();
        }
        let section = self.settings.section;
        if self.section.0 != section {
            let from = (section as i32 - self.section.0 as i32).signum() as f32;
            self.section = (section, from);
        }
        self.thumbnails.begin_frame(window, cx);
        let page_id = if self.setup_open {
            ("setup", 0)
        } else {
            ("page", 2 * page.tab as usize + usize::from(page.grid))
        };

        let content = match self.state.active_tab {
            _ if self.setup_open => render_setup(self, cx).into_any_element(),
            _ if fullscreen => render_fullscreen_player(self, cx).into_any_element(),
            AppTab::Dashboard => render_dashboard(self, cx).into_any_element(),
            AppTab::Clips if page.grid => render_grid(self, cx).into_any_element(),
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
                    this.handle_clips_key(event, window, cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.pointer_dragged(event, cx);
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg_window())
            .font_family(theme::FONT)
            .font_features(theme::tabular_digits())
            .text_color(theme::text_primary())
            .children((!fullscreen && !self.setup_open).then(|| self.render_top_nav(cx)))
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
            .children(self.closing.then(|| render_closing(self, cx)))
    }
}
