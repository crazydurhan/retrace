//! Anti-cheat-safe click-through corner toast pill formatting, layout, premultiplied RGBA/BGRA
//! rendering, and Win32 layered topmost window implementation.
//!
//! Strictly Medium Integrity with zero DLL injection: uses a borderless topmost Win32 window
//! (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`,
//! shown exclusively via `SW_SHOWNOACTIVATE`) rendered via `UpdateLayeredWindow`.

use retrace_config::NotificationCorner;

/// Visual accent palette for the corner toast pill status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillAccent {
    /// Emerald green dot used for successful clip saves.
    Success,
    /// Amber dot used for hotkey conflicts or encoder fallbacks.
    Warning,
    /// Crimson red dot used for save/runtime errors.
    Error,
}

impl PillAccent {
    /// Returns the RGB color tuple for this accent dot.
    #[inline]
    pub const fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Success => (34, 197, 94),
            Self::Warning => (245, 158, 11),
            Self::Error => (239, 68, 68),
        }
    }
}

/// Formats the standard save confirmation toast pill copy, e.g.
/// `"✓ Retrace • Son 60 sn kaydedildi (38.4 MB)"`.
pub fn format_saved_toast_text(duration_ms: u64, size_bytes: u64) -> String {
    let secs = duration_ms.saturating_add(500) / 1_000;
    let display_secs = secs.max(1);
    let size_mb = (size_bytes as f64) / (1024.0 * 1024.0);
    format!("✓ Retrace • Son {display_secs} sn kaydedildi ({size_mb:.1} MB)")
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

/// Renders an anti-aliased dark rounded pill with a glowing accent status dot into a top-down
/// premultiplied 32-bit BGRA byte buffer (`width * height * 4` bytes) ready for Win32
/// `UpdateLayeredWindow(..., ULW_ALPHA)`.
pub fn render_pill_bgra_premultiplied(
    width: u32,
    height: u32,
    accent_rgb: (u8, u8, u8),
    alpha_scale: f32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    let scale = if alpha_scale.is_finite() {
        alpha_scale.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if w == 0 || h == 0 || scale <= 0.0 {
        return buf;
    }

    let fw = width as f32;
    let fh = height as f32;
    let radius = (fh * 0.5).max(1.0);
    let half_w = fw * 0.5;
    let half_h = fh * 0.5;
    let inner_x = (half_w - radius).max(0.0);
    let inner_y = (half_h - radius).max(0.0);

    let dot_cx = radius.max(18.0);
    let dot_cy = half_h;
    let dot_r = 5.0f32;
    let glow_r = 10.0f32;

    for y in 0..h {
        let py = y as f32 + 0.5;
        let dy = (py - half_h).abs() - inner_y;

        for x in 0..w {
            let px = x as f32 + 0.5;
            let dx = (px - half_w).abs() - inner_x;

            // Signed distance to the rounded capsule boundary.
            let qx = dx.max(0.0);
            let qy = dy.max(0.0);
            let outside = (qx * qx + qy * qy).sqrt();
            let inside = dx.max(dy).min(0.0);
            let sdf = outside + inside - radius;

            let coverage = (0.5 - sdf).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }

            // Base dark pill (#14161C at ~92% alpha) with crisp 1px subtle inner border.
            let mut r = 20.0f32;
            let mut g = 22.0f32;
            let mut b = 28.0f32;
            let mut a = 0.92f32 * coverage;

            if sdf > -1.35 && sdf <= 0.5 {
                let border_t = (1.0 - ((sdf + 0.5).abs() / 0.9)).clamp(0.0, 1.0) * 0.22;
                r = r + (255.0 - r) * border_t;
                g = g + (255.0 - g) * border_t;
                b = b + (255.0 - b) * border_t;
            }

            // Left status dot + soft radial glow.
            let ddx = px - dot_cx;
            let ddy = py - dot_cy;
            let dist = (ddx * ddx + ddy * ddy).sqrt();
            if dist < glow_r {
                let glow_t = ((1.0 - dist / glow_r).powi(2) * 0.35).clamp(0.0, 1.0);
                r = r + (f32::from(accent_rgb.0) - r) * glow_t;
                g = g + (f32::from(accent_rgb.1) - g) * glow_t;
                b = b + (f32::from(accent_rgb.2) - b) * glow_t;
            }
            let dot_cov = (dot_r + 0.5 - dist).clamp(0.0, 1.0);
            if dot_cov > 0.0 {
                r = r + (f32::from(accent_rgb.0) - r) * dot_cov;
                g = g + (f32::from(accent_rgb.1) - g) * dot_cov;
                b = b + (f32::from(accent_rgb.2) - b) * dot_cov;
                a = a.max(coverage * dot_cov);
            }

            let final_a = (a * scale).clamp(0.0, 1.0);
            let idx = (y * w + x) * 4;
            // Premultiplied BGRA layout required by Win32 UpdateLayeredWindow (AC_SRC_ALPHA).
            buf[idx] = (b * final_a).round().clamp(0.0, 255.0) as u8;
            buf[idx + 1] = (g * final_a).round().clamp(0.0, 255.0) as u8;
            buf[idx + 2] = (r * final_a).round().clamp(0.0, 255.0) as u8;
            buf[idx + 3] = (final_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    buf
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
    use std::time::Instant;

    use retrace_config::NotificationCorner;
    use retrace_core::{RetraceError, SaveNotification};
    use windows::Win32::Foundation::{
        COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW,
        DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE,
        DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FF_DONTCARE, FW_SEMIBOLD, GetMonitorInfoW,
        HBITMAP, HDC, HFONT, HGDIOBJ, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
        OUT_DEFAULT_PRECIS, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, HWND_TOPMOST, KillTimer, MSG, PostMessageW,
        PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
        ULW_ALPHA, UnregisterClassW, UpdateLayeredWindow, WM_DESTROY, WM_NCCREATE, WM_TIMER,
        WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::PCWSTR;

    use super::{
        PillAccent, compute_pill_origin, format_saved_toast_text, render_pill_bgra_premultiplied,
    };

    static PILL_CLASS_SEQ: AtomicU64 = AtomicU64::new(0);

    const PILL_WIDTH: i32 = 400;
    const PILL_HEIGHT: i32 = 46;
    const PILL_MARGIN: i32 = 24;
    const FADE_DURATION_MS: u64 = 250;
    const FADE_TICK_MS: u32 = 16;

    const TIMER_ID_HOLD: usize = 1;
    const TIMER_ID_FADE: usize = 2;

    const WM_APP_SHOW: u32 = WM_USER + 201;
    const WM_APP_QUIT: u32 = WM_USER + 202;

    #[derive(Debug, Clone)]
    struct ToastPayload {
        text: String,
        accent: PillAccent,
        corner: NotificationCorner,
        duration_ms: u32,
    }

    struct PillWindowState {
        pending: Arc<Mutex<Option<ToastPayload>>>,
        active: Option<ToastPayload>,
        fade_start: Option<Instant>,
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

            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_HOLD);
                let _ = KillTimer(Some(hwnd), TIMER_ID_FADE);
            }

            self.fade_start = None;
            render_and_present(hwnd, &payload, 1.0);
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
                let hold_ms = payload.duration_ms.max(500);
                let _ = SetTimer(Some(hwnd), TIMER_ID_HOLD, hold_ms, None);
            }
            self.active = Some(payload);
        }

        fn handle_timer(&mut self, hwnd: HWND, timer_id: usize) {
            match timer_id {
                TIMER_ID_HOLD => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_ID_HOLD);
                        let _ = SetTimer(Some(hwnd), TIMER_ID_FADE, FADE_TICK_MS, None);
                    }
                    self.fade_start = Some(Instant::now());
                }
                TIMER_ID_FADE => {
                    let Some(payload) = self.active.as_ref() else {
                        self.hide(hwnd);
                        return;
                    };
                    let elapsed_ms = self
                        .fade_start
                        .map_or(FADE_DURATION_MS, |t| t.elapsed().as_millis() as u64);
                    if elapsed_ms >= FADE_DURATION_MS {
                        self.hide(hwnd);
                    } else {
                        let alpha = 1.0 - (elapsed_ms as f32 / FADE_DURATION_MS as f32);
                        render_and_present(hwnd, payload, alpha);
                    }
                }
                _ => {}
            }
        }

        fn hide(&mut self, hwnd: HWND) {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_HOLD);
                let _ = KillTimer(Some(hwnd), TIMER_ID_FADE);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            self.active = None;
            self.fade_start = None;
        }
    }

    fn primary_monitor_work_area() -> (i32, i32, i32, i32) {
        let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut info).as_bool() } {
            let r = info.rcWork;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (0, 0, 1920, 1080)
        }
    }

    /// Creates a top-down 32-bit DIB section, returning `(HBITMAP, pixel_ptr)`.
    unsafe fn create_top_down_dib(hdc: HDC, width: i32, height: i32) -> Option<(HBITMAP, *mut u8)> {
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
        let hbmp = unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
            .ok()?;
        if bits.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(hbmp.0));
            }
            return None;
        }
        Some((hbmp, bits.cast::<u8>()))
    }

    fn render_and_present(hwnd: HWND, payload: &ToastPayload, alpha_scale: f32) {
        let work_area = primary_monitor_work_area();
        let (x, y) = compute_pill_origin(
            work_area,
            PILL_WIDTH,
            PILL_HEIGHT,
            PILL_MARGIN,
            payload.corner,
        );

        let mut pill_bgra = render_pill_bgra_premultiplied(
            PILL_WIDTH as u32,
            PILL_HEIGHT as u32,
            payload.accent.rgb(),
            alpha_scale,
        );

        unsafe {
            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return;
            }

            // 1. Render crisp white text onto a black scratch DIB to extract exact antialiased
            //    coverage (since GDI DrawTextW clears alpha bytes on 32-bit DIBs).
            if let Some((text_bmp, text_bits)) =
                create_top_down_dib(mem_dc, PILL_WIDTH, PILL_HEIGHT)
            {
                let old_bmp = SelectObject(mem_dc, HGDIOBJ(text_bmp.0));
                let font_face = wide_null("Segoe UI");
                let hfont: HFONT = CreateFontW(
                    -15,
                    0,
                    0,
                    0,
                    FW_SEMIBOLD.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
                    PCWSTR(font_face.as_ptr()),
                );
                let old_font = if !hfont.is_invalid() {
                    Some(SelectObject(mem_dc, HGDIOBJ(hfont.0)))
                } else {
                    None
                };

                let _ = SetBkMode(mem_dc, TRANSPARENT);
                let _ = SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));

                let mut text_wide: Vec<u16> = OsStr::new(&payload.text).encode_wide().collect();
                let mut rect = RECT {
                    left: 38,
                    top: 0,
                    right: PILL_WIDTH - 16,
                    bottom: PILL_HEIGHT,
                };
                let _ = DrawTextW(
                    mem_dc,
                    &mut text_wide,
                    &mut rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );

                // Composite white text coverage over the premultiplied pill BGRA buffer.
                let total_bytes = (PILL_WIDTH as usize) * (PILL_HEIGHT as usize) * 4;
                let text_slice = std::slice::from_raw_parts(text_bits, total_bytes);
                for px in (0..total_bytes).step_by(4) {
                    let cov_u8 = text_slice[px]
                        .max(text_slice[px + 1])
                        .max(text_slice[px + 2]);
                    if cov_u8 == 0 {
                        continue;
                    }
                    let text_a = (f32::from(cov_u8) / 255.0) * alpha_scale;
                    let inv = 1.0 - text_a;
                    // Near-white (#F3F5FA) premultiplied over existing BGRA pixel.
                    let dst_b = f32::from(pill_bgra[px]);
                    let dst_g = f32::from(pill_bgra[px + 1]);
                    let dst_r = f32::from(pill_bgra[px + 2]);
                    let dst_a = f32::from(pill_bgra[px + 3]) / 255.0;

                    pill_bgra[px] = (250.0 * text_a + dst_b * inv).round().clamp(0.0, 255.0) as u8;
                    pill_bgra[px + 1] =
                        (245.0 * text_a + dst_g * inv).round().clamp(0.0, 255.0) as u8;
                    pill_bgra[px + 2] =
                        (243.0 * text_a + dst_r * inv).round().clamp(0.0, 255.0) as u8;
                    let out_a = (text_a + dst_a * inv).clamp(0.0, 1.0);
                    pill_bgra[px + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }

                if let Some(prev) = old_font {
                    SelectObject(mem_dc, prev);
                }
                if !hfont.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(hfont.0));
                }
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(text_bmp.0));
            }

            // 2. Copy final premultiplied BGRA pill into presentation DIB and call UpdateLayeredWindow.
            if let Some((out_bmp, out_bits)) = create_top_down_dib(mem_dc, PILL_WIDTH, PILL_HEIGHT)
            {
                ptr::copy_nonoverlapping(pill_bgra.as_ptr(), out_bits, pill_bgra.len());
                let old_bmp = SelectObject(mem_dc, HGDIOBJ(out_bmp.0));

                let dst_pt = POINT { x, y };
                let size = SIZE {
                    cx: PILL_WIDTH,
                    cy: PILL_HEIGHT,
                };
                let src_pt = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };

                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&dst_pt),
                    Some(&size),
                    Some(mem_dc),
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );

                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(out_bmp.0));
            }

            let _ = DeleteDC(mem_dc);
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
            WM_NCCREATE => {
                let cs = lparam.0 as *const CREATESTRUCTW;
                if !cs.is_null() {
                    let state_ptr = unsafe { (*cs).lpCreateParams };
                    unsafe {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
                    }
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_APP_SHOW => {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
                if !ptr.is_null() {
                    unsafe { (*ptr).show_pending(hwnd) };
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PillWindowState;
                if !ptr.is_null() {
                    unsafe { (*ptr).handle_timer(hwnd, wparam.0) };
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
                        let _ = KillTimer(Some(hwnd), TIMER_ID_FADE);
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
            let text = format_saved_toast_text(notification.duration_ms, notification.size_bytes);
            self.show_text(text, PillAccent::Success, corner, duration_ms);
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
            let text = format!("Retrace • {title}: {message}");
            self.show_text(text, accent, corner, duration_ms);
        }

        fn show_text(
            &self,
            text: String,
            accent: PillAccent,
            corner: NotificationCorner,
            duration_ms: u32,
        ) {
            {
                let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(ToastPayload {
                    text,
                    accent,
                    corner,
                    duration_ms,
                });
            }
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
            fade_start: None,
        });
        let state_ptr = Box::into_raw(state);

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
                PILL_WIDTH,
                PILL_HEIGHT,
                None,
                None,
                Some(hinstance),
                Some(state_ptr.cast()),
            )
        } {
            Ok(h) => h,
            Err(err) => {
                unsafe {
                    drop(Box::from_raw(state_ptr));
                    let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
                }
                let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                    "CreateWindowExW for toast pill failed: {err}"
                ))));
                return;
            }
        };

        let _ = ready_tx.send(Ok(hwnd.0 as usize));

        let mut msg = MSG::default();
        loop {
            let rc = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if rc.0 <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        unsafe {
            let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
        }
    }
}

#[cfg(windows)]
pub use win_impl::ToastPillOverlay;
