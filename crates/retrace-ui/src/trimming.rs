//! Trimming a clip and joining several. It goes on while the user does other things, and holds the window open.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{Context, Task};
use retrace_core::{RetraceError, tr};
use retrace_gallery::ClipRecord;
use retrace_media::{TrimProgress, TrimVideo, longest_that_fits_ms};
use retrace_ui::library::recorded_at;
use retrace_ui::player::{
    DISCORD_MAX_BYTES, TrimRangeState, TrimRequest, copy_files_to_clipboard,
    join_and_register_clips, trim_and_register_clip,
};
use retrace_ui::state::{AppTab, format_bytes, format_duration_ms};
use retrace_ui::trouble::Problem;

use crate::app::RetraceApp;

/// Most trims are done before this, and need no progress.
const SHOW_AFTER: Duration = Duration::from_millis(250);

/// What is being made.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Trim,
    Discord,
    Join,
}

/// A clip that is being made of others.
pub struct TrimJob {
    progress: Arc<TrimProgress>,
    since: Instant,
    /// More than one only for [`JobKind::Join`].
    sources: Vec<ClipRecord>,
    kind: JobKind,
    _task: Task<()>,
}

/// Whether the file can go to Discord as it is, because all of it is marked and it is small enough
/// and plays there.
fn is_ready_for_discord(clip: &ClipRecord, trim: &TrimRangeState) -> bool {
    let whole = trim.start_ms == 0 && trim.end_ms >= trim.duration_ms;
    let is_mp4 = clip.file_name.to_ascii_lowercase().ends_with(".mp4");
    let audio = trim.track_names.len();
    whole
        && is_mp4
        && clip.codec == "h264"
        && clip.size_bytes <= DISCORD_MAX_BYTES
        && audio <= 1
        && trim.enabled_track_indices().len() == audio
}

impl RetraceApp {
    /// Makes a clip of the marked part.
    pub(crate) fn start_trim(&mut self, cx: &mut Context<Self>) {
        let exact = self.trim_state.as_ref().is_some_and(|trim| trim.exact);
        let video = if exact {
            TrimVideo::Exact
        } else {
            TrimVideo::Copy
        };
        self.start_trim_job(video, cx);
    }

    /// Makes a copy of the marked part that Discord accepts, and puts it on the clipboard.
    pub(crate) fn fit_for_discord(&mut self, cx: &mut Context<Self>) {
        let (Some(clip), Some(trim)) = (&self.selected_clip, &self.trim_state) else {
            return;
        };
        if is_ready_for_discord(clip, trim) {
            self.copy_clips(vec![clip.id], cx);
            return;
        }
        let longest_ms = longest_that_fits_ms(DISCORD_MAX_BYTES);
        if trim.selected_duration_ms() > longest_ms {
            let longest = format_duration_ms(longest_ms);
            self.report(Problem::new(tr!(
                "At most {longest} fit in the 20 MB that Discord allows. Mark a shorter part on the timeline.",
                "Discord'un 20 MB sınırına en fazla {longest} sığar. Zaman çizelgesinde daha kısa bir kısım işaretle.",
            )));
            cx.notify();
            return;
        }
        let max_bytes = DISCORD_MAX_BYTES;
        self.start_trim_job(TrimVideo::Fit { max_bytes }, cx);
    }

    fn start_trim_job(&mut self, video: TrimVideo, cx: &mut Context<Self>) {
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
            video,
            named: clip.named,
            from_match: clip.full_match,
        };
        let kind = match video {
            TrimVideo::Fit { .. } => JobKind::Discord,
            TrimVideo::Copy | TrimVideo::CopyForWeb | TrimVideo::Exact => JobKind::Trim,
        };
        let data_dir = self.data_dir.clone();
        self.start_job(kind, vec![clip], cx, move |_, progress| {
            trim_and_register_clip(&data_dir, &request, progress)
        });
    }

    /// Makes one clip of the selected ones, in the order they were recorded.
    pub(crate) fn join_marked_clips(&mut self, cx: &mut Context<Self>) {
        let mut clips: Vec<_> = self.marked_clips().cloned().collect();
        if self.trim_job.is_some() || clips.len() < 2 {
            return;
        }
        cx.notify();
        if let Some(problem) = Problem::missing_files(&clips) {
            self.report(problem);
            return;
        }
        clips.sort_by_key(|clip| (recorded_at(clip), clip.id));
        self.clear_marks(cx);
        let data_dir = self.data_dir.clone();
        self.start_job(JobKind::Join, clips, cx, move |clips, progress| {
            join_and_register_clips(&data_dir, clips, progress)
        });
    }

    fn start_job(
        &mut self,
        kind: JobKind,
        sources: Vec<ClipRecord>,
        cx: &mut Context<Self>,
        work: impl FnOnce(&[ClipRecord], &TrimProgress) -> Result<ClipRecord, RetraceError>
        + Send
        + 'static,
    ) {
        self.clips_notice = None;
        let progress = Arc::new(TrimProgress::default());
        let shown = progress.clone();
        let clips = sources.clone();
        self.trim_job = Some(TrimJob {
            progress: shown,
            kind,
            since: Instant::now(),
            sources,
            _task: cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { work(&clips, &progress) })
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
            Ok(clip) if job.kind == JobKind::Discord => {
                let size = format_bytes(clip.size_bytes);
                let copied = copy_files_to_clipboard(std::slice::from_ref(&clip.file_path));
                self.clips_notice = Some(Ok(match copied {
                    Ok(()) => tr!(
                        "Ready for Discord, {size}. Paste it into the chat with Ctrl+V.",
                        "Discord için hazır, {size}. Sohbete Ctrl+V ile yapıştır.",
                    ),
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to copy the clip for Discord");
                        let name = &clip.file_name;
                        tr!(
                            "Saved {name}, {size}. Drag it from the clips into Discord.",
                            "{name} kaydedildi, {size}. Kliplerden Discord'a sürükle.",
                        )
                    }
                }));
                self.refresh_gallery(false, cx);
                self.refresh_recent_clips(cx);
            }
            Ok(clip) => {
                let name = &clip.file_name;
                let length = format_duration_ms(clip.duration_ms);
                let size = format_bytes(clip.size_bytes);
                let from_match = job.sources[0].full_match;
                self.clips_notice = Some(Ok(if from_match {
                    tr!(
                        "Saved {name} to your clips, {length}, {size}",
                        "{name} kliplerine kaydedildi, {length}, {size}",
                    )
                } else {
                    tr!(
                        "Saved {name}, {length}, {size}",
                        "{name} kaydedildi, {length}, {size}",
                    )
                }));
                // It opens by itself only if the user still looks at the clip it came from.
                let selected = self.selected_clip.as_ref().map(|clip| clip.id);
                let unchanged = job.kind == JobKind::Join || selected == Some(job.sources[0].id);
                // From a match, the user may want more than one.
                let opens = unchanged && !from_match;
                if self.state.active_tab == AppTab::Clips && !self.library.grid && opens {
                    self.pending_select_clip_id = Some(clip.id);
                }
                self.refresh_gallery(false, cx);
                self.refresh_recent_clips(cx);
            }
            Err(RetraceError::Cancelled) => {}
            Err(err) => {
                tracing::warn!(error = %err, "failed to make a clip");
                let problem = Problem::missing_files(&job.sources);
                self.report(problem.unwrap_or_else(|| {
                    Problem::new(match err.code() {
                        // The new file has to be next to the old one.
                        "DISK_FULL" => tr(
                            "The disk is full, so the new clip was not saved. Free some space and try again.",
                            "Disk dolu, yeni klip kaydedilemedi. Biraz yer açıp yeniden dene.",
                        )
                        .to_string(),
                        _ => err.explain(),
                    })
                }));
                if std::mem::take(&mut self.closing) {
                    self.open_clips_tab(Some(job.sources[0].id), cx);
                }
            }
        }
        self.close_if_done(cx);
    }

    /// Closes the window if it only waited for what has just ended.
    pub(crate) fn close_if_done(&mut self, cx: &mut Context<Self>) {
        if self.closing && !self.is_busy() {
            self.close_window(cx);
        }
    }

    /// How much of the clip is trimmed, in percent, while that goes on.
    pub(crate) fn trimmed_percent(&self) -> Option<u32> {
        let job = self.trim_job.as_ref()?;
        let shown = !job.progress.is_cancelled() && job.since.elapsed() > SHOW_AFTER;
        shown.then(|| (job.progress.fraction() * 100.0) as u32)
    }

    /// What is being made.
    pub(crate) fn job_kind(&self) -> Option<JobKind> {
        self.trim_job.as_ref().map(|job| job.kind)
    }

    pub(crate) fn cancel_trim(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.trim_job {
            job.progress.cancel();
            cx.notify();
        }
    }

    /// Whether the window can close at once. If a clip is being trimmed or uploaded, it closes
    /// after that.
    pub(crate) fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_busy() {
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
