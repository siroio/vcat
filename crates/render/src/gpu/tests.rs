use super::*;

// These tests exercise the real shaders, without creating a visible window.
// Readback is confined to tests. Normal playback never maps a decoder surface.
fn render(gpu: &Gpu, pic: &Picture, width: u32, height: u32) -> Result<Vec<[u8; 4]>> {
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: BGRA,
        SampleDesc: SAMPLE,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let output = create(|out| unsafe { gpu.device.CreateTexture2D(&desc, None, Some(out)) })?;
    gpu.draw(&gpu.target(&output)?, width, height, Some(&pic.0));

    desc.BindFlags = 0;
    desc.Usage = D3D11_USAGE_STAGING;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    let staging = create(|out| unsafe { gpu.device.CreateTexture2D(&desc, None, Some(out)) })?;
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    unsafe {
        gpu.context.CopyResource(&staging, &output);
        gpu.context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        for y in 0..height {
            let row = mapped.pData.byte_add((y * mapped.RowPitch) as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(row.cast(), width as usize));
        }
        gpu.context.Unmap(&staging, 0);
    }
    Ok(pixels)
}

#[test]
fn bgra_respects_aspect_and_reuses_only_dropped_frames() -> Result<()> {
    let gpu = Gpu::new()?;
    assert!(gpu.upload_bgra(&[0; 3], 1, 1).is_err());
    assert!(gpu.upload_bgra(&[], u32::MAX, u32::MAX).is_err());

    let mut pic = gpu.upload_bgra(&[255, 0, 0, 255, 0, 0, 255, 255], 2, 1)?;
    let old = pic.0.surface.texture.as_raw();
    let next = gpu.upload_bgra(&[255; 8], 2, 1)?;
    assert_ne!(old, next.0.surface.texture.as_raw());
    let pixels = render(&gpu, &pic, 4, 4)?;
    assert_eq!(pixels[0], [0, 0, 0, 255]);
    assert_eq!(pixels[4], [255, 0, 0, 255]);
    assert_eq!(pixels[11], [0, 0, 255, 255]);
    assert_eq!(pixels[15], [0, 0, 0, 255]);
    pic.set_video_info(2, 0, 1, 4);
    let pixels = render(&gpu, &pic, 4, 4)?;
    assert_eq!(pixels[0], [0, 0, 0, 255]);
    assert_eq!(pixels[1], [255, 0, 0, 255]);
    assert_eq!(pixels[14], [0, 0, 255, 255]);
    assert_eq!(pixels[15], [0, 0, 0, 255]);

    drop(pic);
    let reused = gpu.upload_bgra(&[127; 8], 2, 1)?;
    assert_eq!(old, reused.0.surface.texture.as_raw());
    assert_eq!(render(&gpu, &next, 2, 1)?, [[255; 4]; 2]);
    Ok(())
}

#[test]
fn array_slice_copies_survive_decoder_reuse_and_hide_coded_padding() -> Result<()> {
    let gpu = Gpu::new()?;
    for format in [DXGI_FORMAT_NV12, DXGI_FORMAT_P010] {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 16,
            Height: 16,
            MipLevels: 1,
            ArraySize: 2,
            Format: format,
            SampleDesc: SAMPLE,
            ..Default::default()
        };
        let texture = create(|out| unsafe { gpu.device.CreateTexture2D(&desc, None, Some(out)) })?;
        assert!(gpu.copy_slice(&texture, 2, 16, 16).is_err());
        assert!(gpu.copy_slice(&texture, 0, 17, 16).is_err());

        // Slice 1 contains a 10x8 visible region surrounded by zero padding.
        let upload = |[y, u, v]: [u8; 3]| {
            let mut src = [0; 16 * 24];
            let (rows, _) = src.as_chunks_mut::<16>();
            for row in &mut rows[..8] {
                row[..10].fill(y);
            }
            for row in &mut rows[16..20] {
                row[..10].copy_from_slice(&[u, v].repeat(5));
            }
            let data = if format == DXGI_FORMAT_P010 {
                src.into_iter().flat_map(|v| [0, v]).collect::<Vec<_>>()
            } else {
                src.to_vec()
            };
            unsafe {
                gpu.context.UpdateSubresource(
                    &texture,
                    1,
                    None,
                    data.as_ptr().cast(),
                    data.len() as u32 / 24,
                    0,
                )
            };
        };

        upload([81, 90, 240]); // BT.601 limited-range red
        let red = gpu.copy_slice(&texture, 1, 10, 8)?;
        upload([182, 30, 12]); // BT.709 full-range green
        let mut green = gpu.copy_slice(&texture, 1, 10, 8)?;
        green.set_video_info(1, 2, 1, 1);
        for (pic, expected) in [(red, [0, 0, 255, 255]), (green, [0, 255, 0, 255])] {
            for pixel in render(&gpu, &pic, 40, 32)? {
                assert!(
                    pixel
                        .into_iter()
                        .zip(expected)
                        .all(|(a, b)| a.abs_diff(b) <= 3),
                    "{format:?}: got {pixel:?}, wanted {expected:?}"
                );
            }
        }
    }
    Ok(())
}
