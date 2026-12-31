use super::*;
use std::ptr;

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
    let mut hdr = display.upload_rgb10(&0x3fff_ffff_u32.to_le_bytes(), 1, 1)?;
    hdr.set_hdr_info(16, 9, 1000.);
    display.show(&hdr)?;
    let white = display.capture()?.pixels[0];
    assert!(white[0..3].iter().all(|&v| v >= 252));
    assert!(!display.native_hdr_active());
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

fn decoder_frame(display: &mut Presenter, deep: bool) -> Result<Picture, String> {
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
        eprintln!("CVPixelBufferCreate({format:#x})");
        let result = CVPixelBufferCreate(ptr::null(), 64, 32, format, attrs, &mut buffer);
        CFRelease(attrs);
        CFRelease(empty);
        assert_eq!(result, 0);
        assert!(!buffer.is_null());
        eprintln!("Writing IOSurface planes");
        assert!(!CVPixelBufferGetIOSurface(buffer).is_null());
        assert_eq!(CVPixelBufferLockBaseAddress(buffer, 0), 0);
        for (plane, h) in [(0, 32), (1, 16)] {
            let base = CVPixelBufferGetBaseAddressOfPlane(buffer, plane);
            let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
            assert!(stride >= if deep { 128 } else { 64 });
            assert!(!base.is_null());
            for row in 0..h {
                let line = base.add(row * stride);
                for column in 0..64 {
                    let value = if plane == 1 {
                        128
                    } else if column < 32 {
                        16
                    } else {
                        235
                    };
                    if deep {
                        line.cast::<u16>()
                            .add(column)
                            .write_unaligned((value as u16) << 8);
                    } else {
                        line.add(column).write(value);
                    }
                }
            }
        }
        assert_eq!(CVPixelBufferUnlockBaseAddress(buffer, 0), 0);
        eprintln!("Creating Metal views");
        let uploaded = display.upload_videotoolbox(buffer, 64, 32);
        // Exercise the renderer's retain before any command is encoded.
        CFRelease(buffer);
        uploaded
    }
}

#[test]
fn metal_retains_nv12_and_p010_until_completion() -> Result<(), String> {
    if !has_metal() {
        return Ok(());
    }
    let mut display = Presenter::offscreen(64, 32)?;
    for deep in [false, true] {
        let mut frame = decoder_frame(&mut display, deep)?;
        frame.set_video_info(1, 1, 1, 1);
        assert!(frame.bytes() >= 64 * 32 * 3 / if deep { 1 } else { 2 });
        assert!(frame.recyclable(), "An IOSurface should be shared in place");
        eprintln!("Submitting and reading back the retained surface");
        display.show_with(&frame, Delivery::Ordered { not_before: None })?;
        let pixels = display.capture()?.pixels;
        assert_eq!(pixels[0], [0, 0, 0, 255]);
        assert_eq!(pixels[63], [255, 255, 255, 255]);
        eprintln!("Releasing the last picture during submission");
        display.show(&frame)?;
        drop(frame);
    }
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
