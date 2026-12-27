//! Trimming a clip. It goes on while the user does other things, and holds the window open.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{Context, Task};
use retrace_core::{RetraceError, tr};
use retrace_gallery::ClipRecord;
use retrace_media::TrimProgress;
use retrace_ui::player::{TrimRequest, trim_and_register_clip};
use retrace_ui::state::{AppTab, format_bytes, format_duration_ms};
use retrace_ui::trouble::Problem;

use crate::app::RetraceApp;

/// Most trims are done before this, and need no progress.
const SHOW_AFTER: Duration = Duration::from_millis(250);

/// A clip that is being trimmed.
pub struct TrimJob {
    progress: Arc<TrimProgress>,
    since: Instant,
    source: ClipRecord,
    _task: Task<()>,
}

impl RetraceApp {
    pub(crate) fn start_trim(&mut self, cx: &mut Context<Self>) {
        if self.trim_job.is_some() {
            return;
        }
        let (Some(clip), Some(trim)) = (self.selected_clip.clone(), &self.trim_state) else {
            return;
        };
        cx.notify();
        if let Some(problem) = Problem::missing_files([&clip]) {
            self.report(problem);
            return;
        }
        let request = TrimRequest {
            src: clip.file_path.clone(),
            app_name: clip.app_name.clone(),
            start_us: trim.start_us(),
            end_us: trim.end_us(),
            audio_mode: trim.export_audio_mode(),
            exact: trim.exact,
        };
        self.clips_notice = None;

        let data_dir = self.data_dir.clone();
        let progress = Arc::new(TrimProgress::default());
        let shown = progress.clone();
        self.trim_job = Some(TrimJob {
            progress: shown,
            since: Instant::now(),
            source: clip,
            _task: cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { trim_and_register_clip(&data_dir, &request, &progress) })
                    .await;
                let _ = this.update(cx, |app, cx| app.finish_trim(result, cx));
            }),
        });
    }

    fn finish_trim(&mut self, result: Result<ClipRecord, RetraceError>, cx: &mut Context<Self>) {
        let Some(job) = self.trim_job.take() else {
            return;
        };
        cx.notify();
        match result {
            Ok(clip) => {
                let name = &clip.file_name;
                let length = format_duration_ms(clip.duration_ms);
                let size = format_bytes(clip.size_bytes);
                self.clips_notice = Some(Ok(tr!(
                    "Saved {name}, {length}, {size}",
                    "{name} kaydedildi, {length}, {size}",
                )));
                // It opens by itself only if the user still looks at the clip it came from.
                let selected = self.selected_clip.as_ref().map(|clip| clip.id);
                if self.state.active_tab == AppTab::Clips
                    && !self.library.grid
                    && selected == Some(job.source.id)
                {
                    self.pending_select_clip_id = Some(clip.id);
                }
                self.refresh_gallery(false, cx);
                self.refresh_recent_clips(cx);
            }
            Err(RetraceError::Cancelled) => {}
            Err(err) => {
                tracing::warn!(error = %err, "failed to trim a clip");
                let problem = Problem::missing_files([&job.source]);
                self.report(problem.unwrap_or_else(|| {
                    Problem::new(match err.code() {
                        // The new file has to be next to the old one.
                        "DISK_FULL" => tr(
                            "The disk is full, so the trimmed clip was not saved. Free some space and try again.",
                            "Disk dolu, kırpılan klip kaydedilemedi. Biraz yer açıp yeniden dene.",
                        )
                        .to_string(),
                        _ => err.explain(),
                    })
                }));
                if std::mem::take(&mut self.closing) {
                    self.open_clips_tab(Some(job.source.id), cx);
                }
            }
        }
        if self.closing {
            self.close_window(cx);
        }
    }

    /// How much of the clip is trimmed, in percent, while that goes on.
    pub(crate) fn trimmed_percent(&self) -> Option<u32> {
        let job = self.trim_job.as_ref()?;
        let shown = !job.progress.is_cancelled() && job.since.elapsed() > SHOW_AFTER;
        shown.then(|| (job.progress.fraction() * 100.0) as u32)
    }

    pub(crate) fn cancel_trim(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.trim_job {
            job.progress.cancel();
            cx.notify();
        }
    }

    /// Whether the window can close at once. If a clip is being trimmed, it closes after that.
    pub(crate) fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.trim_job.is_some() {
            self.closing = true;
            cx.notify();
            return false;
        }
        self.finish_before_close();
        true
    }

    pub(crate) fn keep_window_open(&mut self, cx: &mut Context<Self>) {
        self.closing = false;
        cx.notify();
    }

    fn close_window(&mut self, cx: &mut Context<Self>) {
        self.finish_before_close();
        self.remove_window(cx);
    }

    pub(crate) fn remove_window(&self, cx: &mut Context<Self>) {
        let window = self.window;
        // The window cannot go while it is being updated.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        });
    }
}
