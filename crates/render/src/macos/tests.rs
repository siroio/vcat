use super::*;
use std::ptr;
use std::sync::mpsc;

fn has_metal() -> bool {
    let available = Presenter::metal_available();
    if !available {
        assert!(
            std::env::var("VCAT_REQUIRE_METAL").as_deref() != Ok("1"),
            "VCAT_REQUIRE_METAL=1 but no Metal adapter was found"
        );
        eprintln!("No Metal device. Skipping offscreen GPU checks.");
    }
    available
}

#[test]
fn metal_color_comparison_overlays_and_clean_capture() -> Result<(), String> {
    if !has_metal() {
        return Ok(());
    }
    let mut display = Presenter::offscreen(64, 32)?;
    assert!(display.upload_bgra(&[0; 3], 1, 1).is_err());
    assert!(display.upload_bgra(&[], 0, 1).is_err());
    assert!(display.set_view(1., f32::NAN, 0.).is_err());
    assert!(
        display
            .set_subtitle(&[0; 4], (1, 1), (1, 1), (1, 1))
            .is_err()
    );
    let red = [0, 0, 255, 255];
    let blue = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let mut base = display.upload_bgra(&red.repeat(64 * 32), 64, 32)?;
    base.set_video_info(1, 1, 2, 2);
    let other = display.upload_bgra(&blue.repeat(32 * 16), 32, 16)?;
    display.show_with(&base, Delivery::Ordered { not_before: None })?;
    assert_eq!(display.present_count()?, 1);
    assert_eq!(display.pin_picture(&other)?, other.bytes());
    let read = |display: &Presenter| {
        let (scene, images) = display.scene(&base.0, (64, 32));
        display.readback(&scene, images, (64, 32), (1, 1))
    };
    let split = read(&display)?;
    assert_eq!(split.pixels[0], blue);
    assert_eq!(split.pixels[32], [85, 171, 255, 255]);
    assert_eq!(split.pixels[33], red);
    display.comparison_mode(Some(0.5), Some(1))?;
    assert!(
        read(&display)?
            .pixels
            .iter()
            .all(|pixel| *pixel == [255, 0, 255, 255])
    );
    display.clear_reference()?;
    display.set_view(2., 1., -1.)?;
    display.set_subtitle(&green, (1, 1), (1, 0), (2, 2))?;
    assert!(read(&display)?.pixels.iter().all(|pixel| *pixel == green));
    display.set_preview(&blue, 1, 1, 0.5)?;
    assert_eq!(read(&display)?.pixels[16 * 64 + 32], blue);
    let saved = display.capture()?;
    assert_eq!(saved.size(), (64, 32));
    assert!(saved.pixels.iter().all(|p| *p == red));
    Ok(())
}

#[test]
fn metal_pq_and_hlg_capture_to_srgb() -> Result<(), String> {
    if !has_metal() {
        return Ok(());
    }
    let mut display = Presenter::offscreen(5, 1)?;
    display.set_native_hdr(true)?;
    display.set_tone_mapping(false)?;
    let ramp = [0_u32, 256, 512, 768, 1023].map(|v| (v | (v << 10) | (v << 20)).to_le_bytes());
    let mut frame = display.upload_rgb10(ramp.as_flattened(), 5, 1)?;
    // Grayscale reference values from ST 2084 and BT.2100 followed by
    // BT.2390 (1000 to 100 nits). Capture always maps to SDR.
    for (transfer, expected) in [(16, [0, 64, 214, 255, 255]), (18, [0, 87, 182, 241, 255])] {
        frame.set_hdr_info(transfer, 9, 1000.);
        display.show(&frame)?;
        assert!(!display.native_hdr_active());
        let pixels = display.capture()?.pixels;
        for (pixel, gray) in pixels.iter().zip(expected) {
            assert_eq!(pixel[3], 255);
            assert!(
                pixel[..3].iter().all(|v| v.abs_diff(gray) <= 3),
                "transfer {transfer} expected {gray}, got {pixel:?}"
            );
        }
    }
    Ok(())
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        len: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    fn CFRelease(object: *const c_void);
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        string: *const std::ffi::c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        bytes: *const c_void,
        len: usize,
        release: unsafe extern "C" fn(*mut c_void, *const c_void, usize),
    ) -> *const c_void;
    fn CVBufferSetAttachment(
        buffer: *mut c_void,
        key: *const c_void,
        value: *const c_void,
        mode: u32,
    );
    static kCFBooleanTrue: *const c_void;
    // These are callback tables exported by value. Only their addresses
    // are passed through to CoreFoundation.
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCVPixelBufferMetalCompatibilityKey: *const c_void;
    static kCVPixelBufferIOSurfacePropertiesKey: *const c_void;
    fn CVPixelBufferCreateWithBytes(
        allocator: *const c_void,
        width: usize,
        height: usize,
        format: u32,
        base: *mut c_void,
        bytes_per_row: usize,
        release: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
        user: *mut c_void,
        attrs: *const c_void,
        buffer: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferCreate(
        allocator: *const c_void,
        width: usize,
        height: usize,
        format: u32,
        attrs: *const c_void,
        buffer: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferGetIOSurface(buffer: *mut c_void) -> *mut c_void;
    fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: usize) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: usize) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: *mut c_void, index: usize) -> *mut u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: *mut c_void, index: usize) -> usize;
}

fn test_surface(width: usize, height: usize, deep: bool) -> *mut c_void {
    assert!(width.is_multiple_of(2) && height.is_multiple_of(2));
    // SAFETY: front half black, back half white, neutral interleaved chroma.
    // These buffers have the same IOSurface backing used by VideoToolbox.
    unsafe {
        let key_callbacks = &raw const kCFTypeDictionaryKeyCallBacks;
        let value_callbacks = &raw const kCFTypeDictionaryValueCallBacks;
        let empty = CFDictionaryCreate(
            ptr::null(),
            ptr::null(),
            ptr::null(),
            0,
            key_callbacks,
            value_callbacks,
        );
        assert!(!empty.is_null());
        let keys = [
            kCVPixelBufferIOSurfacePropertiesKey,
            kCVPixelBufferMetalCompatibilityKey,
        ];
        let values = [empty, kCFBooleanTrue];
        // CoreVideo may retain the attributes and consult them when it
        // creates the Metal view. Keep the nested IOSurface dictionary
        // alive for the entire lifetime of the attributes.
        let attrs = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            2,
            key_callbacks,
            value_callbacks,
        );
        assert!(!attrs.is_null());
        let mut buffer = ptr::null_mut();
        let format = u32::from_be_bytes(if deep { *b"x420" } else { *b"420v" });
        let result = CVPixelBufferCreate(ptr::null(), width, height, format, attrs, &mut buffer);
        CFRelease(attrs);
        CFRelease(empty);
        assert_eq!(result, 0);
        assert!(!buffer.is_null());
        assert!(!CVPixelBufferGetIOSurface(buffer).is_null());
        assert_eq!(CVPixelBufferLockBaseAddress(buffer, 0), 0);
        let row_bytes = width * if deep { 2 } else { 1 };
        for (plane, h) in [(0, height), (1, height / 2)] {
            let base = CVPixelBufferGetBaseAddressOfPlane(buffer, plane);
            let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
            assert!(stride >= row_bytes);
            assert!(!base.is_null());
            for column in 0..width {
                let value = if plane == 1 {
                    128
                } else if column < width / 2 {
                    16
                } else {
                    235
                };
                if deep {
                    base.cast::<u16>()
                        .add(column)
                        .write_unaligned((value as u16) << 8);
                } else {
                    base.add(column).write(value);
                }
            }
            for row in 1..h {
                ptr::copy_nonoverlapping(base, base.add(row * stride), row_bytes);
            }
        }
        assert_eq!(CVPixelBufferUnlockBaseAddress(buffer, 0), 0);
        buffer
    }
}

#[test]
fn metal_retains_nv12_and_p010_until_completion() -> Result<(), String> {
    if !has_metal() {
        return Ok(());
    }
    let mut display = Presenter::offscreen(64, 32)?;
    for deep in [false, true] {
        let buffer = test_surface(64, 32, deep);
        // SAFETY: Release the decoder's reference before encoding any draws.
        let mut frame = unsafe {
            let uploaded = display.upload_videotoolbox(buffer, 64, 32);
            CFRelease(buffer);
            uploaded?
        };
        frame.set_video_info(1, 1, 1, 1);
        assert!(frame.bytes() >= 64 * 32 * 3 / if deep { 1 } else { 2 });
        assert!(frame.recyclable(), "An IOSurface should be shared in place");
        display.show_with(&frame, Delivery::Ordered { not_before: None })?;
        let count = display.present_count()?;
        // Simulate a visible EDR screen becoming hidden or disconnected
        // before the next poll. An SDR step must stay a single submission.
        display.display_flags = native::VISIBLE | native::EDR;
        display.pump()?;
        assert_eq!(display.present_count()?, count);
        let pixels = display.capture()?.pixels;
        assert_eq!(pixels[0], [0, 0, 0, 255]);
        assert_eq!(pixels[63], [255, 255, 255, 255]);
        display.show(&frame)?;
        drop(frame);
    }
    Ok(())
}

// The allocation counter belongs to the Metal device, not the presenter.
// Run in a separate process after Core Video has allocated the source pool.
#[test]
#[ignore = "requires an isolated Metal device allocation counter"]
fn staging_uhd_history_does_not_allocate_metal_plane_views() -> Result<(), String> {
    let mut display = Presenter::offscreen(640, 360)?;
    let usage = |display: &Presenter| {
        display
            .memory_budget()
            .expect("Metal memory budget")
            .usage_bytes
    };
    let sources: Vec<_> = (0..10).map(|_| test_surface(3840, 2160, false)).collect();
    let before = usage(&display);
    let mut history = Vec::new();
    for source in sources {
        // SAFETY: Each +1 test buffer remains live through the import. The
        // renderer must hold its own reference while the picture is staged.
        let frame = unsafe {
            let frame = display.upload_videotoolbox(source, 3840, 2160);
            CFRelease(source);
            frame?
        };
        assert!(frame.recyclable());
        history.push(frame);
    }
    let staged = usage(&display);
    let total = history.iter().map(Picture::bytes).sum::<usize>();
    assert!(total <= 128 * 1024 * 1024);
    assert!(
        staged.saturating_sub(before) < history[0].bytes() as u64,
        "staging ten existing IOSurfaces allocated another frame: {before} -> {staged}"
    );
    display.show_with(&history[4], Delivery::Ordered { not_before: None })?;
    let drawn = usage(&display);
    let pixels = display.capture()?.pixels;
    assert_eq!(pixels[0], [0, 0, 0, 255]);
    assert_eq!(pixels[3839], [255, 255, 255, 255]);
    eprintln!("UHD history bytes={total} Metal before={before} staged={staged} after draw={drawn}");
    Ok(())
}

#[test]
fn metal_releases_uhd_surfaces_after_clearing_history() -> Result<(), String> {
    if !has_metal() {
        return Ok(());
    }
    // A non-propagating attachment lets us observe the real CVPixelBuffer
    // lifetime, independent of Metal allocator and IOSurface pool caching.
    unsafe extern "C" fn released(info: *mut c_void, _: *const c_void, _: usize) {
        // SAFETY: The provider calls its release callback once per boxed sender.
        let tx = unsafe { Box::from_raw(info.cast::<mpsc::Sender<()>>()) };
        let _ = tx.send(());
    }
    let mut display = Presenter::offscreen(640, 360)?;
    // Keep the first image pinned across submissions. Later pictures
    // can leave history on the next iteration.
    let mut releases = Vec::new();
    for deep in [false, true, true, true] {
        let (tx, rx) = mpsc::channel::<()>();
        let buffer = test_surface(3840, 2160, deep);
        // SAFETY: The provider has a static data byte and owns its sender.
        // The buffer retains the attachment until its last reference drops.
        let frame = unsafe {
            let key = CFStringCreateWithCString(ptr::null(), c"vcat.test".as_ptr(), 0x08000100);
            let marker = CGDataProviderCreateWithData(
                Box::into_raw(Box::new(tx)).cast(),
                c"x".as_ptr().cast(),
                1,
                released,
            );
            assert!(!key.is_null() && !marker.is_null());
            CVBufferSetAttachment(buffer, key, marker, 0);
            CFRelease(key);
            CFRelease(marker);
            let image = display.upload_videotoolbox(buffer, 3840, 2160);
            CFRelease(buffer);
            image?
        };
        assert!(frame.recyclable());
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        releases.push(rx);
        display.show_with(&frame, Delivery::Ordered { not_before: None })?;
        if !deep {
            display.pin_reference()?;
        }
    }
    // The last two pictures can leave history during the comparison draw.
    assert_eq!(releases[0].try_recv(), Err(mpsc::TryRecvError::Empty));
    display.clear_reference()?;
    for rx in releases {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("The presenter retained a 4K decoder surface after GPU completion");
    }
    display.pump()?;
    Ok(())
}

#[test]
fn metal_padded_fallback_survives_hide_and_checks_presenter_ownership() -> Result<(), String> {
    if !has_metal() {
        return Ok(());
    }
    let mut display = Presenter::offscreen(3, 2)?;
    let mut storage = [[0_u8; 4]; 32];
    let top = [20, 40, 80, 255];
    let bottom = [80, 40, 20, 255];
    storage[0..3].fill(top);
    storage[16..19].fill(bottom);
    let mut buffer = ptr::null_mut();
    // SAFETY: The software-backed image borrows two padded rows. Their memory
    // outlives both the pixel buffer and the complete upload.
    let frame = unsafe {
        assert_eq!(
            CVPixelBufferCreateWithBytes(
                ptr::null(),
                3,
                2,
                u32::from_be_bytes(*b"BGRA"),
                storage.as_mut_ptr().cast(),
                64,
                None,
                ptr::null_mut(),
                ptr::null(),
                &mut buffer
            ),
            0
        );
        assert!(CVPixelBufferGetIOSurface(buffer).is_null());
        assert!(display.upload_videotoolbox(buffer, 4, 2).is_err());
        let picture = display.upload_videotoolbox(buffer, 3, 2);
        CFRelease(buffer);
        picture?
    };
    assert!(!frame.recyclable());
    storage.fill([255; 4]);
    display.resize(0, 0, 0, 0)?;
    display.show(&frame)?;
    assert_eq!(display.present_count()?, 0);
    assert!(!display.present_pending());
    display.resize(0, 0, 3, 2)?;
    assert_eq!(display.present_count()?, 1);
    assert_eq!(
        display.capture()?.pixels,
        [top, top, top, bottom, bottom, bottom]
    );
    assert!(display.resize(0, 0, 16385, 2).is_err());
    let mut replacement = Presenter::offscreen(3, 2)?;
    assert!(replacement.show(&frame).is_err());
    let old = Rc::downgrade(&frame.0);
    display.pin_reference()?;
    drop(frame);
    assert_eq!(old.strong_count(), 1);
    display.clear_reference()?;
    assert_eq!(old.strong_count(), 0);
    drop(display);
    let next = replacement.upload_bgra(&top.repeat(6), 3, 2)?;
    replacement.show(&next)?;
    assert_eq!(replacement.present_count()?, 1);
    Ok(())
}
