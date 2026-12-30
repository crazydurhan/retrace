//! Anti-cheat-safe click-through corner notification window. [`crate::toast_art`] draws it.
//!
//! Strictly Medium Integrity with zero DLL injection: uses a borderless topmost Win32 window
//! (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`,
//! shown exclusively via `SW_SHOWNOACTIVATE`) rendered via `UpdateLayeredWindow`.

use retrace_config::NotificationCorner;

use crate::brand;

/// Status color shown at the end of the mark on the corner notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillAccent {
    /// Signal yellow, used for saved clips.
    Success,
    /// Orange, used for hotkey conflicts or encoder fallbacks.
    Warning,
    /// Red, used for save/runtime errors.
    Error,
}

impl PillAccent {
    /// Returns the RGB color tuple for this accent.
    #[inline]
    pub const fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Success => brand::SIGNAL_RGB,
            Self::Warning => brand::WARNING_RGB,
            Self::Error => brand::ERROR_RGB,
        }
    }
}

/// Computes the `(x, y)` screen-space top-left origin for a pill of size `(pill_w, pill_h)`
/// anchored inside monitor `work_area = (left, top, right, bottom)` with `margin` pixels.
pub fn compute_pill_origin(
    work_area: (i32, i32, i32, i32),
    pill_w: i32,
    pill_h: i32,
    margin: i32,
    corner: NotificationCorner,
) -> (i32, i32) {
    let (left, top, right, bottom) = work_area;
    match corner {
        NotificationCorner::TopLeft => (left + margin, top + margin),
        NotificationCorner::TopRight => (right - pill_w - margin, top + margin),
        NotificationCorner::BottomLeft => (left + margin, bottom - pill_h - margin),
        NotificationCorner::BottomRight => (right - pill_w - margin, bottom - pill_h - margin),
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsStr;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc as std_mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use retrace_config::NotificationCorner;
    use retrace_core::{RetraceError, SaveNotification};
    use windows::Win32::Foundation::{
        COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush,
        GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
        MonitorFromPoint, SelectObject,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
        SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
        GetMessageW, GetWindowLongPtrW, HWND_TOPMOST, KillTimer, MSG, PM_REMOVE, PeekMessageW,
        PostMessageW, PostQuitMessage, RegisterClassExW, SPI_GETCLIENTAREAANIMATION, SW_HIDE,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UnregisterClassW, UpdateLayeredWindow,
        WM_DESTROY, WM_QUIT, WM_TIMER, WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::{BOOL, PCWSTR};

    use super::{PillAccent, compute_pill_origin};
    use crate::toast_art::{
        ENTER_MS, EXIT_MS, Motion, ToastArt, automatic_clip_text, saved_clip_text,
    };

    static PILL_CLASS_SEQ: AtomicU64 = AtomicU64::new(0);

    /// Distance from the screen corner at 100 % display scale.
    const PILL_MARGIN: f32 = 24.0;
    const TIMER_ID_HOLD: usize = 1;

    const WM_APP_SHOW: u32 = WM_USER + 201;
    const WM_APP_QUIT: u32 = WM_USER + 202;

    #[derive(Debug, Clone)]
    struct ToastPayload {
        title: String,
        /// Without it, the title is alone on a small notification.
        detail: Option<String>,
        accent: PillAccent,
        corner: NotificationCorner,
        duration_ms: u32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Phase {
        Entering,
        Holding,
        Leaving,
    }

    /// The notification on screen.
    struct ActiveToast {
        art: ToastArt,
        surface: Surface,
        origin: POINT,
        phase: Phase,
        phase_start: Instant,
        reduced_motion: bool,
    }

    impl ActiveToast {
        fn new(payload: &ToastPayload) -> Option<Self> {
            let monitor = primary_monitor();
            let scale = monitor_scale(monitor);
            let accent = payload.accent.rgb();
            let art = match &payload.detail {
                Some(detail) => ToastArt::new(&payload.title, detail, accent, scale),
                None => ToastArt::small(&payload.title, accent, scale),
            };
            let (width, height) = (art.width() as i32, art.height() as i32);
            let (x, y) = compute_pill_origin(
                work_area(monitor),
                width,
                height,
                (PILL_MARGIN * scale).round() as i32,
                payload.corner,
            );
            Some(Self {
                surface: Surface::new(width, height)?,
                art,
                origin: POINT { x, y },
                phase: Phase::Entering,
                phase_start: Instant::now(),
                reduced_motion: !animations_enabled(),
            })
        }

        fn present(&mut self, hwnd: HWND, motion: Motion) {
            self.art.draw(motion, self.surface.pixels());
            self.surface.present(hwnd, self.origin);
        }
    }

    struct PillWindowState {
        pending: Arc<Mutex<Option<ToastPayload>>>,
        active: Option<ActiveToast>,
    }

    impl PillWindowState {
        fn show_pending(&mut self, hwnd: HWND) {
            let payload = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let Some(payload) = payload else {
                return;
            };
            let Some(mut toast) = ActiveToast::new(&payload) else {
                tracing::warn!("could not create the corner notification bitmap");
                return;
            };
            toast.present(hwnd, Motion::enter(0.0, toast.reduced_motion));
            self.active = Some(toast);

            let visible_ms = payload.duration_ms.max(500) + ENTER_MS as u32;
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                // Replaces the timer of a notification that is still showing.
                let _ = SetTimer(Some(hwnd), TIMER_ID_HOLD, visible_ms, None);
            }
        }

        fn start_leaving(&mut self, hwnd: HWND) {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_HOLD);
            }
            if let Some(toast) = &mut self.active {
                toast.phase = Phase::Leaving;
                toast.phase_start = Instant::now();
            }
        }

        fn is_moving(&self) -> bool {
            self.active
                .as_ref()
                .is_some_and(|toast| toast.phase != Phase::Holding)
        }

        /// Draws the current moment of the entrance or exit.
        fn step(&mut self, hwnd: HWND) {
            let Some(toast) = &mut self.active else {
                return;
            };
            let ms = toast.phase_start.elapsed().as_secs_f32() * 1_000.0;
            match toast.phase {
                Phase::Holding => {}
                Phase::Entering => {
                    toast.present(hwnd, Motion::enter(ms, toast.reduced_motion));
                    if ms >= ENTER_MS {
                        toast.phase = Phase::Holding;
                    }
                }
                Phase::Leaving if ms < EXIT_MS => {
                    toast.present(hwnd, Motion::exit(ms, toast.reduced_motion));
                }
                Phase::Leaving => {
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    self.active = None;
                }
            }
        }
    }

    fn primary_monitor() -> HMONITOR {
        unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
    }

    fn work_area(monitor: HMONITOR) -> (i32, i32, i32, i32) {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
            let r = info.rcWork;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (0, 0, 1920, 1080)
        }
    }

    /// Display scale of `monitor`, `1.0` for 100 %.
    fn monitor_scale(monitor: HMONITOR) -> f32 {
        let (mut dpi_x, mut dpi_y) = (96, 96);
        match unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } {
            Ok(()) => dpi_x as f32 / 96.0,
            Err(_) => 1.0,
        }
    }

    /// The Windows setting "Animation effects".
    fn animations_enabled() -> bool {
        let mut enabled = BOOL(1);
        let read = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut enabled).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        read.is_err() || enabled.as_bool()
    }

    /// Top-down 32-bit bitmap that is presented through `UpdateLayeredWindow`.
    struct Surface {
        dc: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
        bits: *mut u8,
        width: i32,
        height: i32,
    }

    impl Surface {
        fn new(width: i32, height: i32) -> Option<Self> {
            let dc = unsafe { CreateCompatibleDC(None) };
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = ptr::null_mut();
            let bitmap =
                unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
            match bitmap {
                Ok(bitmap) if !bits.is_null() => Some(Self {
                    dc,
                    bitmap,
                    previous: unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) },
                    bits: bits.cast(),
                    width,
                    height,
                }),
                _ => {
                    unsafe {
                        let _ = DeleteDC(dc);
                    }
                    None
                }
            }
        }

        fn pixels(&mut self) -> &mut [u8] {
            let len = self.width as usize * self.height as usize * 4;
            // SAFETY: the DIB section holds `len` bytes and lives as long as `self`. The flush ends
            // any batched GDI access to it.
            unsafe {
                let _ = GdiFlush();
                std::slice::from_raw_parts_mut(self.bits, len)
            }
        }

        fn present(&self, hwnd: HWND, origin: POINT) {
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let source = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            unsafe {
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&origin),
                    Some(&size),
                    Some(self.dc),
                    Some(&source),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
            }
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.previous);
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                let _ = DeleteDC(self.dc);
            }
        }
    }

    fn wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    unsafe extern "system" fn pill_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_APP_SHOW => {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
                if !ptr.is_null() {
                    unsafe { (*ptr).show_pending(hwnd) };
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
                if !ptr.is_null() && wparam.0 == TIMER_ID_HOLD {
                    unsafe { (*ptr).start_leaving(hwnd) };
                }
                LRESULT(0)
            }
            WM_APP_QUIT => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
                if !ptr.is_null() {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_HOLD);
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        drop(Box::from_raw(ptr));
                    }
                }
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Anti-cheat-safe click-through borderless topmost corner toast pill overlay.
    pub struct ToastPillOverlay {
        hwnd_raw: usize,
        pending: Arc<Mutex<Option<ToastPayload>>>,
        thread: Option<JoinHandle<()>>,
    }

    impl ToastPillOverlay {
        /// Starts the dedicated Win32 layered toast pill window thread.
        pub fn new() -> Result<Self, RetraceError> {
            let pending = Arc::new(Mutex::new(None));
            let thread_pending = Arc::clone(&pending);
            let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<usize, RetraceError>>(1);

            let thread = thread::Builder::new()
                .name("retrace-toast-pill".to_string())
                .spawn(move || {
                    run_pill_thread(thread_pending, ready_tx);
                })
                .map_err(|e| {
                    RetraceError::Io(std::io::Error::other(format!(
                        "failed to spawn toast pill thread: {e}"
                    )))
                })?;

            let hwnd_raw = ready_rx.recv().map_err(|_| {
                RetraceError::Unsupported(
                    "toast pill thread exited before window creation".to_string(),
                )
            })??;

            Ok(Self {
                hwnd_raw,
                pending,
                thread: Some(thread),
            })
        }

        /// Displays a clip-saved confirmation pill without ever stealing focus.
        pub fn show_saved(
            &self,
            notification: &SaveNotification,
            corner: NotificationCorner,
            duration_ms: u32,
        ) {
            let (title, detail) = match notification.auto_kills {
                Some(kills) => (automatic_clip_text(kills), None),
                None => {
                    let (title, detail) = saved_clip_text(
                        &notification.app_name,
                        notification.duration_ms,
                        notification.size_bytes,
                    );
                    (title, Some(detail))
                }
            };
            self.show(ToastPayload {
                title,
                detail,
                accent: PillAccent::Success,
                corner,
                duration_ms,
            });
        }

        /// Displays one short line that something was done.
        pub fn show_done(&self, title: &str, corner: NotificationCorner, duration_ms: u32) {
            self.show(ToastPayload {
                title: title.to_string(),
                detail: None,
                accent: PillAccent::Success,
                corner,
                duration_ms,
            });
        }

        /// Displays a warning or error pill (e.g. hotkey conflict or encoder fallback) without
        /// stealing focus.
        pub fn show_alert(
            &self,
            title: &str,
            message: &str,
            accent: PillAccent,
            corner: NotificationCorner,
            duration_ms: u32,
        ) {
            self.show(ToastPayload {
                title: title.to_string(),
                detail: Some(message.to_string()),
                accent,
                corner,
                duration_ms,
            });
        }

        fn show(&self, payload: ToastPayload) {
            *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(payload);
            let hwnd = HWND(self.hwnd_raw as *mut core::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_SHOW, WPARAM(0), LPARAM(0));
            }
        }
    }

    impl Drop for ToastPillOverlay {
        fn drop(&mut self) {
            if self.hwnd_raw != 0 {
                let hwnd = HWND(self.hwnd_raw as *mut core::ffi::c_void);
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_pill_thread(
        pending: Arc<Mutex<Option<ToastPayload>>>,
        ready_tx: std_mpsc::SyncSender<Result<usize, RetraceError>>,
    ) {
        // Without this, Windows enlarges the finished bitmap on scaled displays and blurs the text.
        // Only this thread changes, so capture keeps its own view of the screen.
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

        let hmodule = match unsafe { GetModuleHandleW(None) } {
            Ok(m) => m,
            Err(err) => {
                let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                    "GetModuleHandleW failed: {err}"
                ))));
                return;
            }
        };
        let hinstance = HINSTANCE(hmodule.0);

        let seq = PILL_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
        let class_name_str = format!("RetraceToastPillWindow_{}_{seq}", std::process::id());
        let class_name = wide_null(&class_name_str);

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(pill_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };

        if unsafe { RegisterClassExW(&wc) } == 0 {
            let _ = ready_tx.send(Err(RetraceError::Unsupported(
                "RegisterClassExW for toast pill failed".to_string(),
            )));
            return;
        }

        let state = Box::new(PillWindowState {
            pending,
            active: None,
        });

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;

        let hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(wide_null("Retrace Toast").as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                unsafe {
                    let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
                }
                let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                    "CreateWindowExW for toast pill failed: {err}"
                ))));
                return;
            }
        };

        // Transfer state ownership to GWLP_USERDATA strictly after window creation succeeds so
        // WM_DESTROY frees it exactly once and failed CreateWindowExW never causes a double-free.
        let state_ptr = Box::into_raw(state);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }

        let _ = ready_tx.send(Ok(hwnd.0 as usize));

        run_message_loop(hwnd);

        unsafe {
            let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
        }
    }

    /// Handles messages until the window is gone, and draws frames while a notification moves.
    fn run_message_loop(hwnd: HWND) {
        let mut msg = MSG::default();
        loop {
            // Null once the window is destroyed. Never held across a dispatched message, because
            // the window procedure uses the same state.
            let moving = {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
                !ptr.is_null() && unsafe { (*ptr).is_moving() }
            };
            if !moving {
                if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
                    return;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                continue;
            }

            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
            if !ptr.is_null() {
                unsafe { (*ptr).step(hwnd) };
            }
            // One frame per screen refresh.
            if unsafe { DwmFlush() }.is_err() {
                thread::sleep(Duration::from_millis(8));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

        use super::*;

        fn wait_until(what: &str, done: impl Fn() -> bool) {
            let start = Instant::now();
            while !done() {
                assert!(start.elapsed() < Duration::from_secs(10), "{what}");
                thread::sleep(Duration::from_millis(10));
            }
        }

        #[test]
        fn notification_appears_leaves_and_can_be_shown_again() {
            let overlay = ToastPillOverlay::new().expect("notification window");
            let hwnd_raw = overlay.hwnd_raw;
            let visible =
                || unsafe { IsWindowVisible(HWND(hwnd_raw as *mut core::ffi::c_void)) }.as_bool();
            for _ in 0..2 {
                let show = |title| {
                    overlay.show_alert(
                        title,
                        "Detail",
                        PillAccent::Warning,
                        NotificationCorner::TopRight,
                        500,
                    );
                };
                show("First");
                wait_until("appears", visible);
                show("Second");
                wait_until("leaves", || !visible());
            }
            overlay.show_alert(
                "Quit",
                "",
                PillAccent::Error,
                NotificationCorner::TopLeft,
                500,
            );
            drop(overlay);
        }
    }
}

#[cfg(windows)]
pub use win_impl::ToastPillOverlay;
