use super::*;

/// Kept separate from the playback cache and its spare decoder texture.
pub(super) struct Preview {
    surface: Surface,
    shader: ID3D11PixelShader,
    x: f32,
}

impl Gpu {
    pub fn set_preview(&mut self, pixels: &[u8], w: u32, h: u32, x: f32) -> Result<()> {
        Self::validate_rgb(pixels, w, h)?;
        if !x.is_finite() {
            return Err(Error::new(E_INVALIDARG, "Preview position must be finite"));
        }
        let preview = match &mut self.preview {
            Some(current) => {
                if (current.surface.width, current.surface.height) != (w, h) {
                    current.surface = Surface::new(&self.device, w, h, BGRA)?;
                }
                current
            }
            slot => {
                let ps = include_bytes!(concat!(env!("OUT_DIR"), "/preview.cso"));
                slot.insert(Preview {
                    surface: Surface::new(&self.device, w, h, BGRA)?,
                    shader: create(|out| unsafe {
                        self.device.CreatePixelShader(ps, None, Some(out))
                    })?,
                    x: 0.0,
                })
            }
        };
        preview.x = x.clamp(0.0, 1.0);
        preview.surface.update_rgb(&self.context, pixels);
        Ok(())
    }

    pub fn clear_preview(&mut self) -> bool {
        self.preview.take().is_some()
    }
}

impl Preview {
    pub(super) fn draw(&self, gpu: &Gpu, target: &ID3D11RenderTargetView, w: u32, h: u32) {
        const MARGIN: u32 = 8;
        const BORDER: u32 = 3; // 1 px outline + 2 px matte in video.hlsl
        let inset = 2 * (MARGIN + BORDER);
        if w <= inset || h <= inset {
            return;
        }
        let mut bounds = viewport(
            (w - inset).min(224),
            (h - inset).min(126),
            self.surface.width,
            self.surface.height,
            1.0,
        );
        bounds.Width += (2 * BORDER) as f32;
        bounds.Height += (2 * BORDER) as f32;
        bounds.TopLeftX = (self.x * w as f32 - bounds.Width * 0.5)
            .round()
            .clamp(MARGIN as f32, (w - MARGIN) as f32 - bounds.Width);
        bounds.TopLeftY = (h - MARGIN) as f32 - bounds.Height;
        gpu.draw_surface(target, &self.surface, bounds, &self.shader);
    }
}

#[test]
fn preview_updates_in_place_without_borrowing_the_playback_spare() -> Result<()> {
    let mut gpu = Gpu::new()?;
    let video = gpu.upload_bgra(&[255; 4], 1, 1)?;
    let spare = video.0.surface.texture.clone();
    drop(video);
    assert!(gpu.set_preview(&[], 1, 1, 0.0).is_err());
    assert!(gpu.set_preview(&[0; 4], 1, 1, f32::NAN).is_err());
    assert!(gpu.preview.is_none());
    gpu.set_preview(&[0; 8], 2, 1, 0.0)?;
    let texture = gpu.preview.as_ref().unwrap().surface.texture.clone();
    gpu.set_preview(&[255; 8], 2, 1, 1.0)?;
    assert_eq!(gpu.preview.as_ref().unwrap().surface.texture, texture);
    gpu.set_preview(&[255; 8], 1, 2, 0.5)?;
    assert_ne!(gpu.preview.as_ref().unwrap().surface.texture, texture);
    assert!(gpu.clear_preview());
    assert!(!gpu.clear_preview());
    assert_eq!(gpu.upload_bgra(&[0; 4], 1, 1)?.0.surface.texture, spare);
    Ok(())
}
