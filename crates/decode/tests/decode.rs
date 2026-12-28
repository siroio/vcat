use std::{
    path::{Path, PathBuf},
    process::Command,
    ptr,
};
use vcat_decode::{AudioDecoder, Decoder};

// ffmpeg.exe is only a fixture generator. The application uses the DLLs directly.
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
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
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
    assert_eq!(d.fps(), 25.);
    assert_eq!(d.duration_us(), Some(2_000_000));

    let mut reference = Vec::new();
    while let Some(frame) = d.next_frame().unwrap() {
        assert_eq!(frame.pts_us, reference.len() as i64 * 40_000);
        assert_eq!(frame.duration_us, 40_000);
        assert_eq!((frame.width, frame.height), (162, 90));
        assert!(frame.d3d11().is_none());
        assert_eq!(frame.bgra().unwrap().len(), 162 * 90 * 4);
        reference.push(frame);
    }
    assert_eq!(reference.len(), 50);
    assert!(d.next_frame().unwrap().is_none());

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
    drop(d);
    assert_ne!(reference[0].bgra(), reference[49].bgra());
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
    for tick in [0, 1, 3, 4, 7, 8, 9] {
        assert_eq!(d.next_frame().unwrap().unwrap().pts_us, tick * 100_000);
    }
    assert!(d.next_frame().unwrap().is_none());
    assert!(AudioDecoder::open(&clip.0, 48_000).is_err());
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
        let expected = frames * 1_000_000 / 48_000;
        assert!(
            audio.pts_us.abs_diff(expected) <= 22,
            "{} vs {expected}",
            audio.pts_us
        );
        assert!(!audio.samples.is_empty());
        assert_eq!(audio.samples.len() % 2, 0);
        assert!(audio.samples.chunks_exact(2).all(|s| s[0] == s[1]));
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
fn reject_bad_input() {
    assert!(unsafe { Decoder::open(Path::new("bad\0path"), ptr::null_mut()) }.is_err());
    assert!(unsafe { Decoder::open(Path::new("missing-file.mkv"), ptr::null_mut()) }.is_err());
    assert!(AudioDecoder::open(Path::new("missing-file.mkv"), 0).is_err());
}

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
    let mut d = unsafe { Decoder::open(&clip.0, device.as_raw()) }.unwrap();
    drop(device);
    let first = d.next_frame().unwrap().unwrap();
    assert!(d.hardware());
    assert!(first.bgra().is_none());
    for i in 1..75 {
        let f = d.next_frame().unwrap().unwrap();
        assert_eq!(f.pts_us, i * 40_000);
        assert!(f.d3d11().is_some());
    }
    assert!(d.next_frame().unwrap().is_none());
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
