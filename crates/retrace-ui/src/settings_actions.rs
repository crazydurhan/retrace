//! What the user does with settings: changing, undoing, choosing a folder, and recording
//! shortcuts.

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AppContext, Context, Entity, KeyDownEvent, PathPromptOptions, Subscription, Task, Window,
};
use retrace_config::{ConfigStore, RetraceConfig, default_config_path};
use retrace_core::{Language, ReplayState, RetraceError, set_language, tr};
use retrace_ipc::IpcRequest;
use retrace_ui::player::forget_missing_clips;
use retrace_ui::settings::{
    HotkeyAvailabilityState, HotkeyCaptureOutcome, HotkeyCaptureSlot, SettingsSection,
    format_keystroke_chord,
};
use retrace_ui::state::{AppTab, ConnectionStatus};
use retrace_ui::trouble::{Problem, Remedy};

use crate::app::RetraceApp;
use crate::clip_actions::UNDO_TIME;
use crate::views::clips::show_speed;

/// Settings that were just replaced, which can still come back.
pub struct ReplacedSettings {
    before: RetraceConfig,
    pub seq: usize,
    _timer: Task<()>,
}

/// Puts what the user entered into the settings.
type WriteSetting = fn(&mut RetraceConfig, &str);

/// The text fields on the Settings page.
pub struct SettingsInputs {
    pub filename_template: Entity<InputState>,
    pub duration: Entity<InputState>,
    pub max_memory: Entity<InputState>,
    pub output_width: Entity<InputState>,
    pub output_height: Entity<InputState>,
    pub cqp: Entity<InputState>,
    pub bitrate: Entity<InputState>,
    pub max_bitrate: Entity<InputState>,
    pub notification_ms: Entity<InputState>,
    pub app_include: Entity<InputState>,
    pub desktop_exclude: Entity<InputState>,
}

impl SettingsInputs {
    pub fn new(window: &mut Window, cx: &mut Context<RetraceApp>) -> Self {
        let mut input = || cx.new(|cx| InputState::new(window, cx));
        let inputs = Self {
            filename_template: input(),
            duration: input(),
            max_memory: input(),
            output_width: input(),
            output_height: input(),
            cqp: input(),
            bitrate: input(),
            max_bitrate: input(),
            notification_ms: input(),
            app_include: input(),
            desktop_exclude: input(),
        };
        inputs.set_placeholders(window, cx);
        inputs
    }

    /// Writes the texts in empty fields in the current language.
    pub fn set_placeholders(&self, window: &mut Window, cx: &mut Context<RetraceApp>) {
        let native = tr("Native", "Monitörle aynı");
        for (input, text) in [
            (&self.filename_template, "{date}_{time}_{app}"),
            (&self.duration, "60"),
            (&self.max_memory, "1024"),
            (&self.output_width, native),
            (&self.output_height, native),
            (&self.cqp, "20"),
            (&self.bitrate, "20000"),
            (&self.max_bitrate, tr("Default", "Varsayılan")),
            (&self.notification_ms, "2500"),
            (&self.app_include, tr("e.g. Chat.exe", "örn. Chat.exe")),
            (
                &self.desktop_exclude,
                tr("e.g. Music.exe", "örn. Music.exe"),
            ),
        ] {
            input.update(cx, |input, cx| input.set_placeholder(text, window, cx));
        }
    }

    /// Lets the fields change the settings.
    pub fn subscribe(&self, cx: &mut Context<RetraceApp>) -> Vec<Subscription> {
        // Text that is no number becomes 0, which no field accepts.
        fn number(text: &str) -> u32 {
            text.trim().parse().unwrap_or(0)
        }
        fn optional(text: &str) -> Option<u32> {
            (!text.trim().is_empty()).then(|| number(text))
        }
        let fields: [(&Entity<InputState>, WriteSetting); 9] = [
            (&self.filename_template, |config, text| {
                config.replay.filename_template = text.to_string();
            }),
            (&self.duration, |config, text| {
                config.replay.duration_secs = number(text);
            }),
            (&self.max_memory, |config, text| {
                config.replay.max_memory_mb = number(text);
            }),
            (&self.output_width, |config, text| {
                config.video.output_width = optional(text);
            }),
            (&self.output_height, |config, text| {
                config.video.output_height = optional(text);
            }),
            (&self.cqp, |config, text| {
                config.encoder.cqp = text.trim().parse().unwrap_or(0);
            }),
            (&self.bitrate, |config, text| {
                config.encoder.bitrate_kbps = number(text);
            }),
            (&self.max_bitrate, |config, text| {
                config.encoder.max_bitrate_kbps = optional(text);
            }),
            (&self.notification_ms, |config, text| {
                config.notifications.duration_ms = number(text);
            }),
        ];
        fields
            .into_iter()
            .map(|(input, write)| {
                cx.subscribe(
                    input,
                    move |this, input, event: &InputEvent, cx| match event {
                        InputEvent::Change => {
                            let before = this.settings.draft.clone();
                            write(&mut this.settings.draft, &input.read(cx).value());
                            if this.settings.draft != before {
                                this.settings.typed();
                                cx.notify();
                            }
                        }
                        InputEvent::PressEnter { .. } | InputEvent::Blur => {
                            this.settings.save_now()
                        }
                        InputEvent::Focus => {}
                    },
                )
            })
            .collect()
    }
}

impl RetraceApp {
    /// Changes the settings. They are saved in a moment.
    pub(crate) fn edit_settings(
        &mut self,
        change: impl FnOnce(&mut RetraceConfig),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.settings.draft);
        self.settings.changed();
        self.settings_inputs_need_sync = true;
        cx.notify();
    }

    /// Changes the settings from outside the Settings page.
    fn edit_settings_now(
        &mut self,
        change: impl FnOnce(&mut RetraceConfig),
        cx: &mut Context<Self>,
    ) {
        self.edit_settings(change, cx);
        self.settings.save_now();
    }

    /// Saves what the user changed, once it is time.
    pub(crate) fn save_due_settings(&mut self, cx: &mut Context<Self>) {
        if self.state.can_save_settings()
            && let Some(config) = self.settings.due(Instant::now())
        {
            self.save_settings(config, cx);
        }
    }

    fn save_settings(&mut self, config: RetraceConfig, cx: &mut Context<Self>) {
        cx.notify();
        if self.state.connection_status.is_connected() {
            self.settings.save_in_flight = self.request(IpcRequest::UpdateConfig(config));
            return;
        }
        match write_settings(&config) {
            Ok(()) => self.settings_saved(config, cx),
            Err(err) => self.settings_rejected(config, err.explain()),
        }
    }

    pub(crate) fn settings_saved(&mut self, config: RetraceConfig, cx: &mut Context<Self>) {
        let mut before = self.settings.mark_saved(config.clone());
        self.state.apply_config(config.clone());
        let undone = std::mem::take(&mut self.undoing_settings);

        // Showing more settings is no change to them.
        before.settings_mode = config.settings_mode;
        if before == config
            && let Some(replaced) = &mut self.replaced_settings
        {
            replaced.before.settings_mode = config.settings_mode;
            return;
        }
        let offer = !undone && before != config && self.state.active_tab == AppTab::Settings;
        self.replaced_settings = offer.then(|| ReplacedSettings {
            before,
            seq: self.next_motion(),
            _timer: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNDO_TIME).await;
                let _ = this.update(cx, |app, cx| {
                    app.replaced_settings = None;
                    cx.notify();
                });
            }),
        });
    }

    pub(crate) fn settings_rejected(&mut self, config: RetraceConfig, reason: String) {
        tracing::warn!(reason, "the settings were not saved");
        self.settings
            .mark_save_rejected(config, Problem::new(reason));
    }

    /// Brings back the settings from before the last change.
    pub(crate) fn undo_settings(&mut self, cx: &mut Context<Self>) {
        let Some(replaced) = self.replaced_settings.take() else {
            return;
        };
        self.undoing_settings = true;
        self.settings.restore(replaced.before);
        self.settings_inputs_need_sync = true;
        self.hotkey_availability.clear();
        self.cancel_hotkey_capture(cx);
    }

    /// Hands unsaved settings to the engine or writes them, before the window closes.
    pub(crate) fn save_settings_before_close(&mut self) {
        self.settings.save_now();
        let Some(config) = self.settings.due(Instant::now()) else {
            return;
        };
        if self.state.connection_status.is_connected() && self.state.config_synced {
            self.request(IpcRequest::UpdateConfig(config));
        } else if let Err(err) = write_settings(&config) {
            tracing::warn!(error = %err, "failed to save the settings while closing");
        }
    }

    /// Changes the language of everything on screen.
    pub(crate) fn follow_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let setting = &self.settings.draft.general.language;
        if self.language == *setting {
            return;
        }
        self.language = setting.clone();
        set_language(Language::from_setting(setting));
        self.inputs.set_placeholders(window, cx);
        self.clips_search_input.update(cx, |input, cx| {
            input.set_placeholder(tr("Search", "Ara"), window, cx);
        });
        self.library.follow_language(window, cx);
        show_speed(&self.speed_select, self.player_snapshot.speed, window, cx);
        self.clips_group_select_stale = true;
        // These were written in the language from before.
        self.clips_notice = None;
        self.state.problem = None;
        self.state.last_recovery_detail = None;
        self.settings.problem = None;
        self.hotkey_capture_error = None;
        self.hotkey_availability.clear();
    }

    pub(crate) fn set_quick_duration(&mut self, secs: u32, cx: &mut Context<Self>) {
        self.edit_settings_now(|config| config.replay.duration_secs = secs, cx);
    }

    pub(crate) fn set_memory_limit(&mut self, max_memory_mb: u32, cx: &mut Context<Self>) {
        self.edit_settings_now(|config| config.replay.max_memory_mb = max_memory_mb, cx);
    }

    /// Lets the user pick the folder for clips, and uses it if clips can be saved there.
    pub(crate) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose folder", "Klasör seç").into()),
        });
        cx.spawn(async move |this, cx| {
            let folder = match chosen.await {
                Ok(Ok(Some(folders))) => folders.into_iter().next(),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "the folder picker did not open");
                    let text = tr(
                        "Windows could not open the folder picker. Try again.",
                        "Windows klasör seçme penceresini açamadı. Yeniden dene.",
                    );
                    let _ = this.update(cx, |app, cx| {
                        app.settings.problem = Some(Problem::new(text));
                        cx.notify();
                    });
                    None
                }
            };
            let Some(folder) = folder else {
                return;
            };
            let tried = folder.clone();
            let problem = cx
                .background_executor()
                .spawn(async move { Problem::unusable_folder(&tried) })
                .await;
            let _ = this.update(cx, |app, cx| app.use_folder(folder, problem, cx));
        })
        .detach();
    }

    fn use_folder(&mut self, folder: PathBuf, problem: Option<Problem>, cx: &mut Context<Self>) {
        cx.notify();
        if problem.is_some() {
            self.settings.problem = problem;
            return;
        }
        self.edit_settings_now(|config| config.replay.output_dir = folder, cx);
        // The new folder was the answer to it.
        self.state.problem = None;
    }

    /// Takes the step that a message offers.
    pub(crate) fn apply_remedy(&mut self, remedy: Remedy, cx: &mut Context<Self>) {
        match remedy {
            Remedy::ChooseFolder => self.choose_folder(cx),
            Remedy::StartRecording => {
                self.state.problem = None;
                if matches!(
                    self.state.telemetry.state,
                    ReplayState::Stopped | ReplayState::Error
                ) {
                    self.toggle_buffer(cx);
                }
            }
            Remedy::StartEngine => {
                self.state.problem = None;
                self.start_engine(cx);
            }
            Remedy::ForgetClips(ids) => self.forget_clips(ids, cx),
        }
        cx.notify();
    }

    fn forget_clips(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        self.clips_notice = None;
        let data_dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let missing = ids.clone();
            let result = cx
                .background_executor()
                .spawn(async move { forget_missing_clips(&data_dir, &missing) })
                .await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(()) => app.leave_clips(&ids, cx),
                    Err(err) => app.report(Problem::new(err.explain())),
                }
                app.refresh_gallery(false, cx);
                app.refresh_recent_clips(cx);
            });
        })
        .detach();
    }

    pub(crate) fn start_engine(&mut self, cx: &mut Context<Self>) {
        if let Some(ipc) = &self.ipc {
            ipc.start_engine();
        }
        cx.notify();
    }

    pub(crate) fn engine_missing(&mut self) {
        self.state.set_connection_status(ConnectionStatus::Off);
        self.state.problem = Some(Problem::new(tr(
            "The engine could not be started. Install Retrace again, or allow it in your antivirus.",
            "Kayıt motoru başlatılamadı. Retrace'i yeniden kur ya da virüs programında izin ver.",
        )));
    }

    pub(crate) fn finish_setup(&mut self, cx: &mut Context<Self>) {
        self.setup_open = false;
        self.state.last_saved_clip = None;
        self.cancel_hotkey_capture(cx);
        self.edit_settings_now(|config| config.general.setup_done = true, cx);
    }

    /// Shows the first steps again.
    pub(crate) fn open_setup(&mut self, cx: &mut Context<Self>) {
        self.cancel_hotkey_capture(cx);
        self.state.set_active_tab(AppTab::Dashboard);
        self.state.last_saved_clip = None;
        self.setup_open = true;
        cx.notify();
    }

    pub(crate) fn request_hardware_inventory(&mut self, cx: &mut Context<Self>) {
        self.request(IpcRequest::ListHardware);
        cx.notify();
    }

    pub(crate) fn open_settings_tab(&mut self, cx: &mut Context<Self>) {
        if self.state.active_tab == AppTab::Clips {
            self.player.pause();
        }
        if self.state.active_tab != AppTab::Settings {
            self.settings.drop_invalid();
            self.settings_inputs_need_sync = true;
        }
        self.state.set_active_tab(AppTab::Settings);
        if self.state.connection_status.is_connected() {
            self.request(IpcRequest::ListHardware);
        }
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
        let keys = chord.clone();
        self.edit_settings(
            |config| {
                let hotkeys = &mut config.hotkeys;
                match slot {
                    HotkeyCaptureSlot::SaveReplay => {
                        if let Some(keys) = keys {
                            hotkeys.save_replay = keys;
                        }
                    }
                    HotkeyCaptureSlot::SaveLast30
                    | HotkeyCaptureSlot::SaveLast60
                    | HotkeyCaptureSlot::SaveLast300 => {
                        if let Some(secs) = slot.save_last_secs() {
                            hotkeys.set_save_last_hotkey(secs, keys);
                        }
                    }
                    HotkeyCaptureSlot::ToggleBuffer => hotkeys.toggle_buffer = keys,
                    HotkeyCaptureSlot::ToggleMicMute => hotkeys.toggle_mic_mute = keys,
                    HotkeyCaptureSlot::MarkMoment => {
                        hotkeys.mark_moment = keys.unwrap_or_default();
                    }
                }
            },
            cx,
        );
        self.cancel_hotkey_capture(cx);
        self.hotkey_availability.remove(&slot);
        if let Some(hotkey) = chord
            && self.request(IpcRequest::CheckHotkeyAvailability {
                hotkey: hotkey.clone(),
            })
        {
            self.hotkey_availability
                .insert(slot, (hotkey, HotkeyAvailabilityState::Checking));
        }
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
        let outcome = format_keystroke_chord(
            &ks.key,
            ks.modifiers.control,
            ks.modifiers.alt,
            ks.modifiers.shift,
            ks.modifiers.platform,
        );
        let refused = match outcome {
            HotkeyCaptureOutcome::IgnoreModifierOnly => return,
            HotkeyCaptureOutcome::Cancel => return self.cancel_hotkey_capture(cx),
            HotkeyCaptureOutcome::Clear if slot.is_optional() => {
                return self.apply_hotkey_chord(slot, None, cx);
            }
            HotkeyCaptureOutcome::Captured(chord) => {
                return self.apply_hotkey_chord(slot, Some(chord), cx);
            }
            HotkeyCaptureOutcome::Clear => tr(
                "Saving a clip needs a shortcut. Press other keys, or Esc to cancel.",
                "Klip kaydetmek için bir kısayol gerekli. Başka tuşlara bas ya da Esc ile vazgeç.",
            )
            .to_string(),
            HotkeyCaptureOutcome::Unrecognized(key) => tr!(
                "{key} cannot be part of a shortcut. Press other keys.",
                "{key} kısayolda kullanılamaz. Başka tuşlara bas.",
            ),
        };
        self.hotkey_capture_error = Some((slot, refused));
        cx.notify();
    }

    /// Shows the settings in their text fields after something other than typing changed them.
    pub(crate) fn sync_settings_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inputs = &self.inputs;
        if let Some(input) = self.input_to_clear.take() {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if !std::mem::take(&mut self.settings_inputs_need_sync) {
            return;
        }
        let optional = |value: Option<u32>| value.map_or(String::new(), |value| value.to_string());
        let draft = &self.settings.draft;
        for (input, value) in [
            (
                &inputs.filename_template,
                draft.replay.filename_template.clone(),
            ),
            (&inputs.duration, draft.replay.duration_secs.to_string()),
            (&inputs.max_memory, draft.replay.max_memory_mb.to_string()),
            (&inputs.output_width, optional(draft.video.output_width)),
            (&inputs.output_height, optional(draft.video.output_height)),
            (&inputs.cqp, draft.encoder.cqp.to_string()),
            (&inputs.bitrate, draft.encoder.bitrate_kbps.to_string()),
            (
                &inputs.max_bitrate,
                optional(draft.encoder.max_bitrate_kbps),
            ),
            (
                &inputs.notification_ms,
                draft.notifications.duration_ms.to_string(),
            ),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        // Without a value, the user may be about to enter one.
        if let Some(app) = self.settings.desktop_exclude_process() {
            let app = app.to_string();
            inputs
                .desktop_exclude
                .update(cx, |input, cx| input.set_value(app, window, cx));
        }
    }
}

/// Writes the settings for an engine that does not run.
fn write_settings(config: &RetraceConfig) -> Result<(), RetraceError> {
    let path = default_config_path();
    // This keeps a copy of a file that cannot be read.
    ConfigStore::load_or_default(&path)?;
    ConfigStore::save_atomic(&path, config)?;
    Ok(())
}
