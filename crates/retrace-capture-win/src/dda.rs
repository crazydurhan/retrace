//! DXGI Desktop Duplication 1 (`IDXGIOutput5::DuplicateOutput1`) single-monitor capture
//! with automatic FP16 HDR -> SDR HLSL tone-mapping, D3D11 VideoProcessor NV12 conversion,
//! and Optimus cross-adapter bridging.

use std::time::Duration;

use retrace_core::{
    CaptureTarget, ClockUs, FrameSource, FrameSurface, MonitorInfo, RetraceError, VideoFrame,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_INVALID_CALL, DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::{Error as WinError, Interface};

use crate::CaptureSessionConfig;
use crate::cursor::CursorOverlay;
use crate::geometry::output_size;
use crate::hdr_tonemap::{HdrToneMapper, SCRGB_REFERENCE_WHITE_NITS};
use crate::monitor::{
    map_d3d_err, qpc_now_us, query_monitor_is_hdr_fresh, query_output_is_hdr,
    query_sdr_white_level_nits, resolve_dxgi_output,
};
use crate::optimus::{
    AdapterTopology, OptimusBridge, TransferMode, enable_d3d11_multithread, wrap_d3d11_texture,
};
use crate::processor::D3d11VideoProcessor;
use crate::supervisor::{CaptureBackend, CaptureError};

/// Optional external encoding D3D11 device used to enable same-adapter zero-copy sharing
/// or Optimus cross-adapter bridging directly into the encoder's device.
#[derive(Clone)]
pub struct EncodeDeviceTarget {
    /// DXGI adapter LUID owning `device`.
    pub adapter_luid: u64,
    /// Hardware encoder D3D11 device (e.g. RTX 5060 dGPU NVENC / HMFT device).
    pub device: ID3D11Device,
    /// Immediate context associated with `device`.
    pub context: ID3D11DeviceContext,
}

/// Creates a hardware D3D11 device + immediate context on `adapter` configured for BGRA,
/// VideoProcessor, and multithread-safe capture/encode interop.
pub fn create_capture_d3d11_device(
    adapter: &IDXGIAdapter1,
) -> Result<(ID3D11Device, ID3D11DeviceContext), RetraceError> {
    let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let mut achieved = D3D_FEATURE_LEVEL::default();

    let hr = unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            Default::default(),
            flags,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut achieved),
            Some(&mut context),
        )
    };

    // Older drivers occasionally fail when D3D11_CREATE_DEVICE_VIDEO_SUPPORT is requested
    // alongside FL 11_1; retry with FL 11_0 + BGRA + VIDEO before failing.
    if hr.is_err() {
        let fallback_levels = [D3D_FEATURE_LEVEL_11_0];
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                flags,
                Some(&fallback_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut achieved),
                Some(&mut context),
            )
            .map_err(|e| map_d3d_err("D3D11CreateDevice", e))?;
        }
    }

    let device = device
        .ok_or_else(|| RetraceError::Capture("D3D11CreateDevice returned null device".into()))?;
    let context = context
        .ok_or_else(|| RetraceError::Capture("D3D11CreateDevice returned null context".into()))?;
    enable_d3d11_multithread(&device)?;
    Ok((device, context))
}

struct FrameReleaseGuard<'a> {
    duplication: &'a IDXGIOutputDuplication,
}

impl Drop for FrameReleaseGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.duplication.ReleaseFrame();
        }
    }
}

/// Single-monitor DXGI Desktop Duplication 1 capture pipeline.
///
/// Prefers `IDXGIOutput5::DuplicateOutput1` supporting both `DXGI_FORMAT_R16G16B16A16_FLOAT`
/// (scRGB HDR) and `DXGI_FORMAT_B8G8R8A8_UNORM` (SDR), falling back cleanly to
/// `IDXGIOutput1::DuplicateOutput` on systems where `IDXGIOutput5` is unavailable.
pub struct DxgiDda1Capture {
    config: CaptureSessionConfig,
    encode_target: Option<EncodeDeviceTarget>,
    monitor: MonitorInfo,
    output: IDXGIOutput,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: Option<IDXGIOutputDuplication>,
    tone_mapper: Option<HdrToneMapper>,
    cursor: Option<CursorOverlay>,
    processor: D3d11VideoProcessor,
    bridge: OptimusBridge,
    is_hdr_active: bool,
    sdr_white_level_nits: f32,
    last_output_texture: Option<ID3D11Texture2D>,
    last_frame_was_hdr: bool,
}

// SAFETY: `DxgiDda1Capture` owns its DXGI duplication and D3D11 resources exclusively,
// enables `ID3D11Multithread::SetMultithreadProtected(true)` on every created/attached
// device, and is moved as a whole onto a single dedicated capture thread.
unsafe impl Send for DxgiDda1Capture {}

impl DxgiDda1Capture {
    /// Initializes a DXGI DDA1 capture session for `config.target`.
    ///
    /// Pass `encode_target: Some(...)` to reuse the encoder's `ID3D11Device` on single-GPU
    /// systems (zero copy) or automatically activate [`OptimusBridge`] on hybrid/Optimus
    /// laptops where the monitor is wired to a different GPU adapter.
    pub fn new(
        config: CaptureSessionConfig,
        encode_target: Option<EncodeDeviceTarget>,
    ) -> Result<Self, RetraceError> {
        let mut instance = Self::build_session(config, encode_target, None, None)?;
        tracing::info!(
            monitor_id = %instance.monitor.id,
            monitor_name = %instance.monitor.name,
            width = instance.monitor.width,
            height = instance.monitor.height,
            is_hdr = instance.is_hdr_active,
            sdr_white_nits = instance.sdr_white_level_nits,
            transfer_mode = ?instance.bridge.mode(),
            "initialized DxgiDda1Capture"
        );
        instance.last_output_texture = None;
        Ok(instance)
    }

    fn build_session(
        config: CaptureSessionConfig,
        encode_target: Option<EncodeDeviceTarget>,
        hdr_hint: Option<bool>,
        current_size: Option<(u32, u32)>,
    ) -> Result<Self, RetraceError> {
        let mut resolved = resolve_dxgi_output(&config.target)?;
        let capture_luid = resolved.info.adapter_luid;

        let (device, context, bridge) = match &encode_target {
            Some(enc)
                if AdapterTopology::resolve(capture_luid, enc.adapter_luid)
                    == TransferMode::SameAdapterZeroCopy =>
            {
                enable_d3d11_multithread(&enc.device)?;
                let bridge = OptimusBridge::same_adapter(enc.device.clone(), enc.context.clone())?;
                (enc.device.clone(), enc.context.clone(), bridge)
            }
            Some(enc) => {
                let (cap_dev, cap_ctx) = create_capture_d3d11_device(&resolved.adapter)?;
                let bridge = OptimusBridge::new(
                    capture_luid,
                    cap_dev.clone(),
                    cap_ctx.clone(),
                    enc.adapter_luid,
                    enc.device.clone(),
                    enc.context.clone(),
                )?;
                (cap_dev, cap_ctx, bridge)
            }
            None => {
                let (cap_dev, cap_ctx) = create_capture_d3d11_device(&resolved.adapter)?;
                let bridge = OptimusBridge::same_adapter(cap_dev.clone(), cap_ctx.clone())?;
                (cap_dev, cap_ctx, bridge)
            }
        };

        let duplication = create_output_duplication(&resolved.output, &device)?;

        let native = (resolved.info.width, resolved.info.height);
        let (out_width, out_height) = output_size(&config, native, current_size);
        let processor = D3d11VideoProcessor::new(
            device.clone(),
            context.clone(),
            native.0,
            native.1,
            out_width,
            out_height,
        )?;

        let is_hdr_active = hdr_hint.unwrap_or(resolved.info.is_hdr);
        resolved.info.is_hdr = is_hdr_active;
        let sdr_white_level_nits = if is_hdr_active {
            query_sdr_white_level_nits(&resolved.info.id)
        } else {
            SCRGB_REFERENCE_WHITE_NITS
        };

        let tone_mapper = if is_hdr_active {
            Some(HdrToneMapper::new(device.clone(), context.clone())?)
        } else {
            None
        };

        let cursor = config
            .capture_cursor
            .then(|| CursorOverlay::new(device.clone(), context.clone()));

        Ok(Self {
            config,
            encode_target,
            monitor: resolved.info,
            output: resolved.output,
            device,
            context,
            duplication: Some(duplication),
            tone_mapper,
            cursor,
            processor,
            bridge,
            is_hdr_active,
            sdr_white_level_nits,
            last_output_texture: None,
            last_frame_was_hdr: is_hdr_active,
        })
    }

    /// Returns metadata for the currently duplicated monitor.
    pub fn monitor(&self) -> &MonitorInfo {
        &self.monitor
    }

    /// Returns the size `(width, height)` of the recorded frames.
    pub fn output_dimensions(&self) -> (u32, u32) {
        self.processor.output_dimensions()
    }

    /// Returns the active Optimus transfer mode (`SameAdapterZeroCopy` or `CrossAdapterSharedTexture`).
    pub fn transfer_mode(&self) -> TransferMode {
        self.bridge.mode()
    }

    /// Returns the D3D11 device on which capture textures are produced.
    pub fn capture_device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Re-emits the most recently captured GPU NV12 texture stamped with `pts_us` so static
    /// desktops stay at constant FPS when driven by [`crate::FramePacer`].
    pub fn repeat_last_frame(&self, pts_us: ClockUs) -> Option<VideoFrame> {
        let tex = self.last_output_texture.as_ref()?.clone();
        let (width, height) = self.processor.output_dimensions();
        Some(VideoFrame {
            surface: FrameSurface::NativeHandle(wrap_d3d11_texture(tex)),
            width,
            height,
            pts_us,
            duration_us: self.config.nominal_frame_duration_us(),
            is_hdr_tonemapped: self.last_frame_was_hdr,
        })
    }

    /// Acquires and processes one frame using the configured timeout.
    pub fn acquire_with_timeout(&mut self, timeout_ms: u32) -> Result<VideoFrame, CaptureError> {
        let duplication = self.duplication.as_ref().ok_or(CaptureError::AccessLost)?;

        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_resource: Option<IDXGIResource> = None;

        let acquire_res = unsafe {
            duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource)
        };

        if let Err(err) = acquire_res {
            return Err(classify_dxgi_error(
                &err,
                &self.monitor.id,
                &self.output,
                self.is_hdr_active,
            ));
        }

        // Guarantee ReleaseFrame() is invoked on every exit path from here on.
        let _release_guard = FrameReleaseGuard { duplication };

        let cursor_changed = self
            .cursor
            .as_mut()
            .is_some_and(|cursor| cursor.update(duplication, &frame_info));

        // Pointer-only update before any desktop image has been presented can yield an
        // uninitialized surface; treat as a benign timeout until the first DWM present. Later
        // ones carry the current desktop and matter only when the recorded cursor changed.
        let pointer_only = frame_info.LastPresentTime == 0 && frame_info.AccumulatedFrames == 0;
        if pointer_only && !(cursor_changed && self.last_output_texture.is_some()) {
            return Err(CaptureError::Timeout);
        }

        let resource = desktop_resource.ok_or_else(|| {
            CaptureError::Transient("AcquireNextFrame succeeded with null desktop resource".into())
        })?;
        let desktop_tex: ID3D11Texture2D = resource.cast().map_err(|e| {
            retrace_to_capture_error(map_d3d_err("cast IDXGIResource to ID3D11Texture2D", e))
        })?;

        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            desktop_tex.GetDesc(&mut tex_desc);
        }
        if tex_desc.Width > 0 && tex_desc.Height > 0 {
            self.monitor.width = tex_desc.Width;
            self.monitor.height = tex_desc.Height;
        }

        let frame_is_fp16 = tex_desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        if frame_is_fp16 != self.is_hdr_active {
            self.is_hdr_active = frame_is_fp16;
            self.monitor.is_hdr = frame_is_fp16;
            self.sdr_white_level_nits = if frame_is_fp16 {
                query_sdr_white_level_nits(&self.monitor.id)
            } else {
                SCRGB_REFERENCE_WHITE_NITS
            };
        }

        let rgb_sdr_tex = if frame_is_fp16 {
            if self.tone_mapper.is_none() {
                self.tone_mapper = Some(
                    HdrToneMapper::new(self.device.clone(), self.context.clone())
                        .map_err(retrace_to_capture_error)?,
                );
            }
            let mapper = self
                .tone_mapper
                .as_mut()
                .ok_or_else(|| CaptureError::Transient("HDR tone-mapper missing".into()))?;
            mapper
                .tonemap(&desktop_tex, self.sdr_white_level_nits)
                .map_err(retrace_to_capture_error)?
        } else {
            desktop_tex
        };
        let rgb_sdr_tex = match self.cursor.as_mut() {
            Some(cursor) => cursor.draw(rgb_sdr_tex),
            None => rgb_sdr_tex,
        };

        let nv12_tex = self
            .processor
            .process(&rgb_sdr_tex)
            .map_err(retrace_to_capture_error)?;
        let encode_ready_tex = self
            .bridge
            .transfer(&nv12_tex)
            .map_err(retrace_to_capture_error)?;

        self.last_output_texture = Some(encode_ready_tex.clone());
        self.last_frame_was_hdr = frame_is_fp16;

        let (width, height) = self.processor.output_dimensions();
        Ok(VideoFrame {
            surface: FrameSurface::NativeHandle(wrap_d3d11_texture(encode_ready_tex)),
            width,
            height,
            pts_us: qpc_now_us(),
            duration_us: self.config.nominal_frame_duration_us(),
            is_hdr_tonemapped: frame_is_fp16,
        })
    }
}

impl CaptureBackend for DxgiDda1Capture {
    type Frame = VideoFrame;

    fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError> {
        self.acquire_with_timeout(self.config.acquire_timeout_ms)
    }

    fn reinitialize(&mut self, hdr_hint: Option<bool>) -> Result<(), CaptureError> {
        // Release the existing IDXGIOutputDuplication BEFORE calling DuplicateOutput1 again
        // so Windows does not reject the new session with DXGI_ERROR_NOT_CURRENTLY_AVAILABLE.
        self.duplication = None;

        let rebuilt = Self::build_session(
            self.config.clone(),
            self.encode_target.clone(),
            hdr_hint,
            Some(self.output_dimensions()),
        )
        .map_err(retrace_to_capture_error)?;
        *self = rebuilt;
        Ok(())
    }

    fn is_hdr_active(&self) -> bool {
        self.is_hdr_active
    }
}

impl FrameSource for DxgiDda1Capture {
    fn target(&self) -> &CaptureTarget {
        &self.config.target
    }

    fn monitor_info(&self) -> Option<MonitorInfo> {
        Some(self.monitor.clone())
    }

    fn acquire_frame(&mut self, timeout: Duration) -> Result<Option<VideoFrame>, RetraceError> {
        let timeout_ms = timeout.as_millis().min(u128::from(u32::MAX)) as u32;
        match self.acquire_with_timeout(timeout_ms) {
            Ok(frame) => Ok(Some(frame)),
            Err(CaptureError::Timeout) => Ok(None),
            Err(
                CaptureError::AccessLost
                | CaptureError::DeviceRemoved
                | CaptureError::ModeOrHdrChanged { .. },
            ) => Err(RetraceError::DeviceLost),
            Err(CaptureError::Transient(msg)) => Err(RetraceError::Capture(msg)),
        }
    }

    fn reconfigure(&mut self) -> Result<(), RetraceError> {
        self.reinitialize(None).map_err(|err| match err {
            CaptureError::DeviceRemoved => RetraceError::DeviceLost,
            other => RetraceError::Capture(other.to_string()),
        })
    }

    fn is_hdr_active(&self) -> bool {
        self.is_hdr_active
    }
}

fn create_output_duplication(
    output: &IDXGIOutput,
    device: &ID3D11Device,
) -> Result<IDXGIOutputDuplication, RetraceError> {
    let supported_formats = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];

    if let Ok(output5) = output.cast::<IDXGIOutput5>() {
        match unsafe { output5.DuplicateOutput1(device, 0, &supported_formats) } {
            Ok(dupl) => return Ok(dupl),
            Err(err)
                if err.code() == DXGI_ERROR_DEVICE_REMOVED
                    || err.code() == DXGI_ERROR_DEVICE_RESET =>
            {
                return Err(RetraceError::DeviceLost);
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "IDXGIOutput5::DuplicateOutput1 failed; falling back to IDXGIOutput1::DuplicateOutput"
                );
            }
        }
    }

    let output1: IDXGIOutput1 = output
        .cast()
        .map_err(|e| map_d3d_err("IDXGIOutput::cast::<IDXGIOutput1>", e))?;
    unsafe {
        output1
            .DuplicateOutput(device)
            .map_err(|e| map_d3d_err("IDXGIOutput1::DuplicateOutput", e))
    }
}

fn classify_dxgi_error(
    err: &WinError,
    monitor_id: &str,
    stale_output: &IDXGIOutput,
    was_hdr: bool,
) -> CaptureError {
    let code = err.code();
    if code == DXGI_ERROR_WAIT_TIMEOUT {
        return CaptureError::Timeout;
    }
    if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
        return CaptureError::DeviceRemoved;
    }
    if code == DXGI_ERROR_ACCESS_LOST
        || code == DXGI_ERROR_SESSION_DISCONNECTED
        || code == DXGI_ERROR_INVALID_CALL
    {
        // Query HDR state through a freshly created IDXGIFactory1 because the cached
        // `IDXGIOutput` descriptor becomes stale after a display mode or HDR toggle.
        let now_hdr = query_monitor_is_hdr_fresh(monitor_id)
            .unwrap_or_else(|| query_output_is_hdr(stale_output));
        if now_hdr != was_hdr {
            return CaptureError::ModeOrHdrChanged { now_hdr };
        }
        return CaptureError::AccessLost;
    }
    CaptureError::Transient(format!("DXGI AcquireNextFrame error: {err}"))
}

fn retrace_to_capture_error(err: RetraceError) -> CaptureError {
    match err {
        RetraceError::DeviceLost => CaptureError::DeviceRemoved,
        other => CaptureError::Transient(other.to_string()),
    }
}
