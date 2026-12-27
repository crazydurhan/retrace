//! The capture method in use, and the change to another one when it fails.

use retrace_capture_win::{
    CaptureBackend, CaptureError, CaptureSessionConfig, DxgiDda1Capture, EncodeDeviceTarget,
    WgcMonitorCapture, connected_screens, is_screen_withheld, luid_to_u64,
};
use retrace_core::{CaptureTarget, ClockUs, MonitorInfo, RetraceError, VideoFrame};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1,
    IDXGIFactory1,
};

pub(super) enum WinCaptureInner {
    Dda(DxgiDda1Capture),
    Wgc(WgcMonitorCapture),
}

pub(super) struct WinCaptureBackend {
    inner: WinCaptureInner,
    next_timeout_ms: u32,
    /// The screen the user chose, unless it is the primary one.
    chosen_screen: Option<String>,
    /// Screens connected when capture was last opened.
    screens: i32,
}

impl WinCaptureBackend {
    pub(super) fn open(
        session_cfg: CaptureSessionConfig,
        encode_target: EncodeDeviceTarget,
    ) -> Result<Self, RetraceError> {
        let default_timeout = session_cfg.acquire_timeout_ms;
        let chosen_screen = match &session_cfg.target {
            CaptureTarget::PrimaryMonitor => None,
            CaptureTarget::MonitorId(id) => Some(id.clone()),
        };
        let screens = connected_screens();
        let inner = match DxgiDda1Capture::new(session_cfg.clone(), Some(encode_target.clone())) {
            Ok(dda) => WinCaptureInner::Dda(dda),
            // The fallback may open behind the lock screen, and would then stay in use.
            Err(dda_err) if is_screen_withheld() => return Err(dda_err),
            Err(dda_err) => {
                tracing::warn!(
                    error = %dda_err,
                    "DxgiDda1Capture initialization failed; falling back to WgcMonitorCapture"
                );
                let wgc = WgcMonitorCapture::new(session_cfg, Some(encode_target))?;
                WinCaptureInner::Wgc(wgc)
            }
        };
        Ok(Self {
            inner,
            next_timeout_ms: default_timeout,
            chosen_screen,
            screens,
        })
    }

    /// Whether the primary screen is recorded because the chosen one is not connected.
    pub(super) fn records_stand_in(&self) -> bool {
        let chosen = self.chosen_screen.as_ref();
        chosen.is_some_and(|id| *id != self.monitor().id)
    }

    #[inline]
    pub(super) fn set_acquire_timeout_ms(&mut self, timeout_ms: u32) {
        self.next_timeout_ms = timeout_ms;
    }

    #[inline]
    pub(super) fn is_wgc(&self) -> bool {
        matches!(self.inner, WinCaptureInner::Wgc(_))
    }

    pub(super) fn monitor(&self) -> &MonitorInfo {
        match &self.inner {
            WinCaptureInner::Dda(c) => c.monitor(),
            WinCaptureInner::Wgc(c) => c.monitor(),
        }
    }

    pub(super) fn output_dimensions(&self) -> (u32, u32) {
        match &self.inner {
            WinCaptureInner::Dda(c) => c.output_dimensions(),
            WinCaptureInner::Wgc(c) => c.output_dimensions(),
        }
    }

    pub(super) fn repeat_last_frame(&self, pts_us: ClockUs) -> Option<VideoFrame> {
        match &self.inner {
            WinCaptureInner::Dda(c) => c.repeat_last_frame(pts_us),
            WinCaptureInner::Wgc(c) => c.repeat_last_frame(pts_us),
        }
    }
}

impl CaptureBackend for WinCaptureBackend {
    type Frame = VideoFrame;

    fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError> {
        if self.records_stand_in() && connected_screens() != self.screens {
            // Opening it again finds the chosen screen if that is the new one.
            return Err(CaptureError::AccessLost);
        }
        match &mut self.inner {
            WinCaptureInner::Dda(c) => c.acquire_with_timeout(self.next_timeout_ms),
            WinCaptureInner::Wgc(c) => c.try_acquire_frame(),
        }
    }

    fn reinitialize(&mut self, hdr_hint: Option<bool>) -> Result<(), CaptureError> {
        self.screens = connected_screens();
        match &mut self.inner {
            WinCaptureInner::Dda(c) => c.reinitialize(hdr_hint),
            WinCaptureInner::Wgc(c) => c.reinitialize(hdr_hint),
        }
    }

    fn is_hdr_active(&self) -> bool {
        match &self.inner {
            WinCaptureInner::Dda(c) => c.is_hdr_active(),
            WinCaptureInner::Wgc(c) => c.is_hdr_active(),
        }
    }

    fn is_screen_withheld(&self) -> bool {
        is_screen_withheld()
    }
}

pub(super) fn find_dxgi_adapter_by_luid(
    target_luid: u64,
) -> Result<(IDXGIAdapter1, String), RetraceError> {
    let factory: IDXGIFactory1 = unsafe {
        CreateDXGIFactory1()
            .map_err(|e| RetraceError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?
    };

    let mut idx = 0u32;
    let mut fallback: Option<(IDXGIAdapter1, String)> = None;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(idx) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => {
                return Err(RetraceError::Capture(format!(
                    "EnumAdapters1({idx}) failed: {e}"
                )));
            }
        };
        idx = idx.saturating_add(1);

        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let luid = luid_to_u64(desc.AdapterLuid);
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);

        if luid == target_luid {
            return Ok((adapter, name));
        }
        if fallback.is_none() {
            fallback = Some((adapter, name));
        }
    }

    fallback
        .ok_or_else(|| RetraceError::Capture("no hardware DXGI graphics adapter found".to_string()))
}
