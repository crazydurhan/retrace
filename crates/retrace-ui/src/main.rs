//! `retrace-ui` desktop Control Center executable.
//!
//! Launches a lightweight GPUI window on demand. Closing the window terminates this process
//! completely (guaranteeing 0% UI GPU usage during gameplay) while `retrace-engine` continues
//! buffering in the system tray.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod views;

use gpui_kit::{
    AppContext, Bounds, SharedString, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use retrace_ui::theme;

use crate::app::RetraceApp;

const WINDOW_TITLE: &str = "Retrace";

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

#[cfg(windows)]
mod singleton {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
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

fn main() {
    init_tracing();

    #[cfg(windows)]
    let _singleton_guard = match singleton::UiSingletonGuard::try_acquire_or_focus() {
        Some(guard) => guard,
        None => {
            tracing::info!("retrace-ui is already running; focused existing window");
            return;
        }
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            theme::apply_retrace_theme(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1120.0), px(740.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(920.0), px(620.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from(WINDOW_TITLE)),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                app_id: Some("retrace-ui".to_string()),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| RetraceApp::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
