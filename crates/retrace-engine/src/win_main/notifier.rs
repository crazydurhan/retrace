//! Shows notices and plays sounds.

use std::sync::{Arc, RwLock};

use retrace_config::RetraceConfig;
use retrace_core::{EncoderBackendKind, Notifier, SaveNotification, TracingNotifier, tr};
use retrace_engine::chime::{ChimePlayer, Sound};
use retrace_engine::toast_pill::{PillAccent, ToastPillOverlay};

pub(super) struct WindowsNotifier {
    config: Arc<RwLock<RetraceConfig>>,
    toast: Option<ToastPillOverlay>,
    chime: Option<ChimePlayer>,
}

impl WindowsNotifier {
    pub(super) fn new(config: Arc<RwLock<RetraceConfig>>) -> Self {
        let toast = match ToastPillOverlay::new() {
            Ok(t) => Some(t),
            Err(err) => {
                tracing::warn!(error = %err, "toast pill overlay unavailable");
                None
            }
        };
        let chime = match ChimePlayer::new() {
            Ok(c) => Some(c),
            Err(err) => {
                tracing::warn!(error = %err, "WASAPI chime player unavailable");
                None
            }
        };
        Self {
            config,
            toast,
            chime,
        }
    }

    /// Plays a sound unless the user turned them off.
    fn play(&self, sound: Sound) {
        let (enabled, volume) = {
            let config = self.config.read().unwrap_or_else(|e| e.into_inner());
            let notifications = &config.notifications;
            (notifications.chime_enabled, notifications.chime_volume)
        };
        if enabled && let Some(chime) = &self.chime {
            chime.play(sound, volume);
        }
    }

    /// Shows an alert in the corner, for the time the user chose but not under `min_ms`.
    fn alert(&self, accent: PillAccent, min_ms: u32, title: &str, message: &str) {
        let notif_cfg = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .notifications
            .clone();
        if notif_cfg.overlay_enabled
            && let Some(toast) = &self.toast
        {
            toast.show_alert(
                title,
                message,
                accent,
                notif_cfg.corner,
                notif_cfg.duration_ms.max(min_ms),
            );
        }
    }
}

impl Notifier for WindowsNotifier {
    fn notify_clip_saved(&self, notification: &SaveNotification) {
        TracingNotifier.notify_clip_saved(notification);
        let notif_cfg = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .notifications
            .clone();
        if notif_cfg.overlay_enabled
            && let Some(toast) = &self.toast
        {
            toast.show_saved(notification, notif_cfg.corner, notif_cfg.duration_ms);
        }
        // Nobody waits for an answer to a clip that saved itself, and the game goes on.
        if notification.auto_kills.is_none() {
            self.play(Sound::Saved);
        }
    }

    fn notify_error(&self, title: &str, message: &str) {
        TracingNotifier.notify_error(title, message);
        self.alert(PillAccent::Error, 3_000, title, message);
        self.play(Sound::Problem);
    }

    fn notify_info(&self, title: &str, message: &str) {
        TracingNotifier.notify_info(title, message);
        self.alert(PillAccent::Success, 3_000, title, message);
    }

    fn notify_marked(&self) {
        TracingNotifier.notify_marked();
        let shown = {
            let config = self.config.read().unwrap_or_else(|e| e.into_inner());
            config.notifications.clone()
        };
        if shown.overlay_enabled
            && let Some(toast) = &self.toast
        {
            let title = tr("Moment marked", "An işaretlendi");
            toast.show_done(title, shown.corner, shown.duration_ms);
        }
    }

    fn notify_hotkey_conflict(&self, hotkey: &str, reason: &str) {
        TracingNotifier.notify_hotkey_conflict(hotkey, reason);
        self.alert(
            PillAccent::Warning,
            3_500,
            tr("Shortcut taken", "Kısayol dolu"),
            &tr!(
                "Another program uses {hotkey}. Choose another one in Retrace.",
                "{hotkey} tuşunu başka bir program kullanıyor. Retrace'te başka bir kısayol seç.",
            ),
        );
    }

    fn notify_encoder_fallback(
        &self,
        requested: EncoderBackendKind,
        active: EncoderBackendKind,
        reason: &str,
    ) {
        TracingNotifier.notify_encoder_fallback(requested, active, reason);
        self.alert(
            PillAccent::Warning,
            3_500,
            tr("Encoder changed", "Kodlayıcı değişti"),
            &tr!(
                "{active} instead of {requested}",
                "{requested} yerine {active}",
            ),
        );
    }
}
