//! Sharing a clip through the user's own Google Drive.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::{ClipboardItem, Context, Task};
use retrace_core::{RetraceError, tr};
use retrace_media::TrimProgress;
use retrace_ui::drive::copy::{ShareRequest, longest_ms};
use retrace_ui::drive::http::Internet;
use retrace_ui::drive::login::Login;
use retrace_ui::drive::{self, DriveError, Progress};
use retrace_ui::state::format_duration_ms;
use retrace_ui::trouble::Problem;

use crate::app::RetraceApp;

/// What goes on with Google Drive.
pub struct Sharing {
    pub connected: bool,
    job: Option<Job>,
    /// The clip for which the user is asked to connect Drive first.
    pub ask: Option<ShareRequest>,
}

struct Job {
    progress: Arc<Progress>,
    /// Whether the browser is open for signing in, rather than a clip on its way.
    connecting: bool,
    /// How far the copy is that will be uploaded.
    copying: Arc<TrimProgress>,
    clip: Option<ShareRequest>,
    _task: Task<()>,
}

impl Sharing {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            connected: drive::is_connected(data_dir),
            job: None,
            ask: None,
        }
    }

    /// Whether a clip is uploaded or the browser is open for signing in.
    pub fn is_active(&self) -> bool {
        self.job.is_some()
    }
}

impl RetraceApp {
    pub(crate) fn drive_connecting(&self) -> bool {
        self.sharing.job.as_ref().is_some_and(|job| job.connecting)
    }

    /// How much of the copy to upload is made, in percent, while that goes on.
    pub(crate) fn copied_percent(&self) -> Option<u32> {
        let job = self.sharing.job.as_ref().filter(|job| !job.connecting)?;
        (!job.progress.has_begun()).then(|| (job.copying.fraction() * 100.0) as u32)
    }

    /// How much of a clip is uploaded, in percent, from the making of its copy on.
    pub(crate) fn uploaded_percent(&self) -> Option<u32> {
        let job = self.sharing.job.as_ref().filter(|job| !job.connecting)?;
        Some(job.progress.percent())
    }

    /// Whether something is made or sent that closing the window would end.
    pub(crate) fn is_busy(&self) -> bool {
        self.trim_job.is_some() || self.uploaded_percent().is_some()
    }

    /// Uploads the open clip, or asks for a Google Drive first.
    pub(crate) fn share_selected_clip(&mut self, cx: &mut Context<Self>) {
        let (Some(clip), Some(trim)) = (self.selected_clip.clone(), &self.trim_state) else {
            return;
        };
        let max_mb = self.settings.draft.sharing.max_mb;
        let too_long = trim.selected_duration_ms() > longest_ms(max_mb);
        let request = ShareRequest::new(clip, trim, max_mb);
        if self.sharing.job.is_some() {
            return;
        }
        cx.notify();
        self.clips_notice = None;
        if let Some(problem) = Problem::missing_files([&request.clip]) {
            self.report(problem);
        } else if too_long {
            let longest = format_duration_ms(longest_ms(max_mb));
            self.report(Problem::new(tr!(
                "At most {longest} fit in {max_mb} MB. Mark a shorter part on the timeline, or choose a larger size in the settings under Clips.",
                "{max_mb} MB'a en fazla {longest} sığar. Zaman çizelgesinde daha kısa bir kısım işaretle ya da Ayarlar'da Klipler altından daha büyük bir boyut seç.",
            )));
        } else if self.sharing.connected {
            self.upload(request, cx);
        } else {
            self.sharing.ask = Some(request);
        }
    }

    fn upload(&mut self, request: ShareRequest, cx: &mut Context<Self>) {
        let progress = Arc::new(Progress::default());
        let shown = progress.clone();
        let data_dir = self.data_dir.clone();
        let copying = Arc::new(TrimProgress::default());
        let copied = copying.clone();
        let clip = request.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let dir = data_dir.join("sharing");
                    // A crash could have left something.
                    let _ = fs::remove_dir_all(&dir);
                    let result = request.prepare(&dir, &copied).map_err(|err| match err {
                        RetraceError::Cancelled => DriveError::Cancelled,
                        err => DriveError::Copy(err),
                    });
                    let result = result.and_then(|file| {
                        drive::share(&Internet, &data_dir, &file, request.picture(), &progress)
                    });
                    let _ = fs::remove_dir_all(&dir);
                    result
                })
                .await;
            let _ = this.update(cx, |app, cx| app.finish_upload(result, cx));
        });
        self.sharing.job = Some(Job {
            progress: shown,
            connecting: false,
            copying,
            clip: Some(clip),
            _task: task,
        });
        cx.notify();
    }

    fn finish_upload(&mut self, result: Result<String, DriveError>, cx: &mut Context<Self>) {
        let Some(job) = self.sharing.job.take() else {
            return;
        };
        cx.notify();
        self.sharing.connected = drive::is_connected(&self.data_dir);
        match result {
            Ok(link) => {
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                self.clips_notice = Some(Ok(tr(
                    "The clip is in your Google Drive and its link is copied. Anyone with the link can watch it.",
                    "Klip Google Drive'ında, linki kopyalandı. Linke sahip olan herkes izleyebilir.",
                )
                .to_string()));
            }
            Err(DriveError::Cancelled) => {}
            Err(err) => {
                tracing::warn!(error = ?err, "failed to upload a clip to Google Drive");
                self.report(Problem::new(err.explain()));
                if std::mem::take(&mut self.closing) {
                    self.open_clips_tab(job.clip.map(|request| request.clip.id), cx);
                }
            }
        }
        self.close_if_done(cx);
    }

    /// Opens the browser to connect a Google Drive, then uploads `clip` if there is one.
    pub(crate) fn connect_drive(&mut self, clip: Option<ShareRequest>, cx: &mut Context<Self>) {
        if self.sharing.job.is_some() {
            return;
        }
        cx.notify();
        self.sharing.ask = None;
        let login = match Login::start() {
            Ok(login) => login,
            Err(err) => {
                tracing::warn!(error = %err, "failed to prepare the sign-in to Google");
                self.drive_problem(clip.is_some(), &DriveError::Offline(err));
                return;
            }
        };
        cx.open_url(&login.address());
        let progress = Arc::new(Progress::default());
        let shown = progress.clone();
        let data_dir = self.data_dir.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let token = login.finish(&Internet, &progress)?;
                    drive::remember(&data_dir, &token).map_err(DriveError::File)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let clip = app.sharing.job.take().and_then(|job| job.clip);
                cx.notify();
                match result {
                    Ok(()) => {
                        app.sharing.connected = true;
                        if let Some(clip) = clip {
                            app.upload(clip, cx);
                        }
                    }
                    Err(DriveError::Cancelled) => {}
                    Err(err) => {
                        tracing::warn!(error = ?err, "failed to connect Google Drive");
                        app.drive_problem(clip.is_some(), &err);
                    }
                }
            });
        });
        self.sharing.job = Some(Job {
            progress: shown,
            connecting: true,
            copying: Arc::default(),
            clip,
            _task: task,
        });
    }

    /// Shows a problem on the page where the user started.
    fn drive_problem(&mut self, on_clips: bool, err: &DriveError) {
        let problem = Problem::new(err.explain());
        if on_clips {
            self.report(problem);
        } else {
            self.settings.problem = Some(problem);
        }
    }

    pub(crate) fn disconnect_drive(&mut self, cx: &mut Context<Self>) {
        if self.sharing.job.is_some() {
            return;
        }
        self.sharing.connected = false;
        cx.notify();
        let data_dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { drive::disconnect(&Internet, &data_dir) })
                .await;
            if let Err(err) = result {
                tracing::warn!(error = %err, "failed to disconnect Google Drive");
                let _ = this.update(cx, |app, cx| {
                    app.sharing.connected = drive::is_connected(&app.data_dir);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Stops an upload or the wait for the browser.
    pub(crate) fn cancel_drive(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.sharing.job {
            job.progress.cancel();
            job.copying.cancel();
            cx.notify();
        }
    }
}
