//! Root GPUI application view (`RetraceApp`), top navigation bar, gallery/player orchestration,
//! and IPC polling loop.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    RenderImage, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use retrace_gallery::ClipRecord;
use retrace_ipc::{IpcRequest, IpcResponse};
use retrace_ui::ipc_client::{IpcBridge, IpcIncoming};
use retrace_ui::player::{
    ClipPlayerController, ClipsFilterState, PlayerSnapshot, PlayerStatus, TrimRangeState,
    copy_file_to_clipboard, decoded_frame_to_render_image, delete_clip_from_store,
    load_gallery_snapshot, reveal_in_file_manager, trim_and_register_clip,
};
use retrace_ui::state::{
    AppTab, ConnectionStatus, UiAppState, default_data_dir, format_bytes, format_duration_ms,
    load_recent_clips_from_store,
};
use retrace_ui::theme;

use crate::views::clips::render_clips;
use crate::views::dashboard::render_dashboard;

/// Interval used to drain incoming IPC messages onto the GPUI loop.
const IPC_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// Active player frame polling cadence (~60 FPS) while playing or loading on the Clips tab.
const PLAYER_POLL_ACTIVE: Duration = Duration::from_millis(16);

/// Relaxed idle poll cadence when paused or on another tab to keep CPU usage near zero.
const PLAYER_POLL_IDLE: Duration = Duration::from_millis(120);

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
    _subscriptions: Vec<Subscription>,

    // Clip Gallery, D3D11VA Player & Trimmer state
    pub(crate) clips_filter: ClipsFilterState,
    pub(crate) clips_list: Vec<ClipRecord>,
    pub(crate) clips_app_names: Vec<String>,
    pub(crate) clips_loading: bool,
    pub(crate) selected_clip: Option<ClipRecord>,
    pub(crate) trim_state: Option<TrimRangeState>,
    pub(crate) player: ClipPlayerController,
    pub(crate) player_snapshot: PlayerSnapshot,
    pub(crate) player_frame: Option<Arc<RenderImage>>,
    pending_drop_images: Vec<Arc<RenderImage>>,
    pub(crate) clips_status_banner: Option<(bool, String)>,
    pub(crate) trim_in_flight: bool,
    pub(crate) delete_confirm_id: Option<i64>,
    pub(crate) clips_search_input: Entity<InputState>,
    pub(crate) scrub_slider: Entity<SliderState>,
    pub(crate) volume_slider: Entity<SliderState>,
    pub(crate) scrub_preview_ms: Option<u64>,
    scrub_dragging: bool,
    last_slider_duration_ms: Option<u64>,
    last_slider_pos_ms: Option<u64>,
    clips_synced_once: bool,
    /// When set, the next gallery reload automatically selects and loads this clip ID.
    pending_select_clip_id: Option<i64>,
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
            cx.new(|cx| InputState::new(window, cx).placeholder("Klip veya oyun ara..."));
        let scrub_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(100.0)
                .default_value(0.0)
        });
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
                        this.refresh_gallery(false, cx);
                    }
                }
            },
        );

        let scrub_sub = cx.subscribe_in(
            &scrub_slider,
            window,
            |this, _, event: &SliderEvent, _, cx| match event {
                SliderEvent::Change(val) => {
                    this.scrub_dragging = true;
                    this.scrub_preview_ms = Some(val.end().max(0.0).round() as u64);
                    cx.notify();
                }
                SliderEvent::Release(val) => {
                    let target_ms = val.end().max(0.0).round() as u64;
                    this.scrub_dragging = false;
                    this.scrub_preview_ms = None;
                    this.last_slider_pos_ms = Some(target_ms);
                    this.player.seek_ms(target_ms);
                    this.player_snapshot = this.player.snapshot();
                    cx.notify();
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

        let player = ClipPlayerController::new();
        let player_snapshot = player.snapshot();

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
            _subscriptions: vec![search_sub, scrub_sub, vol_sub],
            clips_filter: ClipsFilterState::default(),
            clips_list: Vec::new(),
            clips_app_names: Vec::new(),
            clips_loading: false,
            selected_clip: None,
            trim_state: None,
            player,
            player_snapshot,
            player_frame: None,
            pending_drop_images: Vec::new(),
            clips_status_banner: None,
            trim_in_flight: false,
            delete_confirm_id: None,
            clips_search_input,
            scrub_slider,
            volume_slider,
            scrub_preview_ms: None,
            scrub_dragging: false,
            last_slider_duration_ms: None,
            last_slider_pos_ms: None,
            clips_synced_once: false,
            pending_select_clip_id: None,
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

                        if app.state.last_saved_seq != prev_saved_seq {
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

                        if let Some(raw_frame) = app.player.take_latest_frame()
                            && let Some(render_img) = decoded_frame_to_render_image(&raw_frame)
                        {
                            if let Some(old) = app.player_frame.replace(render_img) {
                                // Cap pending drops in case window isn't actively repainting.
                                if app.pending_drop_images.len() < 8 {
                                    app.pending_drop_images.push(old);
                                }
                            }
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

    fn sync_scrub_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let duration_ms = self
            .player_snapshot
            .duration_ms
            .max(self.selected_clip.as_ref().map_or(0, |c| c.duration_ms));
        if self.last_slider_duration_ms != Some(duration_ms) {
            self.last_slider_duration_ms = Some(duration_ms);
            let max_val = duration_ms.max(1) as f32;
            self.scrub_slider.update(cx, |s, cx| {
                s.set_max(max_val, window, cx);
            });
        }
        if !self.scrub_dragging {
            let pos_ms = self.player_snapshot.position_ms.min(duration_ms);
            if self.last_slider_pos_ms != Some(pos_ms) {
                self.last_slider_pos_ms = Some(pos_ms);
                self.scrub_slider.update(cx, |s, cx| {
                    s.set_value(pos_ms as f32, window, cx);
                });
            }
        }
    }

    fn handle_ipc_incoming(&mut self, msg: IpcIncoming) {
        match msg {
            IpcIncoming::Status(status) => {
                let became_connected =
                    !self.state.connection_status.is_connected() && status.is_connected();
                self.state.set_connection_status(status);
                if became_connected {
                    self.state.last_error_banner = None;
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
                    self.state.apply_config(cfg);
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
                self.state.apply_config(cfg);
            }
            IpcResponse::ReplaySaved { .. } => {
                self.state.save_in_flight = false;
                self.state.last_error_banner = None;
            }
            IpcResponse::Hardware { .. } => {}
            IpcResponse::Error { code, message } => {
                match request {
                    IpcRequest::SaveReplay { .. } => self.state.save_in_flight = false,
                    IpcRequest::StartBuffer | IpcRequest::StopBuffer => {
                        self.state.finish_buffer_toggle();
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
                        app.state.set_recent_clips(clips);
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
                        app.clips_list = snapshot.clips;
                        app.clips_app_names = snapshot.app_names;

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
                            Some((true, format!("Galeri yüklenemedi: {err}")));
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

    pub(crate) fn set_clips_app_filter(
        &mut self,
        app_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.clips_filter.set_selected_app(app_name);
        self.refresh_gallery(false, cx);
    }

    pub(crate) fn select_gallery_clip(&mut self, clip: ClipRecord, cx: &mut Context<Self>) {
        self.state.selected_clip_id = Some(clip.id);
        self.delete_confirm_id = None;
        self.scrub_dragging = false;
        self.scrub_preview_ms = None;
        let same_path = self
            .selected_clip
            .as_ref()
            .is_some_and(|c| c.file_path == clip.file_path);

        self.trim_state = Some(TrimRangeState::for_clip(
            clip.duration_ms,
            clip.audio_track_names.clone(),
        ));
        let path = clip.file_path.clone();
        self.selected_clip = Some(clip);

        if !same_path {
            if let Some(old) = self.player_frame.take()
                && self.pending_drop_images.len() < 8
            {
                self.pending_drop_images.push(old);
            }
            self.last_slider_duration_ms = None;
            self.last_slider_pos_ms = None;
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

    pub(crate) fn start_lossless_trim(&mut self, cx: &mut Context<Self>) {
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

        self.trim_in_flight = true;
        self.clips_status_banner = Some((false, "Kayıpsız kırpma işlemi sürüyor...".to_string()));
        cx.notify();

        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_and_register_clip(&data_dir, &src, &app_name, start_us, end_us, audio_mode)
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.trim_in_flight = false;
                match res {
                    Ok((trim_result, new_record)) => {
                        app.clips_status_banner = Some((
                            false,
                            format!(
                                "✓ Kırpıldı: {} • {} • {}",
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
                        app.clips_status_banner = Some((true, format!("Kırpma başarısız: {err}")));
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
                    format!(
                        "✓ '{}' panoya kopyalandı (Ctrl+V ile Discord'a yapıştırabilirsiniz).",
                        clip.file_name
                    ),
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
        self.scrub_dragging = false;
        self.scrub_preview_ms = None;
        self.last_slider_duration_ms = None;
        self.last_slider_pos_ms = None;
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
                        app.clips_status_banner =
                            Some((false, format!("✓ '{clip_name}' silindi.")));
                        app.refresh_gallery(false, cx);
                        app.refresh_recent_clips(cx);
                    }
                    Err(err) => {
                        app.clips_status_banner = Some((true, format!("Klip silinemedi: {err}")));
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

    pub(crate) fn open_clips_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(ipc) = &self.ipc {
            ipc.send_request(IpcRequest::OpenClipsFolder);
        }
        cx.notify();
    }

    fn render_top_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let conn_color = match self.state.connection_status {
            ConnectionStatus::Connected => theme::hex(theme::STATUS_ACTIVE),
            ConnectionStatus::Connecting => theme::hex(theme::STATUS_RECOVERING),
            ConnectionStatus::Disconnected => theme::hex(theme::STATUS_STOPPED),
            ConnectionStatus::Error(_) => theme::hex(theme::STATUS_ERROR),
        };

        let tabs = [AppTab::Dashboard, AppTab::Clips, AppTab::Settings]
            .into_iter()
            .map(|tab| {
                let active = self.state.active_tab == tab;
                let (bg, border, fg) = if active {
                    (
                        theme::hexa(theme::ACCENT_BRAND_BG),
                        theme::hexa(theme::ACCENT_BRAND_BORDER),
                        theme::hex(theme::TEXT_PRIMARY),
                    )
                } else {
                    (
                        theme::hex(theme::BG_NAV),
                        theme::hex(theme::BG_NAV),
                        theme::hex(theme::TEXT_SECONDARY),
                    )
                };

                div()
                    .id(("nav-tab", tab as usize))
                    .px(px(theme::SPACE_LG))
                    .py(px(7.0))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .text_sm()
                    .font_weight(if active {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.bg(theme::hex(theme::BG_ELEVATED))
                                .text_color(theme::hex(theme::TEXT_PRIMARY))
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if tab == AppTab::Clips {
                            this.open_clips_tab(this.state.selected_clip_id, cx);
                        } else {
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

        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(56.0))
            .px(px(theme::SPACE_XL))
            .bg(theme::hex(theme::BG_NAV))
            .border_b_1()
            .border_color(theme::hex(theme::BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_SM + 2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(theme::hex(theme::ACCENT_BRAND))
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme::hex(theme::TEXT_PRIMARY))
                            .child("R"),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme::hex(theme::TEXT_PRIMARY))
                            .child("Retrace"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .children(tabs),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(theme::SPACE_MD))
                    .py(px(5.0))
                    .rounded(px(theme::RADIUS_PILL))
                    .bg(theme::hex(theme::BG_CARD))
                    .border_1()
                    .border_color(theme::hex(theme::BORDER_SUBTLE))
                    .child(
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded(px(theme::RADIUS_PILL))
                            .bg(conn_color),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::hex(theme::TEXT_SECONDARY))
                            .child(self.state.connection_status.label().to_string()),
                    ),
            )
    }

    fn render_placeholder_tab(&self, title: &'static str, detail: String) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_1()
            .gap(px(theme::SPACE_SM))
            .p(px(theme::SPACE_XL))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .p(px(theme::SPACE_XL))
                    .rounded(px(theme::RADIUS_LG))
                    .bg(theme::hex(theme::BG_CARD))
                    .border_1()
                    .border_color(theme::hex(theme::BORDER_SUBTLE))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(theme::hex(theme::TEXT_PRIMARY))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::hex(theme::TEXT_SECONDARY))
                            .child(detail),
                    ),
            )
    }
}

impl Render for RetraceApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for stale in self.pending_drop_images.drain(..) {
            let _ = window.drop_image(stale);
        }
        if self.state.active_tab == AppTab::Clips {
            self.sync_scrub_slider(window, cx);
        }

        let content = match self.state.active_tab {
            AppTab::Dashboard => render_dashboard(self, cx).into_any_element(),
            AppTab::Clips => render_clips(self, cx).into_any_element(),
            AppTab::Settings => self
                .render_placeholder_tab(
                    "Ayarlar (Yakında)",
                    "Basit ve Gelişmiş (OBS) video, kodlayıcı, ses ve kısayol ayarları yakında burada olacak."
                        .to_string(),
                )
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::hex(theme::BG_WINDOW))
            .text_color(theme::hex(theme::TEXT_PRIMARY))
            .child(self.render_top_nav(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(content),
            )
    }
}
