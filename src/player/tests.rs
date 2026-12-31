//! Exercise real dispatch, worker polling and presentation in a private process.
use super::{Action, Answer, Handle, Snapshot};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use vcat_controls::{Config, Marker, Track, parse_command};
#[cfg(windows)]
use windows::{
    Win32::{Foundation::HWND, UI::WindowsAndMessaging::*},
    core::w,
};

const LIMIT: Duration = Duration::from_secs(10);
const CHILD: &str = "VCAT_REVIEW_TEST_DIR";

fn hidden_command(program: PathBuf) -> Command {
    #[cfg(windows)]
    {
        let mut command = Command::new(program);
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command
    }
    #[cfg(target_os = "macos")]
    Command::new(program)
}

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
    // The subprocess keeps the temporary config out of the test runner.
    let id = format!("review-test-{}", process::id());
    let dir = env::temp_dir().join(format!("vcat {id}"));
    fs::create_dir(&dir).unwrap();
    let result = hidden_command(env::current_exe().unwrap())
        .args([
            "--exact",
            "player::tests::hidden_review_controls",
            "--nocapture",
        ])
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
    #[cfg(windows)]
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
    #[cfg(target_os = "macos")]
    let ffmpeg = env::var_os("FFMPEG_DIR")
        .map(|dir| PathBuf::from(dir).join("bin/ffmpeg"))
        .unwrap_or_else(|| "ffmpeg".into());
    let mut generate = hidden_command(ffmpeg);
    generate.args([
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
    #[cfg(windows)]
    generate.args(["-c:v", "libopenh264"]);
    #[cfg(target_os = "macos")]
    generate.args(["-c:v", "libx264", "-bf", "0", "-sc_threshold", "0"]);
    let output = generate
        .args(["-b:v", "2M", "-g", "25"])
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
    #[cfg(windows)]
    parent: HWND,
    handle: Handle,
}

impl Session {
    fn start(initial: PathBuf) -> Self {
        let mut cfg = Config::default();
        cfg.autoplay = false;
        cfg.resume = false;
        cfg.audio_track = Track::Off;
        cfg.frame_limit_mib = 2;
        cfg.plugins = vec!["compare".into()];
        Self::with_size(cfg, Some(initial), 400, 300)
    }

    fn with_size(cfg: Config, initial: Option<PathBuf>, width: u32, height: u32) -> Self {
        let instance = env::var_os("VCAT_INSTANCE").unwrap();
        let listener = vcat_controls::Listener::reserve(Some(&instance))
            .unwrap()
            .unwrap();
        let pending = Handle::start(cfg, initial, listener).unwrap();
        pending.graphics_ready();
        #[cfg(target_os = "macos")]
        {
            Self {
                handle: pending.attach(0, Some((0, width, height))),
            }
        }

        #[cfg(windows)]
        {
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
                    width as i32,
                    height as i32,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let handle = pending.attach(parent.0 as isize, Some((0, width, height)));
            Self { parent, handle }
        }
    }

    fn pump(&self) {
        #[cfg(windows)]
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
            if self.handle.snapshot().quit {
                #[cfg(target_os = "macos")]
                break;
                #[cfg(windows)]
                if unsafe { GetWindow(self.parent, GW_CHILD) }.is_err() {
                    let _ = unsafe { DestroyWindow(self.parent) };
                    break;
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

// One record per completed step. Polling the UI snapshot could itself skip
// a presentation when the test runner is descheduled for more than a frame.
pub(super) struct Presentation {
    at: Instant,
    count: u32,
    frame: Option<u64>,
    position: (i64, usize),
    history: usize,
    local: u64,
    hardware: bool,
}

impl Presentation {
    pub(super) fn read(player: &super::Player) -> Self {
        let display = player.display.as_ref().unwrap();
        let movie = player.movie.as_ref().unwrap();
        let sample = movie.current().unwrap();
        Self {
            at: Instant::now(),
            count: display.present_count().unwrap(),
            frame: sample.number,
            position: (sample.us, sample.occurrence()),
            history: movie.history.extra_bytes(),
            local: display.memory_budget().map_or(0, |m| m.usage_bytes),
            hardware: movie.decoder.hardware(),
        }
    }
}

#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with enough frames for the requested range"]
fn measure_rewind_hold() {
    let clip = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let rate = env::var("VCAT_REVERSE_FPS")
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let from = env::var("VCAT_REVERSE_FROM").unwrap();
    let start: u64 = env::var("VCAT_REVERSE_START")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(171);
    let steps: u64 = env::var("VCAT_REVERSE_STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(150);
    assert!(start > steps && steps > 3 && rate > 0);
    let id = format!("rewind-test-{}", process::id());
    if env::var_os(CHILD).is_none() {
        let dir = env::temp_dir().join(&id);
        fs::create_dir(&dir).unwrap();
        let output = hidden_command(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "player::tests::measure_rewind_hold",
                "--nocapture",
            ])
            .env(CHILD, &dir)
            .env("VCAT_INSTANCE", &id)
            .env("VCAT_CONFIG", dir.join("config.toml"))
            .output()
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && output.stderr.windows(5).any(|w| w == b"held="));
        return;
    }
    assert!(
        env::var("VCAT_INSTANCE")
            .unwrap()
            .starts_with("rewind-test-")
    );
    // Verify against the source time base, independently of the player's
    // index. For variable rates read a separate timeline before timing.
    let source = env::var("VCAT_REVERSE_SOURCE").unwrap_or_else(|_| "30".into());
    let mut timeline: Vec<(i64, usize)> = vec![];
    let (num, den) = if source == "vfr" {
        let mut decoder = vcat_decode::TimestampDecoder::open(&clip).unwrap();
        while let Some(us) = decoder.next_timestamp().unwrap() {
            let occurrence = timeline.last().filter(|s| s.0 == us).map_or(0, |s| s.1 + 1);
            timeline.push((us, occurrence));
            if timeline.len() as u64 >= start + 30 {
                break;
            }
        }
        assert!(timeline.len() as u64 >= start);
        (0, 1)
    } else {
        let (num, den) = source.split_once('/').unwrap_or((&source, "1"));
        let ratio = (num.parse::<u64>().unwrap(), den.parse::<u64>().unwrap());
        assert!(ratio.0 > 0 && ratio.1 > 0);
        ratio
    };
    let expected = |n: u64| {
        if timeline.is_empty() {
            ((((n - 1) * 1_000_000 * den + num / 2) / num) as i64, 0)
        } else {
            timeline[(n - 1) as usize]
        }
    };
    let pts = |n| expected(n).0;
    let mut cfg = Config::default();
    cfg.autoplay = false;
    cfg.auto_next = false;
    cfg.audio_track = Track::Off;
    cfg.resume = false;
    cfg.backstep_rate = rate;
    let limit = cfg.frame_limit_mib * 1024 * 1024;
    // Exercise the shader at full UHD resolution using a hidden D3D11
    // window or a Metal render target. Neither measures monitor scanout.
    let p = Session::with_size(cfg, None, 3840, 2160);
    p.run(&format!("open {}", clip.display()));
    p.frame(1, 0);
    let locating = Instant::now();
    match from.as_str() {
        "play" | "review" => {
            if from == "review" {
                p.run("panel review");
            }
            p.run("play");
            if pts(start) > 8_000_000 {
                p.until(|s| s.position >= pts(start) / 2);
            }
            p.until(|s| s.frame.is_some_and(|n| n >= start));
            p.run("pause");
        }
        "step" => {
            p.run(&format!("frame-step {}", start - 1));
            p.frame(start, pts(start));
        }
        "seek" => {
            p.run(&format!("frame-seek {start}"));
            p.frame(start, pts(start));
        }
        "time" => {
            p.run(&format!("seek {:.6}", pts(start) as f64 / 1e6));
            p.until(|s| s.position == pts(start));
        }
        _ => panic!("unexpected start mode"),
    }
    let located = locating.elapsed();
    if from == "time" {
        assert_eq!(p.run("get indexed-frames"), "0");
    }
    // The OS can deschedule the polling thread across the target picture.
    // Freeze and validate the real starting point before issuing the press.
    let paused = p.handle.snapshot();
    let actual_start = if from == "time" {
        start
    } else {
        paused.frame.unwrap()
    };
    let latest = if timeline.is_empty() {
        start + num / den / 2
    } else {
        timeline.len() as u64
    };
    assert!((start..=latest).contains(&actual_start));
    assert_eq!(paused.position, pts(actual_start));
    let start = actual_start;
    if let Ok(ms) = env::var("VCAT_REVERSE_PAUSE_MS") {
        let pause = Duration::from_millis(ms.parse().unwrap());
        let now = Instant::now();
        while now.elapsed() < pause {
            p.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let (tx, rx) = mpsc::channel();
    p.handle.tx.send(Action::ObserveRewind(tx)).unwrap();
    let key = Instant::now();
    p.handle.rewind(true);
    let baseline = rx.recv_timeout(LIMIT).expect("initial presentation");
    assert_eq!(baseline.position, expected(start));
    if from != "time" {
        assert_eq!(baseline.frame, Some(start));
    }
    if env::var_os("VCAT_REVERSE_TRACE").is_some() {
        eprintln!("located={:.3}ms", located.as_secs_f64() * 1000.);
        eprintln!(
            "start={start} frame={} gpu={} cache={}",
            baseline.count, baseline.local, baseline.history
        );
    }
    let mut count = baseline.count;
    if let Ok(ms) = env::var("VCAT_REVERSE_RELEASE_MS") {
        // Release while the worker may still be decoding the previous GOP.
        // A fixed number of flips would miss this case entirely.
        let hold = Duration::from_millis(ms.parse().unwrap());
        while key.elapsed() < hold {
            p.pump();
            std::thread::sleep(Duration::from_millis(1));
        }
        let release = Instant::now();
        p.handle.rewind(false);
        assert_eq!(p.run("get rewinding"), "false");
        let stopped = release.elapsed();
        let mut n = start;
        for sample in rx.try_iter() {
            n -= 1;
            assert_eq!(sample.count.wrapping_sub(count), 1);
            count = sample.count;
            assert_eq!(sample.position, expected(n));
            assert!(sample.history <= limit);
        }
        assert!(n < start);
        assert_eq!(p.handle.snapshot().position, pts(n));
        let resume = Instant::now();
        p.run("frame-step 1");
        p.until(|s| s.position == pts(n + 1));
        assert!(rx.try_recv().is_err(), "continued after release");
        eprintln!(
            "held=release start={start} count={} down={:.3} stop={:.3} forward={:.3}",
            start - n,
            (release - key).as_secs_f64() * 1000.,
            stopped.as_secs_f64() * 1000.,
            resume.elapsed().as_secs_f64() * 1000.
        );
        return;
    }
    let mut points = Vec::new();
    for n in (start - steps..start).rev() {
        let deadline = Instant::now() + LIMIT;
        let sample = loop {
            p.pump();
            match rx.recv_timeout(Duration::from_millis(1)) {
                Ok(s) => break s,
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => (),
                _ => panic!("waiting for {n}: {}", p.handle.snapshot().status()),
            }
        };
        assert_eq!(
            sample.count.wrapping_sub(count),
            1,
            "presentation before frame {n}"
        );
        count = sample.count;
        if from != "time" || sample.frame.is_some() {
            assert_eq!(sample.frame, Some(n));
        }
        assert_eq!(sample.position, expected(n));
        assert!(sample.history <= limit);
        if env::var_os("VCAT_REVERSE_TRACE").is_some() {
            eprintln!(
                "n={n} frame={} time={:.3}ms gpu={} cache={}",
                sample.count,
                (sample.at - key).as_secs_f64() * 1000.0,
                sample.local,
                sample.history
            );
        }
        points.push(sample);
    }
    if start - steps == 1 {
        assert_eq!(points.last().unwrap().frame, Some(1));
        assert_eq!(p.run("get rewinding"), "false", "repeated first picture");
    }
    p.handle.rewind(false);
    p.run("get position");
    if from == "time" {
        assert_eq!(p.run("get indexed-frames"), "0");
    }
    assert!(rx.try_recv().is_err(), "continued after release");
    let first = points[0].at - key;
    let initial = points[1].at - points[0].at;
    let duration = points.last().unwrap().at - points[1].at;
    let actual = (steps - 2) as f64 / duration.as_secs_f64();
    let mut gaps = Vec::new();
    for (i, pair) in points.windows(2).enumerate() {
        if i == 0 {
            continue;
        }
        let gap = pair[1].at - pair[0].at;
        if gap > Duration::from_secs_f64(1.5 / rate as f64) {
            eprintln!("slow step {} {gap:.2?}", i + 2);
        }
        gaps.push(gap);
    }
    gaps.sort_unstable();
    let pct = |p| gaps[(gaps.len() - 1) * p / 100];
    let minimum = Duration::from_secs_f64(1.0 / f64::from(rate)) * 3 / 4;
    assert!(gaps[0] >= minimum, "back-to-back catch-up frames");
    #[cfg(windows)]
    let backend = "d3d11va";
    #[cfg(target_os = "macos")]
    let backend = "videotoolbox";
    eprintln!(
        "held={rate}-{from} start={start} accepted={}/{} fps={actual:.3} elapsed={duration:.3?} tap={first:.2?} delay={initial:.2?} intervals={:.2?}/{:.2?}/{:.2?} min={:.2?} history={} local={} {backend}={}",
        points.len(),
        steps,
        pct(50),
        pct(95),
        pct(100),
        pct(0),
        points.iter().map(|p| p.history).max().unwrap(),
        points.iter().map(|p| p.local).max().unwrap(),
        points.iter().filter(|p| p.hardware).count()
    );
    // Report the initial key delay separately. An isolated GOP stall may
    // be invisible in both the average rate and the 95th percentile.
    eprintln!(
        "second frame={:.2?} p99={:.2?} gaps above 100ms={}/{}",
        first + initial,
        pct(99),
        gaps.iter()
            .filter(|&&gap| gap > Duration::from_millis(100))
            .count(),
        gaps.len()
    );
    // Keep the Windows performance gate. The virtualized Metal runner
    // reports its cadence and enforces every frame, PTS and byte limit.
    #[cfg(windows)]
    assert!(actual >= 0.985 * f64::from(rate), "held cadence too slow");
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
    let p = Session::start(first.clone());
    p.frame(1, 0);
    assert_eq!(p.run("get file"), first.to_string_lossy());
    assert_eq!(p.run("get cache-bytes"), "0");
    assert_eq!(p.run("get state"), "paused");
    #[cfg(windows)]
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

    // Drive the same press/release messages as GPUI, with no OS key repeat.
    p.run("seek 0");
    p.run("frame-step 80");
    p.handle.rewind(true);
    p.handle.rewind(false);
    assert_eq!(p.run("get position"), "3.160000");
    thread::sleep(Duration::from_millis(600));
    assert_eq!(p.run("get position"), "3.160000");
    p.handle.rewind(true);
    assert_eq!(p.run("get position"), "3.120000");
    p.until(|s| s.position <= 3_000_000);
    p.handle.rewind(false);
    let released = p.run("get position");
    thread::sleep(Duration::from_millis(130));
    assert_eq!(p.run("get position"), released);
    p.handle.rewind(true);
    p.run("frame-step 1");
    thread::sleep(Duration::from_millis(600));
    assert_eq!(p.run("get position"), released);
    p.handle.rewind(false);

    // One IPC command drives the same clock, even if a script polls status.
    p.run("seek 0");
    p.run("frame-step 80");
    p.run("rewind on");
    p.run("rewind on");
    assert_eq!(p.run("get position"), "3.160000");
    assert_eq!(p.run("get rewinding"), "true");
    p.until(|s| s.position <= 3_040_000);
    p.run("rewind off");
    p.run("rewind off");
    assert_eq!(p.run("get rewinding"), "false");
    let stopped = p.run("get position");
    thread::sleep(Duration::from_millis(130));
    assert_eq!(p.run("get position"), stopped);
    p.run("rewind on");
    p.run("seek 0");
    assert_eq!(p.run("get rewinding"), "false");
    p.run("rewind on");
    assert_eq!(p.run("get position"), "0.000000");
    assert_eq!(p.run("get rewinding"), "false");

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
    exercise_plugin_settings(&p, &plugins);
    #[cfg(windows)]
    assert!(!unsafe { IsWindowVisible(p.parent) }.as_bool());
}

fn exercise_plugin_settings(p: &Session, dir: &Path) {
    let path = dir.join("skip.lua");
    let source = r#"return {options={frames=3},commands={jump=function(s)
        return "frame-step " .. s.options.frames end}}"#;
    // This synthetic session supplied "compare" directly. Seed that same consent
    // on disk before checking that unrelated plugins survive concurrent edits.
    let cfg = Config::path().unwrap();
    let saved = fs::read_to_string(&cfg).unwrap();
    fs::write(&cfg, format!("plugins.enabled = ['compare']\n{saved}")).unwrap();
    fs::write(&path, "return {oops").unwrap();
    assert!(p.send("plugins enable skip").is_err());
    assert!(p.handle.snapshot().scripts.unwrap()["skip"].is_err());
    assert_eq!(p.run("get plugins"), "compare");
    fs::write(&path, source).unwrap();
    p.run("plugins enable skip");
    assert_eq!(p.run("get plugins"), "compare\nskip");
    assert!(p.send("plugins set skip frames abc").is_err());
    assert!(p.send("plugins set skip typo 1").is_err());
    p.run("plugins set skip frames 12");
    p.run("profile default");
    assert!(p.handle.snapshot().dirty);
    assert_eq!(p.run("get plugins"), "compare\nskip");
    p.run("save-settings");
    let config = Config::load().unwrap();
    let restored = crate::plugins::Plugins::load(&config);
    let state = Snapshot {
        settings: Some(config.into()),
        ..Snapshot::default()
    };
    assert_eq!(
        restored.run("jump", &state).unwrap(),
        [vcat_controls::Command::Step(12)]
    );
    fs::write(&path, "return {oops").unwrap();
    assert!(p.send("plugins reload").is_err());
    assert!(
        p.run("get plugin-commands")
            .lines()
            .any(|name| name == "jump")
    );
    fs::write(&path, source.replace("frames=3", "frames=9")).unwrap();
    p.run("plugins reload");
    let scripts = p.handle.snapshot().scripts.unwrap();
    assert_eq!(
        scripts["skip"].as_ref().unwrap().defaults["frames"],
        vcat_controls::PluginValue::Integer(9)
    );
    p.run("plugins reset skip frames");
    p.run("plugins disable skip");
    p.run("save-settings");
    assert_eq!(Config::load().unwrap().plugins, ["compare"]);
    assert!(!Config::load().unwrap().plugin_options.contains_key("skip"));
    assert!(
        !p.run("get plugin-commands")
            .lines()
            .any(|name| name == "jump")
    );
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
    p.run("backstep-rate 24");
    assert_eq!(p.run("get backstep-rate"), "24");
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
    assert_eq!(p.run("get backstep-rate"), "30");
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
    assert_eq!(p.run("get backstep-rate"), "24");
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
