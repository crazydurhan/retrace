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

    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::PCWSTR;

    use super::WINDOW_TITLE;

    const UI_SINGLETON_MUTEX: &str = r"Local\RetraceUiSingleton";

    pub struct UiSingletonGuard(HANDLE);

    impl UiSingletonGuard {
        /// Attempts to acquire the per-session UI singleton mutex.
        ///
        /// If another `retrace-ui.exe` instance already owns it, attempts to restore and focus
        /// the existing window and returns `None`.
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

    fn focus_existing_window() {
        let wide_title: Vec<u16> = OsStr::new(WINDOW_TITLE)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            if let Ok(hwnd) = FindWindowW(None, PCWSTR(wide_title.as_ptr()))
                && !hwnd.is_invalid()
            {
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

            gpui_kit::open_window(options, cx, |_, cx| cx.new(RetraceApp::new))
                .detach_and_log_err(cx);
        });
}
