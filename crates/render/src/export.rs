use std::{
    fs::{self, File},
    io::{BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
};
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{HANDLE, HGLOBAL},
        Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_DIB,
        },
    },
    core::{Error, Owned},
};

use crate::Presenter;
#[cfg(windows)]
use crate::gpu::Readback;

impl Presenter {
    #[cfg(windows)]
    fn capture(&self) -> Result<Readback<'_>, String> {
        let frame = self.last.upgrade().ok_or("No video frame to capture")?;
        self.gpu
            .capture(&frame)
            .map_err(|e| self.device_error("D3D11 frame capture", e))
    }

    /// Save the current picture at its original pixel dimensions as an SDR PNG.
    /// Excludes zoom, bars, subtitles and UI. Never replaces an existing file.
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        self.save_png_first_available([path.to_owned()]).map(drop)
    }

    /// Capture once. Atomically reserve a name even if several players
    /// are exporting the same picture to the same directory.
    pub fn save_png_first_available(
        &self,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<PathBuf, String> {
        let image = self.capture()?;
        let mut paths = paths.into_iter().peekable();
        while let Some(path) = paths.next() {
            let file = match File::create_new(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == ErrorKind::AlreadyExists && paths.peek().is_some() => {
                    continue;
                }
                Err(e) => return Err(format!("{}: {e}", path.display())),
            };
            write_png(
                image.size(),
                image.pixel_aspect,
                image.rows(),
                BufWriter::new(file),
            )
            .map_err(|e| {
                // Only remove our own incomplete file after the writer has closed.
                let _ = fs::remove_file(&path);
                format!("PNG export to {}: {e}", path.display())
            })?;
            return Ok(path);
        }
        Err("no PNG filename supplied".into())
    }

    /// Copy the same full-resolution SDR picture to the Windows clipboard.
    #[cfg(windows)]
    pub fn copy_frame(&self) -> Result<(), String> {
        // Prepare the complete DIB and release the GPU map before opening the
        // clipboard. Ownership passes to Windows only on SetClipboardData success.
        let dib = self.capture()?.dib().map_err(|e| format!("Bitmap: {e}"))?;
        unsafe {
            OpenClipboard(Some(self.window.hwnd)).map_err(|e| format!("OpenClipboard: {e}"))?;
            let result = EmptyClipboard().and_then(|_| {
                SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(dib.0)))?;
                std::mem::forget(dib);
                Ok(())
            });
            result
                .and(CloseClipboard())
                .map_err(|e| format!("Copy frame: {e}"))
        }
    }

    #[cfg(target_os = "macos")]
    pub fn copy_frame(&self) -> Result<(), String> {
        let image = self.capture()?;
        let mut png = Vec::new();
        write_png(image.size(), image.pixel_aspect, image.rows(), &mut png)
            .map_err(|e| format!("PNG encoding: {e}"))?;
        crate::macos::copy_png(&png)
    }
}

fn write_png<'a>(
    (w, h): (u32, u32),
    (num, den): (u32, u32),
    rows: impl Iterator<Item = &'a [[u8; 4]]>,
    out: impl Write,
) -> Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(out, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    encoder.set_compression(png::Compression::Fast);
    if num != den {
        // PNG pHYs records density, the reciprocal of sample aspect ratio.
        encoder.set_pixel_dims(Some(png::PixelDimensions {
            xppu: den,
            yppu: num,
            unit: png::Unit::Unspecified,
        }));
    }
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;
    let mut rgb = vec![[0; 3]; w as usize];
    for row in rows {
        for (pixel, &[b, g, r, _]) in rgb.iter_mut().zip(row) {
            *pixel = [r, g, b];
        }
        stream.write_all(rgb.as_flattened())?;
    }
    stream.finish()?;
    writer.finish()
}

#[cfg(windows)]
impl Readback<'_> {
    fn dib(&self) -> windows::core::Result<Owned<HGLOBAL>> {
        let (w, h) = self.size();
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: h as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: w * h * 4,
            ..Default::default()
        };
        // Positive biHeight specifies bottom-up, tightly packed BGRA rows.
        // The texture limit (16384 per side) bounds this allocation to 1 GiB + header.
        unsafe {
            let size = (header.biSize + header.biSizeImage) as usize;
            let dib = Owned::new(GlobalAlloc(GMEM_MOVEABLE, size)?);
            let ptr = GlobalLock(*dib).cast::<BITMAPINFOHEADER>();
            if ptr.is_null() {
                return Err(Error::from_thread());
            }
            ptr.write(header);
            let mut dst = ptr.add(1).cast::<[u8; 4]>();
            for row in self.rows().rev() {
                dst.copy_from_nonoverlapping(row.as_ptr(), row.len());
                dst = dst.add(row.len());
            }
            // A zero return is normal after releasing the last lock.
            let _ = GlobalUnlock(*dib);
            Ok(dib)
        }
    }
}

#[cfg(windows)]
#[test]
fn clipboard_dib_has_an_opaque_bottom_up_bitmap_without_touching_the_clipboard()
-> windows::core::Result<()> {
    let gpu = crate::gpu::Gpu::new()?;
    let pixels = [[1, 2, 3, 0], [4, 5, 6, 0], [7, 8, 9, 0], [10, 11, 12, 0]];
    let picture = gpu.upload_bgra(pixels.as_flattened(), 2, 2)?;
    let dib = gpu.capture(&picture.0)?.dib()?;
    unsafe {
        let ptr = GlobalLock(*dib).cast::<BITMAPINFOHEADER>();
        assert!(!ptr.is_null());
        let header = ptr.read();
        let bytes = ptr.add(1).cast::<[u8; 16]>().read();
        let _ = GlobalUnlock(*dib);
        assert_eq!((header.biSize, header.biWidth, header.biHeight), (40, 2, 2));
        assert_eq!(
            (header.biPlanes, header.biBitCount, header.biSizeImage),
            (1, 32, 16)
        );
        assert_eq!(header.biCompression, BI_RGB.0);
        assert_eq!(
            bytes,
            [7, 8, 9, 255, 10, 11, 12, 255, 1, 2, 3, 255, 4, 5, 6, 255]
        );
    }
    Ok(())
}
