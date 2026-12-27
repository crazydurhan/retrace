//! The window that asks whether to remove Retrace. The uninstaller waits for its answer.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{Context, IntoElement, Render, Window};
use retrace_config::{ConfigStore, default_config_path};
use retrace_core::{Language, set_language, tr};
use retrace_ui::installation::{Removal, wait_until_removed};

use crate::installer::{Motion, note_drawn, open_window};
use crate::views::motion::follow_window;
use crate::views::uninstaller::render_uninstaller;

/// The uninstaller first lets the engine finish a clip, which may take 20 seconds.
const PATIENCE: Duration = Duration::from_secs(90);
/// Seconds in which the mark goes back. The removal alone would be over before anyone sees it.
const FADE: f32 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Question,
    Removing,
    Done,
    Failed,
}

pub(crate) struct Uninstaller {
    pub(crate) page: Page,
    report: PathBuf,
    /// Folder with the user's clips, which stays.
    pub(crate) clips: PathBuf,
    pub(crate) with_settings: bool,
    /// Part of the mark that is still there.
    pub(crate) drawn: f32,
    drawn_at: Option<Instant>,
}

/// Shows the window until it is closed.
pub(crate) fn run(report: PathBuf) {
    let settings = ConfigStore::read(&default_config_path()).unwrap_or_default();
    set_language(Language::from_setting(&settings.general.language));
    open_window(title, Uninstaller::is_busy, move |_| Uninstaller {
        page: Page::Question,
        report,
        clips: settings.replay.output_dir,
        with_settings: false,
        drawn: 100.0,
        drawn_at: None,
    });
}

/// The uninstaller looks for a window with one of these names before it opens another one.
pub(crate) fn title() -> &'static str {
    tr("Remove Retrace", "Retrace'i kaldır")
}

impl Uninstaller {
    pub(crate) fn is_busy(&self) -> bool {
        self.page == Page::Removing
    }

    pub(crate) fn remove(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Question {
            return;
        }
        let removal = if self.with_settings {
            Removal::RemoveWithSettings
        } else {
            Removal::Remove
        };
        self.page = Page::Removing;
        cx.notify();

        let report = self.report.clone();
        let work = cx.background_executor().spawn(async move {
            if let Err(err) = removal.answer(&report) {
                tracing::error!(error = %err, "the uninstaller did not get the answer");
                return false;
            }
            wait_until_removed(&report, PATIENCE)
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let removed = work.await;
            let _ = this.update(cx, |this, cx| {
                this.page = if removed { Page::Done } else { Page::Failed };
                cx.notify();
            });
        })
        .detach();
    }
}

impl Drop for Uninstaller {
    /// The window was closed, by whichever key.
    fn drop(&mut self) {
        if self.page == Page::Question
            && let Err(err) = Removal::Keep.answer(&self.report)
        {
            tracing::error!(error = %err, "the uninstaller did not get the answer");
        }
    }
}

impl Render for Uninstaller {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        note_drawn();
        follow_window(window, cx);
        let target = match self.page {
            Page::Question | Page::Failed => 100.0,
            Page::Removing | Page::Done => 0.0,
        };
        let mut motion = Motion::new(&mut self.drawn_at, cx.reduce_motion());
        self.drawn = motion.towards(self.drawn, target, FADE);
        motion.go_on(window);
        render_uninstaller(self, cx)
    }
}
