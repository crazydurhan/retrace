//! Looking for a new version, downloading it, and starting its installer.

use std::sync::Arc;

use gpui_kit::{Context, Task};
use retrace_core::{ReplayState, RetraceError, tr};
use retrace_ui::updates::package::{DownloadError, Package, Transfer, built_in_key};
use retrace_ui::updates::{self, After, LastUpdate, UpdateCheck};

use crate::app::RetraceApp;

/// The installer of the newer version that the last check found.
#[derive(Default)]
pub enum UpdateDownload {
    /// Not asked for yet.
    #[default]
    None,
    Running {
        transfer: Arc<Transfer>,
        shown_percent: u32,
        _task: Task<()>,
    },
    Ready(Package),
    /// The installer runs and closes the window soon.
    Installing,
    /// Waits for the user to try again.
    Failed(DownloadError),
}

impl UpdateDownload {
    pub fn percent(&self) -> Option<u32> {
        match self {
            Self::Running { transfer, .. } => Some(transfer.percent()),
            _ => None,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    /// Whether the download can be started by hand.
    pub fn can_start(&self) -> bool {
        match self {
            Self::None => built_in_key().is_some(),
            Self::Failed(err) => !matches!(err, DownloadError::NotOffered),
            _ => false,
        }
    }

    /// Says in the settings how the download of `version` stands, if there is something to say.
    pub fn describe(&self, version: &str) -> Option<String> {
        let text = match self {
            Self::None | Self::Failed(DownloadError::NotOffered) => return None,
            Self::Running { .. } => tr!(
                "Downloading Retrace {version}.",
                "Retrace {version} indiriliyor.",
            ),
            Self::Ready(_) => tr!(
                "Retrace {version} is ready to install.",
                "Retrace {version} kurulmaya hazır.",
            ),
            Self::Installing => tr!(
                "Installing Retrace {version}. This window closes and opens again.",
                "Retrace {version} kuruluyor. Bu pencere kapanıp yeniden açılacak.",
            ),
            Self::Failed(DownloadError::Cancelled) => tr!(
                "Retrace {version} is available. The download was cancelled.",
                "Retrace {version} çıktı. İndirme iptal edildi.",
            ),
            Self::Failed(DownloadError::Untrusted) => tr!(
                "The file of Retrace {version} is not signed by its developer, so it was deleted.",
                "Retrace {version} dosyasının imzası tutmadı, bu yüzden silindi.",
            ),
            Self::Failed(DownloadError::Failed(_)) => tr!(
                "Could not download Retrace {version}. Check your connection and try again.",
                "Retrace {version} indirilemedi. Bağlantını denetleyip yeniden dene.",
            ),
            Self::Failed(DownloadError::Disk(err)) => {
                let reason = RetraceError::Io(err.kind().into()).explain();
                tr!(
                    "Could not save Retrace {version}. {reason}",
                    "Retrace {version} kaydedilemedi. {reason}",
                )
            }
        };
        Some(text)
    }
}

impl RetraceApp {
    /// Looks for a new version once per window and downloads it, as far as the user allows it.
    pub(crate) fn keep_up_to_date(&mut self, cx: &mut Context<Self>) {
        let general = &self.state.config.general;
        let (check, load) = (general.check_for_updates, general.download_updates);
        if self.update_task.is_none() && check {
            self.look_for_update(cx);
        }
        if check && load && matches!(self.update_download, UpdateDownload::None) {
            self.download_update(cx);
        }
        if let UpdateDownload::Running {
            transfer,
            shown_percent,
            ..
        } = &mut self.update_download
            && *shown_percent != transfer.percent()
        {
            *shown_percent = transfer.percent();
            cx.notify();
        }
    }

    pub(crate) fn look_for_update(&mut self, cx: &mut Context<Self>) {
        if self.state.update_check == UpdateCheck::Running {
            return;
        }
        self.state.update_check = UpdateCheck::Running;
        cx.notify();
        self.update_task = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async { updates::look() })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let UpdateCheck::Newer(version) = &found {
                    app.state.available_update = Some(version.clone());
                }
                app.state.update_check = found;
                cx.notify();
            });
        }));
    }

    pub(crate) fn download_update(&mut self, cx: &mut Context<Self>) {
        let (UpdateCheck::Newer(version), Some(key)) = (&self.state.update_check, built_in_key())
        else {
            return;
        };
        if matches!(
            self.update_download,
            UpdateDownload::Running { .. } | UpdateDownload::Ready(_) | UpdateDownload::Installing
        ) {
            return;
        }
        let version = version.clone();
        let transfer = Arc::new(Transfer::default());
        let shown = transfer.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { updates::download(&version, key, &transfer) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.update_download = match result {
                    Ok(package) => UpdateDownload::Ready(package),
                    Err(err) => {
                        tracing::warn!(error = ?err, "the new version was not downloaded");
                        UpdateDownload::Failed(err)
                    }
                };
                cx.notify();
            });
        });
        self.update_download = UpdateDownload::Running {
            transfer: shown,
            shown_percent: 0,
            _task: task,
        };
        cx.notify();
    }

    pub(crate) fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let UpdateDownload::Running { transfer, .. } = &self.update_download {
            transfer.cancel();
            cx.notify();
        }
    }

    /// Installs the update that was downloaded. Retrace closes and comes back as it was.
    pub(crate) fn restart_and_update(&mut self, cx: &mut Context<Self>) {
        // The window could not close in the middle of a trim or an upload.
        if self.is_busy() {
            return;
        }
        let UpdateDownload::Ready(package) = &self.update_download else {
            return;
        };
        let package = package.clone();
        self.update_download = UpdateDownload::Installing;
        self.last_update = None;
        cx.notify();
        let recording = self
            .state
            .connection_status
            .is_connected()
            .then(|| self.state.telemetry.state != ReplayState::Stopped);
        cx.spawn(async move |this, cx| {
            let installing = package.clone();
            let ended = cx
                .background_executor()
                .spawn(async move {
                    let after = After::Reopen { recording };
                    match updates::install(&installing, after)? {
                        Some(mut installer) => installer.wait().map(Some),
                        None => Ok(None),
                    }
                })
                .await;
            // The installer closes this window, so it did not get that far.
            let _ = this.update(cx, |app, cx| {
                tracing::warn!(?ended, "the update was not installed");
                match ended {
                    Ok(None) => app.update_download = UpdateDownload::None,
                    Ok(Some(_)) | Err(_) => {
                        app.last_update = Some(LastUpdate::Failed(package.version.clone()));
                        app.update_download = UpdateDownload::Ready(package);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
