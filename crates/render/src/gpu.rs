use std::{
    cell::Cell,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HANDLE, HMODULE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{Error, Interface, Owned, Result},
};

mod compare;
mod preview;
mod readback;
mod subtitle;
pub(crate) use compare::{Difference, Reference};
pub(crate) use readback::Readback;

const BGRA: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const RGB10: DXGI_FORMAT = DXGI_FORMAT_R10G10B10A2_UNORM;
const SAMPLE: DXGI_SAMPLE_DESC = DXGI_SAMPLE_DESC {
    Count: 1,
    Quality: 0,
};
const SPARE_LIMIT: usize = 32 * 1024 * 1024;

/// One cacheable GPU frame. Its backing texture is independent of the decoder.
pub struct Picture(pub(crate) Rc<Frame>);

impl Picture {
    /// Estimated texture bytes, including decoder padding, a 256-byte row
    /// alignment and 64 KiB allocation rounding. Driver overhead can vary.
    pub fn bytes(&self) -> usize {
        self.0.surface.bytes()
    }

    /// Dropping the last owner returns this texture to the upload slot.
    pub fn recyclable(&self) -> bool {
        self.0.surface.recyclable()
    }

    /// Display width divided by height, including sample aspect ratio and
    /// excluding coded padding. The viewport uses this same unrounded value.
    pub fn display_aspect(&self) -> f32 {
        self.0.display_aspect()
    }

    /// FFmpeg AVColorSpace and AVColorRange values, followed by pixel aspect ratio.
    /// Unspecified SDR color defaults to limited-range BT.601 (SD) or BT.709 (HD).
    pub fn set_video_info(
        &mut self,
        color_space: i32,
        color_range: i32,
        sar_num: i32,
        sar_den: i32,
    ) {
        self.0.info.set(VideoInfo {
            color_space,
            full_range: color_range == 2, // AVCOL_RANGE_JPEG
            pixel_aspect: if sar_num > 0 && sar_den > 0 {
                (sar_num as u32, sar_den as u32)
            } else {
                (1, 1)
            },
            hdr: self.0.info.get().hdr,
        });
    }

    /// Attach FFmpeg transfer, primaries and optional peak luminance (cd/m²).
    /// Only explicit PQ and HLG transfer characteristics activate tone mapping.
    pub fn set_hdr_info(&mut self, color_trc: i32, color_primaries: i32, peak_nits: f32) {
        let mut info = self.0.info.get();
        info.hdr = match color_trc {
            16 | 18 => {
                // HLG is scene-referred. Use the 1000 cd/m², gamma 1.2 reference
                // display. Also use 1000 as the fallback for untagged PQ peaks.
                let hlg = color_trc == 18;
                let peak = if !hlg && (1.0..=10000.0).contains(&peak_nits) {
                    peak_nits.max(100.0)
                } else {
                    1000.0
                };
                Some(HdrInfo {
                    hlg,
                    primaries: color_primaries,
                    peak_pq: pq_code(peak),
                })
            }
            _ => None,
        };
        self.0.info.set(info);
    }
}

// ST 2084 inverse EOTF. Compute the constant peak once per cached frame.
fn pq_code(nits: f32) -> f32 {
    let p = (nits as f64 / 10000.0).powf(2610.0 / 16384.0);
    ((3424.0 / 4096.0 + 2413.0 / 128.0 * p) / (1.0 + 2392.0 / 128.0 * p)).powf(2523.0 / 32.0) as f32
}

#[derive(Clone, Copy)]
struct HdrInfo {
    hlg: bool,
    primaries: i32,
    peak_pq: f32,
}

#[derive(Clone, Copy)]
struct VideoInfo {
    color_space: i32,
    full_range: bool,
    pixel_aspect: (u32, u32),
    hdr: Option<HdrInfo>,
}

pub(crate) struct Frame {
    surface: Surface,
    width: u32,
    height: u32,
    info: Cell<VideoInfo>,
    spare: Weak<Cell<Option<Surface>>>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        // A single extra texture amortizes resource/view creation during FIFO
        // playback. D3D11 orders subsequent writes after any pending draws.
        if self.surface.recyclable()
            && let Some(slot) = self.spare.upgrade()
        {
            slot.set(Some(self.surface.clone()));
        }
    }
}

#[derive(Clone)]
struct Surface {
    texture: ID3D11Texture2D,
    views: [Option<ID3D11ShaderResourceView>; 2],
    format: DXGI_FORMAT,
    width: u32,
    height: u32,
}

impl Surface {
    fn recyclable(&self) -> bool {
        self.bytes() <= SPARE_LIMIT
    }

    fn update_rgb(&self, context: &ID3D11DeviceContext, bytes: &[u8]) {
        assert_eq!(bytes.len(), (self.width * self.height * 4) as usize);
        unsafe {
            context.UpdateSubresource(
                &self.texture,
                0,
                None,
                bytes.as_ptr().cast(),
                self.width * 4,
                0,
            );
        }
    }

    fn bytes(&self) -> usize {
        let (w, h) = (self.width as usize, self.height as usize);
        let (pitch, rows) = match self.format {
            DXGI_FORMAT_NV12 => (w, h * 3 / 2),
            DXGI_FORMAT_P010 => (2 * w, h * 3 / 2),
            _ => (4 * w, h),
        };
        (pitch.next_multiple_of(256) * rows).next_multiple_of(65536)
    }

    fn new(device: &ID3D11Device, width: u32, height: u32, format: DXGI_FORMAT) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: SAMPLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let texture = create(|out| unsafe { device.CreateTexture2D(&desc, None, Some(out)) })?;
        let view = |format| {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            create(|out| unsafe {
                device.CreateShaderResourceView(&texture, Some(&desc), Some(out))
            })
        };
        let views = match format {
            DXGI_FORMAT_NV12 => [
                Some(view(DXGI_FORMAT_R8_UNORM)?),
                Some(view(DXGI_FORMAT_R8G8_UNORM)?),
            ],
            DXGI_FORMAT_P010 => [
                Some(view(DXGI_FORMAT_R16_UNORM)?),
                Some(view(DXGI_FORMAT_R16G16_UNORM)?),
            ],
            _ => [Some(view(format)?), None],
        };
        Ok(Self {
            texture,
            views,
            format,
            width,
            height,
        })
    }
}

// Fractional crop of the visible source, independent of coded padding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    span: f32,
    left: f32,
    top: f32,
}

impl View {
    pub const FULL: Self = Self {
        span: 1.0,
        left: 0.0,
        top: 0.0,
    };

    pub fn new(zoom: f32, x: f32, y: f32) -> Self {
        let span = zoom.clamp(1.0, 8.0).recip();
        let origin = |pan: f32| (pan.clamp(-1.0, 1.0) + 1.0) * 0.5 * (1.0 - span);
        Self {
            span,
            left: origin(x),
            top: origin(y),
        }
    }
}

// Layout matches cbuffer Video in video.hlsl, packed as five float4 registers.
type VideoConstants = [f32; 20];

impl Frame {
    fn display_aspect(&self) -> f32 {
        let (num, den) = self.info.get().pixel_aspect;
        self.width as f32 * (num as f32 / den as f32) / self.height as f32
    }

    fn bounds(&self, w: u32, h: u32) -> D3D11_VIEWPORT {
        viewport(w, h, self.display_aspect())
    }

    pub(crate) fn is_hdr10(&self) -> bool {
        let info = self.info.get();
        matches!(self.surface.format, DXGI_FORMAT_P010 | RGB10)
            && info.hdr.is_some_and(|hdr| {
                // Pass through only PQ BT.2020 samples. HLG, P3, unknown
                // matrices and 8-bit fallbacks use the SDR conversion path.
                !hdr.hlg && matches!((hdr.primaries, info.color_space), (9, 0 | 2 | 9) | (2, 9))
            })
    }

    fn constants(&self, view: View) -> VideoConstants {
        let info = self.info.get();
        let (w, h) = (self.width as f32, self.height as f32);
        let (tw, th) = (self.surface.width as f32, self.surface.height as f32);
        // NV12 uses 8-bit UNORM. P010 stores 10 useful bits at the top of
        // each 16-bit word; perform conversion in the original code values.
        let (offset_y, offset_uv, scale_y, scale_uv) =
            if matches!(self.surface.format, BGRA | RGB10) {
                (0.0, 0.0, 0.0, 0.0)
            } else {
                let (levels, factor) = if self.surface.format == DXGI_FORMAT_P010 {
                    (65535.0 / 64.0, 4.0)
                } else {
                    (255.0, 1.0)
                };
                let center = 128.0 * factor / levels;
                if info.full_range {
                    let scale = levels / (256.0 * factor - 1.0);
                    (0.0, center, scale, scale)
                } else {
                    (
                        16.0 * factor / levels,
                        center,
                        levels / (219.0 * factor),
                        levels / (224.0 * factor),
                    )
                }
            };
        // Primaries and the YUV matrix are distinct metadata. Assume BT.2020
        // on HDR with missing primaries unless explicitly signalled as BT.709.
        let (hlg, primaries, peak_pq) = if let Some(hdr) = info.hdr {
            let primaries = match hdr.primaries {
                9 => 9.0,   // BT.2020
                12 => 12.0, // P3-D65
                2 if info.color_space != 1 => 9.0,
                _ => 1.0, // BT.709
            };
            (f32::from(hdr.hlg), primaries, hdr.peak_pq)
        } else {
            (0.0, 0.0, 0.0)
        };
        // Kr, Kb for common non-constant-luminance Y'CbCr matrices.
        let (kr, kb) = match info.color_space {
            1 => (0.2126, 0.0722),   // BT.709
            5 | 6 => (0.299, 0.114), // BT.470BG / SMPTE 170M
            7 => (0.212, 0.087),     // SMPTE 240M
            9 => (0.2627, 0.0593),   // BT.2020 NCL
            2 if primaries == 9.0 => (0.2627, 0.0593),
            _ if self.height <= 576 && self.width <= 1024 => (0.299, 0.114),
            _ => (0.2126, 0.0722),
        };
        [
            view.span * (w / tw),
            view.span * (h / th),
            (w - 0.5) / tw,
            (h - 0.5) / th,
            (self.width.div_ceil(2) * 2 - 1) as f32 / tw,
            (self.height.div_ceil(2) * 2 - 1) as f32 / th,
            offset_y,
            offset_uv,
            scale_y,
            scale_uv,
            kr,
            kb,
            hlg,
            primaries,
            peak_pq,
            0.0,
            view.left * (w / tw),
            view.top * (h / th),
            0.0,
            0.0,
        ]
    }
}

fn viewport(w: u32, h: u32, aspect: f32) -> D3D11_VIEWPORT {
    let (w, h) = (w as f32, h as f32);
    let width = (h * aspect).round().clamp(1.0, w);
    let height = (w / aspect).round().clamp(1.0, h);
    D3D11_VIEWPORT {
        TopLeftX: ((w - width) * 0.5).floor(),
        TopLeftY: ((h - height) * 0.5).floor(),
        Width: width,
        Height: height,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }
}

// A graphics event can complete while the separate video engine is still
// dozens of pictures behind. Limit the next batch before a texture copy
// unexpectedly puts that whole backlog in front of a flip.
struct VideoBatch {
    sync: Option<(ID3D11DeviceContext3, Owned<HANDLE>)>,
    pending: Option<Instant>,
    queued: u8,
}

impl VideoBatch {
    fn new(context: &ID3D11DeviceContext) -> Self {
        let sync = context.cast::<ID3D11DeviceContext3>().ok().and_then(|ctx| {
            // SAFETY: a private auto-reset event, owned by this device.
            let event = unsafe { Owned::new(CreateEventW(None, false, false, None).ok()?) };
            Some((ctx, event))
        });
        Self {
            sync,
            pending: None,
            queued: 0,
        }
    }

    fn reserve(&mut self, now: Instant) -> bool {
        let Some((context, event)) = &self.sync else {
            return true;
        };
        if let Some(at) = self.pending {
            // Never wait in the driver. The playback loop checks input
            // between polls, and ignores a fence that stopped responding.
            match unsafe { WaitForSingleObject(**event, 0) } {
                WAIT_OBJECT_0 => self.pending = None,
                WAIT_TIMEOUT if self.queued < 4 => (),
                WAIT_TIMEOUT => return now.duration_since(at) >= Duration::from_millis(100),
                _ => return true,
            }
        }
        if self.pending.is_none() && self.queued >= 3 {
            unsafe { context.Flush1(D3D11_CONTEXT_TYPE_VIDEO, Some(**event)) };
            self.pending = Some(now);
            self.queued = 0;
        }
        self.queued += 1;
        true
    }
}

pub(crate) struct Gpu {
    pub device: ID3D11Device,
    context: ID3D11DeviceContext,
    pub(super) inspection: Option<ID3D11Query>,
    video_batch: Option<VideoBatch>,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    hdr: ID3D11PixelShader,
    pub tone_mapping: bool,
    pub view: View,
    pub reference: Option<Reference>,
    preview: Option<preview::Preview>,
    subtitle: Option<subtitle::Subtitle>,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    spare: Rc<Cell<Option<Surface>>>,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        let device = make_device(
            D3D_DRIVER_TYPE_HARDWARE,
            flags | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        )
        .or_else(|_| make_device(D3D_DRIVER_TYPE_HARDWARE, flags))
        .or_else(|_| make_device(D3D_DRIVER_TYPE_WARP, flags))?;
        let context = unsafe { device.GetImmediateContext()? };
        // FFmpeg may submit video work on its own decoder threads.
        let _ = unsafe {
            context
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true)
        };
        let vs = include_bytes!(concat!(env!("OUT_DIR"), "/vertex.cso"));
        let ps = include_bytes!(concat!(env!("OUT_DIR"), "/pixel.cso"));
        let hdr_ps = include_bytes!(concat!(env!("OUT_DIR"), "/hdr.cso"));
        let vertex = create(|out| unsafe { device.CreateVertexShader(vs, None, Some(out)) })?;
        let pixel = create(|out| unsafe { device.CreatePixelShader(ps, None, Some(out)) })?;
        let hdr = create(|out| unsafe { device.CreatePixelShader(hdr_ps, None, Some(out)) })?;
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            ..Default::default()
        };
        let sampler = create(|out| unsafe { device.CreateSamplerState(&sampler_desc, Some(out)) })?;
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<VideoConstants>() as u32,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let constants = create(|out| unsafe { device.CreateBuffer(&desc, None, Some(out)) })?;
        Ok(Self {
            device,
            context,
            inspection: None,
            video_batch: None,
            vertex,
            pixel,
            hdr,
            tone_mapping: true,
            view: View::FULL,
            reference: None,
            preview: None,
            subtitle: None,
            sampler,
            constants,
            spare: Rc::default(),
        })
    }

    pub fn swap_chain(
        &self,
        hwnd: HWND,
        (width, height): (u32, u32),
    ) -> Result<(IDXGISwapChain1, Option<IDXGIAdapter3>)> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: BGRA,
            SampleDesc: SAMPLE,
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        unsafe {
            let dxgi = self.device.cast::<IDXGIDevice1>()?;
            dxgi.SetMaximumFrameLatency(1)?;
            let adapter = dxgi.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let swap = factory.CreateSwapChainForHwnd(&self.device, hwnd, &desc, None, None)?;
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            // Budget queries are optional; older drivers can still present.
            Ok((swap, adapter.cast().ok()))
        }
    }

    pub fn target(&self, texture: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
        create(|out| unsafe { self.device.CreateRenderTargetView(texture, None, Some(out)) })
    }

    fn acquire(
        &self,
        tw: u32,
        th: u32,
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
    ) -> Result<Picture> {
        let surface = match self.spare.take() {
            Some(old) if (old.width, old.height, old.format) == (tw, th, format) => old,
            _ => Surface::new(&self.device, tw, th, format)?,
        };
        Ok(Picture(Rc::new(Frame {
            surface,
            width,
            height,
            spare: Rc::downgrade(&self.spare),
            info: Cell::new(VideoInfo {
                color_space: 2,
                full_range: false,
                pixel_aspect: (1, 1),
                hdr: None,
            }),
        })))
    }

    // An idle prefix scan has no flip to flush its last partial video
    // batch. Submit it and the graphics queue before waiting for input,
    // so the next tap need not submit old work on both engines.
    pub fn finish_preroll(&mut self) {
        if let Some((ctx, _)) = self
            .video_batch
            .as_ref()
            .and_then(|batch| batch.sync.as_ref())
        {
            // SAFETY: submit without queuing a new event. The existing
            // batch's event remains owned by the device.
            unsafe { ctx.Flush1(D3D11_CONTEXT_TYPE_VIDEO, None) };
        }
        // As with the other speculative queries, the next real draw
        // handles any device failure.
        let _ = self.finish_inspection(false);
    }

    pub fn reserve_decode(&mut self) -> bool {
        self.video_batch
            .get_or_insert_with(|| VideoBatch::new(&self.context))
            .reserve(Instant::now())
    }

    pub fn owns(&self, picture: &Picture) -> bool {
        picture.0.spare.as_ptr() == Rc::as_ptr(&self.spare)
    }

    pub fn copy_slice(
        &self,
        source: &ID3D11Texture2D,
        slice: u32,
        w: u32,
        h: u32,
    ) -> Result<Picture> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) };
        if !matches!(desc.Format, DXGI_FORMAT_NV12 | DXGI_FORMAT_P010) {
            return Err(Error::new(
                E_INVALIDARG,
                format!("Unsupported decoder format {:?}", desc.Format),
            ));
        }
        if slice >= desc.ArraySize
            || desc.MipLevels != 1
            || desc.SampleDesc.Count != 1
            || w == 0
            || h == 0
            || w > desc.Width
            || h > desc.Height
            || unsafe { source.GetDevice()? } != self.device
        {
            return Err(Error::new(
                E_INVALIDARG,
                "Invalid decoder device, size or array slice",
            ));
        }
        let frame = self.acquire(desc.Width, desc.Height, desc.Format, w, h)?;
        unsafe {
            self.context.CopySubresourceRegion(
                &frame.0.surface.texture,
                0,
                0,
                0,
                0,
                source,
                slice,
                None,
            );
        }
        Ok(frame)
    }

    pub fn upload_bgra(&self, bytes: &[u8], w: u32, h: u32) -> Result<Picture> {
        self.upload_rgb(bytes, w, h, BGRA)
    }

    pub fn upload_rgb10(&self, bytes: &[u8], w: u32, h: u32) -> Result<Picture> {
        self.upload_rgb(bytes, w, h, RGB10)
    }

    fn upload_rgb(&self, bytes: &[u8], w: u32, h: u32, format: DXGI_FORMAT) -> Result<Picture> {
        Self::validate_rgb(bytes, w, h)?;
        let frame = self.acquire(w, h, format, w, h)?;
        frame.0.surface.update_rgb(&self.context, bytes);
        Ok(frame)
    }

    fn validate_rgb(bytes: &[u8], w: u32, h: u32) -> Result<()> {
        if w == 0
            || h == 0
            || w.max(h) > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION
            || bytes.len() != (w * h * 4) as usize
        {
            return Err(Error::new(
                E_INVALIDARG,
                "Expected tightly packed 32-bit RGB pixels",
            ));
        }
        Ok(())
    }

    /// A long decode queue can make a flip block unpredictably. Let the
    /// GPU finish drawing this back buffer first. One reusable event query
    /// is created on the first inspection, never on the playback path.
    pub fn finish_inspection(&mut self, scheduled: bool) -> Result<()> {
        if self.inspection.is_none() {
            let desc = D3D11_QUERY_DESC {
                Query: D3D11_QUERY_EVENT,
                MiscFlags: 0,
            };
            self.inspection = Some(create(|out| unsafe {
                self.device.CreateQuery(&desc, Some(out))
            })?);
        }
        // Leave most of a 30-fps interval for work that the GPU can
        // overlap. Present still enforces delivery order.
        let start = Instant::now();
        let mut submit = true;
        let budget = Duration::from_micros(if scheduled { 1_500 } else { 8_000 });
        while !self.inspection_complete(submit)? && start.elapsed() < budget {
            submit = false;
            std::thread::sleep(Duration::from_micros(350));
        }
        Ok(())
    }

    pub fn inspection_complete(&self, submit: bool) -> Result<bool> {
        let Some(event) = &self.inspection else {
            return Ok(true);
        };
        let mut ready = 0i32;
        unsafe {
            if submit {
                self.context.End(event);
                self.context.Flush();
            }
            self.context.GetData(
                event,
                Some((&mut ready as *mut i32).cast()),
                size_of_val(&ready) as u32,
                0,
            )?;
        }
        Ok(ready != 0)
    }

    pub fn draw(
        &self,
        target: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        frame: Option<&Frame>,
        native_hdr: bool,
    ) {
        let ctx = &self.context;
        unsafe { ctx.ClearRenderTargetView(target, &[0.0, 0.0, 0.0, 1.0]) };
        let Some(frame) = frame else { return };
        if !native_hdr
            && let Some(reference) = &self.reference
            && let Some(split) = reference.split
        {
            reference.draw(self, target, frame, w, h, split);
        } else {
            self.draw_frame(
                target,
                frame,
                frame.bounds(w, h),
                self.view,
                !native_hdr && self.tone_mapping,
            );
        }
        if let Some(subtitle) = &self.subtitle {
            subtitle.draw(self, target, frame.bounds(w, h), native_hdr);
        }
        if !native_hdr && let Some(preview) = &self.preview {
            preview.draw(self, target, w, h);
        }
    }

    fn draw_frame(
        &self,
        target: &ID3D11RenderTargetView,
        frame: &Frame,
        bounds: D3D11_VIEWPORT,
        view: View,
        tone_map: bool,
    ) {
        let ctx = &self.context;
        let params = frame.constants(view);
        // For native HDR10, the regular Y'CbCr-to-R'G'B' shader already emits
        // full-range PQ BT.2020. Let the RGB10 render target quantize it once.
        let pixel = if tone_map && frame.info.get().hdr.is_some() {
            &self.hdr
        } else {
            &self.pixel
        };
        unsafe {
            ctx.UpdateSubresource(&self.constants, 0, None, params.as_ptr().cast(), 0, 0);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
        }
        self.draw_surface(target, &frame.surface, bounds, pixel);
    }

    fn draw_surface(
        &self,
        target: &ID3D11RenderTargetView,
        surface: &Surface,
        bounds: D3D11_VIEWPORT,
        pixel: &ID3D11PixelShader,
    ) {
        let ctx = &self.context;
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            ctx.RSSetViewports(Some(&[bounds]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vertex, None);
            ctx.PSSetShader(pixel, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&surface.views));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None]));
            ctx.OMSetRenderTargets(None, None);
        }
    }
}

fn create<T>(f: impl FnOnce(*mut Option<T>) -> Result<()>) -> Result<T> {
    let mut resource = None;
    f(&mut resource)?;
    resource.ok_or_else(|| Error::new(E_FAIL, "D3D11 returned no resource"))
}

fn make_device(driver: D3D_DRIVER_TYPE, flags: D3D11_CREATE_DEVICE_FLAG) -> Result<ID3D11Device> {
    create(|out| unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            flags,
            Some(&[
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ]),
            D3D11_SDK_VERSION,
            Some(out),
            None,
            None,
        )
    })
}

#[cfg(test)]
mod tests;
