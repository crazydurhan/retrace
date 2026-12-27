//! The setup window. It is shown in place of the installer's own pages.
//!
//! If it cannot be shown, this program ends with an error, and the installer shows its own pages.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::{
    AppContext, Bounds, Context, FocusHandle, IntoElement, KeyDownEvent, PathPromptOptions, Render,
    SharedString, Size, TitlebarOptions, Window, WindowBounds, WindowOptions, px, size,
};
use retrace_config::{ConfigStore, default_config_path};
use retrace_core::{LOG_DIR_NAME, Language, set_language, tr};
use retrace_ui::installation::{
    Answers, Failure, Installation, Occasion, SetupRequest, folder_in, free_bytes, is_writable,
};
use retrace_ui::settings::{HotkeyCaptureOutcome, format_keystroke_chord};
use retrace_ui::state::{QUICK_DURATIONS, default_data_dir, strip_share};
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

/// The questions, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Recording,
    Clips,
    Computer,
}

impl Step {
    pub(crate) const ALL: [Self; 3] = [Self::Recording, Self::Clips, Self::Computer];

    /// The page before this one.
    fn before(self) -> Page {
        match self {
            Self::Recording => Page::Welcome,
            Self::Clips => Page::Questions(Self::Recording),
            Self::Computer => Page::Questions(Self::Clips),
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Recording => Some(Self::Clips),
            Self::Clips => Some(Self::Computer),
            Self::Computer => None,
        }
    }
}

/// A folder that the user can pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Folder {
    Retrace,
    Clips,
}

pub(crate) enum Page {
    Welcome,
    Questions(Step),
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
    pub(crate) answers: Answers,
    /// Free space for clips, if it is known.
    pub(crate) free_bytes: Option<u64>,
    /// Whether the next keys are the new shortcut.
    pub(crate) listening: bool,
    pub(crate) shortcut_problem: Option<SharedString>,
    pub(crate) focus: FocusHandle,
    /// Side from which the page comes: 1 for the next one and -1 for the one before.
    pub(crate) direction: f32,
    /// Set to take the running installation back.
    cancel: Arc<AtomicBool>,
    /// Filled part of the memory strip. It follows the answer smoothly.
    pub(crate) strip: f32,
    percent: u32,
    /// Part of the mark that is drawn. It follows `percent` smoothly.
    pub(crate) drawn: f32,
    drawn_at: Option<Instant>,
}

/// Shows the setup window until it is closed or Retrace is installed and open.
pub(crate) fn run(request: SetupRequest) {
    let answers = Answers::suggested(ConfigStore::read(&default_config_path()));
    set_language(Language::from_setting(&answers.settings.general.language));
    // Closing it halfway would leave half an installation without a word.
    open_window(title, Installer::is_busy, move |cx| {
        Installer::new(request, answers, cx)
    });
}

/// Shows a window of the installer or the uninstaller until it is closed. It stays open while it
/// `is_busy`.
pub(crate) fn open_window<V: Render>(
    title: fn() -> &'static str,
    is_busy: fn(&V) -> bool,
    build: impl FnOnce(&mut Context<V>) -> V + 'static,
) {
    // The other side of installer/retrace.iss looks for it.
    #[cfg(windows)]
    crate::singleton::hold(r"Local\RetraceSetupWindow");
    // Also ends a window that hangs before it is drawn.
    std::thread::spawn(|| {
        std::thread::sleep(PATIENCE);
        if !DRAWN.load(Ordering::Relaxed) {
            tracing::error!("the setup window did not appear");
            std::process::exit(1);
        }
    });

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
            let opening = gpui_kit::open_window(options, cx, move |window, cx| {
                let view = cx.new(build);
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    let busy = weak.read_with(cx, |this, _| is_busy(this));
                    !busy.unwrap_or(false)
                });
                view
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
    fn new(request: SetupRequest, answers: Answers, cx: &mut Context<Self>) -> Self {
        Self {
            free_bytes: free_bytes(&answers.settings.replay.output_dir),
            strip: strip_of(&answers),
            answers,
            listening: false,
            shortcut_problem: None,
            focus: cx.focus_handle(),
            direction: 1.0,
            cancel: Arc::default(),
            page: Page::Welcome,
            occasion: Occasion::of(request.installed.as_deref(), env!("CARGO_PKG_VERSION")),
            request,
            folder: None,
            folder_problem: None,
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
        self.direction = 1.0;
        self.listening = false;
        self.shortcut_problem = None;
        self.folder_problem = None;
        cx.notify();
    }

    pub(crate) fn go_back(&mut self, from: Step, cx: &mut Context<Self>) {
        self.show(from.before(), cx);
        self.direction = -1.0;
    }

    pub(crate) fn go_on(&mut self, from: Step, cx: &mut Context<Self>) {
        match from.next() {
            Some(step) => self.show(Page::Questions(step), cx),
            None => self.install(cx),
        }
    }

    pub(crate) fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.listening = !self.listening;
        self.shortcut_problem = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.listening {
            return;
        }
        cx.stop_propagation();
        let keys = &event.keystroke;
        let held = keys.modifiers;
        let refused = match format_keystroke_chord(
            &keys.key,
            held.control,
            held.alt,
            held.shift,
            held.platform,
        ) {
            HotkeyCaptureOutcome::IgnoreModifierOnly => return,
            HotkeyCaptureOutcome::Cancel | HotkeyCaptureOutcome::Clear => None,
            HotkeyCaptureOutcome::Captured(chord) => {
                (!self.answers.use_shortcut(chord.clone())).then_some(chord)
            }
            HotkeyCaptureOutcome::Unrecognized(key) => Some(key),
        };
        self.listening = refused.is_some();
        self.shortcut_problem = refused.map(|keys| {
            tr!(
                "{keys} cannot be the shortcut. Press other keys.",
                "{keys} kısayol olamaz. Başka tuşlara bas."
            )
            .into()
        });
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
        self.answers.settings.general.language = code.to_string();
        window.set_window_title(title());
        cx.notify();
    }

    pub(crate) fn choose_folder(&mut self, which: Folder, cx: &mut Context<Self>) {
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
                match which {
                    _ if !writable => {}
                    Folder::Retrace => this.folder = Some(folder_in(&chosen)),
                    Folder::Clips => {
                        this.free_bytes = free_bytes(&chosen);
                        this.answers.settings.replay.output_dir = chosen;
                    }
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
        self.cancel = Arc::default();

        let cancel = self.cancel.clone();
        let installation = Installation {
            installer: self.request.installer.clone(),
            folder: self.folder.clone(),
            // An update asks nothing and leaves the settings alone.
            answers: (self.occasion == Occasion::First).then(|| self.answers.clone()),
            language: retrace_core::language(),
            log: log_path(),
        };
        let (sender, mut percents) = tokio::sync::mpsc::unbounded_channel();
        let work = cx.background_executor().spawn(async move {
            // Before the installation, because the engine starts at its end and reads them then.
            let settings = default_config_path();
            let had_settings = settings.exists();
            if let Some(answers) = &installation.answers
                && let Err(err) = answers.save(&settings)
            {
                tracing::warn!(error = %err, "could not save the answers");
            }
            let result = installation.run(&cancel, |percent| {
                let _ = sender.send(percent);
            });
            if result == Err(Failure::Cancelled) && !had_settings {
                let _ = std::fs::remove_file(&settings);
            }
            result
        });
        cx.spawn(async move |this, cx| {
            while let Some(percent) = percents.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if !this.is_cancelling() {
                        this.percent = percent.min(100);
                    }
                    cx.notify();
                });
            }
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(folder) => this.open_app(folder, cx),
                Err(Failure::Cancelled) => {
                    this.show(Page::Welcome, cx);
                    this.direction = -1.0;
                }
                Err(Failure::Problem(problem)) => this.show(Page::Failed(problem.into()), cx),
            });
        })
        .detach();
    }

    /// Whether the user may still change their mind. An update cannot bring the old files back, and
    /// near the end there is nothing left to skip.
    pub(crate) fn can_cancel(&self) -> bool {
        self.occasion == Occasion::First && self.percent < 95
    }

    pub(crate) fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        // The mark goes back too.
        self.percent = 0;
        cx.notify();
    }

    /// Opens the app, which goes on with the first steps, and leaves once its window is there.
    fn open_app(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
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

    /// Moves the memory strip and the drawn part of the mark towards their real values.
    fn advance(&mut self, window: &mut Window, reduce_motion: bool) {
        let drawn = if self.is_busy() {
            self.drawn
        } else {
            self.percent as f32
        };
        let mut motion = Motion::new(&mut self.drawn_at, reduce_motion);
        self.drawn = motion.towards(drawn, self.percent as f32, 0.12);
        self.strip =
            motion.towards(self.strip * 100.0, strip_of(&self.answers) * 100.0, 0.12) / 100.0;
        motion.go_on(window);
    }
}

/// One frame in which drawn values follow their real ones.
pub(crate) struct Motion {
    elapsed: f32,
    reduced: bool,
    moves: bool,
}

impl Motion {
    pub(crate) fn new(last: &mut Option<Instant>, reduced: bool) -> Self {
        let now = Instant::now();
        let elapsed = last.replace(now).map_or(0.0, |before| {
            now.duration_since(before).as_secs_f32().min(0.05)
        });
        Self {
            elapsed,
            reduced,
            moves: false,
        }
    }

    /// The next value in percent on the way to `target`. It is slower with a longer `time`, in
    /// seconds.
    pub(crate) fn towards(&mut self, value: f32, target: f32, time: f32) -> f32 {
        let next = value + (target - value) * (1.0 - (-self.elapsed / time).exp());
        if self.reduced || (target - next).abs() < 0.2 {
            target
        } else {
            self.moves = true;
            next
        }
    }

    pub(crate) fn go_on(self, window: &Window) {
        if self.moves {
            window.request_animation_frame();
        }
    }
}

/// Where the installer keeps its notes.
pub(crate) fn log_path() -> PathBuf {
    default_data_dir().join(LOG_DIR_NAME).join("installer.log")
}

/// Tells that the window is there.
pub(crate) fn note_drawn() {
    if DRAWN.swap(true, Ordering::Relaxed) {
        return;
    }
    tracing::info!("the setup window is open");
    #[cfg(windows)]
    crate::singleton::hide_window("Retrace Setup is opening");
}

/// Part of the memory strip that the answer fills.
fn strip_of(answers: &Answers) -> f32 {
    let [.., longest] = QUICK_DURATIONS;
    let secs = answers.settings.replay.duration_secs;
    strip_share(secs as f32, longest.max(secs) as f32)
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
        note_drawn();
        follow_window(window, cx);
        self.advance(window, cx.reduce_motion());
        render_installer(self, cx)
    }
}
