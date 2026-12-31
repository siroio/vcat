use std::{ffi::c_void, process::Command, ptr};
use vcat_decode::{Decoder, Frame};
#[cfg(windows)]
use windows::{
    Win32::Graphics::{
        Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*, Dxgi::Common::DXGI_FORMAT_P010,
    },
    core::Interface,
};

fn decode(trc: &str, metadata: &str, value: &str, device: *mut c_void) -> Frame {
    #[cfg(target_os = "macos")]
    let codec = "libx265";
    #[cfg(windows)]
    let codec = if !device.is_null() {
        "libvpx-vp9"
    } else {
        "ffv1"
    };
    let path = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("hdr-{}-{codec}-{trc}.mkv", std::process::id()));
    // Label raw Y'CbCr samples before encoding so the fixture generator
    // does not silently transcode from its default color matrix.
    let graph = format!(
        "nullsrc=s=320x180:d=0.1,format=yuv420p10le,geq=lum=440:cb=440:cr=630,\
        setparams=range=limited:colorspace=bt2020nc:color_primaries=bt2020:color_trc={trc}"
    );
    let mut cmd = Command::new(env!("VCAT_TEST_FFMPEG"));
    cmd.args(["-v", "error", "-y", "-f", "lavfi"]);
    #[cfg(windows)]
    cmd.args([
        metadata,
        value,
        "-i",
        &graph,
        "-frames:v",
        "1",
        "-c:v",
        codec,
    ]);
    #[cfg(target_os = "macos")]
    {
        // FFmpeg 8 lacks the metadata CLI switches used by the Windows SDK.
        // Embed the same values as HEVC SEI and keep the samples lossless.
        let key = match metadata {
            "-content_light" => "max-cll",
            "-mastering_display" => "master-display",
            _ => unreachable!(),
        };
        let params = format!("lossless=1:pools=none:frame-threads=1:{key}={value}");
        cmd.args([
            "-i",
            &graph,
            "-frames:v",
            "1",
            "-c:v",
            codec,
            "-pix_fmt",
            "yuv420p10le",
            "-color_primaries",
            "bt2020",
            "-colorspace",
            "bt2020nc",
            "-color_trc",
            trc,
            "-color_range",
            "tv",
            "-x265-params",
            &params,
        ]);
    }
    let out = cmd.arg(&path).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // SAFETY: CPU tests pass null, hardware callers keep their device alive.
    let mut decoder = unsafe { Decoder::open(&path, device) }.unwrap();
    let frame = decoder.next_frame().unwrap().unwrap();
    if device.is_null() {
        let (w, h, bgra) = decoder.thumbnail(0).unwrap();
        assert_eq!((w, h), (224, 126));
        assert_eq!(bgra.len(), 224 * 126 * 4);
        assert!(
            bgra[2] > bgra[1] && bgra[1] > bgra[0] && bgra[3] == 255,
            "{trc} {:?}",
            &bgra[..4]
        );
    }
    drop(decoder);
    std::fs::remove_file(path).unwrap();
    frame
}

#[test]
fn cpu_hdr_preserves_transfer_primaries_peak_and_ten_bit_rgb() {
    for (trc, id, metadata, value, peak) in [
        ("smpte2084", 16, "-content_light", "1234,456", 1234.0),
        (
            "arib-std-b67",
            18,
            "-mastering_display",
            "G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(40000000,1)",
            4000.0,
        ),
    ] {
        let frame = decode(trc, metadata, value, ptr::null_mut());
        assert_eq!((frame.color_space, frame.color_range), (9, 1));
        assert_eq!((frame.color_trc, frame.color_primaries), (id, 9));
        assert_eq!(frame.peak_nits, peak);
        assert!(frame.bgra().is_none() && !frame.has_surface());
        let packed = frame.rgb10().unwrap();
        assert_eq!(packed.len(), 320 * 180 * 4);
        let word = u32::from_le_bytes(packed[..4].try_into().unwrap());
        let rgb = [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023];
        // BT.2020 non-constant-luminance conversion to full-range RGB10.
        for (actual, expected) in rgb.into_iter().zip([638, 376, 284]) {
            assert!(actual.abs_diff(expected) <= 3, "{trc} {rgb:?}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a Mac supporting VideoToolbox HEVC Main 10"]
fn videotoolbox_hdr_metadata_survives_on_p010_surface() {
    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferGetPixelFormatType(pixel: *mut c_void) -> u32;
    }
    let frame = decode(
        "smpte2084",
        "-content_light",
        "1234,456",
        ptr::dangling_mut(),
    );
    assert_eq!((frame.color_space, frame.color_range), (9, 1));
    assert_eq!((frame.color_trc, frame.color_primaries), (16, 9));
    assert_eq!(frame.peak_nits, 1234.0);
    let pixel = frame.videotoolbox().unwrap();
    // SAFETY: frame still owns its pixel buffer after the decoder drops.
    assert_eq!(
        unsafe { CVPixelBufferGetPixelFormatType(pixel) },
        u32::from_be_bytes(*b"x420")
    );
}

#[cfg(windows)]
#[test]
#[ignore = "needs D3D11VA VP9 Profile 2 and the libvpx-vp9 encoder"]
fn hardware_hdr_metadata_survives_on_p010_surface() {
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
    let frame = decode("smpte2084", "-content_light", "1234,456", device.as_raw());
    assert_eq!((frame.color_space, frame.color_range), (9, 1));
    assert_eq!((frame.color_trc, frame.color_primaries), (16, 9));
    assert_eq!(frame.peak_nits, 1234.0);
    assert!(frame.bgra().is_none() && frame.rgb10().is_none());
    let (ptr, slice) = frame.d3d11().unwrap();
    let source = unsafe { ID3D11Texture2D::from_raw_borrowed(&ptr) }.unwrap();
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { source.GetDesc(&mut desc) };
    assert_eq!(desc.Format, DXGI_FORMAT_P010);
    assert!(slice < desc.ArraySize);
}
