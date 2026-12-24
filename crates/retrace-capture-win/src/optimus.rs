//! Hybrid / Optimus GPU adapter topology resolution and cross-adapter D3D11 texture bridge.

use retrace_core::GpuAdapterInfo;

/// GPU transfer strategy between the display-owning capture adapter and the encoding adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferMode {
    /// Capture and hardware encoding run on the same GPU adapter (`ID3D11Device`): zero copy.
    SameAdapterZeroCopy,
    /// Capture runs on a different adapter (e.g. laptop iGPU driving internal panel) than
    /// hardware encoding (e.g. RTX 5060 Laptop dGPU): requires cross-adapter shared handle
    /// or double-buffered staging handoff.
    CrossAdapterSharedTexture,
}

/// Resolves whether captured textures can pass zero-copy on a single D3D11 device or need
/// cross-adapter bridging (NVIDIA Optimus / AMD SmartShift hybrid laptops).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterTopology;

impl AdapterTopology {
    /// Resolves the required transfer mode from DXGI adapter LUIDs.
    #[inline]
    pub const fn resolve(capture_adapter_luid: u64, encode_adapter_luid: u64) -> TransferMode {
        if capture_adapter_luid == encode_adapter_luid {
            TransferMode::SameAdapterZeroCopy
        } else {
            TransferMode::CrossAdapterSharedTexture
        }
    }

    /// Resolves the required transfer mode directly from [`GpuAdapterInfo`] descriptors.
    #[inline]
    pub const fn resolve_adapters(
        capture_adapter: &GpuAdapterInfo,
        encode_adapter: &GpuAdapterInfo,
    ) -> TransferMode {
        Self::resolve(capture_adapter.luid, encode_adapter.luid)
    }

    /// Resolves the required transfer mode from DXGI adapter LUIDs and whether capture and
    /// encode share the exact same D3D11 device COM identity.
    ///
    /// Zero-copy pass-through is only valid when **both** adapter LUID and `ID3D11Device`
    /// identity match; two distinct `ID3D11Device`s on the same adapter still require
    /// cross-device bridging so textures are owned by the encoder's device.
    #[inline]
    pub const fn resolve_with_device_identity(
        capture_adapter_luid: u64,
        encode_adapter_luid: u64,
        same_device: bool,
    ) -> TransferMode {
        if capture_adapter_luid == encode_adapter_luid && same_device {
            TransferMode::SameAdapterZeroCopy
        } else {
            TransferMode::CrossAdapterSharedTexture
        }
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ptr;
    use std::sync::Arc;

    use retrace_core::{NativeSurfaceHandle, NativeSurfaceKind, RetraceError};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK, WAIT_ABANDONED, WAIT_TIMEOUT};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_READ,
        D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX,
        D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_STAGING, ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Multithread,
        ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_SHARED_RESOURCE_READ,
        DXGI_SHARED_RESOURCE_WRITE, IDXGIKeyedMutex, IDXGIResource1,
    };
    use windows::core::{HRESULT, Interface};

    use super::{AdapterTopology, TransferMode};
    use crate::monitor::map_d3d_err;

    /// Number of encode-side output textures cycled to prevent overwriting an in-flight frame.
    const ENCODE_OUTPUT_POOL_SIZE: usize = 3;

    /// Thread-safe RAII owner keeping a COM-refcounted `ID3D11Texture2D` alive inside
    /// [`NativeSurfaceHandle`].
    ///
    /// # Safety
    ///
    /// D3D11 devices created or attached by `retrace-capture-win` enable
    /// `ID3D11Multithread::SetMultithreadProtected(true)` via [`enable_d3d11_multithread`],
    /// making cross-thread handoff and release of `ID3D11Texture2D` references sound.
    struct SendSyncD3d11Texture {
        _texture: ID3D11Texture2D,
    }

    // SAFETY: D3D11 texture COM interfaces are reference-counted and thread-safe to pass
    // across threads and release when the owning device has multithread protection enabled.
    unsafe impl Send for SendSyncD3d11Texture {}
    // SAFETY: Shared references only keep the COM reference count alive; GPU command
    // submission is serialized by the D3D11 multithread lock on the owning device.
    unsafe impl Sync for SendSyncD3d11Texture {}

    /// Enables D3D11 device multithread protection so textures can be safely transferred
    /// between capture, tone-mapping, and encoder threads.
    pub fn enable_d3d11_multithread(device: &ID3D11Device) -> Result<(), RetraceError> {
        let mt: ID3D11Multithread = device
            .cast()
            .map_err(|e| map_d3d_err("ID3D11Device::cast::<ID3D11Multithread>", e))?;
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
        Ok(())
    }

    /// Wraps an owned `ID3D11Texture2D` in a type-tagged [`NativeSurfaceHandle`].
    ///
    /// The underlying COM reference count stays alive until the final clone of the returned
    /// handle is dropped. Callers must ensure [`enable_d3d11_multithread`] was called on the
    /// owning `ID3D11Device`.
    pub fn wrap_d3d11_texture(texture: ID3D11Texture2D) -> NativeSurfaceHandle {
        let raw = texture.as_raw() as usize;
        let owner = Arc::new(SendSyncD3d11Texture { _texture: texture });
        // SAFETY: `raw` is the live non-null `ID3D11Texture2D*` owned by `owner`, which keeps
        // the COM reference alive until all clones of `NativeSurfaceHandle` are dropped.
        unsafe { NativeSurfaceHandle::from_raw(NativeSurfaceKind::D3d11Texture2D, raw, owner) }
    }

    struct OwnedNtHandle(HANDLE);

    impl Drop for OwnedNtHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct SharedHandleState {
        src_shared: ID3D11Texture2D,
        src_mutex: IDXGIKeyedMutex,
        dst_shared: ID3D11Texture2D,
        dst_mutex: IDXGIKeyedMutex,
        dst_outputs: Vec<ID3D11Texture2D>,
        output_cursor: usize,
    }

    struct DoubleBufferedStagingState {
        capture_staging: [ID3D11Texture2D; 2],
        encode_upload: ID3D11Texture2D,
        encode_outputs: Vec<ID3D11Texture2D>,
        slot_index: usize,
        output_cursor: usize,
    }

    enum CrossAdapterBackend {
        Uninitialized,
        SharedNtHandle(SharedHandleState),
        DoubleBufferedStaging(DoubleBufferedStagingState),
    }

    /// Transfers captured D3D11 textures (NV12 or BGRA8/RGBA8) from the capture adapter to
    /// the encode adapter.
    ///
    /// - When [`TransferMode::SameAdapterZeroCopy`] is active, returns the input texture
    ///   directly via COM `AddRef` with zero GPU copies and zero CPU readback.
    /// - When [`TransferMode::CrossAdapterSharedTexture`] is active (Optimus laptops or
    ///   distinct D3D11 devices on the same adapter), tries an NT shared keyed-mutex texture
    ///   (`D3D11_RESOURCE_MISC_SHARED_NTHANDLE`) first and automatically falls back to a
    ///   double-buffered staging transfer if creation fails or a non-`DeviceLost` runtime
    ///   keyed-mutex sync failure occurs.
    pub struct OptimusBridge {
        mode: TransferMode,
        capture_device: ID3D11Device,
        capture_context: ID3D11DeviceContext,
        encode_device: Option<ID3D11Device>,
        encode_context: Option<ID3D11DeviceContext>,
        backend: CrossAdapterBackend,
        shared_nt_disabled: bool,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    }

    impl OptimusBridge {
        /// Creates a same-adapter zero-copy bridge (pass-through).
        pub fn same_adapter(
            device: ID3D11Device,
            context: ID3D11DeviceContext,
        ) -> Result<Self, RetraceError> {
            enable_d3d11_multithread(&device)?;
            Ok(Self {
                mode: TransferMode::SameAdapterZeroCopy,
                capture_device: device,
                capture_context: context,
                encode_device: None,
                encode_context: None,
                backend: CrossAdapterBackend::Uninitialized,
                shared_nt_disabled: false,
                width: 0,
                height: 0,
                format: DXGI_FORMAT_NV12,
            })
        }

        /// Creates a bridge configured from capture and encode adapter LUIDs and devices.
        ///
        /// Selects [`TransferMode::SameAdapterZeroCopy`] only when both the adapter LUID
        /// **and** the COM `ID3D11Device` identity match. When two distinct `ID3D11Device`
        /// instances exist (even on the same adapter), uses
        /// [`TransferMode::CrossAdapterSharedTexture`] so returned textures are always owned
        /// by `encode_device`.
        pub fn new(
            capture_adapter_luid: u64,
            capture_device: ID3D11Device,
            capture_context: ID3D11DeviceContext,
            encode_adapter_luid: u64,
            encode_device: ID3D11Device,
            encode_context: ID3D11DeviceContext,
        ) -> Result<Self, RetraceError> {
            enable_d3d11_multithread(&capture_device)?;
            enable_d3d11_multithread(&encode_device)?;

            let mode = AdapterTopology::resolve_with_device_identity(
                capture_adapter_luid,
                encode_adapter_luid,
                capture_device == encode_device,
            );
            match mode {
                TransferMode::SameAdapterZeroCopy => {
                    Self::same_adapter(capture_device, capture_context)
                }
                TransferMode::CrossAdapterSharedTexture => Ok(Self {
                    mode,
                    capture_device,
                    capture_context,
                    encode_device: Some(encode_device),
                    encode_context: Some(encode_context),
                    backend: CrossAdapterBackend::Uninitialized,
                    shared_nt_disabled: false,
                    width: 0,
                    height: 0,
                    format: DXGI_FORMAT_NV12,
                }),
            }
        }

        /// Returns the active [`TransferMode`].
        #[inline]
        pub const fn mode(&self) -> TransferMode {
            self.mode
        }

        /// Transfers `src_texture` to the encode device, returning an `ID3D11Texture2D` ready
        /// for hardware encoding (`NVENC` or `Media Foundation HMFT`).
        pub fn transfer(
            &mut self,
            src_texture: &ID3D11Texture2D,
        ) -> Result<ID3D11Texture2D, RetraceError> {
            if self.mode == TransferMode::SameAdapterZeroCopy {
                return Ok(src_texture.clone());
            }

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                src_texture.GetDesc(&mut desc);
            }
            if desc.Width == 0 || desc.Height == 0 {
                return Err(RetraceError::InvalidArgument(
                    "OptimusBridge source texture has zero dimensions".into(),
                ));
            }

            self.ensure_cross_adapter_resources(desc.Width, desc.Height, desc.Format)?;

            if matches!(self.backend, CrossAdapterBackend::SharedNtHandle(_)) {
                let encode_ctx = self.encode_context.as_ref().ok_or_else(|| {
                    RetraceError::Capture("OptimusBridge missing encode context".into())
                })?;
                let transfer_res = match &mut self.backend {
                    CrossAdapterBackend::SharedNtHandle(state) => transfer_via_shared_nt(
                        &self.capture_context,
                        encode_ctx,
                        state,
                        src_texture,
                    ),
                    _ => unreachable!(),
                };

                match transfer_res {
                    Ok(tex) => return Ok(tex),
                    Err(RetraceError::DeviceLost) => {
                        // Invalidate keyed-mutex resources so a device reset never reuses
                        // abandoned handles.
                        self.backend = CrossAdapterBackend::Uninitialized;
                        return Err(RetraceError::DeviceLost);
                    }
                    Err(sync_err) => {
                        // Permanently disable SharedNtHandle on this bridge after a
                        // non-DeviceLost runtime sync failure and immediately fall back to
                        // DoubleBufferedStaging so subsequent frames never retry indefinitely.
                        tracing::warn!(
                            error = %sync_err,
                            width = desc.Width,
                            height = desc.Height,
                            format = desc.Format.0,
                            "OptimusBridge SharedNtHandle sync failed; disabling shared NT path and falling back to double-buffered staging"
                        );
                        self.backend = CrossAdapterBackend::Uninitialized;
                        self.shared_nt_disabled = true;
                        self.ensure_cross_adapter_resources(desc.Width, desc.Height, desc.Format)?;
                    }
                }
            }

            let encode_ctx = self.encode_context.as_ref().ok_or_else(|| {
                RetraceError::Capture("OptimusBridge missing encode context".into())
            })?;

            match &mut self.backend {
                CrossAdapterBackend::DoubleBufferedStaging(state) => transfer_via_staging(
                    &self.capture_context,
                    encode_ctx,
                    state,
                    src_texture,
                    &desc,
                ),
                CrossAdapterBackend::SharedNtHandle(_) | CrossAdapterBackend::Uninitialized => {
                    Err(RetraceError::Capture(
                        "OptimusBridge cross-adapter resources were not initialized".into(),
                    ))
                }
            }
        }

        fn ensure_cross_adapter_resources(
            &mut self,
            width: u32,
            height: u32,
            format: DXGI_FORMAT,
        ) -> Result<(), RetraceError> {
            if !matches!(self.backend, CrossAdapterBackend::Uninitialized)
                && self.width == width
                && self.height == height
                && self.format == format
            {
                return Ok(());
            }

            let encode_device = self.encode_device.as_ref().ok_or_else(|| {
                RetraceError::Capture("OptimusBridge missing encode device".into())
            })?;

            if self.shared_nt_disabled {
                let staging = init_double_buffered_staging(
                    &self.capture_device,
                    encode_device,
                    width,
                    height,
                    format,
                )?;
                self.backend = CrossAdapterBackend::DoubleBufferedStaging(staging);
            } else {
                match try_init_shared_nt_handle(
                    &self.capture_device,
                    encode_device,
                    width,
                    height,
                    format,
                ) {
                    Ok(shared) => {
                        tracing::info!(
                            width,
                            height,
                            format = format.0,
                            "OptimusBridge initialized cross-adapter NT shared texture path"
                        );
                        self.backend = CrossAdapterBackend::SharedNtHandle(shared);
                    }
                    Err(RetraceError::DeviceLost) => return Err(RetraceError::DeviceLost),
                    Err(shared_err) => {
                        tracing::warn!(
                            error = %shared_err,
                            width,
                            height,
                            format = format.0,
                            "cross-adapter NT shared texture unavailable for format; falling back to double-buffered staging"
                        );
                        let staging = init_double_buffered_staging(
                            &self.capture_device,
                            encode_device,
                            width,
                            height,
                            format,
                        )?;
                        self.backend = CrossAdapterBackend::DoubleBufferedStaging(staging);
                    }
                }
            }

            self.width = width;
            self.height = height;
            self.format = format;
            Ok(())
        }
    }

    fn transfer_via_shared_nt(
        capture_context: &ID3D11DeviceContext,
        encode_ctx: &ID3D11DeviceContext,
        state: &mut SharedHandleState,
        src_texture: &ID3D11Texture2D,
    ) -> Result<ID3D11Texture2D, RetraceError> {
        const KEY_CAPTURE: u64 = 0;
        const KEY_ENCODE: u64 = 1;
        const SYNC_TIMEOUT_MS: u32 = 100;

        // AcquireSync returns positive WAIT_TIMEOUT / WAIT_ABANDONED values that satisfy
        // SUCCEEDED(hr); we must verify exact S_OK.
        acquire_keyed_mutex_exact(&state.src_mutex, KEY_CAPTURE, SYNC_TIMEOUT_MS)?;
        unsafe {
            capture_context.CopyResource(&state.src_shared, src_texture);
            capture_context.Flush();
            state
                .src_mutex
                .ReleaseSync(KEY_ENCODE)
                .map_err(|e| map_d3d_err("OptimusBridge src ReleaseSync", e))?;
        }

        acquire_keyed_mutex_exact(&state.dst_mutex, KEY_ENCODE, SYNC_TIMEOUT_MS)?;
        let out_idx = state.output_cursor;
        state.output_cursor = (state.output_cursor + 1) % state.dst_outputs.len();
        let dst_out = &state.dst_outputs[out_idx];
        unsafe {
            encode_ctx.CopyResource(dst_out, &state.dst_shared);
            state
                .dst_mutex
                .ReleaseSync(KEY_CAPTURE)
                .map_err(|e| map_d3d_err("OptimusBridge dst ReleaseSync", e))?;
        }
        Ok(dst_out.clone())
    }

    fn transfer_via_staging(
        capture_context: &ID3D11DeviceContext,
        encode_ctx: &ID3D11DeviceContext,
        state: &mut DoubleBufferedStagingState,
        src_texture: &ID3D11Texture2D,
        desc: &D3D11_TEXTURE2D_DESC,
    ) -> Result<ID3D11Texture2D, RetraceError> {
        let slot = state.slot_index;
        state.slot_index = (state.slot_index + 1) % state.capture_staging.len();
        let staging_tex = &state.capture_staging[slot];

        let out_idx = state.output_cursor;
        state.output_cursor = (state.output_cursor + 1) % state.encode_outputs.len();
        let encode_output = &state.encode_outputs[out_idx];

        unsafe {
            capture_context.CopyResource(staging_tex, src_texture);
            capture_context.Flush();

            let mut src_map = D3D11_MAPPED_SUBRESOURCE::default();
            capture_context
                .Map(staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut src_map))
                .map_err(|e| map_d3d_err("OptimusBridge staging Map(READ)", e))?;

            let mut dst_map = D3D11_MAPPED_SUBRESOURCE::default();
            let map_dst_res = encode_ctx.Map(
                &state.encode_upload,
                0,
                D3D11_MAP_WRITE,
                0,
                Some(&mut dst_map),
            );

            if let Err(err) = map_dst_res {
                capture_context.Unmap(staging_tex, 0);
                return Err(map_d3d_err("OptimusBridge encode staging Map(WRITE)", err));
            }

            let copy_res =
                copy_mapped_surface(desc.Format, desc.Width, desc.Height, &src_map, &dst_map);

            encode_ctx.Unmap(&state.encode_upload, 0);
            capture_context.Unmap(staging_tex, 0);
            copy_res?;

            encode_ctx.CopyResource(encode_output, &state.encode_upload);
        }

        Ok(encode_output.clone())
    }

    fn acquire_keyed_mutex_exact(
        mutex: &IDXGIKeyedMutex,
        key: u64,
        timeout_ms: u32,
    ) -> Result<(), RetraceError> {
        let hr = unsafe { (Interface::vtable(mutex).AcquireSync)(mutex.as_raw(), key, timeout_ms) };
        if hr == S_OK {
            Ok(())
        } else if hr == HRESULT(WAIT_TIMEOUT.0 as i32) {
            Err(RetraceError::Capture(format!(
                "IDXGIKeyedMutex::AcquireSync(key={key}) timed out (WAIT_TIMEOUT)"
            )))
        } else if hr == HRESULT(WAIT_ABANDONED.0 as i32)
            || hr == DXGI_ERROR_DEVICE_REMOVED
            || hr == DXGI_ERROR_DEVICE_RESET
        {
            Err(RetraceError::DeviceLost)
        } else {
            Err(RetraceError::Capture(format!(
                "IDXGIKeyedMutex::AcquireSync(key={key}) failed: {hr:?}"
            )))
        }
    }

    fn try_init_shared_nt_handle(
        capture_device: &ID3D11Device,
        encode_device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> Result<SharedHandleState, RetraceError> {
        let shared_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0
                | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0) as u32,
        };

        let src_shared = unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            capture_device
                .CreateTexture2D(&shared_desc, None, Some(&mut tex))
                .map_err(|e| map_d3d_err("CreateTexture2D(SHARED_NTHANDLE)", e))?;
            tex.ok_or_else(|| {
                RetraceError::Capture("CreateTexture2D(SHARED_NTHANDLE) returned null".into())
            })?
        };

        let dxgi_res: IDXGIResource1 = src_shared
            .cast()
            .map_err(|e| map_d3d_err("cast shared texture to IDXGIResource1", e))?;
        let raw_handle = unsafe {
            dxgi_res
                .CreateSharedHandle(
                    None,
                    DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0,
                    None,
                )
                .map_err(|e| map_d3d_err("IDXGIResource1::CreateSharedHandle", e))?
        };
        let _handle_guard = OwnedNtHandle(raw_handle);

        let encode_dev1: ID3D11Device1 = encode_device
            .cast()
            .map_err(|e| map_d3d_err("encode ID3D11Device::cast::<ID3D11Device1>", e))?;
        let dst_shared: ID3D11Texture2D = unsafe {
            encode_dev1
                .OpenSharedResource1(raw_handle)
                .map_err(|e| map_d3d_err("ID3D11Device1::OpenSharedResource1", e))?
        };

        let src_mutex: IDXGIKeyedMutex = src_shared
            .cast()
            .map_err(|e| map_d3d_err("src shared IDXGIKeyedMutex cast", e))?;
        let dst_mutex: IDXGIKeyedMutex = dst_shared
            .cast()
            .map_err(|e| map_d3d_err("dst shared IDXGIKeyedMutex cast", e))?;

        let dst_outputs = create_output_pool(encode_device, width, height, format)?;

        Ok(SharedHandleState {
            src_shared,
            src_mutex,
            dst_shared,
            dst_mutex,
            dst_outputs,
            output_cursor: 0,
        })
    }

    fn init_double_buffered_staging(
        capture_device: &ID3D11Device,
        encode_device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> Result<DoubleBufferedStagingState, RetraceError> {
        let staging_read_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let create_read = || -> Result<ID3D11Texture2D, RetraceError> {
            unsafe {
                let mut tex: Option<ID3D11Texture2D> = None;
                capture_device
                    .CreateTexture2D(&staging_read_desc, None, Some(&mut tex))
                    .map_err(|e| map_d3d_err("CreateTexture2D(STAGING_READ)", e))?;
                tex.ok_or_else(|| {
                    RetraceError::Capture("CreateTexture2D(STAGING_READ) returned null".into())
                })
            }
        };
        let capture_staging = [create_read()?, create_read()?];

        let staging_write_desc = D3D11_TEXTURE2D_DESC {
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..staging_read_desc
        };
        let encode_upload = unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            encode_device
                .CreateTexture2D(&staging_write_desc, None, Some(&mut tex))
                .map_err(|e| map_d3d_err("CreateTexture2D(STAGING_WRITE)", e))?;
            tex.ok_or_else(|| {
                RetraceError::Capture("CreateTexture2D(STAGING_WRITE) returned null".into())
            })?
        };

        let encode_outputs = create_output_pool(encode_device, width, height, format)?;

        Ok(DoubleBufferedStagingState {
            capture_staging,
            encode_upload,
            encode_outputs,
            slot_index: 0,
            output_cursor: 0,
        })
    }

    fn create_output_pool(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> Result<Vec<ID3D11Texture2D>, RetraceError> {
        let mut pool = Vec::with_capacity(ENCODE_OUTPUT_POOL_SIZE);
        for _ in 0..ENCODE_OUTPUT_POOL_SIZE {
            pool.push(create_default_texture(device, width, height, format)?);
        }
        Ok(pool)
    }

    fn create_default_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Texture2D, RetraceError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(|e| map_d3d_err("CreateTexture2D(DEFAULT)", e))?;
            tex.ok_or_else(|| {
                RetraceError::Capture("CreateTexture2D(DEFAULT) returned null".into())
            })
        }
    }

    unsafe fn copy_mapped_surface(
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
        src: &D3D11_MAPPED_SUBRESOURCE,
        dst: &D3D11_MAPPED_SUBRESOURCE,
    ) -> Result<(), RetraceError> {
        let src_base = src.pData.cast::<u8>();
        let dst_base = dst.pData.cast::<u8>();
        if src_base.is_null() || dst_base.is_null() {
            return Err(RetraceError::Capture(
                "OptimusBridge mapped surface pointer was null".into(),
            ));
        }

        let src_pitch = src.RowPitch as usize;
        let dst_pitch = dst.RowPitch as usize;

        match format {
            DXGI_FORMAT_NV12 => {
                let row_bytes = width as usize;
                let y_rows = height as usize;
                let uv_rows = (height as usize).div_ceil(2);
                if src_pitch < row_bytes || dst_pitch < row_bytes {
                    return Err(RetraceError::Capture(
                        "OptimusBridge NV12 mapped RowPitch is narrower than width".into(),
                    ));
                }
                for row in 0..(y_rows + uv_rows) {
                    unsafe {
                        ptr::copy_nonoverlapping(
                            src_base.add(row * src_pitch),
                            dst_base.add(row * dst_pitch),
                            row_bytes,
                        );
                    }
                }
                Ok(())
            }
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM => {
                let row_bytes = (width as usize).saturating_mul(4);
                if src_pitch < row_bytes || dst_pitch < row_bytes {
                    return Err(RetraceError::Capture(
                        "OptimusBridge RGBA/BGRA mapped RowPitch is narrower than width*4".into(),
                    ));
                }
                for row in 0..(height as usize) {
                    unsafe {
                        ptr::copy_nonoverlapping(
                            src_base.add(row * src_pitch),
                            dst_base.add(row * dst_pitch),
                            row_bytes,
                        );
                    }
                }
                Ok(())
            }
            other => Err(RetraceError::Unsupported(format!(
                "unsupported DXGI_FORMAT ({}) for OptimusBridge staging copy",
                other.0
            ))),
        }
    }
}

#[cfg(windows)]
pub use win_impl::{OptimusBridge, enable_d3d11_multithread, wrap_d3d11_texture};
