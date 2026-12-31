use std::{thread, time::Duration};

use super::*;
use windows::{Win32::UI::WindowsAndMessaging::*, core::w};

#[test]
fn memory_budget_preserves_overcommit_and_rejects_missing_limits() {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO {
        Budget: 8 * 1024 * 1024 * 1024,
        CurrentUsage: 9 * 1024 * 1024 * 1024,
        ..Default::default()
    };
    assert_eq!(
        MemoryBudget::from_dxgi(info),
        Some(MemoryBudget {
            budget_bytes: info.Budget,
            usage_bytes: info.CurrentUsage,
        })
    );
    info.Budget = 0;
    assert_eq!(MemoryBudget::from_dxgi(info), None);
}

fn hidden_parent() -> Result<VideoWindow, String> {
    Ok(VideoWindow::from_owned(unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            640,
            480,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| e.to_string())?
    }))
}

#[test]
fn ordered_presentation_observes_display_power_changes() -> Result<(), String> {
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        System::SystemServices::GUID_SESSION_DISPLAY_STATUS,
    };

    let parent = hidden_parent()?;
    let window = VideoWindow::new(parent.hwnd).map_err(|e| e.to_string())?;
    let _ = window.display_on();
    window.pump();
    // Send the WM_POWERBROADCAST payload only to our private test child.
    // This does not change system power settings or turn a monitor on.
    #[repr(C)]
    struct Setting {
        id: windows::core::GUID,
        length: u32,
        value: u32,
    }
    let notify = |id, length, value| {
        let setting = Setting { id, length, value };
        unsafe {
            SendMessageW(
                window.hwnd,
                WM_POWERBROADCAST,
                Some(WPARAM(PBT_POWERSETTINGCHANGE as usize)),
                Some(LPARAM(&setting as *const Setting as isize)),
            );
        }
    };
    notify(GUID_SESSION_DISPLAY_STATUS, 4, 0);
    assert!(!window.display_on());
    notify(windows::core::GUID::zeroed(), 4, 1);
    notify(GUID_SESSION_DISPLAY_STATUS, 0, 1);
    assert!(!window.display_on());
    notify(GUID_SESSION_DISPLAY_STATUS, 4, 2);
    assert!(window.display_on());
    notify(GUID_SESSION_DISPLAY_STATUS, 4, 0);
    notify(GUID_SESSION_DISPLAY_STATUS, 4, 1);
    assert!(window.display_on());
    Ok(())
}

fn finish_pending(p: &mut Presenter) -> Result<(), String> {
    let start = std::time::Instant::now();
    while p.present_pending() {
        if start.elapsed() > Duration::from_secs(3) {
            return Err("back buffer was never submitted".into());
        }
        thread::sleep(Duration::from_millis(1));
        p.pump()?;
    }
    Ok(())
}

#[test]
fn consecutive_inspection_frames_each_advance_the_dxgi_flip_count() -> Result<(), String> {
    let parent = hidden_parent()?;
    let mut p = unsafe { Presenter::new(parent.hwnd.0 as isize)? };
    p.resize(0, 0, 1120, 630)?;
    finish_pending(&mut p)?;
    let a = p.upload_bgra(&[0, 10, 20, 255], 1, 1)?;
    let b = p.upload_bgra(&[120, 130, 140, 255], 1, 1)?;
    p.show(&b)?;
    finish_pending(&mut p)?;
    assert!(
        p.gpu.inspection.is_none(),
        "no inspection query on initial playback"
    );
    let before = p.present_count()?;
    for step in 1..=48 {
        let picture = if step % 2 == 1 { &a } else { &b };
        let not_before = (step == 2).then(|| Instant::now() + Duration::from_millis(4));
        p.show_with(picture, Delivery::Ordered { not_before })?;
        assert!(not_before.is_none_or(|at| Instant::now() >= at));
        assert_eq!(
            p.present_count()?,
            before + step,
            "flip {step} not accepted"
        );
    }
    p.pump()?;
    assert_eq!(p.present_count()?, before + 48);
    assert!(p.gpu.inspection.is_some());
    Ok(())
}

#[test]
fn final_paused_frame_reaches_dxgi_after_a_burst() -> Result<(), String> {
    let parent = hidden_parent()?;
    let mut p = unsafe { Presenter::new(parent.hwnd.0 as isize)? };
    p.resize(0, 0, 640, 360)?;
    finish_pending(&mut p)?;
    let count = |p: &Presenter| unsafe { p.swap.GetLastPresentCount() }.unwrap();
    let before = count(&p);
    let first = p.upload_bgra(&[0; 4], 1, 1)?;
    let last = p.upload_bgra(&[255; 4], 1, 1)?;
    let mut accepted = 0;
    for _ in 0..48 {
        p.show(&first)?;
        accepted += u32::from(!p.present_pending());
    }
    p.show(&last)?;
    finish_pending(&mut p)?;
    assert_eq!(count(&p), before + accepted + 1);
    assert!(Rc::ptr_eq(&p.last.upgrade().unwrap(), &last.0));
    p.pump()?;
    assert_eq!(count(&p), before + accepted + 1);
    // Hiding a busy child invalidates the old back buffer.
    p.show(&first)?;
    p.resize(0, 0, 0, 0)?;
    assert!(!p.present_pending());
    p.resize(0, 0, 240, 100)?;
    finish_pending(&mut p)?;
    Ok(())
}

#[test]
fn pin_retains_exactly_one_cached_picture_until_replaced_or_cleared() -> Result<(), String> {
    let parent = hidden_parent()?;
    let mut p = unsafe { Presenter::new(parent.hwnd.0 as isize)? };
    assert!(p.pin_reference().is_err());
    assert!(p.set_comparison(Some(0.5)).is_err());
    p.set_comparison(None)?;
    finish_pending(&mut p)?;
    p.clear_reference()?;
    finish_pending(&mut p)?;
    p.resize(0, 0, 320, 180)?;
    finish_pending(&mut p)?;
    let first = p.upload_bgra(&[20; 4], 1, 1)?;
    let weak = Rc::downgrade(&first.0);
    p.show(&first)?;
    finish_pending(&mut p)?;
    let count = |p: &Presenter| unsafe { p.swap.GetLastPresentCount() }.unwrap();
    let before = count(&p);
    assert_eq!(p.pin_reference()?, first.bytes());
    finish_pending(&mut p)?;
    assert_eq!(count(&p), before + 1);
    assert_eq!(weak.strong_count(), 2);
    assert_eq!(p.gpu.reference.as_ref().unwrap().split, Some(0.5));
    let second = p.upload_bgra(&[40; 8], 2, 1)?;
    p.show(&second)?;
    finish_pending(&mut p)?;
    drop(first);
    p.set_comparison(None)?;
    finish_pending(&mut p)?;
    assert_eq!(weak.strong_count(), 1);
    assert_eq!(count(&p), before + 3);
    p.set_comparison(Some(0.75))?;
    finish_pending(&mut p)?;
    p.set_comparison(Some(0.75))?;
    finish_pending(&mut p)?;
    for invalid in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        assert!(p.set_comparison(Some(invalid)).is_err());
    }
    assert_eq!(count(&p), before + 4);
    assert_eq!(p.gpu.reference.as_ref().unwrap().split, Some(0.75));
    assert_eq!(p.pin_reference()?, second.bytes());
    finish_pending(&mut p)?;
    assert_eq!(p.gpu.reference.as_ref().unwrap().split, Some(0.5));
    assert_eq!(weak.strong_count(), 0);
    assert_eq!(Rc::strong_count(&second.0), 2);
    p.clear_reference()?;
    finish_pending(&mut p)?;
    p.clear_reference()?;
    finish_pending(&mut p)?;
    assert_eq!(Rc::strong_count(&second.0), 1);
    assert_eq!(count(&p), before + 6);
    Ok(())
}

#[test]
fn paused_redraw_and_source_png_preserve_display_and_pixels() -> Result<(), String> {
    let parent = hidden_parent()?;
    let mut p = unsafe { Presenter::new(parent.hwnd.0 as isize)? };
    let path = std::env::temp_dir().join(format!("vcat-frame-{}.png", std::process::id()));
    assert!(p.save_png(&path).is_err());
    assert!(!path.exists());
    p.resize(0, 0, 240, 100)?;
    finish_pending(&mut p)?;
    let pinned = p.upload_bgra(&[255; 4], 1, 1)?;
    p.show(&pinned)?;
    finish_pending(&mut p)?;
    p.pin_reference()?;
    drop(pinned);
    // Odd stride, wider than the PNG stream buffer and the display.
    let (w, h) = (4093u32, 7);
    let bgra: Vec<_> = (0..w * h)
        .map(|i| [i as u8, (i >> 8) as u8, (i * 89) as u8, 0])
        .collect();
    let mut pic = p.upload_bgra(bgra.as_flattened(), w, h)?;
    pic.set_video_info(1, 2, 16, 15);
    p.show(&pic)?;
    finish_pending(&mut p)?;
    let count = |p: &Presenter| unsafe { p.swap.GetLastPresentCount() }.unwrap();
    let before = count(&p);
    p.set_view(2.0, -1.0, 1.0)?;
    finish_pending(&mut p)?;
    assert_eq!(count(&p), before + 1);
    p.set_view(2.0, -1.0, 1.0)?;
    finish_pending(&mut p)?;
    assert!(p.set_view(f32::NAN, 0.0, 0.0).is_err());
    assert!(p.set_view(1.0, 0.0, f32::INFINITY).is_err());
    assert_eq!(count(&p), before + 1);
    p.set_preview(&[255; 4], 1, 1, 0.5)?;
    finish_pending(&mut p)?;
    assert_eq!(count(&p), before + 2);
    p.save_png(&path)?;
    let collision = p.save_png(&path);
    let bytes = std::fs::read(&path).unwrap();
    let second = path.with_extension("second.png");
    let chosen = p.save_png_first_available([path.clone(), second.clone()])?;
    assert_eq!(chosen, second);
    assert_eq!(std::fs::read(&second).unwrap(), bytes);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    std::fs::remove_file(second).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(collision.is_err());
    assert_eq!(p.gpu.view, View::new(2.0, -1.0, 1.0));
    assert_eq!(count(&p), before + 2);
    p.clear_preview()?;
    finish_pending(&mut p)?;
    p.clear_preview()?;
    finish_pending(&mut p)?;
    assert_eq!(count(&p), before + 3);
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let info = reader.info();
    assert_eq!((info.width, info.height), (w, h));
    assert_eq!(info.color_type, png::ColorType::Rgb);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    assert_eq!(info.srgb, Some(png::SrgbRenderingIntent::Perceptual));
    let dims = info.pixel_dims.unwrap();
    assert_eq!(
        (dims.xppu, dims.yppu, dims.unit),
        (15, 16, png::Unit::Unspecified)
    );
    let mut pixels = vec![[0; 3]; bgra.len()];
    reader.next_frame(pixels.as_flattened_mut()).unwrap();
    for (rgb, [b, g, r, _]) in pixels.into_iter().zip(bgra) {
        assert_eq!(rgb, [r, g, b]);
    }
    p.set_view(1.0, 0.0, 0.0)?;
    finish_pending(&mut p)?;
    assert_eq!(p.gpu.view, View::FULL);
    drop(pic);
    assert!(p.save_png(&path).is_err());
    assert!(!path.exists());
    Ok(())
}

#[test]
fn dedicated_thread_presents_and_resizes_under_hidden_parent() -> Result<(), String> {
    // Match the real split between the GPUI and playback threads. The parent
    // stays hidden for the whole test, including when the child gets WS_VISIBLE.
    let parent = hidden_parent()?;
    let raw = parent.hwnd.0 as isize;
    let worker = thread::spawn(move || -> Result<(), String> {
        let prepared = Presenter::prepare()?;
        let device = prepared.decoder_device().as_raw();
        let mut presenter = unsafe { prepared.attach(raw, Some((100, 200)))? };
        assert_eq!(presenter.device(), device);
        // The first resize must reuse this back buffer. A resize of the
        // DXGI buffers while a texture reference is live would fail.
        let initial: ID3D11Texture2D =
            unsafe { presenter.swap.GetBuffer(0) }.map_err(|e| e.to_string())?;
        let desc = unsafe { presenter.swap.GetDesc1() }.map_err(|e| e.to_string())?;
        assert_eq!((desc.Width, desc.Height), (100, 200));
        let hwnd = presenter.window.hwnd;
        let style = || WINDOW_STYLE(unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32);
        assert!(style().contains(WS_CHILD | WS_DISABLED));
        assert!(!style().contains(WS_VISIBLE));
        assert!(!presenter.device().is_null());
        let budget = presenter.memory_budget();
        eprintln!("DXGI local memory: {budget:?}");
        if let Some(budget) = budget {
            assert!(budget.budget_bytes > 0);
        }
        // Lack of IDXGIAdapter3 must leave the normal rendering path available.
        presenter.adapter = None;
        assert_eq!(presenter.memory_budget(), None);
        let picture = presenter.upload_bgra(&[255; 4], 1, 1)?;
        presenter.show(&picture)?;
        presenter.set_tone_mapping(false)?;
        assert!(!presenter.gpu.tone_mapping);
        presenter.resize(12, 34, 100, 200)?;
        drop(initial);
        for (w, h) in [(100, 200), (256, 128), (0, 0), (256, 128), (321, 243)] {
            presenter.resize(12, 34, w, h)?;
            presenter.pump()?;
            assert_eq!(style().contains(WS_VISIBLE), w != 0 && h != 0);
            assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
            if w != 0 {
                let desc = unsafe { presenter.swap.GetDesc1() }.map_err(|e| e.to_string())?;
                assert_eq!((desc.Width, desc.Height), (w, h));
                assert!(presenter.last.ptr_eq(&Rc::downgrade(&picture.0)));
            }
        }
        presenter.set_tone_mapping(true)?;
        assert!(presenter.gpu.tone_mapping);
        assert!(!presenter.native_hdr_active());
        presenter.set_native_hdr(true)?;
        assert!(!presenter.native_hdr_active(), "SDR input must stay SDR");
        let mut hdr = presenter.upload_rgb10(&[127; 4], 1, 1)?;
        hdr.set_hdr_info(16, 9, 1000.0);
        presenter.show(&hdr)?;
        let format = || unsafe { presenter.swap.GetDesc1() }.unwrap().Format;
        eprintln!(
            "Native HDR10 on test display: {}",
            presenter.native_hdr_active()
        );
        if presenter.native_hdr_active() {
            assert_eq!(format(), DXGI_FORMAT_R10G10B10A2_UNORM);
        } else {
            assert_eq!(format(), DXGI_FORMAT_B8G8R8A8_UNORM);
        }
        // Simulate an unavailable display while paused and keep the same frame.
        presenter.hdr_monitor.as_mut().unwrap().reject();
        presenter.pump()?;
        assert!(!presenter.native_hdr_active());
        assert_eq!(
            unsafe { presenter.swap.GetDesc1() }.unwrap().Format,
            DXGI_FORMAT_B8G8R8A8_UNORM
        );
        presenter.set_native_hdr(false)?;
        // Exercise the DXGI format transition even when the desktop is SDR.
        // The parent is hidden and we never present this forced RGB10 buffer.
        let result = presenter.resize_buffers(321, 243, true);
        eprintln!("Hidden RGB10 buffer and PQ color space: {result:?}");
        if result.is_ok() {
            assert_eq!(
                unsafe { presenter.swap.GetDesc1() }.unwrap().Format,
                DXGI_FORMAT_R10G10B10A2_UNORM
            );
        }
        presenter.show(&picture)?;
        assert!(!presenter.native_hdr_active());
        assert_eq!(
            unsafe { presenter.swap.GetDesc1() }.unwrap().Format,
            DXGI_FORMAT_B8G8R8A8_UNORM
        );
        assert!(presenter.resize(0, 0, u32::MAX, 1).is_err());
        drop(picture);
        assert!(presenter.last.upgrade().is_none());
        drop(presenter);
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
        Ok(())
    });

    while !worker.is_finished() {
        parent.pump();
        thread::sleep(Duration::from_millis(1));
    }
    worker.join().unwrap()
}
