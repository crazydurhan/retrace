//! HDR (Windows scRGB FP16) to SDR (8-bit sRGB) tone-mapping math and D3D11 compute pipeline.

/// Embedded D3D11 Compute Shader (`cs_5_0`, `[numthreads(8, 8, 1)]`) converting Windows
/// scRGB FP16 desktop frames into sRGB-encoded 8-bit SDR textures without washing out
/// desktop colors or clipping HDR highlights.
pub const HDR_TO_SDR_HLSL: &str = include_str!("../shaders/hdr_to_sdr.hlsl");

/// Reference sRGB peak luminance in nits (1.0 in Windows scRGB linear space).
pub const SCRGB_REFERENCE_WHITE_NITS: f32 = 80.0;

/// Normalizes a Windows SDR white level (in nits, from `DISPLAYCONFIG_GET_SDR_WHITE_LEVEL`)
/// into the scRGB FP16 scaling factor (`80.0 / nits`).
///
/// In Windows DWM scRGB (`DXGI_FORMAT_R16G16B16A16_FLOAT`), linear `1.0` equals 80 nits.
/// When the user sets the Windows HDR "SDR content brightness" slider to e.g. 240 nits,
/// SDR desktop white renders at `240 / 80 = 3.0` in scRGB; multiplying by `80.0 / 240.0`
/// restores SDR white cleanly to `1.0`.
///
/// Non-finite or non-positive inputs safely fall back to `1.0`.
#[inline]
pub fn compute_sdr_white_scale(windows_sdr_white_level_nits: f32) -> f32 {
    if !windows_sdr_white_level_nits.is_finite() || windows_sdr_white_level_nits <= 0.0 {
        return 1.0;
    }
    let clamped = windows_sdr_white_level_nits.clamp(1.0, 10_000.0);
    SCRGB_REFERENCE_WHITE_NITS / clamped
}

/// Converts the raw `DISPLAYCONFIG_SDR_WHITE_LEVEL::SDRWhiteLevel` integer (units of
/// 1/1000th of 80 nits, where `1000 == 80 nits` and `3000 == 240 nits`) to nits.
///
/// A zero value safely defaults to [`SCRGB_REFERENCE_WHITE_NITS`] (`80.0`).
#[inline]
pub fn sdr_white_level_nits_from_raw(raw_sdr_white_level: u32) -> f32 {
    if raw_sdr_white_level == 0 {
        return SCRGB_REFERENCE_WHITE_NITS;
    }
    (raw_sdr_white_level as f32 / 1000.0) * SCRGB_REFERENCE_WHITE_NITS
}

/// CPU reference implementation mirroring `shaders/hdr_to_sdr.hlsl` for cross-platform
/// verification of SDR preservation, ACES Filmic highlight roll-off, and sRGB encoding.
pub fn tonemap_scrgb_pixel(rgb: [f32; 3], windows_sdr_white_level_nits: f32) -> [f32; 3] {
    let scale = compute_sdr_white_scale(windows_sdr_white_level_nits);
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let scaled = rgb[i] * scale;
        let normalized = if scaled.is_nan() {
            0.0
        } else {
            scaled.clamp(0.0, 65_504.0)
        };
        let mapped = tonemap_hdr_shoulder_scalar(normalized);
        out[i] = linear_to_srgb_scalar(mapped);
    }
    out
}

#[inline]
fn aces_filmic_scalar(x: f32) -> f32 {
    const A: f32 = 2.51;
    const B: f32 = 0.03;
    const C: f32 = 2.43;
    const D: f32 = 0.59;
    const E: f32 = 0.14;
    const INV_ASYMPTOTE: f32 = C / A;
    (((x * (A * x + B)) / (x * (C * x + D) + E)) * INV_ASYMPTOTE).clamp(0.0, 1.0)
}

#[inline]
fn tonemap_hdr_shoulder_scalar(linear: f32) -> f32 {
    // Exact continuity knee = aces_filmic_scalar(1.0)
    const KNEE: f32 = 0.778_182_2;
    if linear <= KNEE {
        linear.max(0.0)
    } else {
        aces_filmic_scalar((linear - KNEE + 1.0).max(1.0))
    }
}

#[inline]
fn linear_to_srgb_scalar(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c < 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.max(1e-6).powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::{CStr, c_void};
    use std::ptr;

    use retrace_core::RetraceError;
    use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS,
        D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_WRITE, D3D11_FEATURE_DATA_FORMAT_SUPPORT2,
        D3D11_FEATURE_FORMAT_SUPPORT2, D3D11_FORMAT_SUPPORT_SHADER_SAMPLE,
        D3D11_FORMAT_SUPPORT_TYPED_UNORDERED_ACCESS_VIEW, D3D11_FORMAT_SUPPORT2_UAV_TYPED_STORE,
        D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_SHADER_RESOURCE_VIEW_DESC,
        D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEX2D_UAV, D3D11_TEXTURE2D_DESC,
        D3D11_UAV_DIMENSION_TEXTURE2D, D3D11_UNORDERED_ACCESS_VIEW_DESC,
        D3D11_UNORDERED_ACCESS_VIEW_DESC_0, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, ID3D11Buffer,
        ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
        ID3D11Texture2D, ID3D11UnorderedAccessView,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
    };
    use windows::core::PCSTR;

    use super::{HDR_TO_SDR_HLSL, compute_sdr_white_scale};
    use crate::monitor::map_d3d_err;

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct ToneMapConstantBuffer {
        sdr_white_scale: f32,
        width: u32,
        height: u32,
        _pad: u32,
    }

    /// D3D11 Compute Shader pipeline that tone-maps scRGB FP16 desktop frames into 8-bit SDR
    /// textures (`BGRA8` or `RGBA8`) suitable for [`crate::processor::D3d11VideoProcessor`].
    pub struct HdrToneMapper {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        shader: ID3D11ComputeShader,
        cbuffer: ID3D11Buffer,
        output_format: DXGI_FORMAT,
        output_texture: Option<ID3D11Texture2D>,
        output_uav: Option<ID3D11UnorderedAccessView>,
        width: u32,
        height: u32,
    }

    impl HdrToneMapper {
        /// Compiles `shaders/hdr_to_sdr.hlsl` (`cs_5_0`) and initializes GPU resources on `device`.
        pub fn new(
            device: ID3D11Device,
            context: ID3D11DeviceContext,
        ) -> Result<Self, RetraceError> {
            let bytecode = compile_shader(HDR_TO_SDR_HLSL, c"hdr_to_sdr.hlsl", c"main", c"cs_5_0")?;
            let shader = unsafe {
                let mut cs: Option<ID3D11ComputeShader> = None;
                device
                    .CreateComputeShader(&bytecode, None, Some(&mut cs))
                    .map_err(|e| map_d3d_err("CreateComputeShader for HDR tone-mapper", e))?;
                cs.ok_or_else(|| {
                    RetraceError::Capture("CreateComputeShader returned null shader".into())
                })?
            };

            let cbuffer_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ToneMapConstantBuffer>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let cbuffer = unsafe {
                let mut buf: Option<ID3D11Buffer> = None;
                device
                    .CreateBuffer(&cbuffer_desc, None, Some(&mut buf))
                    .map_err(|e| map_d3d_err("CreateBuffer for HDR tone-mapper cbuffer", e))?;
                buf.ok_or_else(|| {
                    RetraceError::Capture("CreateBuffer returned null constant buffer".into())
                })?
            };

            // Prefer BGRA8 when the adapter supports typed UAV stores for BGRA8; otherwise
            // fall back to RGBA8 which is universally required for typed UAVs on D3D11 FL11+.
            let output_format = choose_uav_output_format(&device);

            Ok(Self {
                device,
                context,
                shader,
                cbuffer,
                output_format,
                output_texture: None,
                output_uav: None,
                width: 0,
                height: 0,
            })
        }

        /// Returns the SDR 8-bit DXGI format produced by this tone-mapper (`BGRA8` or `RGBA8`).
        pub fn output_format(&self) -> DXGI_FORMAT {
            self.output_format
        }

        /// Tone-maps an scRGB FP16 `input_fp16` texture into an SDR 8-bit `ID3D11Texture2D`
        /// using the active Windows SDR white level (`windows_sdr_white_level_nits`).
        pub fn tonemap(
            &mut self,
            input_fp16: &ID3D11Texture2D,
            windows_sdr_white_level_nits: f32,
        ) -> Result<ID3D11Texture2D, RetraceError> {
            let mut in_desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                input_fp16.GetDesc(&mut in_desc);
            }
            if in_desc.Width == 0 || in_desc.Height == 0 {
                return Err(RetraceError::InvalidArgument(
                    "input HDR texture has zero dimensions".into(),
                ));
            }

            self.ensure_output(in_desc.Width, in_desc.Height)?;

            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: in_desc.Format,
                ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let srv = unsafe {
                let mut view: Option<ID3D11ShaderResourceView> = None;
                self.device
                    .CreateShaderResourceView(input_fp16, Some(&srv_desc), Some(&mut view))
                    .map_err(|e| map_d3d_err("CreateShaderResourceView", e))?;
                view.ok_or_else(|| {
                    RetraceError::Capture("CreateShaderResourceView returned null SRV".into())
                })?
            };

            let params = ToneMapConstantBuffer {
                sdr_white_scale: compute_sdr_white_scale(windows_sdr_white_level_nits),
                width: in_desc.Width,
                height: in_desc.Height,
                _pad: 0,
            };

            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(
                        &self.cbuffer,
                        0,
                        D3D11_MAP_WRITE_DISCARD,
                        0,
                        Some(&mut mapped),
                    )
                    .map_err(|e| map_d3d_err("Map HDR tone-mapper cbuffer", e))?;
                ptr::copy_nonoverlapping(
                    (&params as *const ToneMapConstantBuffer).cast::<u8>(),
                    mapped.pData.cast::<u8>(),
                    std::mem::size_of::<ToneMapConstantBuffer>(),
                );
                self.context.Unmap(&self.cbuffer, 0);

                let uav = self.output_uav.as_ref().ok_or_else(|| {
                    RetraceError::Capture("HDR tone-mapper output UAV not initialized".into())
                })?;

                let uav_slot = [Some(uav.clone())];
                self.context.CSSetShader(&self.shader, None);
                self.context
                    .CSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                self.context.CSSetShaderResources(0, Some(&[Some(srv)]));
                self.context
                    .CSSetUnorderedAccessViews(0, 1, Some(uav_slot.as_ptr()), None);

                let groups_x = in_desc.Width.div_ceil(8);
                let groups_y = in_desc.Height.div_ceil(8);
                self.context.Dispatch(groups_x, groups_y, 1);

                // Unbind SRV and UAV immediately to avoid D3D11 read/write resource hazards
                // when the output texture is bound by VideoProcessor or DDA releases the frame.
                let null_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
                let null_uav: [Option<ID3D11UnorderedAccessView>; 1] = [None];
                self.context.CSSetShaderResources(0, Some(&null_srv));
                self.context
                    .CSSetUnorderedAccessViews(0, 1, Some(null_uav.as_ptr()), None);
            }

            self.output_texture.clone().ok_or_else(|| {
                RetraceError::Capture("HDR tone-mapper output texture not initialized".into())
            })
        }

        fn ensure_output(&mut self, width: u32, height: u32) -> Result<(), RetraceError> {
            if self.output_texture.is_some() && self.width == width && self.height == height {
                return Ok(());
            }

            let tex_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: self.output_format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };

            let texture = unsafe {
                let mut tex: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&tex_desc, None, Some(&mut tex))
                    .map_err(|e| {
                        map_d3d_err(
                            &format!("CreateTexture2D for HDR tone-map output ({width}x{height})"),
                            e,
                        )
                    })?;
                tex.ok_or_else(|| {
                    RetraceError::Capture("CreateTexture2D returned null output texture".into())
                })?
            };

            let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: self.output_format,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
                },
            };

            let uav = unsafe {
                let mut view: Option<ID3D11UnorderedAccessView> = None;
                self.device
                    .CreateUnorderedAccessView(&texture, Some(&uav_desc), Some(&mut view))
                    .map_err(|e| {
                        map_d3d_err("CreateUnorderedAccessView for HDR tone-map output", e)
                    })?;
                view.ok_or_else(|| {
                    RetraceError::Capture("CreateUnorderedAccessView returned null UAV".into())
                })?
            };

            self.output_texture = Some(texture);
            self.output_uav = Some(uav);
            self.width = width;
            self.height = height;
            Ok(())
        }
    }

    fn choose_uav_output_format(device: &ID3D11Device) -> DXGI_FORMAT {
        let required = (D3D11_FORMAT_SUPPORT_TYPED_UNORDERED_ACCESS_VIEW.0
            | D3D11_FORMAT_SUPPORT_SHADER_SAMPLE.0) as u32;
        let mut support2 = D3D11_FEATURE_DATA_FORMAT_SUPPORT2 {
            InFormat: DXGI_FORMAT_B8G8R8A8_UNORM,
            OutFormatSupport2: 0,
        };
        let has_typed_store = unsafe {
            device.CheckFeatureSupport(
                D3D11_FEATURE_FORMAT_SUPPORT2,
                (&mut support2 as *mut D3D11_FEATURE_DATA_FORMAT_SUPPORT2).cast(),
                std::mem::size_of::<D3D11_FEATURE_DATA_FORMAT_SUPPORT2>() as u32,
            )
        }
        .is_ok()
            && (support2.OutFormatSupport2 & D3D11_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 as u32) != 0;
        if has_typed_store
            && let Ok(support) = unsafe { device.CheckFormatSupport(DXGI_FORMAT_B8G8R8A8_UNORM) }
            && (support & required) == required
        {
            return DXGI_FORMAT_B8G8R8A8_UNORM;
        }
        DXGI_FORMAT_R8G8B8A8_UNORM
    }

    /// Compiles one HLSL entry point for the given shader `target` profile.
    pub(crate) fn compile_shader(
        source: &str,
        name: &CStr,
        entry: &CStr,
        target: &CStr,
    ) -> Result<Vec<u8>, RetraceError> {
        let mut code_blob: Option<ID3DBlob> = None;
        let mut err_blob: Option<ID3DBlob> = None;

        let compile_res = unsafe {
            D3DCompile(
                source.as_ptr().cast::<c_void>(),
                source.len(),
                PCSTR(name.as_ptr().cast::<u8>()),
                None,
                None,
                PCSTR(entry.as_ptr().cast::<u8>()),
                PCSTR(target.as_ptr().cast::<u8>()),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code_blob,
                Some(&mut err_blob),
            )
        };

        if let Err(err) = compile_res {
            let details = err_blob
                .as_ref()
                .map(|blob| unsafe {
                    let slice = std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    );
                    String::from_utf8_lossy(slice).trim().to_string()
                })
                .unwrap_or_default();
            return Err(RetraceError::Capture(format!(
                "D3DCompile({}) failed ({err}): {details}",
                name.to_string_lossy()
            )));
        }

        let blob = code_blob.ok_or_else(|| {
            RetraceError::Capture("D3DCompile succeeded but returned null bytecode blob".into())
        })?;
        let bytes = unsafe {
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                .to_vec()
        };
        Ok(bytes)
    }
}

#[cfg(windows)]
pub use win_impl::HdrToneMapper;
#[cfg(windows)]
pub(crate) use win_impl::compile_shader;
