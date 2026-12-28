//! Windows.Graphics.Capture (WGC) single-monitor fallback capture backend.
//!
//! Uses `IGraphicsCaptureItemInterop::CreateForMonitor` and
//! `Direct3D11CaptureFramePool::CreateFreeThreaded` with zero DLL injection (anti-cheat
//! safe) for environments where DXGI Desktop Duplication is unavailable.

use std::time::Duration;

use retrace_core::{
    CaptureTarget, ClockUs, FrameSource, FrameSurface, MonitorInfo, RetraceError, VideoFrame,
};
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{RO_E_CLOSED, RPC_E_CHANGED_MODE, S_OK};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{Error as WinError, Interface, factory};

use crate::CaptureSessionConfig;
use crate::dda::{EncodeDeviceTarget, create_capture_d3d11_device};
use crate::geometry::output_size;
use crate::hdr_tonemap::{HdrToneMapper, SCRGB_REFERENCE_WHITE_NITS};
use crate::monitor::{
    map_d3d_err, qpc_now_us, query_monitor_is_hdr_fresh, query_monitor_is_hdr_with_factory,
    query_sdr_white_level_nits, resolve_dxgi_output,
};
use crate::optimus::{
    AdapterTopology, OptimusBridge, TransferMode, enable_d3d11_multithread, wrap_d3d11_texture,
};
use crate::processor::D3d11VideoProcessor;
use crate::supervisor::{CaptureBackend, CaptureError};

struct FrameCloseGuard<'a>(&'a Direct3D11CaptureFrame);

impl Drop for FrameCloseGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

/// Single-monitor fallback capture powered by Windows.Graphics.Capture (`WGC`).
pub struct WgcMonitorCapture {
    config: CaptureSessionConfig,
    encode_target: Option<EncodeDeviceTarget>,
    monitor: MonitorInfo,
    dxgi_factory: IDXGIFactory1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    pool_size: SizeInt32,
    pixel_format: DirectXPixelFormat,
    tone_mapper: Option<HdrToneMapper>,
    processor: D3d11VideoProcessor,
    bridge: OptimusBridge,
    is_hdr_active: bool,
    sdr_white_level_nits: f32,
    last_output_texture: Option<ID3D11Texture2D>,
    last_frame_was_hdr: bool,
}

// SAFETY: `WgcMonitorCapture` uses `Direct3D11CaptureFramePool::CreateFreeThreaded` and
// enables D3D11 multithread protection on its devices; ownership is moved as a whole onto
// a single dedicated capture thread.
unsafe impl Send for WgcMonitorCapture {}

impl Drop for WgcMonitorCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

impl WgcMonitorCapture {
    /// Initializes a WGC monitor capture session for `config.target`.
    pub fn new(
        config: CaptureSessionConfig,
        encode_target: Option<EncodeDeviceTarget>,
    ) -> Result<Self, RetraceError> {
        ensure_winrt_initialized()?;
        let instance = Self::build_session(config, encode_target, None, None)?;
        tracing::info!(
            monitor_id = %instance.monitor.id,
            monitor_name = %instance.monitor.name,
            width = instance.monitor.width,
            height = instance.monitor.height,
            is_hdr = instance.is_hdr_active,
            transfer_mode = ?instance.bridge.mode(),
            "initialized WgcMonitorCapture fallback"
        );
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

        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| map_d3d_err("ID3D11Device::cast::<IDXGIDevice>", e))?;
        let inspectable = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
                .map_err(|e| map_d3d_err("CreateDirect3D11DeviceFromDXGIDevice", e))?
        };
        let winrt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| map_d3d_err("IInspectable::cast::<IDirect3DDevice>", e))?;

        let item = create_capture_item_for_monitor(resolved.hmonitor)?;
        let item_size = item
            .Size()
            .map_err(|e| map_d3d_err("GraphicsCaptureItem::Size", e))?;

        let is_hdr_active = hdr_hint.unwrap_or(resolved.info.is_hdr);
        resolved.info.is_hdr = is_hdr_active;
        let pixel_format = if is_hdr_active {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            pixel_format,
            2,
            item_size,
        )
        .map_err(|e| map_d3d_err("Direct3D11CaptureFramePool::CreateFreeThreaded", e))?;

        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| map_d3d_err("CreateCaptureSession", e))?;

        // Best-effort border suppression on Windows 11 / 10 21H1+ (ignored on older builds).
        let _ = session.SetIsBorderRequired(false);

        // Windows may otherwise deliver no more than 60 frames per second. Versions before
        // Windows 11 24H2 do not know this setting. The unit is 100 nanoseconds.
        let shortest = TimeSpan {
            Duration: i64::from(config.nominal_frame_duration_us()) * 10,
        };
        let _ = session.SetMinUpdateInterval(shortest);

        if let Err(err) = session.SetIsCursorCaptureEnabled(config.capture_cursor) {
            tracing::warn!(error = %err, "cursor capture setting is not supported on this system");
        }

        session
            .StartCapture()
            .map_err(|e| map_d3d_err("GraphicsCaptureSession::StartCapture", e))?;

        let in_width = (item_size.Width.max(2)) as u32;
        let in_height = (item_size.Height.max(2)) as u32;
        let (out_width, out_height) = output_size(&config, (in_width, in_height), current_size);

        let processor = D3d11VideoProcessor::new(
            device.clone(),
            context.clone(),
            in_width,
            in_height,
            out_width,
            out_height,
        )?;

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

        Ok(Self {
            config,
            encode_target,
            monitor: resolved.info,
            dxgi_factory: resolved.factory,
            device,
            context,
            winrt_device,
            frame_pool,
            session,
            _item: item,
            pool_size: item_size,
            pixel_format,
            tone_mapper,
            processor,
            bridge,
            is_hdr_active,
            sdr_white_level_nits,
            last_output_texture: None,
            last_frame_was_hdr: is_hdr_active,
        })
    }

    /// Returns metadata for the currently captured monitor.
    pub fn monitor(&self) -> &MonitorInfo {
        &self.monitor
    }

    /// Returns the size `(width, height)` of the recorded frames.
    pub fn output_dimensions(&self) -> (u32, u32) {
        self.processor.output_dimensions()
    }

    /// Re-emits the most recently captured GPU NV12 texture stamped with `pts_us` for static
    /// desktop constant-FPS pacing.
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

    /// Checks whether the DXGI factory became stale (e.g. runtime HDR on/off toggle or
    /// display topology change) and returns [`CaptureError::ModeOrHdrChanged`] when HDR
    /// state flipped so the WGC frame pool is rebuilt with the matching pixel format.
    fn check_hdr_or_topology_change(&mut self) -> Result<(), CaptureError> {
        if unsafe { self.dxgi_factory.IsCurrent().as_bool() } {
            return Ok(());
        }

        match query_monitor_is_hdr_with_factory(&self.monitor.id) {
            Some((fresh_factory, Some(now_hdr))) => {
                self.dxgi_factory = fresh_factory;
                if now_hdr != self.is_hdr_active {
                    return Err(CaptureError::ModeOrHdrChanged { now_hdr });
                }
                if self.is_hdr_active {
                    self.sdr_white_level_nits = query_sdr_white_level_nits(&self.monitor.id);
                }
                Ok(())
            }
            Some((fresh_factory, None)) => {
                self.dxgi_factory = fresh_factory;
                Err(CaptureError::AccessLost)
            }
            None => Ok(()),
        }
    }

    /// Polls the WGC frame pool for the latest captured frame without blocking.
    pub fn try_acquire_frame(&mut self) -> Result<VideoFrame, CaptureError> {
        self.check_hdr_or_topology_change()?;

        let frame = match self.frame_pool.TryGetNextFrame() {
            Ok(f) => f,
            // WinRT returns S_OK + null when no new frame has arrived yet.
            Err(err) if err.code() == S_OK => return Err(CaptureError::Timeout),
            Err(err) => return Err(classify_wgc_error("WGC TryGetNextFrame", err)),
        };
        let _frame_guard = FrameCloseGuard(&frame);

        let content_size = frame
            .ContentSize()
            .map_err(|e| classify_wgc_error("WGC ContentSize", e))?;

        if content_size.Width != self.pool_size.Width
            || content_size.Height != self.pool_size.Height
        {
            if content_size.Width > 0 && content_size.Height > 0 {
                self.frame_pool
                    .Recreate(&self.winrt_device, self.pixel_format, 2, content_size)
                    .map_err(|e| classify_wgc_error("WGC frame pool Recreate", e))?;
                self.pool_size = content_size;
            }
            let now_hdr =
                query_monitor_is_hdr_fresh(&self.monitor.id).unwrap_or(self.is_hdr_active);
            return Err(CaptureError::ModeOrHdrChanged { now_hdr });
        }

        let surface = frame
            .Surface()
            .map_err(|e| classify_wgc_error("WGC frame.Surface", e))?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(|e| {
            classify_wgc_error("WGC Surface cast to IDirect3DDxgiInterfaceAccess", e)
        })?;
        let src_tex: ID3D11Texture2D = unsafe {
            access.GetInterface().map_err(|e| {
                classify_wgc_error(
                    "IDirect3DDxgiInterfaceAccess::GetInterface::<ID3D11Texture2D>",
                    e,
                )
            })?
        };

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            src_tex.GetDesc(&mut desc);
        }

        let is_fp16 = desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        if is_fp16 != self.is_hdr_active {
            self.is_hdr_active = is_fp16;
            self.monitor.is_hdr = is_fp16;
            self.sdr_white_level_nits = if is_fp16 {
                query_sdr_white_level_nits(&self.monitor.id)
            } else {
                SCRGB_REFERENCE_WHITE_NITS
            };
        }

        let rgb_sdr_tex = if is_fp16 {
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
                .tonemap(&src_tex, self.sdr_white_level_nits)
                .map_err(retrace_to_capture_error)?
        } else {
            src_tex
        };

        let nv12_tex = self
            .processor
            .process(&rgb_sdr_tex)
            .map_err(retrace_to_capture_error)?;
        let encode_ready = self
            .bridge
            .transfer(&nv12_tex)
            .map_err(retrace_to_capture_error)?;

        self.last_output_texture = Some(encode_ready.clone());
        self.last_frame_was_hdr = is_fp16;

        let (width, height) = self.processor.output_dimensions();
        Ok(VideoFrame {
            surface: FrameSurface::NativeHandle(wrap_d3d11_texture(encode_ready)),
            width,
            height,
            pts_us: qpc_now_us(),
            duration_us: self.config.nominal_frame_duration_us(),
            is_hdr_tonemapped: is_fp16,
        })
    }
}

impl CaptureBackend for WgcMonitorCapture {
    type Frame = VideoFrame;

    fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError> {
        self.try_acquire_frame()
    }

    fn reinitialize(&mut self, hdr_hint: Option<bool>) -> Result<(), CaptureError> {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();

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

impl FrameSource for WgcMonitorCapture {
    fn target(&self) -> &CaptureTarget {
        &self.config.target
    }

    fn monitor_info(&self) -> Option<MonitorInfo> {
        Some(self.monitor.clone())
    }

    fn acquire_frame(&mut self, _timeout: Duration) -> Result<Option<VideoFrame>, RetraceError> {
        match self.try_acquire_frame() {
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

fn ensure_winrt_initialized() -> Result<(), RetraceError> {
    match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        Ok(()) => Ok(()),
        Err(err) if err.code() == RPC_E_CHANGED_MODE => Ok(()),
        Err(err) => Err(RetraceError::Capture(format!(
            "RoInitialize(RO_INIT_MULTITHREADED) failed: {err}"
        ))),
    }
}

fn create_capture_item_for_monitor(
    hmonitor: HMONITOR,
) -> Result<GraphicsCaptureItem, RetraceError> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|e| {
        RetraceError::Capture(format!(
            "RoGetActivationFactory(IGraphicsCaptureItemInterop) failed: {e}"
        ))
    })?;
    unsafe {
        interop.CreateForMonitor(hmonitor).map_err(|e| {
            RetraceError::Capture(format!(
                "IGraphicsCaptureItemInterop::CreateForMonitor failed: {e}"
            ))
        })
    }
}

fn classify_wgc_error(op: &str, err: WinError) -> CaptureError {
    let code = err.code();
    if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
        CaptureError::DeviceRemoved
    } else if code == RO_E_CLOSED {
        CaptureError::AccessLost
    } else {
        CaptureError::Transient(format!("{op} failed: {err}"))
    }
}

fn retrace_to_capture_error(err: RetraceError) -> CaptureError {
    match err {
        RetraceError::DeviceLost => CaptureError::DeviceRemoved,
        other => CaptureError::Transient(other.to_string()),
    }
}
