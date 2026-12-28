use super::*;

// These tests exercise the real shaders, without creating a visible window.
// Readback is confined to tests. Normal playback never maps a decoder surface.
fn render(gpu: &Gpu, pic: &Picture, width: u32, height: u32) -> Result<Vec<[u8; 4]>> {
    render_to(gpu, pic, width, height, false)
}

fn render_to(
    gpu: &Gpu,
    pic: &Picture,
    width: u32,
    height: u32,
    native_hdr: bool,
) -> Result<Vec<[u8; 4]>> {
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: if native_hdr { RGB10 } else { BGRA },
        SampleDesc: SAMPLE,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let output = create(|out| unsafe { gpu.device.CreateTexture2D(&desc, None, Some(out)) })?;
    gpu.draw(
        &gpu.target(&output)?,
        width,
        height,
        Some(&pic.0),
        native_hdr,
    );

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

fn p010(gpu: &Gpu, [y, cb, cr]: [u16; 3]) -> Result<Picture> {
    let mut planes = [y << 6; 16 * 24];
    for pair in planes[16 * 16..].as_chunks_mut::<2>().0 {
        *pair = [cb << 6, cr << 6];
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 16,
        Height: 16,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_P010,
        SampleDesc: SAMPLE,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: planes.as_ptr().cast(),
        SysMemPitch: 32,
        ..Default::default()
    };
    let source =
        create(|out| unsafe { gpu.device.CreateTexture2D(&desc, Some(&data), Some(out)) })?;
    let mut picture = gpu.copy_slice(&source, 0, 16, 16)?;
    picture.set_video_info(9, 1, 1, 1);
    Ok(picture)
}

fn assert_pixel(gpu: &Gpu, pic: &Picture, expected: [u8; 4]) -> Result<()> {
    let pixel = render(gpu, pic, 1, 1)?[0];
    assert!(
        pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
        "got BGRA {pixel:?}, wanted {expected:?}"
    );
    Ok(())
}

#[test]
fn pq_and_hlg_neutral_ramps_and_hdr_peak_metadata() -> Result<()> {
    let gpu = Gpu::new()?;
    // Independent double-precision reference vectors using BT.2100 EOTFs,
    // BT.2390's full Hermite polynomial and the sRGB transfer function.
    // Columns: 10-bit limited Y, PQ 1000, PQ 4000, HLG, unmodified SDR.
    for (y, pq, pq4000, hlg, sdr) in [
        (64, 0, 0, 0, 0),
        (128, 5, 5, 16, 19),
        (256, 51, 51, 75, 56),
        (410, 150, 142, 146, 101),
        (509, 217, 196, 184, 130),
        (573, 241, 222, 204, 148),
        (640, 253, 240, 224, 168),
        (721, 255, 251, 241, 191),
        (855, 255, 255, 254, 230),
        (940, 255, 255, 255, 255),
    ] {
        let mut pic = p010(&gpu, [y, 512, 512])?;
        for (trc, peak, level) in [
            (16, 0.0, pq),
            (16, 4000.0, pq4000),
            (18, 4000.0, hlg),
            (1, 1000.0, sdr),
        ] {
            pic.set_hdr_info(trc, 9, peak);
            assert_pixel(&gpu, &pic, [level, level, level, 255])?;
        }
    }
    Ok(())
}

#[test]
fn hdr_color_conversion_and_bypass_apply_to_cached_picture() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let mut pic = p010(&gpu, [440, 490, 530])?;
    for (trc, primaries, expected) in [
        (16, 9, [133, 163, 219, 255]),
        (16, 2, [133, 163, 219, 255]), // missing primaries, BT.2020 matrix
        (16, 1, [138, 168, 200, 255]),
        (16, 12, [134, 166, 206, 255]),
        (18, 9, [141, 155, 177, 255]),
    ] {
        pic.set_hdr_info(trc, primaries, 1000.0);
        assert_pixel(&gpu, &pic, expected)?;
        gpu.tone_mapping = false;
        assert_pixel(&gpu, &pic, [98, 108, 117, 255])?;
        gpu.tone_mapping = true;
    }
    Ok(())
}

#[test]
fn cpu_rgb10_and_gpu_p010_match_after_gamut_compression() -> Result<()> {
    let gpu = Gpu::new()?;
    // Same test color as the decoder's FFV1 fixture with unused X bits set.
    let rgb10 = (637_u32 | (376 << 10) | (285 << 20) | (3 << 30)).to_le_bytes();
    let mut cpu = gpu.upload_rgb10(&rgb10, 1, 1)?;
    let mut hw = p010(&gpu, [440, 440, 630])?;
    for (trc, expected) in [(16, [204, 202, 255, 255]), (18, [119, 133, 255, 255])] {
        for pic in [&mut cpu, &mut hw] {
            pic.set_hdr_info(trc, 9, 1000.0);
            assert_pixel(&gpu, pic, expected)?;
        }
    }
    // A decoder incapable of RGB10 can still supply coarse HDR samples.
    let mut bgra = gpu.upload_bgra(&[109, 121, 128, 0], 1, 1)?;
    bgra.set_hdr_info(16, 9, f32::NAN);
    assert_pixel(&gpu, &bgra, [153, 195, 242, 255])?;
    Ok(())
}

#[test]
fn native_hdr10_preserves_pq_in_rgb10_and_rejects_other_transfers() -> Result<()> {
    let gpu = Gpu::new()?;
    // Full-range ten-bit RGB reference values for limited BT.2020 NCL P010.
    for (yuv, expected) in [
        ([64, 512, 512], [0, 0, 0]),
        ([509, 512, 512], [520, 520, 520]),
        ([723, 512, 512], [770, 770, 770]),
        ([440, 490, 530], [469, 431, 392]),
        ([440, 440, 630], [638, 376, 284]),
        ([940, 512, 512], [1023, 1023, 1023]),
    ] {
        let mut pic = p010(&gpu, yuv)?;
        pic.set_hdr_info(16, 9, 1000.0);
        assert!(pic.0.is_hdr10());
        let texel = u32::from_le_bytes(render_to(&gpu, &pic, 1, 1, true)?[0]);
        let rgb = [texel & 1023, (texel >> 10) & 1023, (texel >> 20) & 1023];
        assert_eq!(rgb, expected);
    }
    let rgb10 = (637_u32 | (376 << 10) | (285 << 20)).to_le_bytes();
    let mut pic = gpu.upload_rgb10(&rgb10, 1, 1)?;
    pic.set_hdr_info(16, 9, 1000.0);
    assert!(pic.0.is_hdr10());
    let texel = render_to(&gpu, &pic, 1, 1, true)?[0];
    assert_eq!(
        u32::from_le_bytes(texel) & 0x3fffffff,
        u32::from_le_bytes(rgb10)
    );
    for (trc, primaries) in [(1, 9), (18, 9), (16, 12), (16, 1), (16, 2)] {
        pic.set_hdr_info(trc, primaries, 1000.0);
        assert!(!pic.0.is_hdr10());
    }
    let mut bgra = gpu.upload_bgra(&[127; 4], 1, 1)?;
    bgra.set_hdr_info(16, 9, 1000.0);
    assert!(!bgra.0.is_hdr10());
    Ok(())
}
