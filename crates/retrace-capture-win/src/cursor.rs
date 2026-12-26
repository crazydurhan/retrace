//! Mouse cursor overlay for DXGI Desktop Duplication, which delivers frames without the cursor.

/// Pointer shape formats reported by `IDXGIOutputDuplication::GetFramePointerShape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerShapeKind {
    /// 1 bit per pixel: an AND mask followed by an XOR mask of the same size.
    Monochrome,
    /// 32-bit BGRA with straight alpha.
    Color,
    /// 32-bit BGR whose alpha byte selects between replacing and inverting the desktop.
    MaskedColor,
}

/// Cursor bitmap in tightly packed BGRA, ready for upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub bgra: Vec<u8>,
    /// When `true`, alpha is a switch: `0` replaces the desktop, `255` XORs with it.
    pub xor_mode: bool,
}

/// Converts a raw pointer shape into a [`CursorImage`].
///
/// `height` is the reported one, which for [`PointerShapeKind::Monochrome`] counts both masks.
/// Returns `None` when the shape is empty or `data` is shorter than its header claims.
pub fn decode_pointer_shape(
    kind: PointerShapeKind,
    width: u32,
    height: u32,
    pitch: u32,
    data: &[u8],
) -> Option<CursorImage> {
    let (w, pitch) = (width as usize, pitch as usize);
    let h = match kind {
        PointerShapeKind::Monochrome => height as usize / 2,
        _ => height as usize,
    };
    let (row_bytes, rows) = match kind {
        PointerShapeKind::Monochrome => (w.div_ceil(8), h * 2),
        _ => (w.checked_mul(4)?, h),
    };
    if w == 0 || h == 0 || pitch < row_bytes || data.len() < pitch.checked_mul(rows)? {
        return None;
    }

    let mut bgra = Vec::with_capacity(w * h * 4);
    if kind == PointerShapeKind::Monochrome {
        let bit = |row: usize, x: usize| data[row * pitch + x / 8] & (0x80 >> (x % 8)) != 0;
        for y in 0..h {
            for x in 0..w {
                let color = if bit(h + y, x) { 255 } else { 0 };
                let keep_desktop = if bit(y, x) { 255 } else { 0 };
                bgra.extend_from_slice(&[color, color, color, keep_desktop]);
            }
        }
    } else {
        for row in data.chunks(pitch).take(h) {
            bgra.extend_from_slice(&row[..row_bytes]);
        }
    }

    Some(CursorImage {
        width,
        height: h as u32,
        bgra,
        xor_mode: kind != PointerShapeKind::Color,
    })
}

/// CPU reference of `shaders/cursor.hlsl` for one pixel: draws `cursor` (BGRA) over `desktop`.
pub fn blend_cursor_pixel(desktop: [u8; 3], cursor: [u8; 4], xor_mode: bool) -> [u8; 3] {
    let alpha = cursor[3];
    std::array::from_fn(|i| {
        let (bg, fg) = (desktop[i], cursor[i]);
        if !xor_mode {
            let a = f32::from(alpha) / 255.0;
            (f32::from(bg) + (f32::from(fg) - f32::from(bg)) * a).round() as u8
        } else if alpha < 128 {
            fg
        } else {
            bg ^ fg
        }
    })
}

#[cfg(windows)]
mod win_impl {
    use retrace_core::RetraceError;
    use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        D3D11_BUFFER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext,
        ID3D11PixelShader, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D,
        ID3D11VertexShader,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
        DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
        DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, IDXGIOutputDuplication,
    };

    use super::{CursorImage, PointerShapeKind, decode_pointer_shape};
    use crate::hdr_tonemap::compile_shader;
    use crate::monitor::map_d3d_err;

    const CURSOR_HLSL: &str = include_str!("../shaders/cursor.hlsl");

    fn null_err(what: &str) -> RetraceError {
        RetraceError::Capture(format!("{what} returned null"))
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CursorConstantBuffer {
        origin_x: i32,
        origin_y: i32,
        xor_mode: u32,
        _pad: u32,
    }

    struct CursorTexture {
        view: ID3D11ShaderResourceView,
        width: u32,
        height: u32,
        xor_mode: bool,
    }

    struct OutputTexture {
        texture: ID3D11Texture2D,
        target: ID3D11RenderTargetView,
        desc: D3D11_TEXTURE2D_DESC,
    }

    /// Draws a cursor bitmap over a copy of an 8-bit desktop texture.
    pub struct CursorCompositor {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        vertex_shader: ID3D11VertexShader,
        pixel_shader: ID3D11PixelShader,
        cbuffer: ID3D11Buffer,
        cursor: Option<CursorTexture>,
        output: Option<OutputTexture>,
    }

    impl CursorCompositor {
        /// Compiles the overlay shaders on `device`.
        pub fn new(
            device: ID3D11Device,
            context: ID3D11DeviceContext,
        ) -> Result<Self, RetraceError> {
            let vs_code = compile_shader(CURSOR_HLSL, c"cursor.hlsl", c"vs_main", c"vs_5_0")?;
            let ps_code = compile_shader(CURSOR_HLSL, c"cursor.hlsl", c"ps_main", c"ps_5_0")?;
            let cbuffer_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<CursorConstantBuffer>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };

            let mut vertex_shader = None;
            let mut pixel_shader = None;
            let mut cbuffer = None;
            unsafe {
                device
                    .CreateVertexShader(&vs_code, None, Some(&mut vertex_shader))
                    .map_err(|e| map_d3d_err("CreateVertexShader for cursor", e))?;
                device
                    .CreatePixelShader(&ps_code, None, Some(&mut pixel_shader))
                    .map_err(|e| map_d3d_err("CreatePixelShader for cursor", e))?;
                device
                    .CreateBuffer(&cbuffer_desc, None, Some(&mut cbuffer))
                    .map_err(|e| map_d3d_err("CreateBuffer for cursor", e))?;
            }

            Ok(Self {
                device,
                context,
                vertex_shader: vertex_shader.ok_or_else(|| null_err("CreateVertexShader"))?,
                pixel_shader: pixel_shader.ok_or_else(|| null_err("CreatePixelShader"))?,
                cbuffer: cbuffer.ok_or_else(|| null_err("CreateBuffer"))?,
                cursor: None,
                output: None,
            })
        }

        /// Uploads the bitmap drawn by later [`Self::compose`] calls.
        pub fn set_cursor(&mut self, image: &CursorImage) -> Result<(), RetraceError> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: image.width,
                Height: image.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: image.bgra.as_ptr().cast(),
                SysMemPitch: image.width * 4,
                SysMemSlicePitch: 0,
            };
            let mut texture = None;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
                    .map_err(|e| map_d3d_err("CreateTexture2D for cursor", e))?;
            }
            let texture = texture.ok_or_else(|| null_err("CreateTexture2D"))?;
            self.cursor = Some(CursorTexture {
                view: self.shader_view(&texture)?,
                width: image.width,
                height: image.height,
                xor_mode: image.xor_mode,
            });
            Ok(())
        }

        /// Returns a copy of `desktop` with the cursor's top-left corner at (`x`, `y`), or
        /// `desktop` itself when no bitmap is set. The cursor may lie partly off screen.
        pub fn compose(
            &mut self,
            desktop: &ID3D11Texture2D,
            x: i32,
            y: i32,
        ) -> Result<ID3D11Texture2D, RetraceError> {
            self.ensure_output(desktop)?;
            let (Some(cursor), Some(output)) = (&self.cursor, &self.output) else {
                return Ok(desktop.clone());
            };
            let desktop_view = self.shader_view(desktop)?;
            let params = CursorConstantBuffer {
                origin_x: x,
                origin_y: y,
                xor_mode: u32::from(cursor.xor_mode),
                _pad: 0,
            };
            let viewport = D3D11_VIEWPORT {
                TopLeftX: x as f32,
                TopLeftY: y as f32,
                Width: cursor.width as f32,
                Height: cursor.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };

            let ctx = &self.context;
            unsafe {
                ctx.CopyResource(&output.texture, desktop);
                ctx.UpdateSubresource(&self.cbuffer, 0, None, (&raw const params).cast(), 0, 0);

                ctx.IASetInputLayout(None);
                ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.VSSetShader(&self.vertex_shader, None);
                ctx.RSSetState(None);
                ctx.RSSetViewports(Some(&[viewport]));
                ctx.PSSetShader(&self.pixel_shader, None);
                ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuffer.clone())]));
                ctx.PSSetShaderResources(0, Some(&[Some(desktop_view), Some(cursor.view.clone())]));
                ctx.OMSetBlendState(None, None, u32::MAX);
                ctx.OMSetRenderTargets(Some(&[Some(output.target.clone())]), None);
                ctx.Draw(3, 0);

                // Release both textures before the video processor and ReleaseFrame need them.
                ctx.OMSetRenderTargets(None, None);
                ctx.PSSetShaderResources(0, Some(&[None, None]));
            }
            Ok(output.texture.clone())
        }

        fn shader_view(
            &self,
            texture: &ID3D11Texture2D,
        ) -> Result<ID3D11ShaderResourceView, RetraceError> {
            let mut view = None;
            unsafe {
                self.device
                    .CreateShaderResourceView(texture, None, Some(&mut view))
                    .map_err(|e| map_d3d_err("CreateShaderResourceView for cursor", e))?;
            }
            view.ok_or_else(|| null_err("CreateShaderResourceView"))
        }

        fn ensure_output(&mut self, desktop: &ID3D11Texture2D) -> Result<(), RetraceError> {
            let mut src = D3D11_TEXTURE2D_DESC::default();
            unsafe { desktop.GetDesc(&mut src) };
            if self.output.as_ref().is_some_and(|out| {
                (out.desc.Width, out.desc.Height, out.desc.Format)
                    == (src.Width, src.Height, src.Format)
            }) {
                return Ok(());
            }

            let desc = D3D11_TEXTURE2D_DESC {
                Width: src.Width,
                Height: src.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: src.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let mut texture = None;
            let mut target = None;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .map_err(|e| map_d3d_err("CreateTexture2D for cursor output", e))?;
                let texture = texture
                    .as_ref()
                    .ok_or_else(|| null_err("CreateTexture2D"))?;
                self.device
                    .CreateRenderTargetView(texture, None, Some(&mut target))
                    .map_err(|e| map_d3d_err("CreateRenderTargetView for cursor", e))?;
            }
            self.output = Some(OutputTexture {
                texture: texture.ok_or_else(|| null_err("CreateTexture2D"))?,
                target: target.ok_or_else(|| null_err("CreateRenderTargetView"))?,
                desc,
            });
            Ok(())
        }
    }

    /// Tracks the pointer reported by Desktop Duplication and draws it onto captured frames.
    ///
    /// A failure turns the overlay off for the session instead of interrupting the recording.
    pub struct CursorOverlay {
        compositor: Option<CursorCompositor>,
        visible: bool,
        x: i32,
        y: i32,
    }

    impl CursorOverlay {
        /// Prepares the overlay on the capture device.
        pub fn new(device: ID3D11Device, context: ID3D11DeviceContext) -> Self {
            let compositor = CursorCompositor::new(device, context)
                .inspect_err(|err| tracing::warn!(error = %err, "cursor will not be recorded"))
                .ok();
            Self {
                compositor,
                visible: false,
                x: 0,
                y: 0,
            }
        }

        /// Takes over pointer changes from an acquired frame. Returns `true` when the picture
        /// changes because of them, even if the desktop itself did not.
        pub fn update(
            &mut self,
            duplication: &IDXGIOutputDuplication,
            info: &DXGI_OUTDUPL_FRAME_INFO,
        ) -> bool {
            let Some(compositor) = self.compositor.as_mut() else {
                return false;
            };
            // Position and visibility are only valid when this timestamp is set.
            if info.LastMouseUpdateTime == 0 {
                return false;
            }
            let was_visible = self.visible;
            self.visible = info.PointerPosition.Visible.as_bool();
            self.x = info.PointerPosition.Position.x;
            self.y = info.PointerPosition.Position.y;

            if info.PointerShapeBufferSize > 0 {
                match read_pointer_shape(duplication, info.PointerShapeBufferSize) {
                    Ok(Some(image)) => {
                        if let Err(err) = compositor.set_cursor(&image) {
                            self.disable(&err);
                            return false;
                        }
                    }
                    Ok(None) => compositor.cursor = None,
                    Err(err) => tracing::debug!(error = %err, "pointer shape unavailable"),
                }
            }
            self.visible || was_visible
        }

        /// Returns `desktop` with the cursor drawn on it, or unchanged when it is hidden.
        pub fn draw(&mut self, desktop: ID3D11Texture2D) -> ID3D11Texture2D {
            if !self.visible {
                return desktop;
            }
            let Some(compositor) = self.compositor.as_mut() else {
                return desktop;
            };
            match compositor.compose(&desktop, self.x, self.y) {
                Ok(composed) => composed,
                Err(err) => {
                    self.disable(&err);
                    desktop
                }
            }
        }

        fn disable(&mut self, err: &RetraceError) {
            tracing::warn!(error = %err, "cursor drawing failed; recording continues without it");
            self.compositor = None;
        }
    }

    fn read_pointer_shape(
        duplication: &IDXGIOutputDuplication,
        size: u32,
    ) -> Result<Option<CursorImage>, RetraceError> {
        let mut data = vec![0u8; size as usize];
        let mut required = 0u32;
        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        unsafe {
            duplication
                .GetFramePointerShape(size, data.as_mut_ptr().cast(), &mut required, &mut info)
                .map_err(|e| map_d3d_err("GetFramePointerShape", e))?;
        }
        let kind = [
            (
                DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
                PointerShapeKind::Monochrome,
            ),
            (
                DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
                PointerShapeKind::Color,
            ),
            (
                DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
                PointerShapeKind::MaskedColor,
            ),
        ]
        .into_iter()
        .find_map(|(raw, kind)| (raw.0 as u32 == info.Type).then_some(kind));
        Ok(kind.and_then(|k| decode_pointer_shape(k, info.Width, info.Height, info.Pitch, &data)))
    }
}

#[cfg(windows)]
pub use win_impl::{CursorCompositor, CursorOverlay};
