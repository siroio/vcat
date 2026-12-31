use super::{Handle, Parent, WindowStage};
use std::{
    process,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use vcat_controls::Config;

const LIMIT: Duration = Duration::from_secs(10);

#[test]
fn cancelled_window_creation_releases_the_idle_worker() {
    let instance = std::ffi::OsString::from(format!("cancel-{}", process::id()));
    let reserve = || vcat_controls::Listener::reserve(Some(&instance)).unwrap();
    let pending = Handle::start(Config::default(), None, reserve().unwrap()).unwrap();
    let view = std::sync::Arc::downgrade(&pending.handle.view);
    drop(pending);
    let deadline = Instant::now() + LIMIT;
    while view.strong_count() != 0 {
        assert!(
            Instant::now() < deadline,
            "player still waiting for a parent"
        );
        thread::sleep(Duration::from_millis(1));
    }
    // A detached listener must not keep claiming this name after its
    // playback worker exits, even though our process is still running.
    let deadline = Instant::now() + Duration::from_secs(1);
    while reserve().is_none() {
        assert!(Instant::now() < deadline, "player name still reserved");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn cancelled_after_ui_initialization_does_not_wait_for_a_window() {
    let (tx, rx) = mpsc::channel();
    let mut parent = Parent::Waiting(rx);
    tx.send(WindowStage::GraphicsReady).unwrap();
    drop(tx);
    let mut rect = None;
    parent.receive(&mut rect).unwrap();
    assert!(matches!(parent, Parent::Waiting(_)));
    assert!(parent.wait(&mut rect).is_err());
    assert!(rect.is_none());
}

#[test]
fn reusing_the_parent_does_not_overwrite_a_later_resize() {
    let (tx, rx) = mpsc::channel();
    let mut parent = Parent::Waiting(rx);
    let mut rect = None;
    tx.send(WindowStage::GraphicsReady).unwrap();
    tx.send(WindowStage::Created(42, Some((30, 800, 450))))
        .unwrap();
    drop(tx);
    assert_eq!(parent.wait(&mut rect).unwrap(), 42);
    assert_eq!(rect, Some((30, 800, 450)));
    rect = Some((0, 1920, 1080));
    assert_eq!(parent.wait(&mut rect).unwrap(), 42);
    assert_eq!(rect, Some((0, 1920, 1080)));
}
