use super::*;

#[test]
fn video_queue_limits_submissions_without_blocking_the_player() -> Result<()> {
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::SetEvent;

    let mut gpu = Gpu::new()?;
    gpu.upload_bgra(&[0, 0, 0, 255], 1, 1)?;
    assert!(gpu.video_batch.is_none());
    assert!(gpu.reserve_decode());
    let batch = gpu.video_batch.as_mut().unwrap();
    let Some((_, event)) = &batch.sync else {
        // The legacy context must continue to decode without a video event.
        assert!((0..40).all(|_| gpu.reserve_decode()));
        return Ok(());
    };
    let event = **event;
    let now = Instant::now();
    // Simulate a driver that hasn't signalled the first submission yet.
    batch.pending = Some(now);
    batch.queued = 0;
    for _ in 0..4 {
        assert!(batch.reserve(now));
    }
    assert!(!batch.reserve(now));
    assert!(!batch.reserve(now + Duration::from_millis(20)));
    // An unresponsive driver must not leave a held key stuck forever.
    assert!(batch.reserve(now + Duration::from_secs(1)));
    unsafe { SetEvent(event)? };
    assert!(batch.reserve(now + Duration::from_secs(1)));
    assert_eq!(batch.queued, 1);
    Ok(())
}

// These tests exercise the real shaders, without creating a visible window.
// Normal playback never maps a decoder surface.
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
    let format = if native_hdr { RGB10 } else { BGRA };
    let image = gpu.readback(&pic.0, width, height, format, |target| {
        gpu.draw(target, width, height, Some(&pic.0), native_hdr);
    })?;
    Ok(image.rows().flatten().copied().collect())
}

#[test]
fn bgra_respects_aspect_and_reuses_only_dropped_frames() -> Result<()> {
    let gpu = Gpu::new()?;
    assert!(gpu.upload_bgra(&[0; 3], 1, 1).is_err());
    assert!(gpu.upload_bgra(&[], u32::MAX, u32::MAX).is_err());

    let mut pic = gpu.upload_bgra(&[255, 0, 0, 255, 0, 0, 255, 255], 2, 1)?;
    assert_eq!(pic.display_aspect(), 2.0);
    let old = pic.0.surface.texture.as_raw();
    let next = gpu.upload_bgra(&[255; 8], 2, 1)?;
    assert_ne!(old, next.0.surface.texture.as_raw());
    let pixels = render(&gpu, &pic, 4, 4)?;
    assert_eq!(pixels[0], [0, 0, 0, 255]);
    assert_eq!(pixels[4], [255, 0, 0, 255]);
    assert_eq!(pixels[11], [0, 0, 255, 255]);
    assert_eq!(pixels[15], [0, 0, 0, 255]);
    pic.set_video_info(2, 0, 1, 4);
    assert_eq!(pic.display_aspect(), 0.5);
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
fn zoom_and_pan_sample_the_expected_rectangle_without_changing_export() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let pixels: Vec<_> = (0..64u8).map(|i| [i, i * 2, 255 - i, 255]).collect();
    let pic = gpu.upload_bgra(pixels.as_flattened(), 8, 8)?;
    for (x, y, left, top) in [(0.0, 0.0, 2, 2), (-1.0, 1.0, 0, 4), (1.0, -1.0, 4, 0)] {
        gpu.view = View::new(2.0, x, y);
        let display = render(&gpu, &pic, 4, 6)?;
        assert_eq!(display[..4], [[0, 0, 0, 255]; 4]);
        assert_eq!(display[20..], [[0, 0, 0, 255]; 4]);
        for (row, actual) in display[4..20].as_chunks::<4>().0.iter().enumerate() {
            let start = (row + top) * 8 + left;
            assert_eq!(actual, &pixels[start..start + 4]);
        }
    }
    gpu.view = View::new(100.0, 2.0, -2.0);
    assert_eq!(render(&gpu, &pic, 1, 1)?, [pixels[7]]);
    let original = gpu.capture(&pic.0)?;
    assert_eq!(original.size(), (8, 8));
    assert!(original.rows().flatten().eq(&pixels));
    assert_eq!(render(&gpu, &pic, 1, 1)?, [pixels[7]]);
    assert_eq!(View::new(0.0, 1.0, -1.0), View::FULL);
    Ok(())
}

#[test]
fn difference_is_absolute_rgb_across_two_surfaces_and_preserves_source_export() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let pixels = [12, 240, 83, 255];
    let a = gpu.upload_bgra(&pixels.repeat(18), 6, 3)?;
    let b = gpu.upload_bgra(&[130, 60, 83, 255].repeat(8), 4, 2)?;
    let mut reference = Reference::new(&gpu, b)?;
    reference.difference = Some(Difference::new(&gpu)?);
    gpu.reference = Some(reference);
    gpu.view = View::new(2., -0.4, 0.8);
    assert_eq!(render(&gpu, &a, 8, 4)?, vec![[118, 180, 0, 255]; 32]);
    let b = gpu.upload_bgra(&[11, 244, 62, 255], 1, 1)?;
    gpu.reference.as_mut().unwrap().picture = b;
    for (gain, expected) in [(4, [4, 16, 84, 255]), (16, [16, 64, 255, 255])] {
        gpu.reference
            .as_mut()
            .unwrap()
            .difference
            .as_mut()
            .unwrap()
            .gain = gain;
        assert_eq!(render(&gpu, &a, 8, 4)?, vec![expected; 32]);
    }
    assert!(gpu.capture(&a.0)?.rows().flatten().all(|p| p == &pixels));
    gpu.reference.as_mut().unwrap().picture = Picture(a.0.clone());
    assert_eq!(render(&gpu, &a, 8, 4)?, vec![[0, 0, 0, 255]; 32]);
    gpu.reference.as_mut().unwrap().split = None;
    assert_eq!(render(&gpu, &a, 8, 4)?, vec![pixels; 32]);
    Ok(())
}

#[test]
fn split_matches_unclipped_pixels_with_zoom_pan_and_letterboxing() -> Result<()> {
    let mut gpu = Gpu::new()?;
    gpu.view = View::new(2.5, 0.375, -0.625);
    let pixels: Vec<_> = (0..153u8).map(|i| [i, 240 - i, 90, 255]).collect();
    let other: Vec<_> = pixels.iter().map(|&[b, g, r, a]| [g, r, b, a]).collect();
    let current = gpu.upload_bgra(pixels.as_flattened(), 17, 9)?;
    let pinned = gpu.upload_bgra(other.as_flattened(), 17, 9)?;
    let left = render(&gpu, &pinned, 23, 19)?;
    let right = render(&gpu, &current, 23, 19)?;
    let hdr = render_to(&gpu, &current, 23, 19, true)?;
    gpu.reference = Some(Reference::new(&gpu, pinned)?);
    for (split, column) in [(0.5, 12), (0.25, 6), (0.001, 1), (0.999, 22)] {
        gpu.reference.as_mut().unwrap().split = Some(split);
        let display = render(&gpu, &current, 23, 19)?;
        for (i, &pixel) in display.iter().enumerate() {
            let (x, y) = (i % 23, i / 23);
            let expected = if x < column {
                left[i]
            } else if x == column && (3..15).contains(&y) {
                [85, 171, 255, 255]
            } else {
                right[i]
            };
            assert_eq!(pixel, expected, "pixel {x},{y} at {split}");
        }
        assert!(gpu.capture(&current.0)?.rows().flatten().eq(&pixels));
        assert_eq!(render_to(&gpu, &current, 23, 19, true)?, hdr);
    }
    for (split, expected) in [(Some(0.0), &right), (Some(1.0), &left), (None, &right)] {
        gpu.reference.as_mut().unwrap().split = split;
        assert_eq!(&render(&gpu, &current, 23, 19)?, expected);
    }
    let tiny = render(&gpu, &current, 1, 1)?;
    gpu.reference.as_mut().unwrap().split = Some(0.25);
    assert_eq!(render(&gpu, &current, 1, 1)?, tiny);
    Ok(())
}

#[test]
fn comparison_uses_each_frames_color_conversion_and_stays_behind_preview() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let mut pinned = p010(&gpu, [509, 512, 512])?;
    pinned.set_hdr_info(16, 9, 1000.0);
    let bgra = [7, 23, 61, 255];
    let current = gpu.upload_bgra(&bgra, 1, 1)?;
    gpu.reference = Some(Reference::new(&gpu, pinned)?);
    for (map, level) in [(true, 217), (false, 130)] {
        gpu.tone_mapping = map;
        let display = render(&gpu, &current, 160, 90)?;
        assert_eq!(display[34], [0, 0, 0, 255]);
        assert!(display[35][0].abs_diff(level) <= 1);
        assert_eq!(display[80], [85, 171, 255, 255]);
        assert_eq!(display[81], bgra);
        assert_eq!(display[125], [0, 0, 0, 255]);
    }
    let thumbnail = [12, 250, 34, 255];
    gpu.set_preview(&thumbnail, 1, 1, 0.5)?;
    let display = render(&gpu, &current, 160, 90)?;
    assert_eq!(display[80], [85, 171, 255, 255]);
    assert_eq!(display[45 * 160 + 80], thumbnail);
    Ok(())
}

#[test]
fn subtitles_preserve_alpha_placement_and_clean_frame_exports() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let blue = [200, 0, 0, 255];
    let pic = gpu.upload_bgra(&blue.repeat(8), 4, 2)?;
    assert!(gpu.set_subtitle(&[], (2, 1), (1, 0), (4, 2)).is_err());
    let pixels = [0, 0, 128, 128, 0, 255, 0, 255];
    assert!(gpu.set_subtitle(&pixels, (2, 1), (3, 0), (4, 2)).is_err());
    assert!(gpu.subtitle.is_none());
    gpu.set_subtitle(&pixels, (2, 1), (1, 0), (4, 2))?;
    let image = render(&gpu, &pic, 4, 4)?;
    assert_eq!(image[0..4], [[0, 0, 0, 255]; 4]);
    assert_eq!(
        image[4..8],
        [blue, [100, 0, 128, 255], [0, 255, 0, 255], blue]
    );
    assert_eq!(image[8..12], [blue; 4]);
    assert!(gpu.capture(&pic.0)?.rows().flatten().all(|&p| p == blue));
    gpu.view = View::new(2.0, 1.0, -1.0);
    assert_eq!(render(&gpu, &pic, 2, 1)?, [[0, 255, 0, 255], blue]);
    gpu.view = View::new(2.0, 1.0, 1.0);
    assert_eq!(render(&gpu, &pic, 2, 1)?, [blue; 2]);
    assert!(gpu.clear_subtitle());
    assert!(!gpu.clear_subtitle());
    gpu.view = View::FULL;
    assert_eq!(render(&gpu, &pic, 4, 2)?, [blue; 8]);
    Ok(())
}

#[test]
fn hdr_subtitle_white_uses_reference_luminance() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let pic = gpu.upload_bgra(&[0, 0, 0, 255], 1, 1)?;
    gpu.set_subtitle(&[255; 4], (1, 1), (0, 0), (1, 1))?;
    let pq = u32::from_le_bytes(render_to(&gpu, &pic, 1, 1, true)?[0]);
    for shift in [0, 10, 20] {
        assert!(((pq >> shift) & 1023).abs_diff((pq_code(203.) * 1023.).round() as u32) <= 1);
    }
    assert_eq!(render(&gpu, &pic, 1, 1)?, [[255; 4]]);
    Ok(())
}

#[test]
fn preview_is_bounded_and_visible_only_on_the_sdr_display() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let base = [20, 40, 60, 255];
    let amber = [85, 171, 255, 255];
    let black = [0, 0, 0, 255];
    let pic = gpu.upload_bgra(&base.repeat(16 * 9), 16, 9)?;
    gpu.view = View::new(4.0, 1.0, -1.0);
    let hdr = render_to(&gpu, &pic, 160, 90, true)?;
    let tiny = render(&gpu, &pic, 22, 22)?;
    for (x, left, fill) in [
        (-1.0, 8, [128, 70, 10, 255]),
        (0.5, 205, [0, 255, 0, 255]),
        (2.0, 402, [10, 20, 220, 255]),
    ] {
        gpu.set_preview(&fill.repeat(16 * 9), 16, 9, x)?;
        let display = render(&gpu, &pic, 640, 360)?;
        let at = |x: usize, y: usize| display[y * 640 + x];
        assert_eq!(at(left - 1, 220), base);
        assert_eq!(at(left, 220), amber);
        assert_eq!(at(left + 1, 221), black);
        assert_eq!(at(left + 2, 222), black);
        assert_eq!(at(left + 3, 223), fill);
        assert_eq!(at(left + 226, 348), fill);
        assert_eq!(at(left + 229, 351), amber);
        assert_eq!(at(left + 230, 352), base);
    }
    assert_eq!(render_to(&gpu, &pic, 160, 90, true)?, hdr);
    assert_eq!(render(&gpu, &pic, 22, 22)?, tiny);
    assert!(gpu.capture(&pic.0)?.rows().flatten().all(|&p| p == base));
    let portrait = [255, 127, 0, 255];
    gpu.set_preview(&portrait.repeat(9 * 16), 9, 16, 0.5)?;
    let small = render(&gpu, &pic, 32, 40)?;
    assert_eq!(small[8 * 32 + 8], amber);
    assert_eq!(small[11 * 32 + 11], portrait);
    assert_eq!(small[31 * 32 + 23], amber);
    assert!(gpu.clear_preview());
    assert!(render(&gpu, &pic, 160, 90)?.iter().all(|&p| p == base));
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
            assert_eq!(pic.display_aspect(), 1.25);
            let saved = gpu.capture(&pic.0)?;
            assert_eq!(saved.size(), (10, 8));
            let display = render(&gpu, &pic, 40, 32)?;
            for &pixel in display.iter().chain(saved.rows().flatten()) {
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
        let capture = gpu.capture(&pic.0)?;
        for pixel in capture.rows().flatten() {
            assert!(pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1));
        }
        drop(capture);
        assert!(!gpu.tone_mapping);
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
