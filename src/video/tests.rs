use super::*;
use crate::frame_index::{FrameIndex, Target};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{env, fs, path::PathBuf, process::Command, thread};
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D11::ID3D11Device,
            Dxgi::{IDXGIAdapter1, IDXGIDevice},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, w},
};

impl Movie {
    fn step(&mut self, delta: i32, display: &mut Presenter) -> Result<(), String> {
        self.step_at(delta, display, None)
    }
}

#[cfg(windows)]
fn adapter_description(display: &Presenter) -> windows::core::Result<String> {
    // SAFETY: The presenter's device is borrowed only while the presenter lives.
    let ptr = display.device();
    let device = unsafe { ID3D11Device::from_raw_borrowed(&ptr) }.unwrap();
    let dxgi = device.cast::<IDXGIDevice>()?;
    let adapter = unsafe { dxgi.GetAdapter()? }.cast::<IDXGIAdapter1>()?;
    let desc = unsafe { adapter.GetDesc1()? };
    let name = String::from_utf16_lossy(&desc.Description);
    Ok(format!(
        "{} flags={:#x}",
        name.trim_end_matches('\0'),
        desc.Flags
    ))
}

#[cfg(windows)]
struct Hidden(HWND);

#[cfg(windows)]
impl Hidden {
    fn new() -> Result<Self, String> {
        // No WS_VISIBLE, activation, desktop capture or app window required.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1120,
                630,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        Ok(Self(hwnd))
    }

    fn presenter(&self) -> Result<Presenter, String> {
        // SAFETY: Hidden owns the live parent on this thread until after drop.
        let mut display = unsafe { Presenter::new(self.0.0 as isize)? };
        display.resize(0, 0, 1120, 630)?;
        assert!(!unsafe { IsWindowVisible(self.0) }.as_bool());
        Ok(display)
    }
}

#[cfg(windows)]
impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

#[cfg(target_os = "macos")]
struct Hidden;

#[cfg(target_os = "macos")]
impl Hidden {
    fn new() -> Result<Self, String> {
        Presenter::metal_available()
            .then_some(Self)
            .ok_or_else(|| "The playback tests require Metal".into())
    }

    fn presenter(&self) -> Result<Presenter, String> {
        Presenter::offscreen(1120, 630)
    }
}

#[cfg(windows)]
const H264: &str = "libopenh264";
#[cfg(target_os = "macos")]
const H264: &str = "libx264";

struct Clip(PathBuf);

impl Clip {
    fn generate(name: &str, options: &[&str]) -> Self {
        let path = env::temp_dir().join(format!("vcat-rewind-{}-{name}.mkv", std::process::id()));
        #[cfg(windows)]
        let ffmpeg = env::var_os("FFMPEG_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .ancestors()
                    .map(|p| p.join(".local/ffmpeg-master-latest-win64-lgpl-shared"))
                    .find(|p| p.is_dir())
            })
            .map(|p| p.join("bin/ffmpeg.exe"))
            .unwrap_or_else(|| PathBuf::from("ffmpeg.exe"));
        #[cfg(target_os = "macos")]
        let ffmpeg = env::var_os("FFMPEG_DIR")
            .map(|p| PathBuf::from(p).join("bin/ffmpeg"))
            .unwrap_or_else(|| PathBuf::from("ffmpeg"));
        let mut command = Command::new(ffmpeg);
        #[cfg(windows)]
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=160x96:r=25:d=4",
            ])
            .args(options);
        #[cfg(target_os = "macos")]
        if options.contains(&H264) && !options.contains(&"-bf") {
            // Keep the same IP-only frame type and random-access pattern as OpenH264.
            command.args(["-bf", "0", "-sc_threshold", "0"]);
        }
        let result = command.arg(&path).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Self(path)
    }
}

fn wait_index(index: &mut FrameIndex) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while index.target.is_some() {
        assert!(Instant::now() < deadline, "index did not finish");
        index.poll()?;
        if index.target.is_some() {
            thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

fn remove_test_cache(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(path.extension().unwrap(), "vci");
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}

#[test]
fn opening_with_a_saved_position_presents_only_the_selected_picture() -> Result<(), String> {
    let clip = Clip::generate("saved-start", &["-c:v", "ffv1", "-g", "25"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    for (saved, expected) in [
        (Some(1_040_000), 1_040_000),
        (None, 0),
        (Some(9_000_000), 0),
    ] {
        let (decoder, first) = Movie::read_first(&clip.0, false, display.decoder_device())?;
        let before = display.present_count()?;
        let movie = Movie::from_first(decoder, first, &config, saved, display)?;
        assert_eq!(movie.current().unwrap().us, expected);
        let deadline = Instant::now() + Duration::from_secs(2);
        while display.present_pending() {
            assert!(Instant::now() < deadline, "pending presentation");
            display.pump()?;
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(display.present_count()?.wrapping_sub(before), 1);
    }
    Ok(())
}

#[test]
fn index_matches_decoded_order_and_resumes_in_a_duplicate_group() -> Result<(), String> {
    for (name, options) in [
        ("h264", &["-c:v", H264, "-g", "50"][..]),
        ("bframes", &["-c:v", "mpeg4", "-bf", "2", "-g", "12"][..]),
        (
            "dupes",
            &[
                "-vf",
                "setpts=floor(N/2)*2+floor(N/6)",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "ffv1",
                "-g",
                "3",
            ][..],
        ),
    ] {
        let clip = Clip::generate(&format!("index-{name}"), options);
        let dir = clip.0.with_extension("frame-index");
        fs::create_dir(&dir).unwrap();
        let mut full = Decoder::open_worker(&clip.0)?;
        let mut reference = Vec::new();
        while let Some(frame) = full.next_frame()? {
            reference.push(frame.pts_us);
        }
        let mut first = FrameIndex::default();
        assert_eq!(first.len(), 0);
        first.request_with_cache(&clip.0, Target::Number(50), Some(dir.clone()))?;
        wait_index(&mut first)?;
        assert_eq!(first.len(), 50);
        drop(first);
        // A hit loads the entire saved prefix despite an earlier target.
        let mut reopened = FrameIndex::default();
        reopened.request_with_cache(&clip.0, Target::Number(2), Some(dir.clone()))?;
        wait_index(&mut reopened)?;
        assert_eq!(reopened.len(), 50);
        reopened.request_with_cache(&clip.0, Target::Number(101), Some(dir.clone()))?;
        wait_index(&mut reopened)?;
        assert_eq!(reopened.len() as usize, reference.len());
        for (i, &us) in reference.iter().enumerate() {
            let repeat = reference[..i]
                .iter()
                .rev()
                .take_while(|&&p| p == us)
                .count();
            assert_eq!(
                reopened.time(i as u64 + 1),
                Some((us, repeat)),
                "{name} frame {i}"
            );
            assert_eq!(reopened.number(us, repeat), Some(i as u64 + 1));
        }
        let mut private = FrameIndex::default();
        private.request_with_cache(&clip.0, Target::Number(2), None)?;
        wait_index(&mut private)?;
        assert_eq!(private.len(), 2);
        private.release_idle();
        private.request_with_cache(&clip.0, Target::Number(51), None)?;
        wait_index(&mut private)?;
        assert_eq!(private.time(51).unwrap().0, reference[50]);
        drop(private);
        remove_test_cache(&dir);
    }
    Ok(())
}

#[test]
#[ignore = "requires VCAT_INDEX_FIXTURES pointing to a directory of short video clips"]
fn measure_rewind_index_compatibility() -> Result<(), String> {
    let folder = env::var_os("VCAT_INDEX_FIXTURES").unwrap();
    let mut clips = 0;
    let mut frames = 0;
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let mut normal = Decoder::open_worker(&path)?;
        let mut index = FrameIndex::default();
        index.request(&path, Target::Number(u64::MAX), false)?;
        wait_index(&mut index)?;
        let mut stamp = None;
        let mut count = 0;
        while let Some(frame) = normal.next_frame()? {
            count += 1;
            stamp = Some(Stamp::next(stamp, frame.pts_us));
            assert_eq!(
                index.time(count),
                stamp.map(|s| (s.us, s.repeat)),
                "{path:?} frame {count}"
            );
        }
        assert!(count > 0);
        assert_eq!(index.len(), count, "{path:?}");
        clips += 1;
        frames += count;
    }
    assert!(clips > 0);
    eprintln!("Matched {frames} timestamps from {clips} files");
    Ok(())
}

#[test]
#[ignore = "requires VCAT_REVERSE_PROBE, a 30 fps clip, and VCAT_INDEX_TARGET, a one-based frame"]
fn measure_rewind_frame_seek() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let target = env::var("VCAT_INDEX_TARGET")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!(target > 2);
    let dir = env::temp_dir().join(format!("vcat-index-probe-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    for reopen in [false, true] {
        let mut movie = Movie::open(&path, &Config::default(), display)?;
        let mut index = FrameIndex::default();
        let start = Instant::now();
        let request = if reopen { 2 } else { target };
        index.request_with_cache(&path, Target::Number(request), Some(dir.clone()))?;
        wait_index(&mut index)?;
        let elapsed = start.elapsed();
        assert_eq!(index.len(), target);
        let (us, k) = index.time(target).unwrap();
        movie.seek_occurrence(us, k, Some(target), display)?;
        let total = start.elapsed();
        at(
            &movie,
            target,
            ((target as i64 - 1) * 1_000_000 + 15) / 30,
            0,
        );
        eprintln!(
            "{:?} hw={} frame={target} reopen={reopen} index={elapsed:.2?} index+seek={total:.2?}",
            movie.size,
            movie.decoder.hardware()
        );
    }
    remove_test_cache(&dir);
    Ok(())
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn at(movie: &Movie, n: u64, us: i64, repeat: usize) {
    let current = movie.current().unwrap();
    assert_eq!(
        (current.number, current.us, current.occurrence()),
        (Some(n), us, repeat)
    );
}

fn idle(movie: &mut Movie, display: &mut Presenter) {
    let mut turns = 0;
    while movie.preroll_pending() {
        let before = movie.current().unwrap().stamp();
        movie.preroll(display);
        assert_eq!(movie.current().unwrap().stamp(), before);
        assert!(movie.reverse.retained() <= movie.decoder.rewind_slots());
        turns += 1;
        assert!(turns < 1000, "idle work did not stop");
    }
}

#[test]
fn reverse_after_time_seek_matches_forward_pixels_across_duplicate_keyframes() -> Result<(), String>
{
    let clip = Clip::generate(
        "vfr-array",
        &[
            "-vf",
            "setpts=floor(N/2)*2+floor(N/6)",
            "-fps_mode",
            "passthrough",
            "-c:v",
            H264,
            "-g",
            "31",
            "-b:v",
            "1M",
        ],
    );
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let png = clip.0.with_extension("png");
    let capture = |display: &Presenter| -> Result<Vec<u8>, String> {
        display.save_png(&png)?;
        let bytes = fs::read(&png).unwrap();
        fs::remove_file(&png).unwrap();
        Ok(bytes)
    };
    let mut reference = Vec::new();
    {
        let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
        for i in 0..92 {
            if i != 0 {
                movie.step(1, display)?;
            }
            reference.push((movie.current().unwrap().stamp(), capture(display)?));
        }
    }
    assert_eq!(reference[30].0.us, reference[31].0.us);
    assert!(reference[30].1 != reference[31].1);
    let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    let mut slots = 6;
    movie.set_history_budget(slots * bytes);
    let target = reference.last().unwrap().0;
    movie.seek_occurrence(target.us, target.repeat, None, display)?;
    assert!(movie.current().unwrap().number.is_none());
    assert_eq!(movie.reverse.retained(), 0);
    for i in (0..reference.len()).rev() {
        if i == 77 {
            movie.identify_current(i as u64 + 1);
        }
        if i == 64 {
            movie.step(3, display)?;
            movie.step(-3, display)?;
        }
        if matches!(i, 58 | 49 | 25 | 19) {
            slots = match i {
                58 => 2,
                25 => 0,
                _ => 6,
            };
            movie.set_history_budget(slots * bytes);
        }
        let current = movie.current().unwrap();
        assert_eq!(current.stamp(), reference[i].0, "wrong stamp at {i}");
        assert!(capture(display)? == reference[i].1, "wrong pixels at {i}");
        if i <= 77 {
            assert_eq!(current.number, Some(i as u64 + 1));
        }
        assert!(movie.history.extra_bytes() <= slots * bytes);
        assert!(
            movie.reverse.retained() <= slots.min(movie.decoder.rewind_slots()),
            "frame {i}, {} borrowed slices for {slots} history slots",
            movie.reverse.retained()
        );
        if !(35..44).contains(&i) {
            idle(&mut movie, display);
        }
        if i > 0 {
            movie.step(-1, display)?;
        }
    }
    // Refill past the cached future after a borrowed slice displaced
    // the old tail. Check the occurrence as well as the resulting pixels.
    movie.step(45, display)?;
    at(&movie, 46, reference[45].0.us, reference[45].0.repeat);
    assert!(capture(display)? == reference[45].1);
    Ok(())
}

#[test]
fn duplicate_pts_seek_and_reverse_with_and_without_history() -> Result<(), String> {
    let clip = Clip::generate(
        "duplicates",
        &[
            "-vf",
            "setpts=floor(N/2)*2",
            "-fps_mode",
            "passthrough",
            "-c:v",
            "ffv1",
            "-g",
            "20",
        ],
    );
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    for slots in [0, 5] {
        let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
        let bytes = movie.current().unwrap().image.bytes();
        movie.set_history_budget(bytes * slots);
        assert_eq!(movie.known_time(0), None);
        assert_eq!(movie.known_time(1), Some(0));
        assert_eq!(movie.known_time(2), None);
        assert!(!movie.preroll_pending());
        movie.seek(2_560_000, display)?;
        assert_eq!(movie.current().unwrap().number, None);
        movie.step(3, display)?;
        if slots > 0 {
            movie.step(-2, display)?;
        }
        let n = if slots > 0 { 66 } else { 68 };
        movie.identify_current(0);
        movie.identify_current(1);
        assert_eq!(movie.current().unwrap().number, None);
        movie.identify_current(n);
        movie.identify_current(n + 1);
        at(movie, n, (n as i64 - 1) / 2 * 80_000, 1);
        // Seeking here did not build the prefix. The other picture at
        // the same PTS still occupies a slot, with no time between them.
        let second = movie.current().unwrap().stamp();
        let first = Stamp {
            repeat: 0,
            ..second
        };
        assert_eq!(movie.keep_from(second, None, 1), first);
        assert_eq!(
            movie.keep_from(second, Some(n), 5),
            movie.keep_from(first, None, 4)
        );
        movie.step(4, display)?;
        at(movie, n + 4, (n as i64 + 3) / 2 * 80_000, 1);
        let refills = movie.refills;
        movie.seek_occurrence(2_640_000, 1, Some(68), display)?;
        at(movie, 68, 2_640_000, 1);
        assert_eq!(movie.refills - refills, usize::from(slots == 0));
        movie.seek_occurrence(2_560_000, 1, Some(66), display)?;
        at(movie, 66, 2_560_000, 1);
        assert_eq!(movie.known_time(2), None);
        movie.step(6, display)?;
        at(movie, 72, 2_800_000, 1);
        for n in (45..72).rev() {
            movie.step(-1, display)?;
            at(movie, n, (n as i64 - 1) / 2 * 80_000, (n as usize - 1) % 2);
            idle(movie, display);
            assert!(movie.history.extra_bytes() <= slots * bytes);
        }
        assert_eq!(movie.preroll_hits > 0, slots > 0);
        movie.step(5, display)?;
        at(movie, 50, 1_920_000, 1);
        movie.seek_occurrence(0, 1, Some(2), display)?;
        at(movie, 2, 0, 1);
        movie.step(-1, display)?;
        at(movie, 1, 0, 0);
        movie.step(85, display)?;
        at(movie, 86, 3_360_000, 1);
        let before = movie.refills;
        movie.step(-72, display)?;
        at(movie, 14, 480_000, 1);
        assert_eq!(movie.refills, before + 1);
        movie.step(-1000, display)?;
        at(movie, 1, 0, 0);
        movie.step(1000, display)?;
        at(movie, 100, 3_920_000, 1);
        // Choosing the first of two equal timestamps adds a picture to
        // the staging window and disconnects all earlier decoder slices.
        let target = movie.current().unwrap().stamp();
        for count in [0, 9, 10, 11] {
            assert_eq!(
                movie.keep_from(target, Some(100), count),
                movie.known_stamp(100 - count as u64).unwrap()
            );
        }
    }
    Ok(())
}

#[test]
fn repeated_pts_spanning_random_access_points() -> Result<(), String> {
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    for gap in ["1", "3", "7"] {
        let clip = Clip::generate(
            "keyframes",
            &[
                "-vf",
                "setpts=floor(N/2)*2",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "ffv1",
                "-g",
                gap,
            ],
        );
        for slots in [0, 4] {
            let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
            movie.set_history_budget(movie.current().unwrap().image.bytes() * slots);
            movie.step(2, display)?;
            movie.seek(160_000, display)?;
            assert_eq!(movie.current().unwrap().occurrence(), 0);
            assert!(movie.known_time(4).is_none_or(|us| us == 80_000));
            movie.seek(0, display)?;
            movie.step(41, display)?;
            for n in (1..42).rev() {
                movie.step(-1, display)?;
                at(movie, n, (n as i64 - 1) / 2 * 80_000, (n as usize - 1) % 2);
                idle(movie, display);
            }
        }
    }
    Ok(())
}

#[test]
fn rewinding_an_unindexed_seek_recognizes_the_first_picture() -> Result<(), String> {
    let clip = Clip::generate("unindexed", &["-c:v", "mpeg4", "-bf", "2", "-g", "35"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    for slots in [4, 7] {
        let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
        let bytes = movie.current().unwrap().image.bytes();
        movie.set_history_budget(slots * bytes);
        movie.seek(88 * 40_000, display)?;
        assert_eq!(movie.current().unwrap().number, None);
        movie.prepare_rewind();
        for n in (0..88).rev() {
            idle(&mut movie, display);
            movie.step(-1, display)?;
            assert_eq!(movie.current().unwrap().us, n * 40_000);
            assert!(movie.history.extra_bytes() <= slots * bytes);
        }
        at(&movie, 1, 0, 0);
        assert!(!movie.preroll_pending());
        movie.step(1, display)?;
        at(&movie, 2, 40_000, 0);
        movie.step(11, display)?;
        at(&movie, 13, 12 * 40_000, 0);
    }

    // The first two pictures share timestamp zero. Stop after both.
    let clip = Clip::generate(
        "unindexed-pairs",
        &[
            "-vf",
            "setpts=floor(N/2)*2",
            "-fps_mode",
            "passthrough",
            "-c:v",
            H264,
            "-g",
            "32",
            "-b:v",
            "1M",
        ],
    );
    let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    movie.set_history_budget(6 * bytes);
    movie.seek(84 * 40_000, display)?;
    assert_eq!(movie.current().unwrap().number, None);
    movie.prepare_rewind();
    for n in (0..84).rev() {
        idle(&mut movie, display);
        movie.step(-1, display)?;
        let sample = movie.current().unwrap();
        assert_eq!(sample.us, n / 2 * 80_000);
        assert_eq!(sample.occurrence(), n as usize % 2);
        if n > 0 {
            assert_ne!(sample.number, Some(1));
        }
    }
    at(&movie, 1, 0, 0);
    assert!(!movie.preroll_pending());
    movie.step(1, display)?;
    at(&movie, 2, 0, 1);
    movie.step(11, display)?;
    at(&movie, 13, 6 * 80_000, 0);
    Ok(())
}

#[test]
fn b_frames_reverse_at_partial_and_full_idle_boundaries() -> Result<(), String> {
    let clip = Clip::generate("reordered", &["-c:v", "mpeg4", "-bf", "2", "-g", "80"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    for turns in [0, 1, 50, 53, 60, 200] {
        movie.set_history_budget(6 * bytes);
        movie.seek(0, display)?;
        movie.step(60, display)?;
        for _ in 0..6 {
            movie.step(-1, display)?;
        }
        for _ in 0..turns {
            movie.preroll(display);
        }
        at(movie, 55, 2_160_000, 0);
        if turns == 53 {
            movie.set_history_budget(0);
        }
        movie.step(8, display)?;
        at(movie, 63, 2_480_000, 0);
        movie.step(-1, display)?;
        movie.step(-1, display)?;
        movie.preroll(display);
        movie.play();
        idle(movie, display);
        movie.pause();
        movie.step(9, display)?;
        at(movie, 70, 2_760_000, 0);
    }
    movie.step(-1, display)?;
    movie.step(-1, display)?;
    movie.preroll(display);
    movie.set_history_budget(0);
    idle(movie, display);
    movie.step(-1, display)?;
    at(movie, 67, 2_640_000, 0);
    movie.step(5, display)?;
    at(movie, 72, 2_840_000, 0);
    Ok(())
}

#[test]
fn sparse_vfr_preroll_preserves_nearest_predecessor() -> Result<(), String> {
    let clip = Clip::generate(
        "sparse",
        &[
            "-vf",
            "select='not(mod(n,25))'",
            "-fps_mode",
            "passthrough",
            "-c:v",
            "ffv1",
        ],
    );
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    for slots in [0, 2] {
        let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
        movie.set_history_budget(movie.current().unwrap().image.bytes() * slots);
        movie.step(3, display)?;
        for n in [3, 2, 1] {
            movie.step(-1, display)?;
            at(movie, n, (n as i64 - 1) * 1_000_000, 0);
            idle(movie, display);
        }
        movie.step(3, display)?;
        at(movie, 4, 3_000_000, 0);
    }
    Ok(())
}

#[test]
fn small_history_keeps_exact_neighbors_across_idle_scans_and_direction_changes()
-> Result<(), String> {
    let clip = Clip::generate("narrow", &["-c:v", H264, "-b:v", "1M", "-g", "80"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    for slots in [2, 6] {
        movie.set_history_budget(slots * bytes);
        movie.seek(0, display)?;
        movie.step(70, display)?;
        movie.step(-1, display)?;
        movie.step(-1, display)?;
        idle(movie, display);
        at(movie, 69, 2_720_000, 0);
        assert!(movie.history.extra_bytes() <= slots * bytes);
        let first = movie.history.first().unwrap().number;
        if movie.decoder.rewind_slots() > 0 {
            // A spare decoder surface extends the front by one picture.
            assert_eq!(first, Some(70 - slots as u64));
        } else {
            // No borrowed slots (including VideoToolbox). At the front, the
            // staged history replaces the full window. Otherwise it stays
            // separate until the cursor reaches that boundary.
            let tail = if slots == 2 { 69 } else { 71 };
            assert_eq!(first, Some(tail - slots as u64));
            assert_eq!(movie.reverse.retained(), 0);
        }
        movie.step(1, display)?;
        at(movie, 70, 2_760_000, 0);
        movie.step(3, display)?;
        at(movie, 73, 2_880_000, 0);
        for n in (24..73).rev() {
            movie.step(-1, display)?;
            idle(movie, display);
            at(movie, n, (n as i64 - 1) * 40_000, 0);
            assert!(movie.history.extra_bytes() <= slots * bytes);
        }
        movie.step(8, display)?;
        at(movie, 32, 1_240_000, 0);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn videotoolbox_seeks_to_the_indexed_key_with_negative_dts() -> Result<(), String> {
    // MP4 with B frames can have a negative first DTS. The presentation
    // index still identifies the unique keyframe at 1.92 s (picture 49).
    let clip = Clip::generate(
        "vt-indexed-key",
        &[
            "-c:v",
            H264,
            "-g",
            "48",
            "-bf",
            "3",
            "-b_strategy",
            "0",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mp4",
        ],
    );
    let display = &mut Presenter::offscreen(320, 192)?;
    let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
    assert!(movie.decoder.hardware() && movie.decoder.can_prune());
    let budget = 4 * movie.current().unwrap().image.bytes();
    movie.set_history_budget(budget);
    movie.step(56, display)?;
    assert_eq!(movie.history.before(), 4);
    movie.prepare_rewind();
    assert!(movie.preroll_pending());
    movie.preroll(display);
    assert_eq!(movie.reverse.scan_start(), Some(1_920_000));
    let mut scans = 0;
    for n in (44..57).rev() {
        while movie.preroll_pending() {
            movie.preroll(display);
            scans += 1;
            assert!(scans < 200, "unexpected rescan while crossing the keyframe");
        }
        movie.step(-1, display)?;
        at(&movie, n, (n as i64 - 1) * 40_000, 0);
        assert!(movie.history.extra_bytes() <= budget);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn videotoolbox_prunes_only_the_unused_prefix_without_borrowing_surfaces() -> Result<(), String> {
    let clip = Clip::generate(
        "vt-pruning",
        &[
            "-c:v",
            H264,
            "-g",
            "48",
            "-bf",
            "3",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
        ],
    );
    let display = &mut Presenter::offscreen(320, 192)?;
    let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
    assert!(movie.decoder.hardware() && movie.decoder.can_prune());
    assert_eq!(movie.decoder.rewind_slots(), 0);
    let budget = 4 * movie.current().unwrap().image.bytes();
    movie.set_history_budget(budget);
    let mut frames = Vec::new();
    for _ in 1..90 {
        frames.push(readback(display)?);
        movie.step(1, display)?;
    }
    let mut pruned = false;
    let mut count = 0;
    movie.prepare_rewind();
    for (i, frame) in frames.iter().enumerate().rev() {
        while movie.preroll_pending() {
            movie.preroll(display);
            pruned |= movie.reverse.pruned_scan();
            assert_eq!(movie.reverse.retained(), 0);
            assert!(movie.history.extra_bytes() <= budget);
            count += 1;
            assert!(count < 3_000, "preroll did not terminate");
        }
        movie.step(-1, display)?;
        at(&movie, i as u64 + 1, i as i64 * 40_000, 0);
        assert!(movie.history.extra_bytes() <= budget);
        assert!(
            readback(display)? == *frame,
            "wrong pixels at frame {}",
            i + 1
        );
    }
    assert!(pruned, "expected a non-reference prefix to be skipped");
    Ok(())
}

fn readback(display: &Presenter) -> Result<Vec<u8>, String> {
    let png = env::temp_dir().join(format!(
        "vcat-reverse-pixels-{}-{:?}.png",
        std::process::id(),
        thread::current().id()
    ));
    display.save_png(&png)?;
    let bytes = fs::read(&png).map_err(|e| e.to_string());
    fs::remove_file(&png).map_err(|e| e.to_string())?;
    bytes
}

#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with at least 350 frames"]
fn measure_rewind_pixels() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let mut config = Config::default();
    if let Ok(value) = env::var("VCAT_REVERSE_MIB") {
        config.frame_limit_mib = value.parse::<usize>().map_err(|e| e.to_string())?;
    }
    let mut movie = Movie::open(&path, &config, display)?;
    // Include successive pictures on both sides of common GOP boundaries.
    let selected = [
        11, 35, 57, 80, 115, 119, 120, 121, 122, 136, 159, 176, 179, 180, 181, 182, 187, 202, 221,
        234, 239, 240, 241, 242, 255, 278, 291, 299, 300, 301, 302, 315, 337, 341, 349,
    ];
    let mut samples = Vec::new();
    let mut stamps = vec![movie.current().unwrap().stamp()];
    for n in 2..=350 {
        movie.step(1, display)?;
        stamps.push(movie.current().unwrap().stamp());
        if selected.contains(&n) {
            samples.push((n, readback(display)?));
        }
    }
    let target = stamps[349];
    for from_seek in [false, true] {
        if from_seek {
            drop(movie);
            movie = Movie::open(&path, &config, display)?;
            movie.seek_occurrence(target.us, target.repeat, None, display)?;
        }
        let mut previous = samples.iter().rev().peekable();
        for n in (10..350).rev() {
            movie.step(-1, display)?;
            let current = movie.current().unwrap();
            assert_eq!(current.stamp(), stamps[n - 1], "wrong PTS at {n}");
            assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
            if !from_seek || current.number.is_some() {
                assert_eq!(current.number, Some(n as u64));
            }
            if previous.peek().is_some_and(|(index, _)| *index == n) {
                let (_, reference) = previous.next().unwrap();
                assert!(
                    readback(display)? == *reference,
                    "pixel mismatch at frame {n}"
                );
            }
            movie.prepare_rewind();
            let mut turns = 0;
            while movie.preroll_pending() {
                movie.preroll(display);
                turns += 1;
                assert!(turns < 1000);
            }
        }
        assert!(previous.next().is_none());
        assert!(movie.preroll_hits > 0);
        eprintln!(
            "verified {} full-resolution images after seek={from_seek}, {} completed scans",
            selected.len(),
            movie.preroll_hits
        );
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "needs D3D11VA VP9 and the libvpx-vp9 encoder"]
fn vp9_pressure_releases_speculative_slices_without_losing_order() -> Result<(), String> {
    let clip = Clip::generate(
        "surface-pressure",
        &[
            "-c:v",
            "libvpx-vp9",
            "-g",
            "100",
            "-deadline",
            "realtime",
            "-cpu-used",
            "7",
            "-lag-in-frames",
            "0",
        ],
    );
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
    assert!(movie.decoder.hardware());
    let bytes = movie.current().unwrap().image.bytes();
    movie.set_history_budget(10 * bytes);
    movie.step(90, display)?;
    movie.prepare_rewind();
    let slots = movie.rewind_slots(display);
    let original_limit = movie.decoder.rewind_slots();
    assert!(slots > 4);
    assert!(movie.decoder.step_slots() <= 4);
    // Keep two real decoder surfaces alive across seeks, as hidden VP9
    // reference pictures can do. They are outside the inspected range.
    let pressure = [
        movie.decoder.next_frame()?.unwrap(),
        movie.decoder.next_frame()?.unwrap(),
    ];
    for n in (26..=90).rev() {
        movie.step(-1, display)?;
        let mut turns = 0;
        while movie.preroll_pending() {
            movie.preroll(display);
            turns += 1;
            assert!(turns < 150);
            assert!(movie.reverse.retained() <= slots);
            assert!(movie.history.extra_bytes() <= 10 * bytes);
            assert_eq!(
                movie.decoder.rewind_slots(),
                original_limit,
                "discarded scan at {n}"
            );
        }
        at(movie, n, (n - 1) as i64 * 40_000, 0);
    }
    assert!(movie.preroll_hits > 1);
    drop(pressure);
    movie.step(1, display)?;
    at(movie, 27, 26 * 40_000, 0);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA H.264 or HEVC Main, 30 fps, GOP >= 300"]
fn a_sustained_scan_recycles_only_disposable_decoder_outputs() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let mut movie = Movie::open(&path, &config, display)?;
    assert!(movie.decoder.hardware());
    assert_eq!(movie.history.capacity(), 10);
    movie.step(213, display)?;
    let mut expected = Vec::new();
    for n in 215..=290 {
        movie.step(1, display)?;
        if n % 7 == 0 {
            expected.push((n, readback(display)?));
        }
    }
    let playback = movie.decoder.playback_slots();
    movie.prepare_rewind();
    let slots = movie.rewind_slots(display);
    assert!(slots >= 15);
    assert!(movie.decoder.step_slots() <= 6);
    // Simulate additional references which survive avcodec_flush_buffers.
    // Never evict an image in the current window to satisfy this pressure.
    let pressure = [
        movie.decoder.next_frame()?.unwrap(),
        movie.decoder.next_frame()?.unwrap(),
    ];
    for n in (215..290).rev() {
        movie.step(-1, display)?;
        at(&movie, n, fixture_time(&path, n as i64), 0);
        if expected.last().is_some_and(|(k, _)| *k == n) {
            assert!(readback(display)? == expected.pop().unwrap().1);
        }
        idle(&mut movie, display);
        assert_eq!(movie.decoder.rewind_slots(), slots, "aborted a scan at {n}");
        assert_eq!(movie.decoder.playback_slots(), playback);
        assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
    }
    assert!(expected.is_empty());
    assert!(movie.preroll_hits >= 2);
    drop(pressure);
    movie.suspend_rewind();
    movie.step(8, display)?;
    at(&movie, 223, fixture_time(&path, 223), 0);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with D3D11VA 4K Main 10, level 5, 30 fps, GOP >= 210"]
fn main10_borrows_only_available_surfaces_and_can_change_direction() -> Result<(), String> {
    let clip = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&clip, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    assert!(movie.decoder.hardware());
    assert_eq!(movie.history.capacity(), 5);
    movie.step(199, display)?;
    movie.prepare_rewind();
    let limit = movie.rewind_slots(display);
    assert!(limit > 13);
    assert!(movie.decoder.step_slots() <= 6);

    // Hold two additional pool slices throughout the first two scans.
    let pressure = [
        movie.decoder.next_frame()?.unwrap(),
        movie.decoder.next_frame()?.unwrap(),
    ];
    let pts = |n: u64| ((n - 1) as i64 * 1_000_000 + 15) / 30;
    for n in (151..200).rev() {
        movie.step(-1, display)?;
        idle(movie, display);
        at(movie, n, pts(n), 0);
        assert!(movie.history.extra_bytes() <= 5 * bytes);
        assert!(movie.reverse.retained() <= limit);
        assert_eq!(movie.decoder.rewind_slots(), limit, "aborted a scan at {n}");
    }
    assert!(movie.preroll_hits >= 2);
    drop(pressure);
    movie.suspend_rewind();
    movie.step(13, display)?;
    at(movie, 164, pts(164), 0);
    movie.prepare_rewind();
    for n in (116..164).rev() {
        movie.step(-1, display)?;
        idle(movie, display);
        at(movie, n, pts(n), 0);
    }
    movie.suspend_rewind();
    movie.step(1, display)?;
    at(movie, 117, pts(117), 0);
    Ok(())
}

#[test]
fn a_fast_scan_keeps_the_full_next_window_while_current_slices_are_in_use() -> Result<(), String> {
    let clip = Clip::generate("held-windows", &["-c:v", H264, "-g", "100"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    movie.set_history_budget(bytes * 10);
    movie.step(90, display)?;
    movie.prepare_rewind();
    let slots = movie.rewind_slots(display);
    if slots < 2 {
        return Ok(());
    }
    movie.step(-1, display)?;
    movie.prepare_rewind();
    movie.preroll(display);
    movie.suspend_rewind();
    assert!(
        !movie.preroll_pending(),
        "release must stop speculative decoding"
    );
    movie.step(1, display)?;
    at(movie, 91, 90 * 40_000, 0);
    let mut windows = 0;
    for n in (26..=90).rev() {
        movie.step(-1, display)?;
        movie.prepare_rewind();
        let before = movie.prerolls;
        let mut turns = 0;
        while movie.preroll_pending() {
            movie.preroll(display);
            turns += 1;
            assert!(
                turns < 150,
                "idle work should stop when the next window is full"
            );
            assert!(movie.reverse.retained() <= slots);
            assert!(movie.history.extra_bytes() <= 10 * bytes);
        }
        at(movie, n, (n - 1) as i64 * 40_000, 0);
        if movie.prerolls > before {
            assert_eq!(movie.history.before(), 10);
            assert_eq!(
                movie.reverse.retained(),
                slots,
                "short window before frame {n}"
            );
            windows += 1;
        }
    }
    assert!(windows >= 2);
    Ok(())
}

#[test]
fn repeated_backsteps_share_the_held_window_even_without_idle_time() -> Result<(), String> {
    let clip = Clip::generate("burst", &["-c:v", H264, "-g", "100"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    movie.set_history_budget(10 * bytes);
    movie.step(90, display)?;
    movie.prepare_rewind();
    let slots = movie.rewind_slots(display);
    movie.suspend_rewind();
    for n in (26..=90).rev() {
        movie.step(-1, display)?;
        at(movie, n, (n - 1) as i64 * 40_000, 0);
        if n == 90 {
            assert!(!movie.preroll_pending(), "a single tap must stay cheap");
        } else if n == 89 {
            assert_eq!(movie.rewind_slots(display), slots);
        }
        assert!(movie.history.extra_bytes() <= bytes * 10);
        assert!(movie.reverse.retained() <= movie.decoder.rewind_slots());
    }
    movie.step(1, display)?;
    at(movie, 27, 26 * 40_000, 0);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "needs the libvpx-vp9 encoder and a D3D11VA VP9 decoder"]
fn forward_decode_reclaims_oldest_outputs_under_surface_pressure() -> Result<(), String> {
    use std::collections::VecDeque;

    let clip = Clip::generate(
        "recycle-playback",
        &[
            "-c:v",
            "libvpx-vp9",
            "-g",
            "100",
            "-deadline",
            "realtime",
            "-cpu-used",
            "7",
            "-lag-in-frames",
            "0",
        ],
    );
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let (mut decoder, first) = Movie::read_first(&clip.0, true, display.decoder_device())?;
    let slots = decoder.playback_slots();
    assert!(slots > 4);
    // Leave two unrelated slices pinned, then request a full playback
    // window. The callback must free disposable frames without failing
    // the decode or breaking the order of the surviving suffix.
    let pinned = [first, decoder.next_frame()?.unwrap()];
    let mut recent = VecDeque::new();
    let mut recycled = 0;
    for n in 3u64..=100 {
        let previous = recent.len();
        let frame = decoder.next_frame_recycling(&mut recent)?.unwrap();
        recycled += previous - recent.len();
        assert_eq!(frame.pts_us, (n - 1) as i64 * 40_000);
        assert!(frame.d3d11().is_some());
        recent.push_back((n, frame));
        if recent.len() > slots {
            recent.pop_front();
        }
        for ((number, sample), expected) in recent.iter().rev().zip((1..=n).rev()) {
            assert_eq!(*number, expected);
            assert_eq!(sample.pts_us, (expected - 1) as i64 * 40_000);
            assert!(sample.d3d11().is_some());
        }
    }
    assert!(recycled > 0);
    assert!(decoder.next_frame_recycling(&mut recent)?.is_none());
    assert!(pinned.iter().all(|f| f.d3d11().is_some()));
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "set VCAT_REVERSE_PROBE to a 4K 30 fps GOP 300 MP4 with D3D11VA support"]
fn long_playback_hands_recent_frames_to_rewind_and_honors_budget_changes() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&path, &Config::default(), display)?;
    let limit = Config::default().frame_limit_mib * 1024 * 1024;
    let pts = |n: u64| (((n - 1) * 1_000_000 + 15) / 30) as i64;
    let mut expected = Vec::new();
    movie.clock = Some((Instant::now(), 12_000_000));
    for n in 2..=303 {
        assert_eq!(movie.tick(display, None)?, Some(Duration::ZERO));
        at(movie, n, pts(n), 0);
        assert!(movie.history.extra_bytes() <= limit);
        assert!(movie.reverse.retained() <= movie.decoder.playback_slots());
        if n == 35 {
            // The indexed long GOP is known well before its first reversal.
            // Avoid trimming and then re-allocating two copies just before it.
            assert!(movie.reverse.retained() >= 5);
            assert_eq!(movie.history.before(), 1);
        }
        if n == 230 {
            assert!(movie.reverse.retained() >= 5);
            movie.set_history_budget(0);
            assert_eq!(movie.history.extra_bytes(), 0);
            assert_eq!(movie.reverse.retained(), 0);
            movie.set_history_budget(limit);
        }
        // Do not drop the previous GOP just as the next one begins.
        if n >= 289 {
            assert!(movie.reverse.retained() >= 5, "lost history at {n}");
        }
        if [291, 294, 298, 299, 300, 301].contains(&n) {
            expected.push((n, readback(display)?));
        }
    }
    movie.pause();
    let recent = movie.reverse.retained();
    let capacity = movie.history.capacity();
    assert!((5..=2 * (capacity + 1)).contains(&recent));
    if movie.decoder.playback_slots() > capacity + 1 {
        assert!(
            recent > capacity + 1,
            "lost the tail across the GOP boundary"
        );
    }
    assert_eq!(movie.history.before(), 1);
    let hits = movie.cache_hits;
    movie.step(-1, display)?;
    assert_eq!(movie.cache_hits, hits + 1);
    assert!(!movie.preroll_pending());
    assert_eq!(movie.reverse.retained(), recent - 2);
    movie.prepare_rewind();
    for n in (286..=301).rev() {
        idle(movie, display);
        movie.step(-1, display)?;
        at(movie, n, pts(n), 0);
        if expected.last().is_some_and(|(number, _)| *number == n) {
            let (_, pixels) = expected.pop().unwrap();
            assert!(readback(display)? == pixels, "different image at frame {n}");
        }
        assert!(movie.history.extra_bytes() <= limit);
    }
    assert!(expected.is_empty());
    movie.step(1, display)?;
    at(movie, 287, pts(287), 0);
    assert_eq!(movie.reverse.retained(), 0);
    movie.seek(0, display)?;
    assert_eq!(movie.current().unwrap().us, 0);
    assert_eq!(movie.reverse.retained(), 0);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "set VCAT_REVERSE_PROBE to a 4K 30 fps GOP 480 MP4 with D3D11VA support"]
fn deep_time_seek_keeps_adjacent_outputs_only_while_inspecting() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&path, &Config::default(), display)?;
    let limit = Config::default().frame_limit_mib * 1024 * 1024;
    let pts = |n: u64| (((n - 1) * 1_000_000 + 15) / 30) as i64;
    let deep = pts(950);
    movie.restore_position(deep, display)?;
    assert_eq!(movie.current().unwrap().us, deep);
    assert_eq!(movie.reverse.retained(), 0);
    movie.seek(pts(30), display)?;
    assert_eq!(movie.reverse.retained(), 0);
    // Keep two outputs alive across the seek. The decoder may recycle
    // only the oldest slices from the new jump.
    let held = [
        movie.decoder.next_frame()?.unwrap(),
        movie.decoder.next_frame()?.unwrap(),
    ];
    movie.seek(deep, display)?;
    assert_eq!(movie.current().unwrap().us, deep);
    assert!(movie.current().unwrap().number.is_none());
    assert!(movie.decoder.rewind_slots() >= 4);
    assert!(movie.decoder.step_slots() > 0);
    assert!(movie.reverse.retained() > movie.decoder.step_slots());
    assert!(movie.reverse.retained() <= movie.decoder.rewind_slots());
    drop(held);
    let cached = movie.history.before() + movie.reverse.retained();
    let hits = movie.cache_hits;
    movie.prepare_rewind();
    for n in (950 - cached as u64 - 3..950).rev() {
        idle(movie, display);
        movie.step(-1, display)?;
        assert_eq!(movie.current().unwrap().us, pts(n));
        assert!(movie.history.extra_bytes() <= limit);
    }
    assert!(movie.cache_hits >= hits + cached);
    movie.step(1, display)?;
    assert_eq!(movie.current().unwrap().us, pts(948 - cached as u64));
    assert_eq!(movie.reverse.retained(), 0);

    // The checked key sits just outside the uploaded history.
    let edge = 482 + movie.history.capacity() as u64;
    movie.seek(pts(edge), display)?;
    assert_eq!(movie.reverse.retained(), 1);
    assert_eq!(movie.history.before() as u64, edge - 482);
    movie.prepare_rewind();
    for n in (481..edge).rev() {
        movie.step(-1, display)?;
        assert_eq!(movie.current().unwrap().us, pts(n));
        assert!(movie.history.extra_bytes() <= limit);
    }

    // This first scan still crosses the preceding GOP. Once even
    // the widest scan fits on this side, keep no extra surfaces.
    movie.seek(pts(506), display)?;
    assert!(movie.reverse.retained() > movie.decoder.step_slots());
    assert!(movie.reverse.retained() <= movie.decoder.rewind_slots());
    let beyond = 2 * movie.history.capacity() + movie.decoder.rewind_slots() + 2;
    movie.seek(pts(481 + beyond as u64), display)?;
    assert_eq!(movie.reverse.retained(), 0);

    movie.seek(0, display)?;
    movie.step(469, display)?;
    assert_eq!(movie.reverse.retained(), movie.decoder.step_slots());
    movie.play();
    assert_eq!(movie.reverse.retained(), 0);
    movie.seek(deep, display)?;
    assert!(movie.playing());
    assert_eq!(movie.reverse.retained(), 0);
    movie.pause();
    movie.seek(0, display)?;
    movie.seek(deep, display)?;
    assert!(movie.reverse.retained() > 0);
    movie.set_history_budget(0);
    assert_eq!(movie.history.extra_bytes(), 0);
    assert_eq!(movie.reverse.retained(), 0);
    movie.seek(pts(470), display)?;
    assert_eq!(movie.reverse.retained(), 0);
    assert_eq!(movie.history.extra_bytes(), 0);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "set VCAT_REVERSE_PROBE to a 4K 30 fps VP9 GOP 300 IP stream with D3D11VA support"]
fn vp9_scans_use_the_surface_released_during_decode() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&path, &Config::default(), display)?;
    let pts = |n: i64| ((n - 1) * 1_000_000 + 15) / 30;
    movie.seek(pts(890), display)?;
    assert!(movie.decoder.hardware());
    movie.prepare_rewind();
    let mut checked = 0;
    for n in (807..890).rev() {
        let scans = movie.prerolls;
        let mut turns = 0;
        while movie.preroll_pending() && movie.prerolls == scans {
            movie.preroll(display);
            turns += 1;
            assert!(turns < 500);
        }
        if movie.prerolls > scans {
            // VP9 can release a reference while processing a packet.
            // Waiting for the actual allocation saves one more output.
            let window = movie.history.before() + movie.reverse.retained();
            assert!(window >= 20, "only {window} adjacent pictures at {n}");
            if checked == 0 {
                assert_eq!(
                    window,
                    movie.history.capacity() + movie.decoder.rewind_slots()
                );
            }
            checked += 1;
        }
        movie.step(-1, display)?;
        assert_eq!(movie.current().unwrap().us, pts(n));
    }
    assert!(checked >= 3);
    movie.step(1, display)?;
    assert_eq!(movie.current().unwrap().us, pts(808));
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "set VCAT_REVERSE_PROBE to a 4K 30 fps VP9 GOP 480 IP stream with D3D11VA support"]
fn vp9_shared_references_leave_room_for_previous_gop_outputs() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&path, &Config::default(), display)?;
    assert!(movie.decoder.hardware());
    movie.clock = Some((Instant::now(), 20_000_000));
    for n in 2..=483 {
        assert_eq!(movie.tick(display, None)?, Some(Duration::ZERO));
        assert!(movie.reverse.retained() <= movie.decoder.playback_slots());
        if n == 469 || n == 483 {
            // A reference picture can fill several VP9 slots. Near the
            // end of this GOP at least twelve distinct outputs still fit
            // in FFmpeg's 14-surface pool, including the current picture.
            assert!(movie.reverse.retained() >= 12, "early eviction at {n}");
        }
    }
    movie.pause();
    let recent = movie.reverse.retained();
    movie.step(-1, display)?;
    assert_eq!(movie.reverse.retained(), recent - 2);
    assert!(movie.reverse.retained() <= movie.decoder.rewind_slots());
    movie.step(1, display)?;
    at(movie, 483, (482 * 1_000_000 + 15) / 30, 0);
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "set VCAT_REVERSE_PROBE to a 4K 30 fps GOP 480 MP4 with D3D11VA support"]
fn late_playback_keeps_the_previous_gop_across_the_keyframe() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let limit = config.frame_limit_mib * 1024 * 1024;
    let pts = |n: u64| (((n - 1) * 1_000_000 + 15) / 30) as i64;
    for review in [false, true] {
        let movie = &mut Movie::open(&path, &config, display)?;
        let capacity = movie.history.capacity();
        let mut expected = Vec::new();
        movie.review_mode = review;
        movie.clock = Some((Instant::now(), 20_000_000));
        for n in 2..=483 {
            assert_eq!(movie.tick(display, None)?, Some(Duration::ZERO));
            assert!(movie.history.extra_bytes() <= limit);
            assert!(movie.reverse.retained() <= movie.decoder.playback_slots());
            at(movie, n, pts(n), 0);
            // Before a prefix of 24 + 240 frames we do not need
            // an extended window. Check both sides of that threshold.
            if n == 265 {
                assert!(movie.reverse.retained() <= if review { 0 } else { capacity + 1 });
            }
            if n == 289 && movie.decoder.playback_slots() > capacity + 1 {
                assert!(movie.reverse.retained() > capacity + 1);
            }
            if [465, 470, 474, 479, 480, 481].contains(&n) {
                expected.push((n, readback(display)?));
            }
        }
        movie.pause();
        let overlap = movie.history.before();
        assert_eq!(overlap, if review { capacity } else { 1 });
        let recent = movie.reverse.retained();
        if movie.decoder.playback_slots() > capacity + 1 {
            assert!(recent > capacity + 1, "lost long GOP history at 483");
        }
        movie.step(-1, display)?;
        at(movie, 482, pts(482), 0);
        assert_eq!(movie.reverse.retained(), recent.saturating_sub(overlap + 1));
        assert!(movie.reverse.retained() <= movie.decoder.rewind_slots());
        movie.prepare_rewind();
        for n in (465..=481).rev() {
            idle(movie, display);
            movie.step(-1, display)?;
            at(movie, n, pts(n), 0);
            assert!(movie.history.extra_bytes() <= limit);
            if expected.last().is_some_and(|(number, _)| *number == n) {
                let (_, pixels) = expected.pop().unwrap();
                assert!(readback(display)? == pixels, "different image at {n}");
            }
        }
        assert!(expected.is_empty());
        movie.set_history_budget(0);
        assert_eq!(movie.reverse.retained(), 0);
        assert_eq!(movie.history.extra_bytes(), 0);
    }
    Ok(())
}

// These CFR fixtures use 1/1000 s for Matroska and 1/15360 s or
// another exact multiple of the frame rate for MP4.
fn fixture_time(path: &Path, n: i64) -> i64 {
    let scale = if path.extension().is_some_and(|e| e == "mkv") {
        1_000
    } else {
        1_000_000
    };
    ((n - 1) * scale + 15) / 30 * (1_000_000 / scale)
}

#[test]
#[ignore = "requires VCAT_REVERSE_PROBE, VCAT_REVERSE_START, VCAT_REVERSE_PAUSE_MS and VCAT_REVERSE_SIGN"]
fn measure_rewind_after_resume() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let n: i64 = env::var("VCAT_REVERSE_START").unwrap().parse().unwrap();
    let delta: i32 = env::var("VCAT_REVERSE_SIGN").unwrap().parse().unwrap();
    let delay: u64 = env::var("VCAT_REVERSE_PAUSE_MS").unwrap().parse().unwrap();
    let pts = |n| fixture_time(&path, n);
    assert!(n > 1 && delta.unsigned_abs() == 1);
    let flush = |display: &mut Presenter| -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while display.present_pending() {
            assert!(Instant::now() < deadline, "pending presentation");
            display.pump()?;
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    };
    let initial = display.present_count()?;
    let start = Instant::now();
    let (decoder, first) = Movie::read_first(&path, config.hwdec, display.decoder_device())?;
    let mut movie = Movie::from_first(decoder, first, &config, Some(pts(n)), display)?;
    flush(display)?;
    let ready = Instant::now();
    let accepted = display.present_count()?;
    assert_eq!(accepted.wrapping_sub(initial), 1);
    assert_eq!(movie.current().unwrap().us, pts(n));
    let history = movie.history.before();
    let mut work = 0;
    while ready.elapsed() < Duration::from_millis(delay) {
        display.pump()?;
        if movie.preroll_pending() {
            if movie.reserve_preroll(display, false) {
                movie.preroll(display);
                work += 1;
            }
        } else {
            thread::sleep(Duration::from_millis(2));
        }
    }
    let input = Instant::now();
    movie.step(delta, display)?;
    flush(display)?;
    let end = Instant::now();
    assert_eq!(display.present_count()?.wrapping_sub(accepted), 1);
    assert_eq!(movie.current().unwrap().us, pts(n + i64::from(delta)));
    eprintln!(
        "RESTORED {:.3} {:.3} {:.3} {} {} {}",
        (ready - start).as_secs_f64() * 1e3,
        (input - ready).as_secs_f64() * 1e3,
        (end - input).as_secs_f64() * 1e3,
        work,
        history,
        movie.history.extra_bytes()
    );
    Ok(())
}

#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with two GOPs of 480 frames in a 30 fps MKV"]
fn seeking_to_the_last_cluster_preserves_the_first_packet_and_can_be_superseded()
-> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let mut movie = Movie::open(&path, &config, display)?;
    let head = readback(display)?;
    // Use sequential output for the reference. Cover the key itself,
    // its first dependants and the tail of the same cluster chain.
    let check = [480, 481, 482, 483, 948, 949, 950];
    let mut expected = Vec::new();
    for n in 2..=950 {
        let frame = movie.decoder.next_frame()?.unwrap();
        if check.contains(&n) {
            let us = frame.pts_us;
            movie.append(frame, display)?;
            movie.show(display)?;
            expected.push((us, readback(display)?));
        }
    }
    drop(movie);
    let mut movie = Movie::open(&path, &config, display)?;
    movie.decoder.seek(expected[6].0)?;
    movie.decoder.seek(0)?;
    let first = movie.decoder.next_frame()?.unwrap();
    assert_eq!(first.pts_us, 0);
    movie.append(first, display)?;
    movie.show(display)?;
    assert!(readback(display)? == head);
    for (&n, (us, pixels)) in check.iter().zip(expected) {
        if n == 480 || n == 482 || n == 948 {
            movie.seek_to(us, 0, None, Refill::Playback, display)?;
        } else {
            movie.step(1, display)?;
        }
        assert_eq!(movie.current().unwrap().us, us, "frame {n}");
        assert!(readback(display)? == pixels, "frame {n}");
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA, 30 fps, GOP 480"]
fn restoring_a_checked_keyframe_does_not_scan_the_previous_gop() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let pts = |n| fixture_time(&path, n);
    let mut reference = Movie::open(&path, &config, display)?;
    reference.seek_to(pts(449), 0, None, Refill::Playback, display)?;
    let mut regular = true;
    let mut expected = Vec::new();
    for n in 449..=484 {
        if n > 449 {
            reference.step(1, display)?;
        }
        let stamp = reference.current().unwrap().stamp();
        regular &= stamp.us == pts(n) && stamp.repeat == 0;
        if n >= 479 {
            expected.push((stamp, readback(display)?));
        }
    }
    drop(reference);

    // The index can stop exactly at the keyframe. Check the preceding
    // packets even when there is no indexed successor yet.
    let mut partial = FrameIndex::default();
    partial.request(&path, Target::Number(481), false)?;
    wait_index(&mut partial)?;
    assert_eq!(partial.len(), 481);
    partial.cancel();
    let (us, occurrence) = partial.time(481).unwrap();
    for numbered in [false, true] {
        let mut movie = Movie::open(&path, &config, display)?;
        let i = if numbered {
            movie.seek_with_index(us, occurrence, Some(481), Some(&partial), display)?;
            at(&movie, 481, us, occurrence);
            2
        } else {
            movie.seek(pts(481), display)?;
            expected.iter().position(|(s, _)| s.us >= pts(481)).unwrap()
        };
        if regular {
            assert_eq!(movie.history.before(), 0);
            assert_eq!(movie.prefix.len(), 1);
        }
        assert_eq!(movie.current().unwrap().stamp(), expected[i].0);
        assert!(readback(display)? == expected[i].1);
        movie.step(1, display)?;
        assert!(readback(display)? == expected[i + 1].1);
        movie.step(-2, display)?;
        assert_eq!(movie.current().unwrap().stamp(), expected[i - 1].0);
        assert!(readback(display)? == expected[i - 1].1);
        assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
    }

    for n in [481, 482] {
        let (decoder, first) = Movie::read_first(&path, config.hwdec, display.decoder_device())?;
        let movie = &mut Movie::from_first(decoder, first, &config, Some(pts(n)), display)?;
        // A duplicate at picture 480 makes it the first occurrence of the
        // requested key time. Never skip over it or renumber the group.
        let at = expected.iter().position(|(s, _)| s.us >= pts(n)).unwrap();
        if n == 481 {
            assert_eq!(movie.history.before() == 0, regular);
        } else {
            assert_eq!(movie.history.before(), usize::from(regular));
        }
        assert_eq!(movie.reverse.retained(), 0);
        if regular {
            assert_eq!(movie.prefix.len(), 1);
            if n == 481 {
                thread::sleep(Duration::from_millis(175));
                for _ in 0..8 {
                    assert!(movie.preroll_pending());
                    assert!(!movie.preroll(display));
                }
                assert_eq!(movie.history.extra_bytes(), 0);
            }
        }
        for (i, (stamp, pixels)) in expected[at..=at + 2].iter().enumerate() {
            if i > 0 {
                movie.step(1, display)?;
            }
            assert_eq!(movie.current().unwrap().stamp(), *stamp);
            assert!(readback(display)? == *pixels);
        }
        for i in (at - 1..at + 2).rev() {
            movie.step(-1, display)?;
            let (stamp, pixels) = &expected[i];
            assert_eq!(movie.current().unwrap().stamp(), *stamp);
            assert!(readback(display)? == *pixels);
            assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
        }
    }
    if regular {
        let mut movie = Movie::open(&path, &config, display)?;
        movie.restore_position(pts(481), display)?;
        thread::sleep(Duration::from_millis(175));
        assert!(movie.preroll_pending());
        idle(&mut movie, display);
        assert_eq!(movie.history.extra_bytes(), 0);
        movie.step(-1, display)?;
        assert_eq!(movie.current().unwrap().stamp(), expected[1].0);
        assert!(readback(display)? == expected[1].1);
        movie.step(1, display)?;
        assert!(readback(display)? == expected[2].1);
        movie.step(1, display)?;
        assert!(readback(display)? == expected[3].1);
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA H.264 or HEVC, B frames, 30 fps, GOP 480"]
fn saved_position_checks_the_tail_before_pruning_a_long_gop() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    for start in [460_i64, 940] {
        let mut config = Config::default();
        let pts = |n| fixture_time(&path, start + n);
        let mut reference = Movie::open(&path, &config, display)?;
        reference.seek_to(pts(0), 0, None, Refill::Playback, display)?;
        let mut regular = true;
        let mut pictures = Vec::new();
        for n in 0..=12 {
            if n != 0 {
                reference.step(1, display)?;
            }
            let stamp = reference.current().unwrap().stamp();
            regular &= stamp.us == pts(n) && stamp.repeat == 0;
            pictures.push((stamp, readback(display)?));
        }
        assert_eq!(
            matches!(
                reference
                    .decoder
                    .seek_checked(pts(10) - 1, pts(0)..=pts(10), pts(-7))?,
                CheckedSeek::Prune
            ),
            regular
        );
        drop(reference);
        for budget in [config.frame_limit_mib, 0] {
            config.frame_limit_mib = budget;
            let (decoder, first) =
                Movie::read_first(&path, config.hwdec, display.decoder_device())?;
            let mut movie = Movie::from_first(decoder, first, &config, Some(pts(10)), display)?;
            assert_eq!(movie.current().unwrap().pruned, regular);
            assert_eq!(movie.reverse.retained(), 0);
            assert!(!movie.preroll_pending());
            let before = movie.history.before();
            for (n, (stamp, pixels)) in pictures.iter().enumerate().skip(10) {
                if n > 10 {
                    movie.step(1, display)?;
                }
                assert_eq!(
                    movie.current().unwrap().stamp(),
                    *stamp,
                    "frame {}",
                    start + n as i64
                );
                assert!(readback(display)? == *pixels, "frame {}", start + n as i64);
                assert!(movie.history.extra_bytes() <= budget * 1024 * 1024);
            }
            if budget != 0 {
                assert!(before > 0);
                for (n, (stamp, pixels)) in pictures.iter().enumerate().take(12).skip(2).rev() {
                    movie.step(-1, display)?;
                    assert_eq!(
                        movie.current().unwrap().stamp(),
                        *stamp,
                        "frame {}",
                        start + n as i64
                    );
                    assert!(readback(display)? == *pixels, "frame {}", start + n as i64);
                    assert!(movie.history.extra_bytes() <= budget * 1024 * 1024);
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA H.264 or HEVC, B frames, 30 fps, GOP 480"]
fn unindexed_time_seek_can_start_in_the_first_or_last_gop() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    for start in [460_i64, 940] {
        let pts = |n: i64| fixture_time(&path, start + n);
        let mut reference = Movie::open(&path, &config, display)?;
        reference.seek_to(pts(0), 0, None, Refill::Playback, display)?;
        let mut expected = Vec::new();
        let mut regular = true;
        for n in 0..=11 {
            if n > 0 {
                reference.step(1, display)?;
            }
            let stamp = reference.current().unwrap().stamp();
            regular &= stamp.us == pts(n) && stamp.repeat == 0;
            expected.push((stamp, readback(display)?));
        }
        drop(reference);
        for offset in [0, -10_000] {
            let mut movie = Movie::open(&path, &config, display)?;
            movie.seek(pts(10) + offset, display)?;
            let mut pruned = movie.reverse.pruned_lead();
            assert_eq!(pruned, regular);
            assert_eq!(movie.current().unwrap().us, pts(10));
            for (n, (stamp, pixels)) in expected.iter().enumerate().take(11).rev() {
                if n != 10 {
                    movie.step(-1, display)?;
                }
                let sample = movie.current().unwrap();
                assert_eq!(sample.stamp(), *stamp);
                assert!(readback(display)? == *pixels);
                pruned |= sample.pruned;
                assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
            }
            assert_eq!(pruned, regular);
            movie.step(11, display)?;
            assert_eq!(movie.current().unwrap().stamp(), expected[11].0);
            assert!(readback(display)? == expected[11].1);
        }
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA H.264 or HEVC, B frames, 30 fps, GOP 480"]
fn deep_time_seek_checks_the_unindexed_tail_before_using_it() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let movie = &mut Movie::open(&path, &Config::default(), display)?;
    let pts = |n| fixture_time(&path, n);
    // Use an unpruned playback seek and advance in presentation order.
    // Test both CFR and a file with a gap or duplicate PTS at picture 943.
    movie.seek_to(pts(940), 0, None, Refill::Playback, display)?;
    let mut expected = Vec::new();
    let mut regular = true;
    for n in 940..=950 {
        if n != 940 {
            movie.step(1, display)?;
        }
        let stamp = movie.current().unwrap().stamp();
        regular &= stamp.us == pts(n) && stamp.repeat == 0;
        expected.push((stamp, readback(display)?));
    }
    assert_eq!(movie.current().unwrap().us, pts(950));
    movie.seek(0, display)?;
    movie.seek(pts(950), display)?;
    assert!(movie.reverse.retained() > 0);
    assert_eq!(movie.reverse.pruned_lead(), regular);
    for (n, (stamp, pixels)) in (940..=950).rev().zip(expected.into_iter().rev()) {
        if n != 950 {
            movie.step(-1, display)?;
        }
        assert_eq!(movie.current().unwrap().stamp(), stamp);
        assert!(readback(display)? == pixels, "different image at {n}");
    }

    movie.seek(0, display)?;
    movie.step(949, display)?;
    movie.seek(0, display)?;
    movie.seek(pts(950), display)?;
    assert_eq!(movie.current().unwrap().number, Some(950));
    assert!(!movie.reverse.pruned_lead());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA H.264 or HEVC, B frames, GOP 480"]
fn indexed_jumps_check_the_retained_tail_in_presentation_order() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let mut index = FrameIndex::default();
    index.request(&path, Target::Number(950), false)?;
    wait_index(&mut index)?;

    // Test a keyframe at zero as well as one later in the stream. Some
    // fixtures include a gap or a repeated PTS in the second window.
    for dest in [470, 950] {
        let first = dest - 13;
        let mut forward = Movie::open(&path, &config, display)?;
        forward.seek_to(
            index.time(first).unwrap().0,
            0,
            None,
            Refill::Playback,
            display,
        )?;
        let mut pictures = Vec::new();
        for n in first..=dest {
            if n != first {
                forward.step(1, display)?;
            }
            let s = forward.current().unwrap();
            assert_eq!(Some((s.us, s.occurrence())), index.time(n));
            pictures.push(readback(display)?);
        }
        drop(forward);

        let mut movie = Movie::open(&path, &config, display)?;
        let (us, k) = index.time(dest).unwrap();
        movie.seek_with_index(us, k, Some(dest), Some(&index), display)?;
        assert!(movie.reverse.pruned_lead(), "full prefix at {dest}");
        // No skipped timestamps can leak into the sequential prefix.
        assert!(movie.prefix.len() < first as usize);
        for (i, &pts) in movie.prefix.iter().enumerate() {
            assert_eq!(index.time(i as u64 + 1).unwrap().0, pts);
        }
        movie.step(1, display)?;
        assert_eq!(movie.current().unwrap().number, Some(dest + 1));
        movie.step(-1, display)?;
        for n in (first..=dest).rev() {
            if n != dest {
                movie.step(-1, display)?;
            }
            let (pts, k) = index.time(n).unwrap();
            at(&movie, n, pts, k);
            assert!(readback(display)? == pictures.pop().unwrap(), "frame {n}");
            assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
        }
        movie.step(1, display)?;
        let (pts, k) = index.time(first + 1).unwrap();
        at(&movie, first + 1, pts, k);
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA and a keyframe at frame 481"]
fn numbered_seek_uses_the_index_at_a_keyframe() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let mut index = FrameIndex::default();
    index.request(&path, Target::Number(482), false)?;
    wait_index(&mut index)?;
    let (us, repeat) = index.time(482).unwrap();
    let key = index.time(481).unwrap();
    let distinct = key.1 == 0 && key.0 < us;

    // Read through the boundary once without using the index to seek to it.
    let mut movie = Movie::open(&path, &config, display)?;
    movie.restore_position(index.time(478).unwrap().0, display)?;
    let mut pictures = Vec::new();
    for n in 478..=482 {
        if n != 478 {
            movie.step(1, display)?;
        }
        let sample = movie.current().unwrap();
        assert_eq!(index.time(n), Some((sample.us, sample.occurrence())));
        pictures.push(readback(display)?);
    }
    drop(movie);

    let mut movie = Movie::open(&path, &config, display)?;
    movie.seek_with_index(us, repeat, Some(482), Some(&index), display)?;
    assert_eq!(movie.history.before(), usize::from(distinct));
    at(&movie, 482, us, repeat);
    assert!(readback(display)? == pictures[4]);
    for (n, step) in (478..482)
        .rev()
        .map(|n| (n, -1))
        .chain((479..=482).map(|n| (n, 1)))
    {
        movie.step(step, display)?;
        let (pts, k) = index.time(n).unwrap();
        at(&movie, n, pts, k);
        assert!(
            readback(display)? == pictures[n as usize - 478],
            "frame {n}"
        );
        assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA, 30 fps MP4 or MKV, GOP 480"]
fn paused_seek_checks_the_previous_samples_before_caching_a_keyframe() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let mut movie = Movie::open(&path, &config, display)?;
    let pts = |n| fixture_time(&path, n);

    // Reference from a forward decode including the last reordered packets.
    // A second fixture puts picture 480 at the same PTS as the keyframe.
    movie.restore_position(pts(449), display)?;
    let mut regular = true;
    let mut reference = Vec::new();
    for n in 449..=482 {
        if n > 449 {
            movie.step(1, display)?;
        }
        let stamp = movie.current().unwrap().stamp();
        regular &= stamp.us == pts(n) && stamp.repeat == 0;
        if n >= 478 {
            reference.push((stamp, readback(display)?));
        }
    }
    // A new decoder has no prefix index from the reference pass.
    drop(movie);
    for number in [None, Some(482)] {
        let mut movie = Movie::open(&path, &config, display)?;
        movie.seek_occurrence(pts(482), 0, number, display)?;
        assert_eq!(movie.history.before(), usize::from(regular));
        assert_eq!(movie.current().unwrap().number, number);
        let hits = movie.cache_hits;
        for (n, step) in (478..482)
            .rev()
            .map(|n| (n, -1))
            .chain((479..=482).map(|n| (n, 1)))
        {
            movie.step(step, display)?;
            let (stamp, pixels) = &reference[n - 478];
            assert_eq!(movie.current().unwrap().stamp(), *stamp, "frame {n}");
            if number.is_some() {
                assert_eq!(movie.current().unwrap().number, Some(n as u64));
            }
            assert!(readback(display)? == *pixels, "frame {n}");
            if n == 481 && regular {
                assert!(movie.cache_hits > hits);
            }
            assert!(movie.history.extra_bytes() <= config.frame_limit_mib * 1024 * 1024);
        }
    }
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires VCAT_REVERSE_PROBE with 4K D3D11VA, 30 fps, GOP 480"]
fn paused_seek_can_prepare_the_previous_gop_and_cancel_on_forward_input() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let config = Config::default();
    let limit = config.frame_limit_mib * 1024 * 1024;
    let pts = |n| fixture_time(&path, n);
    let settle = || std::thread::sleep(Duration::from_millis(175));

    // Compare against the actual timestamps and pictures on both sides.
    // Some inputs put frame 480 at the same PTS as the following key.
    let mut forward = Movie::open(&path, &config, display)?;
    forward.restore_position(pts(472), display)?;
    settle();
    assert!(!forward.preroll_pending());
    let mut expected = Vec::new();
    for n in 472..=496 {
        if n != 472 {
            forward.step(1, display)?;
        }
        expected.push((forward.current().unwrap().stamp(), readback(display)?));
    }
    drop(forward);

    let movie = &mut Movie::open(&path, &config, display)?;
    for number in [None, Some(485)] {
        movie.seek(0, display)?;
        movie.seek_occurrence(pts(485), 0, number, display)?;
        settle();
        for _ in 0..8 {
            assert!(movie.preroll_pending());
            assert!(!movie.preroll(display));
        }
        // A new keyframe separates the forward tail from the unfinished
        // scan. Do not decode the preceding GOP just to resume playback.
        movie.stop_reversing();
        assert!(!movie.preroll_pending());
        movie.step(1, display)?;
        assert_eq!(movie.current().unwrap().us, pts(486));
        if number.is_some() {
            assert_eq!(movie.current().unwrap().number, Some(486));
        }
        assert!(readback(display)? == expected[486 - 472].1);
    }

    // Also prefer the new keyframe when the idle work is complete.
    movie.seek(0, display)?;
    movie.seek(pts(485), display)?;
    let before = movie.history.extra_bytes();
    settle();
    idle(movie, display);
    assert_eq!(movie.history.extra_bytes(), before);
    movie.stop_reversing();
    assert!(!movie.preroll_pending());
    movie.step(1, display)?;
    assert!(readback(display)? == expected[486 - 472].1);

    movie.seek(0, display)?;
    movie.seek(pts(496), display)?;
    assert!(movie.reverse.retained() > 0);
    let bytes = movie.history.extra_bytes();
    settle();
    idle(movie, display);
    assert_eq!(movie.history.extra_bytes(), bytes);
    assert_eq!(movie.current().unwrap().us, pts(496));
    movie.prepare_rewind();
    for n in (472..=496).rev() {
        if n != 496 {
            idle(movie, display);
            movie.step(-1, display)?;
        }
        let (stamp, pixels) = expected.pop().unwrap();
        assert_eq!(movie.current().unwrap().stamp(), stamp, "frame {n}");
        assert!(movie.history.extra_bytes() <= limit);
        assert!(readback(display)? == pixels, "different image at {n}");
    }
    movie.seek(0, display)?;
    movie.seek(pts(485), display)?;
    movie.set_history_budget(0);
    settle();
    assert!(!movie.preroll_pending());
    assert_eq!(movie.history.extra_bytes(), 0);
    Ok(())
}

#[test]
fn playback_can_step_back_into_the_reusable_surface_within_budget() -> Result<(), String> {
    let clip = Clip::generate("playback-spare", &["-c:v", H264, "-g", "100"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    let keep = if movie.decoder.hardware() { 3 } else { 2 };
    for capacity in [10, 2, 1, 0, 3] {
        movie.set_history_budget(capacity * bytes);
        movie.clock = Some((Instant::now(), 4_000_000));
        for _ in 0..8 {
            assert_eq!(movie.tick(display, None)?, Some(Duration::ZERO));
            assert!(movie.history.extra_bytes() <= capacity * bytes);
        }
        assert_eq!(movie.history.before(), capacity.min(keep));
    }
    movie.pause();
    let hits = movie.cache_hits;
    movie.step(-(keep as i32), display)?;
    assert_eq!(movie.cache_hits - hits, keep);
    let n = 41 - keep as u64;
    at(&movie, n, (n - 1) as i64 * 40_000, 0);
    Ok(())
}

#[test]
fn only_review_playback_retains_a_larger_window_and_never_exceeds_the_budget() -> Result<(), String>
{
    let clip = Clip::generate("review-history", &["-c:v", "ffv1", "-g", "40"]);
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    let mut movie = Movie::open(&clip.0, &Config::default(), display)?;
    let bytes = movie.current().unwrap().image.bytes();
    movie.clock = Some((Instant::now(), 4_000_000));
    for (review, capacity, keep) in [
        (false, 32, 2),
        (true, 32, 24),
        (true, 5, 5),
        (false, 5, 2),
        (true, 0, 0),
    ] {
        movie.review_mode = review;
        movie.set_history_budget(capacity * bytes);
        for _ in 0..keep.max(1) {
            assert_eq!(movie.tick(display, None)?, Some(Duration::ZERO));
            assert!(movie.history.extra_bytes() <= capacity * bytes);
        }
        assert_eq!(movie.history.before(), keep);
    }
    Ok(())
}

#[test]
#[ignore = "requires VCAT_REVERSE_PROBE pointing to a 30 fps clip with at least 171 frames"]
fn measure_rewind() -> Result<(), String> {
    let path = PathBuf::from(env::var_os("VCAT_REVERSE_PROBE").unwrap());
    let parent = Hidden::new()?;
    let display = &mut parent.presenter()?;
    if env::var_os("VCAT_REVERSE_UHD").is_some() {
        display.resize(0, 0, 3840, 2160)?;
    }
    #[cfg(windows)]
    eprintln!(
        "DXGI adapter {}",
        adapter_description(display).map_err(|e| e.to_string())?
    );
    let rate = env::var("VCAT_REVERSE_FPS")
        .unwrap_or_default()
        .parse::<u32>()
        .unwrap_or(0);
    let interval = Duration::from_secs_f64(if rate == 0 {
        0.0
    } else {
        1.0 / f64::from(rate)
    });
    let mut config = Config::default();
    config.frame_limit_mib = env::var("VCAT_REVERSE_MIB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(128);
    let movie = &mut Movie::open(&path, &config, display)?;
    let open_local = display.memory_budget().map(|m| m.usage_bytes);
    let from = env::var("VCAT_REVERSE_FROM").unwrap_or_else(|_| "step".into());
    let start = Instant::now();
    match from.as_str() {
        "step" => movie.step(170, display)?,
        "seek" => {
            movie.seek(5_666_667, display)?;
            assert_eq!(movie.reverse.retained(), 0);
        }
        "play" | "review" => {
            movie.review_mode = from == "review";
            movie.play();
            while movie.current().unwrap().number != Some(171) {
                display.pump()?;
                let wait = movie
                    .tick(display, None)?
                    .ok_or("video ended before frame 171")?;
                thread::sleep(wait.min(Duration::from_millis(20)));
            }
            movie.pause();
            assert!(movie.reverse.retained() <= movie.decoder.playback_slots());
            let limit = if movie.reverse.holds_played() {
                assert!(!movie.review_mode);
                assert!(movie.reverse.retained() <= movie.history.capacity() + 1);
                1
            } else if movie.review_mode {
                reverse::LOOKAHEAD
            } else if movie.decoder.hardware() && movie.current().unwrap().image.recyclable() {
                3
            } else {
                2
            };
            assert_eq!(movie.history.before(), movie.history.capacity().min(limit));
        }
        _ => return Err("VCAT_REVERSE_FROM must be step, seek, play, or review".into()),
    }
    let forward = start.elapsed();
    at(movie, 171, 5_666_667, 0);
    let mut peak = movie.history.extra_bytes();
    let mut retained = movie.reverse.retained();
    let initial_hits = movie.cache_hits;
    let initial_history = movie.history.extra_bytes();
    let forward_local = display.memory_budget().map(|m| m.usage_bytes);
    let mut peak_local = forward_local;
    #[cfg(target_os = "macos")]
    if from == "step" && movie.decoder.hardware() {
        // A large jump retains the skipped pictures as CVPixelBuffers.
        // Only the selected picture should acquire new Metal plane views.
        let frame = movie.current().unwrap().image.bytes();
        if initial_history / frame >= 8
            && let (Some(open), Some(forward)) = (open_local, forward_local)
        {
            assert!(
                forward.saturating_sub(open) <= initial_history as u64,
                "jump mapped the entire history into Metal: {open} -> {forward} for {initial_history} bytes"
            );
        }
    }
    let mut hits = Vec::new();
    let mut misses = Vec::new();
    let mut latency = Vec::new();
    let mut worst_command = Duration::ZERO;
    let mut intervals = Vec::new();
    let mut last_step = None;
    let mut worst_idle = Duration::ZERO;
    let trace = env::var_os("VCAT_REVERSE_TRACE").is_some();
    let initial_count = display.present_count()?;
    let mut submitted = Vec::new();
    let mut pending: Option<Instant> = None;
    let start = Instant::now();
    for i in 1..=150 {
        let prev = movie.refills;
        let due = start + interval * (i - 1);
        if rate != 0 {
            while Instant::now() < due && (movie.preroll_pending() || pending.is_some()) {
                let before = Instant::now();
                if let Some(requested) = pending {
                    display.pump()?;
                    if !display.present_pending() {
                        submitted.push(requested.elapsed());
                        pending = None;
                    }
                }
                if !movie.preroll_pending() {
                    if pending.is_some() {
                        thread::sleep(
                            Duration::from_millis(2)
                                .min(due.saturating_duration_since(Instant::now())),
                        );
                    }
                    continue;
                }
                movie.preroll(display);
                worst_idle = worst_idle.max(before.elapsed());
                peak = peak.max(movie.history.extra_bytes());
                retained = retained.max(movie.reverse.retained());
            }
            thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        if trace && pending.is_some() {
            eprintln!("superseded step {}", i - 1);
        }
        let before = Instant::now();
        movie.step(-1, display)?;
        let elapsed = before.elapsed();
        let completed = Instant::now();
        if let Some(previous) = last_step.replace(completed) {
            intervals.push(completed.duration_since(previous));
        }
        worst_command = worst_command.max(elapsed);
        let ms = if rate == 0 { elapsed } else { due.elapsed() }.as_secs_f64() * 1e3;
        latency.push(ms);
        pending = if display.present_pending() {
            Some(if rate == 0 { before } else { due })
        } else {
            submitted.push(if rate == 0 { elapsed } else { due.elapsed() });
            None
        };
        if trace || ms > 20.0 || movie.refills > prev {
            eprintln!(
                "-{i}: {ms:.2}ms cmd={:.2?} available={} fills={} prepared={}",
                before.elapsed(),
                movie.history.before(),
                movie.refills,
                movie.prerolls
            );
        }
        if movie.refills > prev {
            misses.push(ms);
        } else {
            hits.push(ms);
        }
        let n = 171 - i;
        at(
            movie,
            u64::from(n),
            ((i64::from(n) - 1) * 1_000_000 + 15) / 30,
            0,
        );
        peak = peak.max(movie.history.extra_bytes());
        retained = retained.max(movie.reverse.retained());
        peak_local = peak_local.max(display.memory_budget().map(|m| m.usage_bytes));
    }
    if let Some(requested) = pending {
        let until = Instant::now() + Duration::from_secs(3);
        while display.present_pending() {
            if Instant::now() >= until {
                return Err("final frame was not submitted".into());
            }
            thread::sleep(Duration::from_millis(2));
            display.pump()?;
        }
        submitted.push(requested.elapsed());
    }
    let total = start.elapsed();
    let last = *submitted.last().unwrap();
    submitted.sort();
    eprintln!(
        "GPU submissions={}/150 last={last:.2?} p50={:.2?} p95={:.2?} max={:.2?}",
        submitted.len(),
        submitted[(submitted.len() - 1) / 2],
        submitted[(submitted.len() - 1) * 95 / 100],
        submitted.last().unwrap()
    );
    eprintln!(
        "GPU allocated bytes open={open_local:?} forward={forward_local:?} peak={peak_local:?}"
    );
    intervals.sort();
    eprintln!(
        "step intervals p50={:.2?} p95={:.2?} max={:.2?} gaps>100ms={}",
        intervals[(intervals.len() - 1) / 2],
        intervals[(intervals.len() - 1) * 95 / 100],
        intervals.last().unwrap(),
        intervals
            .iter()
            .filter(|d| **d > Duration::from_millis(100))
            .count()
    );
    assert!(peak <= config.frame_limit_mib * 1024 * 1024);
    assert!(retained <= movie.decoder.rewind_slots());
    assert_eq!(hits.len(), movie.cache_hits - initial_hits);
    let first = latency[0];
    latency.sort_by(f64::total_cmp);
    let pct_all = |p| latency[(latency.len() - 1) * p / 100];
    eprintln!(
        "all steps from={from} initial={initial_history} first={first:.2}ms p50={:.2}ms p95={:.2}ms max={:.2}ms longest call={worst_command:.2?}",
        pct_all(50),
        pct_all(95),
        pct_all(100)
    );
    hits.sort_by(f64::total_cmp);
    misses.sort_by(f64::total_cmp);
    let pct = |p| {
        if hits.is_empty() {
            f64::NAN
        } else {
            hits[(hits.len() - 1) * p / 100]
        }
    };
    eprintln!(
        "{:?} hw={} retained={retained} slots={} rate={rate} forward={forward:.1?} reversed={total:.2?} peak={peak} hits={} p50={:.2}ms p95={:.2}ms max={:.2}ms idle-max={worst_idle:.2?} prerolls={} used={} misses={misses:.1?}",
        movie.size,
        movie.decoder.hardware(),
        movie.decoder.rewind_slots(),
        hits.len(),
        pct(50),
        pct(95),
        pct(100),
        movie.prerolls,
        movie.preroll_hits
    );
    if matches!(rate, 24..=30) {
        assert_eq!(display.present_count()?.wrapping_sub(initial_count), 150);
        assert_eq!(
            submitted.len(),
            150,
            "a reverse step was superseded before presentation"
        );
    }
    movie.step(150, display)?;
    let before = Instant::now();
    movie.step(-150, display)?;
    eprintln!("step -150 = {:.2?}", before.elapsed());
    at(movie, 21, 666_667, 0);
    Ok(())
}
