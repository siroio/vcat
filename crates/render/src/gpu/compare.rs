use super::*;
use windows::Win32::Foundation::RECT;

/// The only extra frame ownership is the same Rc used by playback history.
/// Rasterizer state and divider shader exist only while a reference is pinned.
pub(crate) struct Reference {
    pub(crate) picture: Picture,
    pub(crate) difference: Option<Difference>,
    pub split: Option<f32>,
    scissor: ID3D11RasterizerState,
    divider: ID3D11PixelShader,
}

#[derive(Clone)]
pub(crate) struct Difference {
    pub gain: u8,
    shader: ID3D11PixelShader,
    constants: ID3D11Buffer,
}

impl Difference {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let ps = include_bytes!(concat!(env!("OUT_DIR"), "/difference.cso"));
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<VideoConstants>() as u32,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        Ok(Self {
            gain: 1,
            shader: create(|out| unsafe { gpu.device.CreatePixelShader(ps, None, Some(out)) })?,
            constants: create(|out| unsafe { gpu.device.CreateBuffer(&desc, None, Some(out)) })?,
        })
    }

    fn draw(
        &self,
        gpu: &Gpu,
        target: &ID3D11RenderTargetView,
        current: &Frame,
        other: &Frame,
        bounds: D3D11_VIEWPORT,
    ) {
        let ctx = &gpu.context;
        for (buffer, frame) in [(&gpu.constants, current), (&self.constants, other)] {
            let mut p = frame.constants(gpu.view);
            p[15] = f32::from(gpu.tone_mapping && frame.info.get().hdr.is_some());
            p[18] = f32::from(self.gain);
            unsafe { ctx.UpdateSubresource(buffer, 0, None, p.as_ptr().cast(), 0, 0) };
        }
        unsafe {
            ctx.PSSetConstantBuffers(
                0,
                Some(&[Some(gpu.constants.clone()), Some(self.constants.clone())]),
            );
            ctx.PSSetShaderResources(2, Some(&other.surface.views));
        }
        gpu.draw_surface(target, &current.surface, bounds, &self.shader);
        // Let a cleared reference release every additional texture and buffer.
        unsafe {
            ctx.PSSetShaderResources(2, Some(&[None, None]));
            ctx.PSSetConstantBuffers(1, Some(&[None]));
        }
    }
}

impl Reference {
    pub fn new(gpu: &Gpu, picture: Picture) -> Result<Self> {
        // Re-pinning changes only the shared frame and the split position.
        if let Some(old) = &gpu.reference {
            return Ok(Self {
                picture,
                difference: None,
                split: Some(0.5),
                scissor: old.scissor.clone(),
                divider: old.divider.clone(),
            });
        }
        let desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_BACK,
            DepthClipEnable: true.into(),
            ScissorEnable: true.into(),
            ..Default::default()
        };
        let ps = include_bytes!(concat!(env!("OUT_DIR"), "/divider.cso"));
        Ok(Self {
            picture,
            difference: None,
            split: Some(0.5),
            scissor: create(|out| unsafe { gpu.device.CreateRasterizerState(&desc, Some(out)) })?,
            divider: create(|out| unsafe { gpu.device.CreatePixelShader(ps, None, Some(out)) })?,
        })
    }

    pub(super) fn draw(
        &self,
        gpu: &Gpu,
        target: &ID3D11RenderTargetView,
        current: &Frame,
        w: u32,
        h: u32,
        split: f32,
    ) {
        let bounds = current.bounds(w, h);
        if let Some(diff) = &self.difference {
            diff.draw(gpu, target, current, &self.picture.0, bounds);
            return;
        }
        if split == 0.0 || (bounds.Width < 2.0 && split < 0.5) {
            gpu.draw_frame(target, current, bounds, gpu.view, gpu.tone_mapping);
            return;
        }
        let pinned = &self.picture.0;
        let left = pinned.bounds(w, h);
        if split == 1.0 || bounds.Width < 2.0 {
            gpu.draw_frame(target, pinned, left, gpu.view, gpu.tone_mapping);
            return;
        }

        // Scissor the full viewports so the two sides sample exactly the same
        // texels as separate playback, including at odd sizes or high zoom.
        let cut = (bounds.Width * split)
            .round()
            .clamp(1.0, bounds.Width - 1.0);
        let x = (bounds.TopLeftX + cut) as i32;
        let clip = |left, right| unsafe {
            gpu.context.RSSetScissorRects(Some(&[RECT {
                left,
                top: 0,
                right,
                bottom: h as i32,
            }]));
        };
        unsafe { gpu.context.RSSetState(&self.scissor) };
        clip(0, x);
        gpu.draw_frame(target, pinned, left, gpu.view, gpu.tone_mapping);
        clip(x + 1, w as i32);
        gpu.draw_frame(target, current, bounds, gpu.view, gpu.tone_mapping);
        // Restore the default rasterizer before drawing the divider, timeline
        // preview, or any subsequent frame (including a source export).
        unsafe {
            gpu.context.RSSetState(None);
            gpu.context.RSSetScissorRects(None);
        }
        let line = D3D11_VIEWPORT {
            TopLeftX: x as f32,
            Width: 1.0,
            ..bounds
        };
        gpu.draw_surface(target, &current.surface, line, &self.divider);
    }
}
