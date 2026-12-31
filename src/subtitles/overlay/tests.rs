use super::*;
use std::time::{Duration, Instant};

fn image(s: &mut Subtitles, us: i64) -> Option<Arc<Image>> {
    s.poll(us);
    assert_eq!(s.take_error(), None);
    s.overlay.image(&mut s.window, us, 16. / 9., false).unwrap()
}

fn wait(s: &mut Subtitles, us: i64) -> Arc<Image> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(image) = image(s, us) {
            return image;
        }
        assert!(
            Instant::now() < deadline,
            "No image at {us} in {:?}",
            s.tracks()
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn ass_worker_is_lazy_exact_when_paused_and_dropped_on_track_change() {
    let mut s = Subtitles::default();
    let path = std::env::temp_dir().join(format!("vcat アニメ-{}.ass", std::process::id()));
    fs::write(&path, fixtures::ASS).unwrap();
    s.add(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert!(s.overlay_active());
    assert!(image(&mut s, 249_999).is_none());
    assert!(s.overlay.worker.is_none());

    // The active drawing has no text. The next event has Japanese text and
    // keeps its original typeface. Repeated polls do not repaint static cues.
    assert_eq!(wait(&mut s, 750_000).origin, (360, 60));
    assert_eq!(s.text_at(750_000), "");
    assert_eq!(wait(&mut s, 250_000).origin, (60, 60));
    let still = wait(&mut s, 1_250_000);
    assert_eq!(s.text_at(1_250_000), "漢字");
    assert!(Arc::ptr_eq(&still, &wait(&mut s, 2_249_999)));
    assert!(Arc::ptr_eq(&still, &wait(&mut s, 1_500_000)));
    assert!(image(&mut s, 2_250_000).is_none());

    // Switch while an old animation request is still in flight.
    assert!(image(&mut s, 500_000).is_none());
    s.select("off").unwrap();
    assert!(!s.overlay_active());
    assert!(s.overlay.worker.is_none() && s.window.script.is_none());
    assert!(image(&mut s, 500_000).is_none());
}

#[cfg(windows)]
#[test]
fn paused_presentation_survives_device_recreation_and_ass_falls_back_to_text() -> Result<(), String>
{
    use windows::{Win32::UI::WindowsAndMessaging::*, core::w};
    let parent = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            320,
            180,
            None,
            None,
            None,
            None,
        )
    }
    .map_err(|e| e.to_string())?;
    let dir = std::env::temp_dir().join(format!("vcat ASS 表示-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("表示.ass");
    fs::write(&path, fixtures::ASS).unwrap();
    let mut s = Subtitles::default();
    s.add(&path)?;
    let us = 1_300_000;
    let painted = wait(&mut s, us);
    // Both presenters are owned by this thread. The parent stays hidden
    // throughout and outlives both child windows.
    for pass in 0..2 {
        let mut display = unsafe { Presenter::new(parent.0 as isize)? };
        display.resize(0, 0, 320, 180)?;
        assert!(!unsafe { IsWindowVisible(parent) }.as_bool());
        let picture = display.upload_bgra(&[42; 16 * 9 * 4], 16, 9)?;
        display.show(&picture)?;
        if pass == 0 {
            display.save_png(&dir.join("before.png"))?;
        } else {
            s.invalidate_overlay();
        }
        s.present(us, picture.display_aspect(), false, &mut display);
        assert_eq!(s.take_error(), None);
        assert!(!s.overlay.dirty);
        assert!(Arc::ptr_eq(&painted, s.overlay.displayed.as_ref().unwrap()));
        if pass == 1 {
            display.save_png(&dir.join("after.png"))?;
            assert_eq!(
                fs::read(dir.join("before.png")).unwrap(),
                fs::read(dir.join("after.png")).unwrap()
            );
            s.window.script = Some(Err("invalid script".to_owned()));
            s.present(us, picture.display_aspect(), false, &mut display);
            assert!(!s.overlay_active());
            assert!(s.take_error().unwrap().contains("テキスト"));
            assert_eq!(s.text_at(us), "漢字");
            assert!(s.overlay.displayed.is_none());
        }
    }
    unsafe { DestroyWindow(parent) }.unwrap();
    fs::remove_dir_all(dir).unwrap();
    Ok(())
}

#[test]
fn sup_discovery_removal_clear_and_nonsequential_seek() {
    let dir = std::env::temp_dir().join(format!("vcat PGS-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let sidecar = dir.join("第2話.ja.sup");
    let mut data = fixtures::pgs(0);
    data.extend(fixtures::pgs(64));
    fs::write(&sidecar, data).unwrap();
    let mut s = Subtitles::open(&dir.join("第2話.mkv"));
    let first = wait(&mut s, 250_000);
    assert!(s.overlay_active());
    assert_eq!(s.tracks(), ["第2話.ja.sup"]);
    assert_eq!(s.text_at(250_000), "");
    assert_eq!(first.origin, (30, 40));
    assert!(image(&mut s, 249_999).is_none());
    assert!(Arc::ptr_eq(&first, &wait(&mut s, 1_749_999)));
    assert!(image(&mut s, 1_750_000).is_none());
    assert_eq!(wait(&mut s, 65 * SECOND).pixels, first.pixels);
    assert!(image(&mut s, 66 * SECOND).is_none());
    assert_eq!(wait(&mut s, 500_000).pixels, first.pixels);
    assert!(s.overlay.worker.is_none());

    s.select("off").unwrap();
    assert!(s.window.images.is_empty());
    assert!(!s.overlay_active());
    s.add(&sidecar).unwrap();
    assert_eq!(s.count(), 1);
    assert!(s.add(&dir.join("missing.sub")).is_err());
    assert_eq!(wait(&mut s, 500_000).pixels, first.pixels);
    s.close_before_cleanup();
    fs::remove_dir_all(dir).unwrap();
}
