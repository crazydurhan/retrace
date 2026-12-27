//! GPU-accelerated D3D11 VideoProcessor for `BGRA8`/`RGBA8` -> `NV12` color conversion
//! and high-speed resolution scaling.

use retrace_core::RetraceError;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
    D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::core::Interface;

use crate::geometry::fit;
use crate::monitor::map_d3d_err;

/// Number of output NV12 textures kept in a small ring so callers can hand a surface to an
/// encoder without immediately overwriting an in-flight GPU frame.
const OUTPUT_POOL_SIZE: usize = 3;

struct OutputSlot {
    texture: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
}

/// Converts 8-bit RGB (`BGRA8` / `RGBA8`) D3D11 textures to `NV12` (BT.709 studio range)
/// with optional GPU scaling entirely on the graphics adapter. A picture of another shape than the
/// output is centered on black.
pub struct D3d11VideoProcessor {
    device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    video_context1: Option<ID3D11VideoContext1>,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    output_pool: Vec<OutputSlot>,
    pool_cursor: usize,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
}

impl D3d11VideoProcessor {
    /// Creates a GPU video processor converting `input_width x input_height` RGB textures
    /// into `output_width x output_height` `NV12` textures.
    ///
    /// NV12 requires even output dimensions (`>= 2`); odd target dimensions are rejected
    /// with [`RetraceError::InvalidArgument`].
    pub fn new(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        input_width: u32,
        input_height: u32,
        output_width: u32,
        output_height: u32,
    ) -> Result<Self, RetraceError> {
        validate_dimensions(input_width, input_height, output_width, output_height)?;

        let video_device: ID3D11VideoDevice = device.cast().map_err(|e| {
            map_d3d_err(
                "ID3D11Device::cast::<ID3D11VideoDevice> (ensure D3D11_CREATE_DEVICE_VIDEO_SUPPORT)",
                e,
            )
        })?;
        let video_context: ID3D11VideoContext = context
            .cast()
            .map_err(|e| map_d3d_err("ID3D11DeviceContext::cast::<ID3D11VideoContext>", e))?;
        let video_context1: Option<ID3D11VideoContext1> = context.cast().ok();

        let (enumerator, processor) = create_processor(
            &video_device,
            &video_context,
            video_context1.as_ref(),
            input_width,
            input_height,
            output_width,
            output_height,
        )?;
        let output_pool = create_output_pool(
            &device,
            &video_device,
            &enumerator,
            output_width,
            output_height,
        )?;

        Ok(Self {
            device,
            video_device,
            video_context,
            video_context1,
            enumerator,
            processor,
            output_pool,
            pool_cursor: 0,
            input_width,
            input_height,
            output_width,
            output_height,
        })
    }

    /// Returns the configured NV12 output dimensions `(width, height)`.
    #[inline]
    pub const fn output_dimensions(&self) -> (u32, u32) {
        (self.output_width, self.output_height)
    }

    /// Converts `input_rgb` (`BGRA8` or `RGBA8`) into an `NV12` GPU texture on the same
    /// D3D11 device, automatically recreating processor state if input dimensions changed.
    pub fn process(
        &mut self,
        input_rgb: &ID3D11Texture2D,
    ) -> Result<ID3D11Texture2D, RetraceError> {
        let mut in_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            input_rgb.GetDesc(&mut in_desc);
        }
        if in_desc.Width == 0 || in_desc.Height == 0 {
            return Err(RetraceError::InvalidArgument(
                "D3d11VideoProcessor input texture has zero dimensions".into(),
            ));
        }

        if in_desc.Width != self.input_width || in_desc.Height != self.input_height {
            self.reconfigure_input(in_desc.Width, in_desc.Height)?;
        }

        let input_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };

        let input_view: ID3D11VideoProcessorInputView = unsafe {
            let mut view: Option<ID3D11VideoProcessorInputView> = None;
            self.video_device
                .CreateVideoProcessorInputView(
                    input_rgb,
                    &self.enumerator,
                    &input_view_desc,
                    Some(&mut view),
                )
                .map_err(|e| map_d3d_err("CreateVideoProcessorInputView", e))?;
            view.ok_or_else(|| {
                RetraceError::Capture("CreateVideoProcessorInputView returned null".into())
            })?
        };

        let slot_idx = self.pool_cursor;
        self.pool_cursor = (self.pool_cursor + 1) % self.output_pool.len();
        let slot = &self.output_pool[slot_idx];

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: self.input_width as i32,
            bottom: self.input_height as i32,
        };
        let picture = fit(
            (self.input_width, self.input_height),
            (self.output_width, self.output_height),
        );
        let dst_rect = RECT {
            left: picture.left as i32,
            top: picture.top as i32,
            right: (picture.left + picture.width) as i32,
            bottom: (picture.top + picture.height) as i32,
        };
        let target_rect = RECT {
            left: 0,
            top: 0,
            right: self.output_width as i32,
            bottom: self.output_height as i32,
        };

        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input_view)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        }];

        let blt_result = unsafe {
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.processor,
                0,
                true,
                Some(&src_rect),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.processor,
                0,
                true,
                Some(&dst_rect),
            );
            self.video_context.VideoProcessorSetOutputTargetRect(
                &self.processor,
                true,
                Some(&target_rect),
            );
            let res =
                self.video_context
                    .VideoProcessorBlt(&self.processor, &slot.view, 0, &streams);
            std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            res
        };

        blt_result.map_err(|e| map_d3d_err("VideoProcessorBlt", e))?;

        Ok(slot.texture.clone())
    }

    fn reconfigure_input(
        &mut self,
        input_width: u32,
        input_height: u32,
    ) -> Result<(), RetraceError> {
        validate_dimensions(
            input_width,
            input_height,
            self.output_width,
            self.output_height,
        )?;
        let (enumerator, processor) = create_processor(
            &self.video_device,
            &self.video_context,
            self.video_context1.as_ref(),
            input_width,
            input_height,
            self.output_width,
            self.output_height,
        )?;
        let output_pool = create_output_pool(
            &self.device,
            &self.video_device,
            &enumerator,
            self.output_width,
            self.output_height,
        )?;
        self.enumerator = enumerator;
        self.processor = processor;
        self.output_pool = output_pool;
        self.pool_cursor = 0;
        self.input_width = input_width;
        self.input_height = input_height;
        Ok(())
    }
}

fn validate_dimensions(
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
) -> Result<(), RetraceError> {
    if input_width == 0 || input_height == 0 {
        return Err(RetraceError::InvalidArgument(
            "video processor input dimensions must be positive".into(),
        ));
    }
    if output_width < 2
        || output_height < 2
        || !output_width.is_multiple_of(2)
        || !output_height.is_multiple_of(2)
    {
        return Err(RetraceError::InvalidArgument(format!(
            "NV12 output dimensions must be even and >= 2x2, got {output_width}x{output_height}"
        )));
    }
    Ok(())
}

fn create_processor(
    video_device: &ID3D11VideoDevice,
    video_context: &ID3D11VideoContext,
    video_context1: Option<&ID3D11VideoContext1>,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
) -> Result<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor), RetraceError> {
    let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        InputWidth: input_width,
        InputHeight: input_height,
        OutputFrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        OutputWidth: output_width,
        OutputHeight: output_height,
        Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
    };

    let enumerator = unsafe {
        video_device
            .CreateVideoProcessorEnumerator(&content_desc)
            .map_err(|e| map_d3d_err("CreateVideoProcessorEnumerator", e))?
    };

    let processor = unsafe {
        video_device
            .CreateVideoProcessor(&enumerator, 0)
            .map_err(|e| map_d3d_err("CreateVideoProcessor", e))?
    };

    unsafe {
        // Disable driver auto-enhancement filters to preserve pixel accuracy and minimize latency.
        video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);

        let black = D3D11_VIDEO_COLOR {
            Anonymous: D3D11_VIDEO_COLOR_0 {
                RGBA: D3D11_VIDEO_COLOR_RGBA {
                    R: 0.0,
                    G: 0.0,
                    B: 0.0,
                    A: 1.0,
                },
            },
        };
        video_context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);

        if let Some(vc1) = video_context1 {
            vc1.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            vc1.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
        } else {
            // Bitfield layout per D3D11_VIDEO_PROCESSOR_COLOR_SPACE:
            // bit 0: Usage (0 = playback), bit 1: RGB_Range (0 = full 0..255),
            // bit 2: YCbCr_Matrix (1 = BT.709), bit 3: YCbCr_xvYCC (0),
            // bits 4..5: Nominal_Range (1 = 16..235 studio, 2 = 0..255 full).
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (2 << 4),
            };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4),
            };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
        }
    }

    Ok((enumerator, processor))
}

fn create_output_pool(
    device: &ID3D11Device,
    video_device: &ID3D11VideoDevice,
    enumerator: &ID3D11VideoProcessorEnumerator,
    output_width: u32,
    output_height: u32,
) -> Result<Vec<OutputSlot>, RetraceError> {
    let tex_desc = D3D11_TEXTURE2D_DESC {
        Width: output_width,
        Height: output_height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };

    let output_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };

    let mut pool = Vec::with_capacity(OUTPUT_POOL_SIZE);
    for _ in 0..OUTPUT_POOL_SIZE {
        let texture = unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&tex_desc, None, Some(&mut tex))
                .map_err(|e| {
                    map_d3d_err(
                        &format!("CreateTexture2D(NV12 {output_width}x{output_height})"),
                        e,
                    )
                })?;
            tex.ok_or_else(|| RetraceError::Capture("CreateTexture2D(NV12) returned null".into()))?
        };

        let view = unsafe {
            let mut v: Option<ID3D11VideoProcessorOutputView> = None;
            video_device
                .CreateVideoProcessorOutputView(
                    &texture,
                    enumerator,
                    &output_view_desc,
                    Some(&mut v),
                )
                .map_err(|e| map_d3d_err("CreateVideoProcessorOutputView", e))?;
            v.ok_or_else(|| {
                RetraceError::Capture("CreateVideoProcessorOutputView returned null".into())
            })?
        };

        pool.push(OutputSlot { texture, view });
    }

    Ok(pool)
}
