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

#[test]
fn dedicated_thread_presents_and_resizes_under_hidden_parent() -> Result<(), String> {
    // Match the real split between the GPUI and playback threads. The parent
    // stays hidden for the whole test, including when the child gets WS_VISIBLE.
    let parent = VideoWindow(unsafe {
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
    });
    let raw = parent.0.0 as isize;
    let worker = thread::spawn(move || -> Result<(), String> {
        let mut presenter = unsafe { Presenter::new(raw)? };
        let hwnd = presenter.window.0;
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
        for (w, h) in [(100, 200), (256, 128), (0, 0), (256, 128), (321, 243)] {
            presenter.resize(12, 34, w, h)?;
            presenter.pump();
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
        presenter.pump();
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
