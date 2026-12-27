//! The setup window. It is shown in place of the installer's own pages.
//!
//! If it cannot be shown, this program ends with an error, and the installer shows its own pages.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{
    AppContext, Bounds, Context, IntoElement, PathPromptOptions, Render, SharedString, Size,
    TitlebarOptions, Window, WindowBounds, WindowOptions, px, size,
};
use retrace_config::{ConfigStore, default_config_path};
use retrace_core::{Language, set_language, tr};
use retrace_ui::installation::{
    self, Occasion, SetupRequest, folder_in, is_writable, remember_language,
};
use retrace_ui::theme;

use crate::views::installer::render_installer;
use crate::views::motion::follow_window;

const WINDOW_SIZE: Size<gpui_kit::Pixels> = size(px(860.0), px(600.0));
/// A window that has not been drawn after this time will not come. Long enough for a slow disk
/// and a virus scanner.
const PATIENCE: Duration = Duration::from_secs(20);
/// Longest wait for the window of the app.
const APP_START: Duration = Duration::from_secs(10);

static DRAWN: AtomicBool = AtomicBool::new(false);

pub(crate) enum Page {
    Welcome,
    Licenses,
    Installing,
    /// Done, and the app is about to appear.
    Opening,
    Failed(SharedString),
}

pub(crate) struct Installer {
    pub(crate) page: Page,
    pub(crate) occasion: Occasion,
    pub(crate) request: SetupRequest,
    /// Folder that the user picked in place of the usual one.
    pub(crate) folder: Option<PathBuf>,
    pub(crate) folder_problem: Option<SharedString>,
    language: Option<&'static str>,
    percent: u32,
    /// Part of the mark that is drawn. It follows `percent` smoothly.
    pub(crate) drawn: f32,
    drawn_at: Option<Instant>,
}

/// Shows the setup window until it is closed or Retrace is installed and open.
pub(crate) fn run(request: SetupRequest) {
    // Also ends a window that hangs before it is drawn.
    std::thread::spawn(|| {
        std::thread::sleep(PATIENCE);
        if !DRAWN.load(Ordering::Relaxed) {
            tracing::error!("the setup window did not appear");
            std::process::exit(1);
        }
    });

    let settings = ConfigStore::read(&default_config_path());
    let language = settings.map_or("auto".to_string(), |settings| settings.general.language);
    set_language(Language::from_setting(&language));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    WINDOW_SIZE,
                    cx,
                ))),
                window_min_size: Some(WINDOW_SIZE),
                is_resizable: false,
                titlebar: Some(TitlebarOptions {
                    // The installer looks for a window with this name before it opens another one.
                    title: Some(title().into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                app_id: Some("retrace-setup".to_string()),
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, |window, cx| {
                let installer = cx.new(|_| Installer::new(request));
                let weak = installer.downgrade();
                // Closing it halfway would leave half an installation without a word.
                window.on_window_should_close(cx, move |_, cx| {
                    let busy = weak.read_with(cx, |this, _| this.is_busy());
                    !busy.unwrap_or(false)
                });
                installer
            });
            cx.spawn(async move |_| {
                if let Err(err) = opening.await {
                    tracing::error!(error = %err, "the setup window did not open");
                    std::process::exit(1);
                }
            })
            .detach();
        });
}

pub(crate) fn title() -> &'static str {
    tr("Retrace Setup", "Retrace kurulumu")
}

impl Installer {
    fn new(request: SetupRequest) -> Self {
        Self {
            page: Page::Welcome,
            occasion: Occasion::of(request.installed.as_deref(), env!("CARGO_PKG_VERSION")),
            request,
            folder: None,
            folder_problem: None,
            language: None,
            percent: 0,
            drawn: 0.0,
            drawn_at: None,
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        matches!(self.page, Page::Installing | Page::Opening)
    }

    pub(crate) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }

    pub(crate) fn choose_language(
        &mut self,
        language: Language,
        code: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_language(language);
        self.language = Some(code);
        window.set_window_title(title());
        cx.notify();
    }

    pub(crate) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose folder", "Klasör seç").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(folders))) = chosen.await else {
                return;
            };
            let Some(chosen) = folders.into_iter().next() else {
                return;
            };
            let tried = chosen.clone();
            let writable = cx
                .background_executor()
                .spawn(async move { is_writable(&tried) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.folder_problem = (!writable).then(|| {
                    tr(
                        "Windows does not let Retrace write to that folder. Choose another one.",
                        "Windows bu klasöre yazmaya izin vermiyor. Başka bir klasör seç.",
                    )
                    .into()
                });
                if writable {
                    this.folder = Some(folder_in(&chosen));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn install(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.percent = 0;
        self.drawn = 0.0;
        self.show(Page::Installing, cx);

        let installer = self.request.installer.clone();
        let folder = self.folder.clone();
        let (sender, mut percents) = tokio::sync::mpsc::unbounded_channel();
        let work = cx.background_executor().spawn(async move {
            let language = retrace_core::language();
            installation::install(&installer, folder.as_deref(), language, |percent| {
                let _ = sender.send(percent);
            })
        });
        cx.spawn(async move |this, cx| {
            while let Some(percent) = percents.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.percent = percent.min(100);
                    cx.notify();
                });
            }
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(folder) => this.open_app(folder, cx),
                Err(problem) => this.show(Page::Failed(problem.into()), cx),
            });
        })
        .detach();
    }

    /// Opens the app, which goes on with the first steps, and leaves once its window is there.
    fn open_app(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if let Some(code) = self.language {
            remember_language(&default_config_path(), code);
        }
        self.percent = 100;
        self.show(Page::Opening, cx);

        let program = folder.join(format!("retrace-ui{}", std::env::consts::EXE_SUFFIX));
        cx.spawn(async move |this, cx| {
            let timer = |time| cx.background_executor().timer(time);
            // The mark is complete before the window changes.
            timer(Duration::from_millis(500)).await;
            if let Err(err) = Command::new(&program).spawn() {
                tracing::warn!(error = %err, "the app did not start");
                let _ = this.update(cx, |this, cx| {
                    let text = tr(
                        "Retrace is installed but did not open. Open it from the Start menu.",
                        "Retrace kuruldu ama açılamadı. Başlat menüsünden aç.",
                    );
                    this.show(Page::Failed(text.into()), cx);
                });
                return;
            }
            let started = Instant::now();
            while !app_is_open() && started.elapsed() < APP_START {
                timer(Duration::from_millis(100)).await;
            }
            // It exists a moment before it is drawn.
            timer(Duration::from_millis(700)).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Moves the drawn part of the mark towards the real progress.
    fn advance(&mut self, window: &mut Window, reduce_motion: bool) {
        let now = Instant::now();
        let elapsed = self.drawn_at.replace(now).map_or(0.0, |before| {
            now.duration_since(before).as_secs_f32().min(0.05)
        });
        let target = self.percent as f32;
        if !self.is_busy() || reduce_motion {
            self.drawn = target;
            return;
        }
        self.drawn += (target - self.drawn) * (1.0 - (-elapsed / 0.12).exp());
        if (target - self.drawn).abs() < 0.2 {
            self.drawn = target;
        } else {
            window.request_animation_frame();
        }
    }
}

#[cfg(windows)]
fn app_is_open() -> bool {
    crate::singleton::is_window_open()
}

#[cfg(not(windows))]
fn app_is_open() -> bool {
    true
}

impl Render for Installer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !DRAWN.swap(true, Ordering::Relaxed) {
            tracing::info!("the setup window is open");
        }
        follow_window(window, cx);
        self.advance(window, cx.reduce_motion());
        render_installer(self, cx)
    }
}
