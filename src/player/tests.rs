//! Exercise real dispatch, worker polling and presentation in a private process.
use super::{Action, Answer, Handle, Snapshot};
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use vcat_controls::{Config, Marker, Track, parse_command};
use windows::{
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
    core::w,
};

const LIMIT: Duration = Duration::from_secs(10);
const CHILD: &str = "VCAT_REVIEW_TEST_DIR";

#[test]
fn hidden_review_controls() {
    if let Some(dir) = env::var_os(CHILD).map(PathBuf::from) {
        assert_eq!(Config::path(), Some(dir.join("config.toml")));
        assert!(
            env::var("VCAT_INSTANCE")
                .unwrap()
                .starts_with("review-test-")
        );
        exercise(&dir);
        return;
    }
    // Never mutate process-wide environment variables while sibling tests run.
    // The subprocess also keeps the pipe listener out of the test runner.
    let id = format!("review-test-{}", process::id());
    let dir = env::temp_dir().join(format!("vcat {id}"));
    fs::create_dir(&dir).unwrap();
    let result = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "player::tests::hidden_review_controls",
            "--nocapture",
        ])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .env(CHILD, &dir)
        .env("VCAT_CONFIG", dir.join("config.toml"))
        .env("VCAT_INSTANCE", id)
        .output()
        .unwrap();
    // Also catches accidentally running zero child tests after a rename.
    let exported = dir.join("静止画 1.png").is_file();
    let cleanup = fs::remove_dir_all(&dir);
    assert!(
        result.status.success() && exported,
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    cleanup.unwrap();
}

fn clip(path: &Path, duplicates: bool) {
    let ffmpeg = env::var_os("FFMPEG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .map(|dir| dir.join(".local/ffmpeg-master-latest-win64-lgpl-shared"))
                .find(|dir| dir.is_dir())
        })
        .map(|dir| dir.join("bin/ffmpeg.exe"))
        .unwrap_or_else(|| "ffmpeg.exe".into());
    let mut generate = Command::new(ffmpeg);
    generate.creation_flags(0x08000000).args([
        "-v",
        "error",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=320x192:r=25:d=8",
    ]);
    if duplicates {
        generate.args([
            "-an",
            "-vf",
            "setpts=floor(N/2)*2",
            "-fps_mode",
            "passthrough",
        ]);
    } else {
        generate.args([
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=stereo:d=8",
            "-c:a",
            "aac",
        ]);
    }
    let output = generate
        .args(["-c:v", "libopenh264", "-b:v", "2M", "-g", "25"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

struct Session {
    parent: HWND,
    handle: Handle,
}

impl Session {
    fn start() -> Self {
        // No WS_VISIBLE or activation. Keep pumping until the worker has
        // destroyed the child window, including during synchronous requests.
        let parent = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                400,
                300,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let mut cfg = Config::default();
        cfg.autoplay = false;
        cfg.resume = false;
        cfg.audio_track = Track::Off;
        cfg.frame_limit_mib = 2;
        cfg.plugins = vec!["compare".into()];
        let handle = Handle::start(parent.0 as isize, cfg, None, Some((0, 400, 300)));
        Self { parent, handle }
    }

    fn pump(&self) {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }

    fn send(&self, text: &str) -> Answer {
        let (tx, rx) = mpsc::channel();
        self.handle
            .tx
            .send(Action::Command(parse_command(text)?, Some(tx)))
            .unwrap();
        let deadline = Instant::now() + LIMIT;
        loop {
            self.pump();
            match rx.recv_timeout(Duration::from_millis(1)) {
                Ok(reply) => return reply,
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => (),
                other => panic!("waiting for {text}: {other:?}"),
            }
        }
    }

    fn run(&self, text: &str) -> String {
        self.send(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    fn until(&self, mut ready: impl FnMut(&Snapshot) -> bool) {
        let deadline = Instant::now() + LIMIT;
        loop {
            self.pump();
            let s = self.handle.snapshot();
            assert!(s.error.is_empty(), "{}", s.error);
            if ready(&s) {
                return;
            }
            assert!(Instant::now() < deadline, "{}", s.status());
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn frame(&self, number: u64, us: i64) {
        self.until(|s| {
            !s.indexing && s.pending_frame.is_none() && s.frame == Some(number) && s.position == us
        });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.handle.request_quit();
        let deadline = Instant::now() + LIMIT;
        while Instant::now() < deadline {
            self.pump();
            if self.handle.snapshot().quit && unsafe { GetWindow(self.parent, GW_CHILD) }.is_err() {
                let _ = unsafe { DestroyWindow(self.parent) };
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn exercise(dir: &Path) {
    let first = dir.join("第2話.mp4");
    let second = dir.join("第10話.mkv");
    clip(&first, false);
    clip(&second, true);
    let plugins = dir.join("plugins");
    fs::create_dir_all(&plugins).unwrap();
    let script = plugins.join("compare.lua");
    fs::write(&script, include_str!("../../examples/compare.lua")).unwrap();
    let p = Session::start();
    p.run(&format!("open {}", first.display()));
    p.frame(1, 0);
    assert!(!unsafe { IsWindowVisible(p.parent) }.as_bool());
    assert_eq!(p.run("get indexed-frames"), "0");
    assert_eq!(p.run("get audio"), "false");
    assert_eq!(p.run("get playlist").lines().count(), 2);
    // A corrupt, optional local file must not prevent plugins or chapter queries.
    let marker_path = dir.join("config.markers.toml");
    fs::write(&marker_path, "broken = [").unwrap();
    assert_eq!(p.run("get plugin-commands"), "align\ndiffnext");
    p.run("plugin diffnext 2");
    assert_eq!(p.run("get compare-mode"), "diff");
    assert_eq!(p.run("get compare-offset"), "2");
    assert_eq!(p.run("get reference-frame"), "3");
    fs::write(&script, "return { invalid").unwrap();
    assert!(p.send("plugins reload").is_err());
    p.run("plugin align -1");
    assert_eq!(p.run("get compare-offset"), "1");
    fs::write(
        &script,
        "return {commands={reset=function() return 'compare clear' end}}",
    )
    .unwrap();
    assert_eq!(p.run("plugins reload"), "reset");
    p.run("plugin reset");
    assert!(p.run("get compare-file").is_empty());
    assert!(p.send("get markers").is_err());
    assert!(p.run("get chapters").is_empty());
    fs::write(&marker_path, "").unwrap();

    p.run("seek 2.56");
    p.run("frame-step 1");
    assert_eq!(p.run("get position"), "2.600000");
    p.run("frame-step -1");
    assert_eq!(p.run("get indexed-frames"), "0");
    assert_eq!(p.run("get indexing"), "false");
    p.run("panel review");
    p.frame(65, 2_560_000);
    p.run("loop a");
    p.run("frame-step 5");
    p.run("loop b");
    assert_eq!(p.run("get loop-a"), "2.560000");
    assert_eq!(p.run("get loop-b"), "2.760000");
    p.run("play");
    let mut previous = 0;
    p.until(|s| {
        assert!(s.playing && (2_560_000..2_760_000).contains(&s.position));
        let wrapped = s.position < previous;
        previous = s.position;
        wrapped
    });
    p.run("pause");
    p.run("loop clear");
    assert_eq!(p.run("get loop"), "false");

    assert_eq!(p.run("frame-seek 166"), "indexing");
    p.frame(166, 6_600_000);
    p.run("frame-step -1");
    p.frame(165, 6_560_000);
    p.run("zoom 225");
    p.run("pan -20 40");
    assert_eq!(p.run("get zoom"), "225");
    assert_eq!(p.run("get pan"), "-20 40");
    let png = dir.join("静止画 1.png");
    let snapshot = format!("snapshot {}", png.display());
    p.run(&snapshot);
    let bytes = fs::read(&png).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&bytes[16..20], &320u32.to_be_bytes());
    assert_eq!(&bytes[20..24], &192u32.to_be_bytes());
    assert!(p.send(&snapshot).is_err());
    assert_eq!(fs::read(&png).unwrap(), bytes);
    p.run("zoom fit");
    assert_eq!(p.run("get pan"), "0 0");
    p.run("compare pin");
    assert_eq!(p.run("get reference-frame"), "165");
    assert_eq!(p.run("get reference"), "6.560000");
    assert_eq!(p.run("get compare"), "50");
    p.run("frame-step -2");
    p.frame(163, 6_480_000);
    p.run("compare 30");
    p.run("compare toggle");
    assert_eq!(p.run("get compare"), "off");
    p.run("compare toggle");
    assert_eq!(p.run("get compare"), "30");
    assert_eq!(p.run("get reference-frame"), "165");
    assert!(p.run("get reference-bytes").parse::<usize>().unwrap() > 0);
    assert!(p.run("get cache-bytes").parse::<usize>().unwrap() <= 2 * 1024 * 1024);
    p.run("cache-limit 0");
    assert_eq!(p.run("get reference-bytes"), "0");
    assert_eq!(p.run("get cache-bytes"), "0");
    p.run("frame-step 1");
    p.frame(164, 6_520_000);
    p.run("frame-step -1");
    p.frame(163, 6_480_000);
    assert_eq!(p.run("get cache-bytes"), "0");
    assert!(p.send("compare pin").is_err());
    p.run("cache-limit 2");
    p.run("compare pin");

    p.run("frame-seek 1");
    p.frame(1, 0);
    p.run(&format!("compare open {}", second.display()));
    assert_eq!(p.run("get compare-file"), second.to_string_lossy());
    assert_eq!(p.run("get reference-frame"), "1");
    assert!(
        p.send(&format!(
            "compare open {}",
            dir.join("missing.mp4").display()
        ))
        .is_err()
    );
    assert_eq!(p.run("get compare-file"), second.to_string_lossy());
    p.run("compare diff");
    assert_eq!(p.run("get compare-mode"), "diff");
    assert_eq!(p.run("get compare-gain"), "1");
    p.run("compare diff 16");
    assert_eq!(p.run("get compare-gain"), "16");
    p.run("frame-step 1");
    assert_eq!(p.run("get reference-frame"), "2");
    p.run("compare offset +1");
    assert_eq!(p.run("get reference-frame"), "3");
    assert_eq!(p.run("get reference"), "0.080000");
    let notices = p.handle.snapshot().notice.0;
    p.handle.tx.send(Action::RecreateVideo).unwrap();
    p.until(|s| s.notice.0 != notices);
    assert_eq!(p.run("get compare-mode"), "diff");
    assert_eq!(p.run("get compare-offset"), "1");
    assert_eq!(p.run("get reference"), "0.080000");
    p.run("compare offset -1");
    assert_eq!(p.run("get reference"), "0.000000");
    p.run("compare off");
    p.run("seek 4.40");
    assert_eq!(p.run("get reference"), "0.000000");
    p.run("compare toggle");
    assert_eq!(p.run("get reference"), "4.320000");
    assert_eq!(p.run("get compare-mode"), "diff");
    assert_eq!(p.run("get compare-gain"), "16");
    p.run("compare 40");
    assert_eq!(p.run("get compare-mode"), "wipe");
    assert_eq!(p.run("get compare-gain"), "0");
    p.run("compare offset 0");
    p.run("seek 7.96");
    assert_eq!(p.run("get reference"), "7.920000");
    p.run("compare offset 1000");
    assert_eq!(p.run("get reference"), "7.920000");
    p.run("compare offset -1000");
    assert_eq!(p.run("get reference"), "0.000000");
    p.run("compare offset 0");
    p.run("seek 0");
    p.run("play");
    p.until(|s| s.playing && s.position > 200_000);
    p.run("pause");
    let snap = p.handle.snapshot();
    assert_eq!(
        snap.review.reference.unwrap().us,
        snap.position / 80_000 * 80_000
    );
    assert!(snap.cache <= 2 * 1024 * 1024);
    p.run("compare clear");
    assert_eq!(p.run("get compare-file"), "");
    assert_eq!(p.run("get reference-bytes"), "0");
    assert!(p.send("compare offset 1").is_err());
    p.run("compare pin");
    p.run("compare diff");
    p.run("playlist-move 1 2");
    assert_eq!(p.run("get index"), "2");
    p.run("playlist-reverse");
    assert_eq!(p.run("get index"), "1");
    p.run("playlist-select 2");
    assert_eq!(p.run("get compare"), "off");
    assert_eq!(p.run("get reference"), "");
    p.run("frame-seek 42");
    p.frame(42, 1_600_000);
    p.run("mark 仮");
    p.run("mark 後");
    p.run("frame-step -1");
    p.frame(41, 1_600_000);
    p.run("mark 前");
    let markers = "1\t1.600000\t前\n2\t1.600000\t後";
    assert_eq!(p.run("get markers"), markers);
    assert!(dir.join("config.markers.toml").is_file());
    let saved = Marker::load(&second).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!((saved[0].occurrence, saved[1].occurrence), (0, 1));
    p.run("playlist-select 1");
    assert!(p.run("get markers").is_empty());
    p.run("playlist-select 2");
    assert_eq!(p.run("get markers"), markers);
    p.run("mark-go 2");
    p.frame(42, 1_600_000);
    // Exercise a real replacement swap chain and decoder without resetting
    // any physical adapter or stealing focus from the desktop.
    let notices = p.handle.snapshot().notice.0;
    p.handle.tx.send(Action::RecreateVideo).unwrap();
    p.until(|s| s.notice.0 != notices);
    p.frame(42, 1_600_000);
    assert!(!p.handle.snapshot().playing);
    assert_eq!(p.run("get markers"), markers);
    p.run("mark-prev");
    p.frame(41, 1_600_000);
    p.run("playlist-remove 1");
    assert_eq!(p.run("get count"), "1");
    assert!(first.is_file());
    exercise_profiles(&p);
    exercise_recovery(&p, dir, &first);
    assert!(!unsafe { IsWindowVisible(p.parent) }.as_bool());
}

fn exercise_profiles(p: &Session) {
    let position = p.run("get position");
    p.run("save-settings");
    assert_eq!(p.run("get profile"), "default");
    p.run("bind ctrl+j frame-step -8");
    p.run("unbind n");
    p.run("mouse-bind middle fullscreen");
    p.run("mouse-unbind wheel-up");
    p.run("volume 23");
    p.run("mute");
    p.run("speed 1.50");
    p.run("audio-layout native");
    p.run("subtitle-delay 400");
    p.run("cache-limit 0");
    assert!(p.handle.snapshot().dirty);
    assert!(
        p.run("get keybinds")
            .lines()
            .any(|s| s == "ctrl+j\tframe-step -8")
    );
    assert!(
        p.run("get mouse")
            .lines()
            .any(|s| s == "middle\tfullscreen")
    );
    p.run("profile-save 動画 確認");
    assert_eq!(p.run("get profiles"), "default\n動画 確認");
    assert!(!p.handle.snapshot().dirty);
    assert!(p.send("profile missing").is_err());
    assert_eq!(Config::load().unwrap().profile, "動画 確認");
    p.run("profile default");
    assert_eq!(p.run("get volume"), "100");
    assert_eq!(p.run("get muted"), "false");
    assert_eq!(p.run("get speed"), "1.00");
    assert_eq!(p.run("get audio-layout"), "stereo");
    assert_eq!(p.run("get subtitle-delay"), "0");
    assert_eq!(p.run("get cache-limit"), "2");
    assert!(p.run("get keybinds").lines().any(|s| s == "n\tnext"));
    assert!(
        p.run("get mouse")
            .lines()
            .any(|s| s == "wheel-up\tvolume-up")
    );
    assert_eq!(Config::load().unwrap().profile, "default");
    p.run("profile 動画 確認");
    assert_eq!(p.run("get volume"), "23");
    assert_eq!(p.run("get muted"), "true");
    assert_eq!(p.run("get speed"), "1.50");
    assert_eq!(p.run("get audio-layout"), "native");
    assert_eq!(p.run("get subtitle-delay"), "400");
    assert_eq!(p.run("get cache-limit"), "0");
    assert!(!p.run("get keybinds").lines().any(|s| s.starts_with("n\t")));
    assert!(
        !p.run("get mouse")
            .lines()
            .any(|s| s.starts_with("wheel-up\t"))
    );
    assert_eq!(p.run("get position"), position);
    assert_eq!(p.run("get state"), "paused");
    p.run("profile default");
    p.run("profile-delete 動画 確認");
    assert_eq!(p.run("get profiles"), "default");
    assert!(!p.handle.snapshot().dirty);
}

fn exercise_recovery(p: &Session, dir: &Path, first: &Path) {
    let queue = dir.join("queue");
    fs::create_dir(&queue).unwrap();
    let a = queue.join("01.mp4");
    let b = queue.join("02.mkv");
    let c = queue.join("03.mp4");
    fs::copy(first, &a).unwrap();
    fs::write(&b, []).unwrap();
    fs::copy(first, &c).unwrap();
    p.run("panel off");
    p.run(&format!("open {}", queue.display()));
    p.run("seek 7.96");
    p.run("play");
    p.until(|s| s.index == 3 && s.playing);
    p.run("pause");
    assert_eq!(p.run("get skipped"), "1");
    p.run("mute");
    if crate::audio::output_devices().is_ok_and(|v| !v.is_empty()) {
        p.run("audio-track auto");
        assert_eq!(p.run("get audio"), "true");
        assert_eq!(p.run("get audio-channels"), "2");
        assert_eq!(p.run("get audio-rate"), "48000");
        p.run("audio-layout native");
        assert_eq!(p.run("get audio-layout"), "native");
        for (layout, count) in [("5.1", "6"), ("7.1", "8")] {
            let old = p.run("get audio-layout");
            if p.send(&format!("audio-layout {layout}")).is_ok() {
                assert_eq!(p.run("get audio-channels"), count);
                p.run("play");
                p.until(|s| s.playing && s.position > 80_000);
                p.run("pause");
            } else {
                assert_eq!(p.run("get audio-layout"), old);
            }
        }
        p.run("audio-layout stereo");
        let notices = p.handle.snapshot().notice.0;
        p.handle.tx.send(Action::InvalidateAudio).unwrap();
        p.until(|s| s.audio && s.notice.0 != notices);
        assert!(p.handle.snapshot().muted);
        p.run("audio-track off");
    }
    let reason = p.send(&format!("open {}", b.display())).unwrap_err();
    assert_eq!(reason.matches("02.mkv").count(), 1, "{reason}");
    assert_eq!(p.run("get skipped"), "0");
    p.run("next");
    assert_eq!(p.run("get index"), "3");
    p.run("repeat all");
    let invalid = queue.join("bad");
    fs::create_dir(&invalid).unwrap();
    for name in ["1.mp4", "2.mkv", "3.mp4"] {
        fs::write(invalid.join(name), []).unwrap();
    }
    assert!(p.send(&format!("open {}", invalid.display())).is_err());
    assert_eq!(p.run("get skipped"), "3");
    assert_eq!(p.run("get index"), "3");
    assert!(p.handle.snapshot().gpu.is_none());
    assert_eq!(p.run("get cache-bytes"), "0");
    p.run(&format!("open {}", c.display()));
    p.run("seek 7.96");
    p.run("play");
    p.until(|s| s.index == 1 && s.playing);
    p.run("pause");
}
