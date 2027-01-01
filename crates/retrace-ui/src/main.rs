//! `retrace-ui` desktop Control Center executable.
//!
//! Launches a lightweight GPUI window on demand. Closing the window terminates this process
//! completely (guaranteeing 0% UI GPU usage during gameplay) while `retrace-engine` continues
//! buffering in the system tray.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod clip_actions;
mod installer;
mod renaming;
mod settings_actions;
mod sharing;
mod trimming;
mod uninstaller;
mod updating;
mod views;

use std::rc::Rc;

use gpui_kit::{
    App, AppContext, Bounds, DisplayId, Pixels, PlatformDisplay, SharedString, Size, TaskExt,
    TitlebarOptions, WindowBounds, WindowOptions, point, px, size,
};
use retrace_config::{ConfigStore, default_config_path};
use retrace_core::{LOG_DIR_NAME, Language, init_logging, set_language};
use retrace_ui::installation;
use retrace_ui::state::default_data_dir;
use retrace_ui::theme;
use retrace_ui::updates;
use retrace_ui::window_state::WindowState;

use crate::app::RetraceApp;

const WINDOW_TITLE: &str = "Retrace";

#[cfg(windows)]
mod singleton {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, OpenMutexW, OpenProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, SYNCHRONIZATION_SYNCHRONIZE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, SW_HIDE, SW_RESTORE, SetForegroundWindow, ShowWindow,
        ShowWindowAsync,
    };
    use windows::core::{BOOL, PCWSTR, PWSTR};

    use super::WINDOW_TITLE;

    const UI_SINGLETON_MUTEX: &str = r"Local\RetraceUiSingleton";

    pub struct UiSingletonGuard(HANDLE);

    impl UiSingletonGuard {
        /// Attempts to acquire the per-session UI singleton mutex.
        ///
        /// If another `retrace-ui.exe` instance already owns it, attempts to restore and focus
        /// the existing window belonging to this executable and returns `None`.
        pub fn try_acquire_or_focus() -> Option<Self> {
            let wide_name: Vec<u16> = OsStr::new(UI_SINGLETON_MUTEX)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let Ok(handle) = (unsafe { CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) })
            else {
                // Fail open rather than preventing the user from opening the dashboard.
                return Some(Self(HANDLE::default()));
            };

            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                focus_existing_window();
                return None;
            }

            Some(Self(handle))
        }
    }

    /// Creates a mutex that exists as long as this process.
    pub fn hold(name: &str) {
        let name = windows::core::HSTRING::from(name);
        // The handle is never closed. Windows does it at the end.
        if let Err(err) = unsafe { CreateMutexW(None, false, &name) } {
            tracing::warn!(error = %err, "could not create a mutex");
        }
    }

    /// Hides a window of any program.
    pub fn hide_window(title: &str) {
        let title = windows::core::HSTRING::from(title);
        if let Ok(window) = unsafe { FindWindowW(None, &title) } {
            let _ = unsafe { ShowWindowAsync(window, SW_HIDE) };
        }
    }

    /// Whether a window of Retrace is open.
    pub fn is_window_open() -> bool {
        let name = windows::core::HSTRING::from(UI_SINGLETON_MUTEX);
        match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &name) } {
            Ok(handle) => {
                let _ = unsafe { CloseHandle(handle) };
                true
            }
            Err(_) => false,
        }
    }

    impl Drop for UiSingletonGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct SearchState {
        current_pid: u32,
        expected_exe: String,
        found: Option<HWND>,
    }

    fn normalize_win_path(path: &str) -> String {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    }

    fn current_exe_normalized() -> Option<String> {
        let exe: PathBuf = std::env::current_exe().ok()?;
        let s = exe.to_str()?;
        Some(normalize_win_path(s))
    }

    unsafe fn window_title_matches(hwnd: HWND, expected: &str) -> bool {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return false;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return false;
        }
        String::from_utf16_lossy(&buf[..copied as usize]) == expected
    }

    unsafe fn process_matches_exe(pid: u32, expected_exe: &str) -> bool {
        let Ok(proc_handle) =
            (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };

        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                proc_handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
        };
        unsafe {
            let _ = CloseHandle(proc_handle);
        }

        if !ok || len == 0 {
            return false;
        }
        let image_path = String::from_utf16_lossy(&buf[..len as usize]);
        normalize_win_path(&image_path).eq_ignore_ascii_case(expected_exe)
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut SearchState) };
        if unsafe { !IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }

        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 || pid == state.current_pid {
            return BOOL(1);
        }

        if unsafe {
            window_title_matches(hwnd, WINDOW_TITLE)
                && process_matches_exe(pid, &state.expected_exe)
        } {
            state.found = Some(hwnd);
            return BOOL(0);
        }

        BOOL(1)
    }

    fn focus_existing_window() {
        let Some(expected_exe) = current_exe_normalized() else {
            return;
        };

        let mut state = SearchState {
            current_pid: std::process::id(),
            expected_exe,
            found: None,
        };

        unsafe {
            let _ = EnumWindows(Some(enum_windows_proc), LPARAM(&raw mut state as isize));
            if let Some(hwnd) = state.found {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

const MIN_WINDOW_SIZE: Size<Pixels> = size(px(920.0), px(620.0));

/// Where the window was when it was last open, or the middle of the main screen if that place is
/// unknown or its monitor is gone.
fn opening_place(cx: &App) -> (WindowBounds, Option<DisplayId>) {
    if let Some(state) = WindowState::load(&default_data_dir()) {
        let center = state.center();
        let center = point(px(center.0), px(center.1));
        let on_display = |display: &Rc<dyn PlatformDisplay>| display.bounds().contains(&center);
        let same_display = |display: &Rc<dyn PlatformDisplay>| {
            let id = display.uuid().ok().map(|id| id.to_string());
            on_display(display) && id == state.display
        };
        let displays = cx.displays();
        let display = displays
            .iter()
            .find(|display| same_display(display))
            .or_else(|| displays.iter().find(|display| on_display(display)));
        if let Some(display) = display {
            // The resolution may be lower than last time.
            let saved = size(px(state.width), px(state.height)).max(&MIN_WINDOW_SIZE);
            let bounds = Bounds::new(
                point(px(state.x), px(state.y)),
                saved.min(&display.visible_bounds().size),
            );
            let bounds = if state.maximized {
                WindowBounds::Maximized(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            };
            return (bounds, Some(display.id()));
        }
    }

    let screen = cx
        .primary_display()
        .map_or(size(px(1920.0), px(1040.0)), |display| {
            display.visible_bounds().size
        });
    let first = size(
        (screen.width * 0.7).clamp(px(1120.0), px(1680.0)),
        (screen.height * 0.78).clamp(px(740.0), px(1050.0)),
    );
    let bounds = Bounds::centered(None, first, cx);
    (WindowBounds::Windowed(bounds), None)
}

fn main() {
    let setup = installation::setup_request(std::env::args_os());
    let name = setup.as_ref().map_or("retrace-ui", |_| "retrace-setup");
    // The uninstaller may delete the usual folder, so its window writes next to the report.
    let removing = installation::uninstall_request(std::env::args_os());
    let logs = removing
        .as_ref()
        .and_then(|report| report.parent())
        .map_or_else(
            || default_data_dir().join(LOG_DIR_NAME),
            |folder| folder.join(LOG_DIR_NAME),
        );
    init_logging(name, &logs);
    if let Some(report) = removing {
        uninstaller::run(report);
        return;
    }
    if let Some(request) = setup {
        installer::run(request);
        return;
    }

    let args = std::env::args_os().map(|arg| arg.to_string_lossy().into_owned());
    if let Some(after) = updates::install_request(args) {
        // The installer would close a window that the user has just opened.
        #[cfg(windows)]
        if singleton::is_window_open() {
            return;
        }
        updates::install_downloaded(after);
        return;
    }

    #[cfg(windows)]
    let _singleton_guard = match singleton::UiSingletonGuard::try_acquire_or_focus() {
        Some(guard) => guard,
        None => {
            tracing::info!("retrace-ui is already running; focused existing window");
            return;
        }
    };

    let config = ConfigStore::read(&default_config_path());
    let language = config.as_ref().map_or("auto", |c| &c.general.language);
    set_language(Language::from_setting(language));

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

            let (window_bounds, display_id) = opening_place(cx);
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                display_id,
                window_min_size: Some(MIN_WINDOW_SIZE),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from(WINDOW_TITLE)),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                app_id: Some("retrace-ui".to_string()),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| RetraceApp::new(config, window, cx))
            })
            .detach_and_log_err(cx);
        });
}
