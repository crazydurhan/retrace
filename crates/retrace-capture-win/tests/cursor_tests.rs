use retrace_capture_win::cursor::{PointerShapeKind, blend_cursor_pixel, decode_pointer_shape};

#[test]
fn monochrome_masks_cover_all_four_combinations() {
    // Pixels from left to right: black, white, transparent, inverted.
    let data = [0b0011_0000, 0, 0b0101_0000, 0];
    let image = decode_pointer_shape(PointerShapeKind::Monochrome, 4, 2, 2, &data).unwrap();
    assert_eq!((image.width, image.height), (4, 1));

    let desktop = [10, 200, 30];
    let drawn: Vec<[u8; 3]> = image
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| blend_cursor_pixel(desktop, *px, image.xor_mode))
        .collect();
    assert_eq!(drawn, [[0; 3], [255; 3], desktop, [245, 55, 225]]);
}

#[test]
fn color_shapes_drop_row_padding_and_blend_by_alpha() {
    let data = [
        1, 2, 3, 255, 9, 9, 9, 9, // first row and padding
        100, 100, 100, 0, 9, 9, 9, 9,
    ];
    let image = decode_pointer_shape(PointerShapeKind::Color, 1, 2, 8, &data).unwrap();
    assert_eq!(image.bgra, [1, 2, 3, 255, 100, 100, 100, 0]);
    assert!(!image.xor_mode);

    assert_eq!(
        blend_cursor_pixel([50; 3], [1, 2, 3, 255], false),
        [1, 2, 3]
    );
    assert_eq!(
        blend_cursor_pixel([50; 3], [100, 100, 100, 0], false),
        [50; 3]
    );
    assert_eq!(
        blend_cursor_pixel([0; 3], [255, 255, 255, 128], false),
        [128; 3]
    );
}

#[test]
fn malformed_shapes_are_rejected() {
    let decode =
        |kind, w, h, pitch, len| decode_pointer_shape(kind, w, h, pitch, &vec![0; len]).is_some();
    assert!(decode(PointerShapeKind::Color, 2, 2, 8, 16));
    assert!(!decode(PointerShapeKind::Color, 2, 2, 8, 15));
    assert!(!decode(PointerShapeKind::Color, 2, 2, 4, 16));
    assert!(!decode(PointerShapeKind::Color, 0, 2, 8, 16));
    assert!(!decode(PointerShapeKind::Monochrome, 8, 1, 1, 16));
    assert!(!decode(
        PointerShapeKind::Color,
        u32::MAX,
        u32::MAX,
        u32::MAX,
        16
    ));
}

/// Runs the real shader on the software GPU that every Windows installation has.
#[cfg(windows)]
#[test]
fn gpu_overlay_matches_the_reference_and_clips_at_the_edges() {
    use retrace_capture_win::cursor::{CursorCompositor, CursorImage};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

    const SIZE: i32 = 8;
    let desktop: Vec<u8> = (0..SIZE * SIZE)
        .flat_map(|i| [(i * 3) as u8, (255 - i) as u8, (i * 4) as u8, 255])
        .collect();

    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .expect("create WARP device");
    }
    let (device, context) = (device.unwrap(), context.unwrap());

    let desc = D3D11_TEXTURE2D_DESC {
        Width: SIZE as u32,
        Height: SIZE as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: desktop.as_ptr().cast(),
        SysMemPitch: SIZE as u32 * 4,
        SysMemSlicePitch: 0,
    };
    let mut source = None;
    let mut staging = None;
    unsafe {
        device
            .CreateTexture2D(&desc, Some(&data), Some(&mut source))
            .unwrap();
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..desc
        };
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .unwrap();
    }
    let (source, staging) = (source.unwrap(), staging.unwrap());
    let mut compositor = CursorCompositor::new(device, context.clone()).expect("compile shaders");

    let bgra: Vec<u8> = vec![
        255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 255, //
        7, 8, 9, 0, 255, 255, 255, 255, 0, 0, 0, 255,
    ];
    for xor_mode in [false, true] {
        let image = CursorImage {
            width: 3,
            height: 2,
            bgra: bgra.clone(),
            xor_mode,
        };
        compositor.set_cursor(&image).unwrap();

        for (cx, cy) in [(2, 3), (-1, -1), (6, 7), (100, 100)] {
            let composed = compositor.compose(&source, cx, cy).unwrap();
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                context.CopyResource(&staging, &composed);
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .unwrap();
            }
            for y in 0..SIZE {
                for x in 0..SIZE {
                    let at = ((y * SIZE + x) * 4) as usize;
                    let bg: [u8; 3] = desktop[at..at + 3].try_into().unwrap();
                    let (u, v) = (x - cx, y - cy);
                    let expected = if (0..3).contains(&u) && (0..2).contains(&v) {
                        let c = ((v * 3 + u) * 4) as usize;
                        blend_cursor_pixel(bg, bgra[c..c + 4].try_into().unwrap(), xor_mode)
                    } else {
                        bg
                    };
                    let actual: [u8; 3] = unsafe {
                        mapped
                            .pData
                            .cast::<u8>()
                            .add(y as usize * mapped.RowPitch as usize + x as usize * 4)
                            .cast::<[u8; 3]>()
                            .read()
                    };
                    assert_eq!(actual, expected, "pixel {x},{y} cursor {cx},{cy}");
                }
            }
            unsafe { context.Unmap(&staging, 0) };
        }
    }
}
