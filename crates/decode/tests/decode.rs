use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    ptr,
};
use vcat_decode::{AudioDecoder, AudioStream, Decoder, Source, decoder_choices};

// FFmpeg is only a fixture generator. The application links the libraries directly.
#[cfg(windows)]
const H264: &str = "libopenh264";
#[cfg(target_os = "macos")]
const H264: &str = "libx264";

struct Clip(PathBuf);

impl Clip {
    fn generate(name: &str, args: &[&str]) -> Self {
        let path = std::env::temp_dir().join(format!("vcat-{} 動画-{name}", std::process::id()));
        let result = Command::new(env!("VCAT_TEST_FFMPEG"))
            .args(["-v", "error", "-y", "-f", "lavfi"])
            .args(args)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Self(path)
    }

    fn timestamps(&self) -> Vec<i64> {
        let mut decoder = Decoder::open_worker(&self.0).unwrap();
        let mut timestamps = Vec::new();
        while let Some(pts) = decoder.next_timestamp().unwrap() {
            timestamps.push(pts);
        }
        assert!(decoder.next_timestamp().unwrap().is_none());
        timestamps
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn registered_choices_separate_codec_names_from_usable_implementations() {
    let audio = decoder_choices(true);
    for (codec, name) in [("aac", "aac_fixed"), ("mp3", "mp3float"), ("mp3", "mp3")] {
        assert!(audio.iter().any(|c| c.codec == codec && c.decoder == name));
    }
    assert!(
        audio
            .iter()
            .all(|c| c.software && !c.hardware && c.codec != "h264")
    );
    let video = decoder_choices(false);
    assert!(
        video
            .iter()
            .any(|c| c.codec == "h264" && c.decoder == "h264" && c.hardware && c.software)
    );
    for c in &video {
        assert!(c.hardware || c.software);
        assert_ne!(c.codec, "aac");
        for suffix in ["_cuvid", "_qsv", "_amf", "_v4l2m2m"] {
            assert!(!c.decoder.ends_with(suffix), "{c:?}");
        }
        if c.decoder == "av1" {
            assert!(c.hardware && !c.software);
        }
    }
}

#[test]
fn audio_only_input_uses_the_descriptor_key_for_both_mpeg_decoders() {
    let clip = Clip::generate(
        "audio-only.mka",
        &["-i", "sine=r=48000:d=0.3", "-c:a", "mp2"],
    );
    let source = Source::probe(&clip.0).unwrap();
    assert_eq!(source.video_codec(), None);
    assert!(unsafe { source.video(ptr::null_mut()) }.is_err());
    for name in ["mp2", "mp2float"] {
        let rules = BTreeMap::from([("mp2".into(), name.into())]);
        let mut stream =
            AudioStream::open_mask_with_options(&clip.0, 48_000, None, 1., 3, &rules).unwrap();
        assert_eq!(stream.codec_name(), "mp2");
        let decoder = stream.decoder_name();
        let samples = stream.next_block().unwrap().unwrap();
        assert!(samples.iter().any(|x| x.abs() > 0.01));
        drop(stream);
        assert_eq!(decoder, name);
    }
}

#[test]
fn video_rules_preserve_timestamps_and_isolate_playback_threads() {
    let clip = Clip::generate(
        "rules.mp4",
        &[
            "-i",
            "testsrc2=s=160x96:r=25:d=0.48",
            "-c:v",
            H264,
            "-bf",
            "0",
            "-g",
            "5",
        ],
    );
    let expected = clip.timestamps();
    let open = |name: &str, threads| {
        let rules = BTreeMap::from([
            ("h264".into(), name.to_owned()),
            ("hevc".into(), "missing".into()),
        ]);
        let source = Source::probe(&clip.0).unwrap();
        assert_eq!(source.video_codec(), Some("h264"));
        unsafe { source.video_with_options(ptr::null_mut(), &rules, threads) }
    };
    for (name, threads) in [("cpu", 1), ("h264", 3), ("gpu", 2), ("auto", 0)] {
        let mut decoder = open(name, threads).unwrap();
        assert_eq!(decoder.codec_name(), "h264");
        assert_eq!(decoder.decoder_name(), "h264");
        if threads != 0 {
            assert_eq!(decoder.threads(), threads);
        }
        assert!(!decoder.hardware());
        for &pts in &expected {
            let frame = decoder.next_frame().unwrap().unwrap();
            assert_eq!(frame.pts_us, pts);
            assert!(frame.bgra().is_some());
        }
        assert!(decoder.next_frame().unwrap().is_none());
        decoder.seek(200_000).unwrap();
        assert_eq!(decoder.next_timestamp().unwrap(), Some(200_000));
    }
    assert_eq!(Decoder::open_worker(&clip.0).unwrap().threads(), 2);
    assert!(open("cpu", 33).is_err());
    assert!(open("h264\0bad", 0).is_err());
    for invalid in ["aac", "hevc", "h264_qsv", "h264_cuvid", "missing"] {
        let err = open(invalid, 0).err().unwrap();
        assert!(err.contains(invalid) && err.contains("h264"), "{err}");
    }
}

#[test]
fn probing_can_be_cancelled_before_choosing_a_video_device() {
    let clip = Clip::generate(
        "probe.mp4",
        &[
            "-i",
            "testsrc2=s=128x72:r=25:d=0.4",
            "-c:v",
            "mpeg4",
            "-bf",
            "2",
        ],
    );
    drop(Source::probe(&clip.0).unwrap());
    let source = Source::probe(&clip.0).unwrap();
    assert_eq!(source.path(), clip.0);
    let expected = clip.timestamps();
    let mut decoder = unsafe { source.video(ptr::null_mut()) }.unwrap();
    let mut actual = Vec::new();
    while let Some(frame) = decoder.next_frame().unwrap() {
        assert!(frame.bgra().is_some());
        actual.push(frame.pts_us);
    }
    assert_eq!(actual, expected);
    assert_eq!(actual.len(), 10);
    assert_eq!(actual[0], 0);
}

#[test]
fn reordered_video_seek_drain_and_frame_lifetime() {
    let clip = Clip::generate(
        "bframes.mp4",
        &[
            "-i",
            "testsrc2=s=162x90:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=d=2",
            "-c:v",
            "mpeg4",
            "-bf",
            "2",
            "-g",
            "12",
            "-c:a",
            "aac",
            "-output_ts_offset",
            "5",
        ],
    );
    let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    assert!(!d.hardware());
    assert!(d.has_audio());
    assert_eq!(d.fps(), 25.);
    assert_eq!(d.duration_us(), Some(2_000_000));

    let mut reference = Vec::new();
    while let Some(frame) = d.next_frame().unwrap() {
        assert_eq!(frame.pts_us, reference.len() as i64 * 40_000);
        assert_eq!(frame.duration_us, 40_000);
        assert_eq!((frame.width, frame.height), (162, 90));
        assert!(!frame.has_surface());
        assert_eq!(frame.bgra().unwrap().len(), 162 * 90 * 4);
        reference.push(frame);
    }
    assert_eq!(reference.len(), 50);
    assert!(d.next_frame().unwrap().is_none());
    assert_eq!(
        clip.timestamps(),
        reference.iter().map(|f| f.pts_us).collect::<Vec<_>>()
    );

    for target in [1_201_000, 401_000, 1_960_000, 0] {
        d.seek(target).unwrap();
        let mut frame = d.next_frame().unwrap().unwrap();
        assert!(
            frame.pts_us <= target,
            "seek to {target} landed on {}",
            frame.pts_us
        );
        while frame.pts_us < target {
            frame = d.next_frame().unwrap().unwrap();
        }
        let index = ((target + 39_999) / 40_000) as usize;
        assert_eq!(frame.pts_us, reference[index].pts_us);
        assert!(
            frame.bgra() == reference[index].bgra(),
            "mismatch at {index}"
        );
    }
    // The source already fits within the preview. Compare every pixel to
    // verify B-frame ordering and fallback to the last frame past EOF.
    for (target, index) in [(401_000, 11), (1_999_999, 49), (i64::MAX, 49), (-1, 0)] {
        let (w, h, pixels) = d.thumbnail(target).unwrap();
        assert_eq!((w, h), (162, 90));
        assert!(pixels == reference[index].bgra().unwrap(), "{target}");
    }
    drop(d);
    assert_ne!(reference[0].bgra(), reference[49].bgra());
}

#[test]
fn rewind_index_hints_use_the_video_origin_without_moving_the_reader() {
    let clip = Clip::generate(
        "keyframes.mp4",
        &[
            "-i",
            "color=s=160x96:r=25:d=3",
            "-c:v",
            H264,
            "-bf",
            "0",
            "-g",
            "25",
            "-output_ts_offset",
            "5",
        ],
    );
    let mut d = Decoder::open_worker(&clip.0).unwrap();
    assert_eq!(d.next_timestamp().unwrap(), Some(0));
    assert_eq!(d.keyframe_hint(0), Some(0));
    assert_eq!(d.keyframe_hint(999_999), Some(0));
    assert_eq!(d.keyframe_hint(1_000_000), Some(1_000_000));
    assert_eq!(d.keyframe_hint(2_500_000), Some(2_000_000));
    assert_eq!(d.next_timestamp().unwrap(), Some(40_000));
}

#[test]
#[ignore = "release SDK check: older FFmpeg builds may only expose negative DTS for MP4"]
fn release_mp4_index_supports_long_gop_rewind_with_b_frames() {
    let clip = Clip::generate(
        "long-gop.mp4",
        &[
            "-i",
            "color=s=160x96:r=30:d=11",
            "-c:v",
            "mpeg4",
            "-bf",
            "2",
            "-g",
            "300",
            "-sc_threshold",
            "1000000000",
        ],
    );
    let mut d = Decoder::open_worker(&clip.0).unwrap();
    assert_eq!(d.next_timestamp().unwrap(), Some(0));
    // A negative origin makes the conservative history policy discard
    // the tail of a long GOP just when playback crosses into the next one.
    assert_eq!(d.keyframe_hint(9_000_000), Some(0));
    assert!(matches!(
        d.keyframe_hint(10_100_000),
        Some(9_000_001..=10_100_000)
    ));
    assert_eq!(d.next_timestamp().unwrap(), Some(33_333));
}

#[test]
fn thumbnails_fit_the_display_aspect_and_use_tightly_packed_bgra() {
    for (name, source, expected) in [
        ("anamorphic.mkv", "320x240,setsar=4/3", (224, 126)),
        ("portrait.mkv", "200x400", (63, 126)),
        ("wide.mkv", "640x240", (224, 84)),
    ] {
        let graph = format!("color=red:r=5:d=1:s={source}");
        let clip = Clip::generate(name, &["-i", &graph, "-c:v", "ffv1"]);
        let mut d = Decoder::open_worker(&clip.0).unwrap();
        assert!(!d.hardware());
        let (w, h, pixels) = d.thumbnail(400_000).unwrap();
        assert_eq!((w, h), expected, "{name}");
        assert_eq!(pixels.len(), (w * h * 4) as usize);
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] < 5 && p[1] < 5 && p[2] > 245 && p[3] == 255)
        );
        assert_eq!(d.next_timestamp().unwrap(), Some(600_000));
        let original = d.next_frame().unwrap().unwrap();
        assert!(original.width > w || original.height > h);
        assert_eq!(
            original.bgra().unwrap().len(),
            (original.width * original.height * 4) as usize
        );
    }
}

#[test]
fn mpeg_program_and_transport_seeks_include_the_first_gop() {
    for (name, codec) in [
        ("mpeg1.mpg", "mpeg1video"),
        ("mpeg2.mpeg", "mpeg2video"),
        ("mpeg2.vob", "mpeg2video"),
        ("mpeg2.m2ts", "mpeg2video"),
    ] {
        let clip = Clip::generate(
            name,
            &[
                "-i",
                "testsrc2=s=320x192:r=25:d=1",
                "-c:v",
                codec,
                "-g",
                "12",
            ],
        );
        let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
        let mut reference = Vec::new();
        while let Some(frame) = d.next_frame().unwrap() {
            reference.push(frame);
        }
        assert_eq!(reference.len(), 25);
        for target in [400_000, 960_000, 0, 479_999, 480_000, 920_000] {
            d.seek(target).unwrap();
            let mut frame = d.next_frame().unwrap().unwrap();
            let first = frame.pts_us;
            assert!(
                frame.pts_us <= target,
                "{name}: {target} -> {}",
                frame.pts_us
            );
            while frame.pts_us < target {
                frame = d.next_frame().unwrap().unwrap();
            }
            let expected = reference.iter().find(|f| f.pts_us >= target).unwrap();
            assert_eq!(frame.pts_us, expected.pts_us, "{name}: {target}");
            assert!(frame.bgra() == expected.bgra(), "{name}: {target}");
            d.seek(target).unwrap();
            assert_eq!(d.next_timestamp().unwrap(), Some(first), "{name}: {target}");
        }
    }
}

#[test]
fn variable_frame_spacing_uses_pts() {
    let clip = Clip::generate(
        "vfr.mkv",
        &[
            "-i",
            "testsrc2=s=64x48:r=10:d=1",
            "-vf",
            "select='not(eq(n,2)+eq(n,5)+eq(n,6))'",
            "-fps_mode",
            "vfr",
            "-c:v",
            "ffv1",
        ],
    );
    let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    assert!(!d.has_audio());
    assert!(d.chapters().is_empty());
    assert_eq!(
        clip.timestamps(),
        [0, 100_000, 300_000, 400_000, 700_000, 800_000, 900_000]
    );
    for tick in [0, 1, 3, 4, 7, 8, 9] {
        assert_eq!(d.next_frame().unwrap().unwrap().pts_us, tick * 100_000);
    }
    assert!(d.next_frame().unwrap().is_none());
    assert!(d.thumbnail(500_000).unwrap() == d.thumbnail(700_000).unwrap());
    assert_eq!(d.next_timestamp().unwrap(), Some(800_000));
    assert!(AudioDecoder::open(&clip.0, 48_000).is_err());
}

#[test]
fn duplicate_pts_and_unaligned_bgra_rows_keep_frame_identity() {
    let clip = Clip::generate(
        "duplicate.mkv",
        &[
            "-i",
            "testsrc=s=65x47:r=8:d=1",
            "-vf",
            "format=bgra,setpts=floor(N/2)*2",
            "-fps_mode",
            "passthrough",
            "-c:v",
            "ffv1",
        ],
    );
    let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    let mut first = Vec::new();
    assert_eq!(
        clip.timestamps(),
        [0, 0, 250_000, 250_000, 500_000, 500_000, 750_000, 750_000]
    );
    for tick in 0..4 {
        let a = d.next_frame().unwrap().unwrap();
        let b = d.next_frame().unwrap().unwrap();
        assert_eq!(a.pts_us, tick * 250_000);
        assert_eq!(b.pts_us, a.pts_us);
        assert_eq!(a.bgra().unwrap().len(), 65 * 47 * 4);
        assert!(a.bgra() != b.bgra());
        first.push(a);
    }
    assert!(d.next_frame().unwrap().is_none());
    for reference in first.iter().rev() {
        d.seek(reference.pts_us).unwrap();
        let mut actual = d.next_frame().unwrap().unwrap();
        while actual.pts_us < reference.pts_us {
            actual = d.next_frame().unwrap().unwrap();
        }
        assert!(
            actual.bgra() == reference.bgra(),
            "duplicate PTS {}",
            reference.pts_us
        );
    }
}

#[test]
fn raw_video_without_timestamps_uses_frame_durations() {
    for (name, codec, rate, n, period, divisor) in [
        ("raw.h264", H264, "25", 50, 40_000, 1),
        ("raw.m2v", "mpeg2video", "30000/1001", 60, 1_001_000, 30),
    ] {
        let source = format!("testsrc2=s=160x96:r={rate}:d=2");
        let clip = Clip::generate(name, &["-i", &source, "-c:v", codec, "-g", "12"]);
        let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
        let timestamps = clip.timestamps();
        assert_eq!(timestamps.len(), n as usize);
        for i in 0..n {
            let frame = d.next_frame().unwrap().unwrap();
            let expected = (i * period + divisor / 2) / divisor;
            assert_eq!(frame.pts_us, expected, "{name}, frame {i}");
            assert_eq!(timestamps[i as usize], expected, "{name}, frame {i}");
        }
        assert!(d.next_frame().unwrap().is_none());
        d.seek(1_000_000).unwrap();
        assert_eq!(d.next_frame().unwrap().unwrap().pts_us, 0);
        for &expected in &timestamps[1..] {
            assert_eq!(d.next_timestamp().unwrap(), Some(expected));
        }
        assert!(d.next_timestamp().unwrap().is_none());
        assert_eq!(d.thumbnail(1_000_000).unwrap().2.len(), 160 * 96 * 4);
        assert_eq!(
            d.next_timestamp().unwrap(),
            Some(timestamps[timestamps.partition_point(|&t| t < 1_000_000) + 1])
        );
    }
}

#[test]
fn chapters_use_video_origin_and_do_not_move_the_cursor() {
    let metadata = Clip(std::env::temp_dir().join(format!("vcat-{}.ffmeta", std::process::id())));
    std::fs::write(
        &metadata.0,
        ";FFMETADATA1\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=5000\nEND=5420\ntitle=始まり\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=5420\nEND=6000\n",
    )
    .unwrap();
    let clip = Clip::generate(
        "chapters.mkv",
        &[
            "-i",
            "testsrc2=s=64x48:r=25:d=1",
            "-f",
            "ffmetadata",
            "-i",
            metadata.0.to_str().unwrap(),
            "-map_chapters",
            "1",
            "-output_ts_offset",
            "5",
            "-c:v",
            "ffv1",
        ],
    );
    let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    assert_eq!(d.next_timestamp().unwrap(), Some(0));
    assert_eq!(
        d.chapters(),
        [(0, "始まり".into()), (420_000, String::new())]
    );
    assert_eq!(d.next_frame().unwrap().unwrap().pts_us, 40_000);
    assert_eq!(d.next_timestamp().unwrap(), Some(80_000));
}

#[test]
fn aac_seek_and_fractional_video_rate() {
    let clip = Clip::generate(
        "aac.mp4",
        &[
            "-i",
            "testsrc2=s=164x100:r=30000/1001:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=d=2:r=44100",
            "-c:v",
            H264,
            "-bf",
            "0",
            "-g",
            "15",
            "-c:a",
            "aac",
        ],
    );
    let mut video = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    let mut audio = AudioDecoder::open(&clip.0, 48_000).unwrap();
    for i in 0..60 {
        let frame = video.next_frame().unwrap().unwrap();
        assert_eq!(frame.pts_us, (i * 1_001_000 + 15) / 30);
    }
    assert!(video.next_frame().unwrap().is_none());
    let mut samples = 0;
    while let Some(block) = audio.next_frame().unwrap() {
        assert_eq!(block.pts_us * 48_000 / 1_000_000, samples);
        samples += (block.samples.len() / 2) as i64;
    }
    assert_eq!(samples, 96_000);

    // At the native rate only 136 samples of the last 1,024-sample AAC
    // frame belong to the track. Seeking must discard the same padding.
    let mut native = AudioDecoder::open(&clip.0, 44_100).unwrap();
    native.seek(1_980_000).unwrap();
    let mut tail = 0;
    while let Some(block) = native.next_frame().unwrap() {
        tail += block.samples.len() / 2;
    }
    assert_eq!(tail, 882);

    for target in [1_880_005, 713_001, 0] {
        audio.seek(target).unwrap();
        let block = audio.next_frame().unwrap().unwrap();
        assert!(
            (target..=target + 21).contains(&block.pts_us),
            "{}",
            block.pts_us
        );
        assert!(block.samples.iter().any(|s| s.abs() > 0.01));
    }
}

#[test]
fn seek_after_transport_stream_start_offset() {
    let clip = Clip::generate(
        "offset.ts",
        &[
            "-i",
            "testsrc2=s=160x96:r=25:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=d=2:r=48000",
            "-c:v",
            H264,
            "-bf",
            "0",
            "-g",
            "12",
            "-c:a",
            "aac",
            "-f",
            "mpegts",
        ],
    );
    let mut d = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    for i in 0..50 {
        let frame = d.next_frame().unwrap().unwrap();
        assert_eq!(frame.pts_us, i * 40_000);
    }
    for target in [1_421_000, 1_001_000, 210_000, 0] {
        d.seek(target).unwrap();
        let first = d.next_frame().unwrap().unwrap();
        assert!(first.pts_us <= target, "{target} -> {}", first.pts_us);
    }
}

#[test]
fn stereo_resampling_drain_and_sample_accurate_seek() {
    let clip = Clip::generate(
        "audio.mov",
        &[
            "-i",
            "testsrc2=s=64x48:r=10:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=d=2:r=44100",
            "-c:v",
            "mpeg4",
            "-c:a",
            "pcm_s16le",
            "-output_ts_offset",
            "5",
        ],
    );
    let mut d = AudioDecoder::open(&clip.0, 48_000).unwrap();
    let mut frames = 0;
    while let Some(audio) = d.next_frame().unwrap() {
        assert_eq!(audio.pts_us * 48_000 / 1_000_000, frames);
        assert!(!audio.samples.is_empty());
        let (stereo, remainder) = audio.samples.as_chunks::<2>();
        assert!(remainder.is_empty());
        assert!(stereo.iter().all(|[l, r]| l == r));
        frames += (audio.samples.len() / 2) as i64;
    }
    assert_eq!(frames, 96_000);
    assert!(d.next_frame().unwrap().is_none());
    for target in [1_512_345, 112_300, 0] {
        d.seek(target).unwrap();
        let audio = d.next_frame().unwrap().unwrap();
        assert!(
            (target..=target + 21).contains(&audio.pts_us),
            "{}",
            audio.pts_us
        );
        assert!(audio.samples.iter().any(|s| s.abs() > 0.01));
    }
}

#[test]
fn coarse_audio_timestamps_do_not_create_gaps() {
    // Matroska time base is 1 ms, while each input block lasts ~23.22 ms.
    let clip = Clip::generate(
        "audio.mkv",
        &[
            "-i",
            "testsrc2=s=64x48:r=10:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=d=1:r=44100",
            "-c:v",
            "ffv1",
            "-c:a",
            "pcm_s16le",
            // FFmpeg 8 already uses a 1 ms time base and lacks this option.
            #[cfg(windows)]
            "-timestamp_scale",
            #[cfg(windows)]
            "1000000",
        ],
    );
    let mut d = AudioDecoder::open(&clip.0, 48_000).unwrap();
    let mut cursor = 0;
    while let Some(audio) = d.next_frame().unwrap() {
        assert_eq!(audio.pts_us * 48_000 / 1_000_000, cursor);
        cursor += (audio.samples.len() / 2) as i64;
    }
    assert_eq!(cursor, 48_000);
}

#[test]
fn reject_bad_input() {
    assert!(unsafe { Decoder::open(Path::new("bad\0path"), ptr::null_mut()) }.is_err());
    assert!(unsafe { Decoder::open(Path::new("missing-file.mkv"), ptr::null_mut()) }.is_err());
    assert!(Decoder::open_worker(Path::new("missing-file.mkv")).is_err());
    assert!(AudioDecoder::open(Path::new("missing-file.mkv"), 0).is_err());
}

#[cfg(target_os = "macos")]
fn h264_with_b_frames(name: &str) -> Clip {
    Clip::generate(
        name,
        &[
            "-i",
            "testsrc2=s=320x192:r=25:d=2",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-bf",
            "3",
        ],
    )
}

#[cfg(target_os = "macos")]
#[test]
fn automatic_decode_preserves_reordered_timestamps_and_forced_cpu() {
    // A CI guest may lack a VideoToolbox session. Both outcomes are valid
    // here; the hardware-only test below also checks the retained buffer.
    let clip = h264_with_b_frames("auto.mp4");
    let expected = clip.timestamps();
    assert_eq!(expected.len(), 50);
    for device in [ptr::null_mut(), ptr::dangling_mut()] {
        // SAFETY: on macOS this value only selects the decoder mode.
        let mut d = unsafe { Decoder::open(&clip.0, device) }.unwrap();
        for &us in &expected {
            let f = d.next_frame().unwrap().unwrap();
            assert_eq!(f.pts_us, us);
            assert_eq!(d.hardware(), f.videotoolbox().is_some());
            assert_eq!(f.has_surface(), d.hardware());
            assert_eq!(f.bgra().is_some(), !d.hardware());
            if device.is_null() {
                assert!(!d.hardware());
            }
            assert_eq!(d.rewind_slots(), 0);
            assert_eq!(d.playback_slots(), 0);
            assert_eq!(d.step_slots(), 0);
        }
        assert!(d.next_frame().unwrap().is_none());
        for &target in &[1_280_000, 560_000, 0] {
            d.seek(target).unwrap();
            let mut f = d.next_frame().unwrap().unwrap();
            while f.pts_us < target {
                f = d.next_frame().unwrap().unwrap();
            }
            assert_eq!(f.pts_us, target);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn automatic_decode_falls_back_for_h264_444() {
    // H.264 is eligible for VideoToolbox, but this stream cannot use
    // the renderer's NV12 or P010 path. Keep its chroma on the CPU.
    let clip = Clip::generate(
        "h264-444.mp4",
        &[
            "-i",
            "testsrc2=s=128x72:r=25:d=0.2,format=yuv444p",
            "-c:v",
            H264,
            "-pix_fmt",
            "yuv444p",
        ],
    );
    // SAFETY: on macOS a non-null token only requests VideoToolbox.
    let mut d = unsafe { Decoder::open(&clip.0, ptr::dangling_mut()) }.unwrap();
    for i in 0..5 {
        let f = d.next_frame().unwrap().unwrap();
        assert_eq!(f.pts_us, i * 40_000);
        assert!(!d.hardware() && !f.has_surface());
        assert_eq!(f.bgra().unwrap().len(), 128 * 72 * 4);
    }
    assert!(d.next_frame().unwrap().is_none());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires VideoToolbox H.264 decoding on a Mac"]
fn videotoolbox_surfaces_outlive_decoder() {
    use std::ffi::c_void;

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferGetWidth(pixel: *mut c_void) -> usize;
        fn CVPixelBufferGetHeight(pixel: *mut c_void) -> usize;
        fn CVPixelBufferGetPixelFormatType(pixel: *mut c_void) -> u32;
    }

    let clip = h264_with_b_frames("vt.mp4");
    // SAFETY: on macOS a non-null token requests VideoToolbox.
    let mut d = unsafe { Decoder::open(&clip.0, ptr::dangling_mut()) }.unwrap();
    let first = d.next_frame().unwrap().unwrap();
    assert!(d.hardware());
    assert!(first.is_clean_keyframe());
    let pixel = first.videotoolbox().unwrap();
    assert!(first.bgra().is_none() && first.rgb10().is_none());
    for i in 1..50 {
        let frame = d.next_frame().unwrap().unwrap();
        assert!(frame.videotoolbox().is_some());
        assert_eq!(frame.pts_us, i * 40_000);
    }
    d.seek(0).unwrap();
    assert_eq!(d.next_timestamp().unwrap(), Some(0));
    drop(d);
    // SAFETY: first owns its AVFrame throughout this block.
    unsafe {
        assert_eq!(CVPixelBufferGetWidth(pixel), 320);
        assert_eq!(CVPixelBufferGetHeight(pixel), 192);
        assert_eq!(
            CVPixelBufferGetPixelFormatType(pixel),
            u32::from_be_bytes(*b"420v")
        );
    }
    assert_eq!(first.color_range, 1);
}

#[cfg(windows)]
fn av1_clip(name: &str) -> Clip {
    Clip::generate(
        name,
        &[
            "-i",
            "testsrc2=s=320x192:r=10:d=0.5",
            "-c:v",
            "libaom-av1",
            "-cpu-used",
            "8",
        ],
    )
}

#[cfg(windows)]
#[test]
fn av1_rules_try_the_platform_device_and_replay_the_first_packet_on_cpu() {
    use windows::{
        Win32::Graphics::{Direct3D::D3D_DRIVER_TYPE_WARP, Direct3D11::*},
        core::Interface,
    };

    let clip = av1_clip("av1.mkv");
    let expected = clip.timestamps();
    assert_eq!(expected.len(), 5);
    // WARP supplies a real D3D11 device without a physical video decoder.
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            Default::default(),
            D3D11_CREATE_DEVICE_FLAG::default(),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .unwrap();
    let device = device.unwrap();
    let choices = decoder_choices(false);
    assert!(
        choices
            .iter()
            .any(|c| c.codec == "av1" && c.decoder == "libdav1d" && c.software)
    );
    for rule in ["gpu", "libdav1d", "libaom-av1"] {
        let rules = BTreeMap::from([("av1".into(), rule.into())]);
        let source = Source::probe(&clip.0).unwrap();
        assert_eq!(source.video_codec(), Some("av1"));
        let result = unsafe { source.video_with_options(device.as_raw(), &rules, 2) };
        // The distribution runtime can have fewer decoders than the SDK.
        if rule != "gpu" && !choices.iter().any(|c| c.decoder == rule && c.software) {
            assert!(result.is_err());
            continue;
        }
        let mut d = result.unwrap();
        assert_eq!(d.codec_name(), "av1");
        assert_eq!(
            d.decoder_name(),
            if rule == "gpu" { "libdav1d" } else { rule }
        );
        for &pts in &expected {
            let f = d.next_frame().unwrap().unwrap();
            assert_eq!(f.pts_us, pts);
            assert!(f.bgra().is_some());
        }
        assert!(!d.hardware());
        assert!(d.next_frame().unwrap().is_none());
    }
    let rules = BTreeMap::from([("av1".into(), "av1".into())]);
    let source = Source::probe(&clip.0).unwrap();
    assert!(unsafe { source.video_with_options(ptr::null_mut(), &rules, 0) }.is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "needs a physical GPU with D3D11VA H.264 support"]
fn hardware_surfaces_outlive_decoder() {
    use windows::{
        Win32::Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*, Dxgi::Common::DXGI_FORMAT_NV12,
        },
        core::Interface,
    };

    let clip = Clip::generate(
        "hw.mp4",
        &[
            "-i",
            "testsrc2=s=320x180:r=25:d=3",
            "-c:v",
            "libopenh264",
            "-g",
            "12",
        ],
    );
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .unwrap();
    let device = device.unwrap();
    for (rule, hardware) in [("cpu", false), ("h264", false), ("gpu", true)] {
        let rules = BTreeMap::from([("h264".into(), rule.into())]);
        let source = Source::probe(&clip.0).unwrap();
        let mut d = unsafe { source.video_with_options(device.as_raw(), &rules, 3) }.unwrap();
        let first = d.next_frame().unwrap().unwrap();
        assert_eq!(first.pts_us, 0);
        assert_eq!(first.has_surface(), hardware);
        assert_eq!(d.threads(), if hardware { 1 } else { 3 });
    }
    let av1 = av1_clip("hw-av1.mkv");
    let rules = BTreeMap::from([("av1".into(), "gpu".into())]);
    let source = Source::probe(&av1.0).unwrap();
    let mut av1_decoder = unsafe { source.video_with_options(device.as_raw(), &rules, 0) }.unwrap();
    for pts in av1.timestamps() {
        let frame = av1_decoder.next_frame().unwrap().unwrap();
        assert_eq!(frame.pts_us, pts);
        assert_eq!(
            av1_decoder.decoder_name(),
            if frame.has_surface() {
                "av1"
            } else {
                "libdav1d"
            }
        );
    }
    drop(av1_decoder);
    let mut d = unsafe { Decoder::open(&clip.0, device.as_raw()) }.unwrap();
    drop(device);
    let first = d.next_frame().unwrap().unwrap();
    assert!(d.hardware());
    assert!(d.thumbnail(400_000).is_err());
    assert!(first.bgra().is_none());
    for i in 1..75 {
        let f = d.next_frame().unwrap().unwrap();
        assert_eq!(f.pts_us, i * 40_000);
        assert!(f.d3d11().is_some());
    }
    assert!(d.next_frame().unwrap().is_none());
    d.seek(0).unwrap();
    for i in 0..75 {
        assert_eq!(d.next_timestamp().unwrap(), Some(i * 40_000));
        assert!(d.hardware());
    }
    assert!(d.next_timestamp().unwrap().is_none());
    d.seek(1_000_000).unwrap();
    assert!(d.next_frame().unwrap().unwrap().pts_us <= 1_000_000);
    drop(d);
    let (raw, slice) = first.d3d11().unwrap();
    let texture = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }.unwrap();
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    assert_eq!(desc.Format, DXGI_FORMAT_NV12);
    assert!(slice < desc.ArraySize);
}
