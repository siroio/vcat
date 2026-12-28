use super::*;

/// Only explicit exports (and shader tests) allocate these offscreen textures.
/// The staging map stays live while the caller streams rows to PNG or a DIB.
pub(crate) struct Readback<'a> {
    context: &'a ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    mapped: D3D11_MAPPED_SUBRESOURCE,
    width: u32,
    height: u32,
    pub pixel_aspect: (u32, u32),
}

impl Gpu {
    pub fn capture(&self, frame: &Frame) -> Result<Readback<'_>> {
        let (w, h) = (frame.width, frame.height);
        self.readback(frame, w, h, BGRA, |target| {
            // One texel per pixel. Bypass the display's crop, pixel aspect and
            // HDR output mode without changing any playback preferences.
            let bounds = D3D11_VIEWPORT {
                Width: w as f32,
                Height: h as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            self.draw_frame(target, frame, bounds, View::FULL, true);
        })
    }

    pub(super) fn readback(
        &self,
        frame: &Frame,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        draw: impl FnOnce(&ID3D11RenderTargetView),
    ) -> Result<Readback<'_>> {
        assert!(matches!(format, BGRA | RGB10));
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: SAMPLE,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let output = create(|out| unsafe { self.device.CreateTexture2D(&desc, None, Some(out)) })?;
        draw(&self.target(&output)?);
        desc.BindFlags = 0;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let staging = create(|out| unsafe { self.device.CreateTexture2D(&desc, None, Some(out)) })?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(&staging, &output);
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        Ok(Readback {
            context: &self.context,
            staging,
            mapped,
            width,
            height,
            pixel_aspect: frame.info.get().pixel_aspect,
        })
    }
}

impl Readback<'_> {
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn rows(&self) -> impl DoubleEndedIterator<Item = &[[u8; 4]]> {
        // Both target formats use four bytes per pixel. Skip driver padding
        // and lend the memory only for the lifetime of the staging map.
        (0..self.height as usize).map(|y| unsafe {
            let row = self
                .mapped
                .pData
                .byte_add(y * self.mapped.RowPitch as usize);
            std::slice::from_raw_parts(row.cast(), self.width as usize)
        })
    }
}

impl Drop for Readback<'_> {
    fn drop(&mut self) {
        unsafe { self.context.Unmap(&self.staging, 0) }
    }
}
