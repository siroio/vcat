use std::{path::PathBuf, process::Command, ptr};
use vcat_decode::{AudioStream, Decoder};

struct Clip(PathBuf);

impl Clip {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("vcat-{}-{name}.mkv", std::process::id()));
        let output = Command::new(env!("VCAT_TEST_FFMPEG"))
            .args([
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=s=64x48:d=3:r=10",
            ])
            // FFmpeg 8 writes Matroska timestamps at millisecond precision.
            // Use 20 ms packets so a post-seek anchor can identify the exact
            // sample on either track. decode.rs tests coarse timestamps.
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:r=44100:d=3:samples_per_frame=882",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=f=880:r=48000:d=3:samples_per_frame=960",
            ])
            .args([
                "-map",
                "0",
                "-map",
                "1",
                "-map",
                "2",
                "-c:v",
                "ffv1",
                "-c:a",
                "pcm_s16le",
            ])
            .args(["-disposition:a:0", "0", "-disposition:a:1", "default"])
            .args([
                "-metadata:s:a:0",
                "language=jpn",
                "-metadata:s:a:0",
                "title=解説",
            ])
            .args(["-metadata:s:a:1", "language=eng"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self(path)
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn read_all(stream: &mut AudioStream) -> Vec<f32> {
    let mut left = Vec::new();
    while let Some(block) = stream.next_block().unwrap() {
        assert!(!block.is_empty());
        let (pairs, extra) = block.as_chunks::<2>();
        assert!(extra.is_empty());
        left.extend(pairs.iter().map(|[l, _]| *l));
    }
    assert!(stream.next_block().unwrap().is_none());
    left
}

fn frequency(data: &[f32]) -> f64 {
    // Ignore start/end transients, then count rising zero crossings.
    let center = &data[2400..data.len() - 2400];
    let crossings = center
        .windows(2)
        .filter(|w| w[0] <= 0. && w[1] > 0.)
        .count();
    crossings as f64 * 48_000. / center.len() as f64
}

#[test]
fn automatic_and_explicit_tracks_share_menu_numbering() {
    let clip = Clip::new("tracks");
    let decoder = unsafe { Decoder::open(&clip.0, ptr::null_mut()) }.unwrap();
    assert_eq!(
        decoder.audio_tracks(),
        ["jpn · 解説 · pcm_s16le", "eng · pcm_s16le"]
    );
    for (requested, selected, hz) in [(None, 2, 880.), (Some(1), 1, 440.), (Some(2), 2, 880.)] {
        let mut stream = AudioStream::open(&clip.0, 48_000, requested, 1.).unwrap();
        assert_eq!(stream.track(), selected);
        stream.seek(1_000_000).unwrap();
        let samples = read_all(&mut stream);
        assert!((frequency(&samples) - hz).abs() < 2.);
        assert!(samples.len().abs_diff(96_000) <= 2);
    }
    for bad in [0, 3, usize::MAX] {
        assert!(AudioStream::open(&clip.0, 48_000, Some(bad), 1.).is_err());
    }
}

#[test]
fn negative_start_delays_audio_on_the_media_clock() {
    let clip = Clip::new("offset");
    for speed in [0.25, 1., 1.25, 4.] {
        let mut stream = AudioStream::open(&clip.0, 48_000, Some(1), speed).unwrap();
        stream.seek(-200_000).unwrap();
        assert_eq!(stream.media_time_us(0), -200_000);
        let expected = (9_600. / speed) as i64;
        let mut frames = 0;
        while frames < expected {
            let silence = stream.next_block().unwrap().unwrap();
            assert!(silence.iter().all(|&s| s == 0.));
            frames += (silence.len() / 2) as i64;
        }
        assert_eq!(frames, expected);
        assert_eq!(stream.media_time_us(frames), 0);
        let audio = stream.next_block().unwrap().unwrap();
        assert!(audio.iter().any(|s| s.abs() > 0.01));

        stream.seek(-200_000).unwrap();
        stream.seek(750_000).unwrap();
        assert_eq!(stream.media_time_us(0), 750_000);
        let audio = stream.next_block().unwrap().unwrap();
        assert!(audio.iter().any(|s| s.abs() > 0.01));
    }
}

#[test]
fn packed_surround_keeps_the_speaker_order_and_timing() {
    let clip = Clip(std::env::temp_dir().join(format!("vcat-{}-surround.mkv", std::process::id())));
    let output = Command::new(env!("VCAT_TEST_FFMPEG"))
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=s=64x48:d=1:r=10",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc=0.1|0.2|0.3|0.4|0.5|0.6|0.7|0.8:c=7.1:s=48000:d=1",
            "-c:v",
            "ffv1",
            "-c:a",
            "pcm_f32le",
        ])
        .arg(&clip.0)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for mask in [0, 0x1ff, 0x40000] {
        assert!(AudioStream::open_mask(&clip.0, 48_000, None, 1., mask).is_err());
    }
    for (mask, channels) in [(3, 2), (4, 1), (0x60f, 6), (0x63f, 8)] {
        for speed in [1., 1.5] {
            let mut stream = AudioStream::open_mask(&clip.0, 48_000, None, speed, mask).unwrap();
            assert_eq!(stream.channels(), channels);
            let input = stream.next_block().unwrap().unwrap();
            if speed == 1. && channels == 8 {
                for (i, v) in input[..8].iter().enumerate() {
                    assert!((*v - (i + 1) as f32 * 0.1).abs() < 0.0001);
                }
            }
            stream.seek(-10_000).unwrap();
            let silence = stream.next_block().unwrap().unwrap();
            assert_eq!(silence.len(), (480. / speed).ceil() as usize * channels);
            assert!(silence.iter().all(|v| *v == 0.));
            stream.seek(200_000).unwrap();
            let mut total = 0;
            while let Some(buf) = stream.next_block().unwrap() {
                assert_eq!(buf.len() % channels, 0);
                total += buf.len() / channels;
            }
            assert!(stream.media_time_us(total as i64).abs_diff(1_000_000) < 60_000);
        }
    }
}

#[test]
fn tempo_preserves_pitch_across_seek_and_reports_media_time() {
    let clip = Clip::new("pitch");
    for speed in [0.25, 0.5, 0.75, 1.25, 1.5, 2., 3., 4.] {
        let mut stream = AudioStream::open(&clip.0, 48_000, Some(1), speed).unwrap();
        assert!(stream.next_block().unwrap().is_some());
        stream.seek(500_000).unwrap();
        assert_eq!(stream.media_time_us(0), 500_000);
        assert_eq!(
            stream.media_time_us(48_000),
            500_000 + (speed * 1_000_000.) as i64
        );
        let samples = read_all(&mut stream);
        let hz = frequency(&samples);
        let end_us = stream.media_time_us(samples.len() as i64);
        assert!((hz - 440.).abs() < 5., "{speed}x pitch {hz}");
        // atempo works in overlapping windows, so the final window is partial.
        assert!(
            end_us.abs_diff(3_000_000) <= 70_000,
            "{speed}x end {end_us}"
        );
        stream.seek(0).unwrap();
        assert!(stream.next_block().unwrap().is_some());
    }
    for speed in [f64::NAN, 0., 0.24, 4.1] {
        assert!(AudioStream::open(&clip.0, 48_000, None, speed).is_err());
    }
}
