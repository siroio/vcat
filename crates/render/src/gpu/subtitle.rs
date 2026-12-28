use super::*;

/// Lazily allocated. The video cache never lends this layer a decoder texture.
pub(super) struct Subtitle {
    surface: Surface,
    shader: ID3D11PixelShader,
    blend: ID3D11BlendState,
    origin: (u32, u32),
    canvas: (u32, u32),
}

impl Gpu {
    pub fn set_subtitle(
        &mut self,
        pixels: &[u8],
        (w, h): (u32, u32),
        origin: (u32, u32),
        canvas: (u32, u32),
    ) -> Result<()> {
        Self::validate_rgb(pixels, w, h)?;
        if w > canvas.0.saturating_sub(origin.0) || h > canvas.1.saturating_sub(origin.1) {
            return Err(Error::new(E_INVALIDARG, "Subtitle outside its canvas"));
        }
        let layer = match &mut self.subtitle {
            Some(old) => {
                if (old.surface.width, old.surface.height) != (w, h) {
                    old.surface = Surface::new(&self.device, w, h, BGRA)?;
                }
                old.origin = origin;
                old.canvas = canvas;
                old
            }
            slot => {
                let ps = include_bytes!(concat!(env!("OUT_DIR"), "/subtitle.cso"));
                let mut blend = D3D11_BLEND_DESC::default();
                blend.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                    BlendEnable: true.into(),
                    SrcBlend: D3D11_BLEND_ONE,
                    DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                    BlendOp: D3D11_BLEND_OP_ADD,
                    SrcBlendAlpha: D3D11_BLEND_ONE,
                    DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                    BlendOpAlpha: D3D11_BLEND_OP_ADD,
                    RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                };
                slot.insert(Subtitle {
                    surface: Surface::new(&self.device, w, h, BGRA)?,
                    shader: create(|out| unsafe {
                        self.device.CreatePixelShader(ps, None, Some(out))
                    })?,
                    blend: create(|out| unsafe {
                        self.device.CreateBlendState(&blend, Some(out))
                    })?,
                    origin,
                    canvas,
                })
            }
        };
        layer.surface.update_rgb(&self.context, pixels);
        Ok(())
    }

    pub fn clear_subtitle(&mut self) -> bool {
        self.subtitle.take().is_some()
    }
}

impl Subtitle {
    pub(super) fn draw(
        &self,
        gpu: &Gpu,
        target: &ID3D11RenderTargetView,
        mut bounds: D3D11_VIEWPORT,
        hdr: bool,
    ) {
        // Intersect with the visible crop in canvas coordinates. The clipped
        // edges have to move in texture space too, or panning stretches text.
        let mut params: VideoConstants = [0.0; 20];
        for (axis, start, size, canvas, pan, origin, extent) in [
            (
                0,
                self.origin.0,
                self.surface.width,
                self.canvas.0,
                gpu.view.left,
                &mut bounds.TopLeftX,
                &mut bounds.Width,
            ),
            (
                1,
                self.origin.1,
                self.surface.height,
                self.canvas.1,
                gpu.view.top,
                &mut bounds.TopLeftY,
                &mut bounds.Height,
            ),
        ] {
            let (start, size) = (start as f32, size as f32);
            let first = pan * canvas as f32;
            let span = gpu.view.span * canvas as f32;
            let a = start.max(first);
            let b = (start + size).min(first + span);
            if a >= b {
                return;
            }
            *origin += *extent * ((a - first) / span);
            *extent *= (b - a) / span;
            params[axis] = (b - a) / size;
            params[16 + axis] = (a - start) / size;
        }
        params[14] = f32::from(hdr);
        let ctx = &gpu.context;
        unsafe {
            ctx.UpdateSubresource(&gpu.constants, 0, None, params.as_ptr().cast(), 0, 0);
            ctx.PSSetConstantBuffers(0, Some(&[Some(gpu.constants.clone())]));
            ctx.OMSetBlendState(&self.blend, None, u32::MAX);
            gpu.draw_surface(target, &self.surface, bounds, &self.shader);
            ctx.OMSetBlendState(None, None, u32::MAX);
        }
    }
}
