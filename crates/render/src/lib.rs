//! Video presentation on the playback thread. D3D11 copies decoder slices to
//! independent textures. Metal can share a VideoToolbox image in place.

mod export;
#[cfg(windows)]
mod gpu;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod output;
#[cfg(windows)]
mod window;

#[cfg(all(windows, test))]
mod tests;

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::rc::{Rc, Weak};
use std::time::Instant;

#[cfg(windows)]
pub use gpu::Picture;
#[cfg(windows)]
use gpu::{Frame, Gpu, Reference, View};
#[cfg(target_os = "macos")]
pub use macos::{Picture, PreparedPresenter, Presenter, VideoHost};
#[cfg(windows)]
use output::HdrMonitor;
#[cfg(windows)]
use window::VideoWindow;
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Error, Interface},
};

/// Adapter memory estimate. Metal reports its own device allocations; on
/// macOS this is not process RSS or a complete VideoToolbox allocation count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBudget {
    /// Target assigned by the OS, in bytes.
    pub budget_bytes: u64,
    /// DXGI process usage or Metal device allocations, in bytes.
    /// This can exceed the current budget.
    pub usage_bytes: u64,
}

#[cfg(windows)]
impl MemoryBudget {
    fn from_dxgi(info: DXGI_QUERY_VIDEO_MEMORY_INFO) -> Option<Self> {
        (info.Budget != 0).then_some(Self {
            budget_bytes: info.Budget,
            usage_bytes: info.CurrentUsage,
        })
    }
}

#[derive(Clone, Copy)]
pub enum Delivery {
    /// Keep the newest picture when the flip queue is full.
    Latest,
    /// Own one flip per picture, optionally after a minimum display time.
    Ordered { not_before: Option<Instant> },
}

/// Keep the presenter, pictures and the child HWND on the playback thread.
#[cfg(windows)]
pub struct Presenter {
    // Release all back-buffer references before destroying the HWND.
    target: Option<ID3D11RenderTargetView>,
    swap: IDXGISwapChain1,
    adapter: Option<IDXGIAdapter3>,
    gpu: Gpu,
    window: VideoWindow,
    rect: (i32, i32, u32, u32),
    last: Weak<Frame>,
    hdr_monitor: Option<HdrMonitor>,
    hdr_active: bool,
    // A busy flip queue leaves the most recently drawn image in buffer 0.
    // Retry that buffer even after a single step into a paused frame.
    pending: bool,
}

/// The playback device is independent of the window. A decoder can use it
/// while GPUI creates the parent; attachment never replaces this device.
#[cfg(windows)]
pub struct PreparedPresenter(Gpu);

#[cfg(windows)]
impl PreparedPresenter {
    pub fn decoder_device(&self) -> &ID3D11Device {
        &self.0.device
    }

    /// Create a hidden video child and its swap chain on the playback thread.
    ///
    /// # Safety
    /// `parent_hwnd` must identify this application's live GPUI window.
    /// Its UI thread must keep pumping messages during creation and teardown.
    pub unsafe fn attach(
        self,
        parent_hwnd: isize,
        initial: Option<(u32, u32)>,
    ) -> Result<Presenter, String> {
        let gpu = self.0;
        let window =
            VideoWindow::new(HWND(parent_hwnd as _)).map_err(|e| format!("Video window: {e}"))?;
        // A known video rectangle avoids allocating placeholder buffers.
        // Keep the child hidden until resize presents the selected frame.
        let size = initial
            .filter(|&(w, h)| w.min(h) > 0 && w.max(h) <= D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION)
            .unwrap_or((1, 1));
        let (swap, adapter) = gpu
            .swap_chain(window.hwnd, size)
            .map_err(|e| format!("DXGI swap chain: {e}"))?;
        Ok(Presenter {
            target: None,
            swap,
            adapter,
            gpu,
            window,
            rect: (0, 0, 0, 0),
            last: Weak::new(),
            hdr_monitor: None,
            hdr_active: false,
            pending: false,
        })
    }
}

#[cfg(windows)]
impl Presenter {
    pub fn prepare() -> Result<PreparedPresenter, String> {
        Gpu::new()
            .map(PreparedPresenter)
            .map_err(|e| format!("D3D11 initialization: {e}"))
    }

    /// Creates a hidden video child. Call `resize` with the video area in pixels.
    ///
    /// # Safety
    /// Same parent window requirements as [`PreparedPresenter::attach`].
    pub unsafe fn new(parent_hwnd: isize) -> Result<Self, String> {
        unsafe { Self::prepare()?.attach(parent_hwnd, None) }
    }

    pub fn decoder_device(&self) -> &ID3D11Device {
        &self.gpu.device
    }

    /// Borrowed ID3D11Device. AddRef before transferring a reference to FFmpeg.
    pub fn device(&self) -> *mut c_void {
        self.decoder_device().as_raw()
    }

    /// Cheap, non-blocking DXGI health check, also valid while paused.
    pub fn device_lost(&self) -> bool {
        unsafe { self.gpu.device.GetDeviceRemovedReason() }.is_err()
    }

    /// Sample the process budget for node zero's LOCAL segment. On unified
    /// memory GPUs this can be system RAM. NON_LOCAL is never added to it.
    /// This CPU query does not flush the context or wait for a GPU readback.
    /// Returns None if DXGI cannot report a usable budget.
    pub fn memory_budget(&self) -> Option<MemoryBudget> {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe {
            self.adapter
                .as_ref()?
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                .ok()?;
        }
        MemoryBudget::from_dxgi(info)
    }

    /// Drain pending child-window messages, also when playback is paused.
    pub fn pump(&mut self) -> Result<(), String> {
        self.window.pump();
        // A paused video can be moved to another display without a resize.
        if self.hdr_monitor.is_some() && self.target.is_some() {
            let frame = self.last.upgrade();
            if self.wants_hdr(frame.as_deref()) != self.hdr_active {
                return self.redraw();
            }
        }
        if self.pending {
            self.submit()
                .map_err(|e| self.device_error("DXGI present", e))?;
        }
        Ok(())
    }

    /// Submit staged GPU work or poll the previous batch without waiting.
    /// Any device error will be handled by the next actual draw.
    pub fn preroll_ready(&self, submit: bool) -> bool {
        self.gpu.inspection_complete(submit).unwrap_or(true)
    }

    /// Submit the last batch before pausing a speculative reverse scan.
    pub fn finish_preroll(&mut self) {
        self.gpu.finish_preroll();
    }

    /// Reserve one video command during a long reverse scan. A full
    /// queue is a request to poll the player before trying again.
    pub fn reserve_decode(&mut self) -> bool {
        self.gpu.reserve_decode()
    }

    /// DXGI's accepted presentation count for this swap chain.
    pub fn present_count(&self) -> Result<u32, String> {
        unsafe { self.swap.GetLastPresentCount() }
            .map_err(|e| self.device_error("DXGI presentation count", e))
    }

    /// The most recent draw still needs a slot in the flip queue.
    pub fn present_pending(&self) -> bool {
        self.pending
    }

    /// Coordinates are in the parent client area. Zero size hides the child.
    pub fn resize(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<(), String> {
        if w.max(h) > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION {
            return Err(format!("Invalid video window size {w}x{h}"));
        }
        if self.rect == (x, y, w, h) && self.target.is_some() {
            return Ok(());
        }
        self.window
            .position(x, y, w, h)
            .map_err(|e| format!("SetWindowPos: {e}"))?;
        if self.rect.2 != w || self.rect.3 != h {
            // draw() unbinds the render target; this is its last reference.
            self.target = None;
            self.pending = false;
        }
        self.rect = (x, y, w, h);
        self.redraw()
    }

    fn resize_buffers(&mut self, w: u32, h: u32, hdr: bool) -> windows::core::Result<()> {
        self.target = None;
        self.pending = false;
        let format = if hdr {
            DXGI_FORMAT_R10G10B10A2_UNORM
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        };
        unsafe {
            let desc = self.swap.GetDesc1()?;
            if (desc.Width, desc.Height, desc.Format) != (w, h, format) {
                self.swap
                    .ResizeBuffers(0, w, h, format, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let target = self.gpu.target(&back)?;
            if hdr || self.hdr_active {
                output::set_color_space(&self.swap, hdr)?;
            }
            self.hdr_active = hdr;
            self.target = Some(target);
            Ok(())
        }
    }

    /// Copy one FFmpeg D3D11 array slice (NV12 or P010) into the frame cache.
    ///
    /// # Safety
    /// `texture` must be a live ID3D11Texture2D pointer from the device returned
    /// by `device()`. Keep the source AVFrame alive and unchanged for this call.
    pub unsafe fn upload_d3d11(
        &mut self,
        texture: *mut c_void,
        slice: u32,
        width: u32,
        height: u32,
    ) -> Result<Picture, String> {
        let source = unsafe { ID3D11Texture2D::from_raw_borrowed(&texture) }
            .ok_or("Null D3D11 decoder texture")?;
        self.gpu
            .copy_slice(source, slice, width, height)
            .map_err(|e| self.device_error("D3D11 frame copy", e))
    }

    /// Upload one tightly packed, top-down BGRA8 image from the CPU decoder.
    pub fn upload_bgra(
        &mut self,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Picture, String> {
        self.gpu
            .upload_bgra(bytes, width, height)
            .map_err(|e| self.device_error("BGRA upload", e))
    }

    /// Upload a top-down FFmpeg X2BGR10LE frame. The shader ignores the two
    /// high padding bits and preserves the ten-bit transfer-encoded samples.
    pub fn upload_rgb10(
        &mut self,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Picture, String> {
        self.gpu
            .upload_rgb10(bytes, width, height)
            .map_err(|e| self.device_error("RGB10 upload", e))
    }

    /// When enabled (default), tone map PQ and HLG onto the SDR swap chain.
    /// Independent of optional native HDR10 presentation.
    pub fn set_tone_mapping(&mut self, enabled: bool) -> Result<(), String> {
        if self.gpu.tone_mapping == enabled {
            return Ok(());
        }
        self.gpu.tone_mapping = enabled;
        self.redraw()
    }

    /// Zoom within the aspect-fit video area, also while paused. Zoom is clamped
    /// to 1..=8. Pan runs from -1 (left/top) to +1 (right/bottom), centered at 0.
    pub fn set_view(&mut self, zoom: f32, x: f32, y: f32) -> Result<(), String> {
        if ![zoom, x, y].into_iter().all(f32::is_finite) {
            return Err("Zoom and pan must be finite".into());
        }
        let view = View::new(zoom, x, y);
        if self.gpu.view == view {
            return Ok(());
        }
        self.gpu.view = view;
        self.redraw()
    }

    /// Keep one shared picture as the left side of a 50/50 comparison.
    /// Returns the retained texture size estimate, even if also in history.
    pub fn pin_reference(&mut self) -> Result<usize, String> {
        let picture = Picture(self.last.upgrade().ok_or("No video frame to pin")?);
        self.pin_picture(&picture)
    }

    /// A separately decoded picture on this same device, shown immediately.
    pub fn pin_picture(&mut self, image: &Picture) -> Result<usize, String> {
        if !self.gpu.owns(image) {
            return Err("Reference belongs to a different D3D11 device".into());
        }
        let picture = Picture(image.0.clone());
        let bytes = picture.bytes();
        let reference = Reference::new(&self.gpu, picture)
            .map_err(|e| self.device_error("D3D11 frame comparison", e))?;
        let previous = self.gpu.reference.replace(reference);
        if !self.native_hdr_active()
            && let Err(e) = self.redraw()
        {
            self.gpu.reference = previous;
            return Err(e);
        }
        Ok(bytes)
    }

    /// Advance the reference without submitting an intermediate frame.
    /// The next show() will present the synchronized pair in a single pass.
    pub fn queue_reference(&mut self, image: &Picture) -> Result<(), String> {
        if !self.gpu.owns(image) {
            return Err("Reference belongs to a different D3D11 device".into());
        }
        let reference = self
            .gpu
            .reference
            .as_mut()
            .ok_or("No reference frame pinned")?;
        reference.picture = Picture(image.0.clone());
        Ok(())
    }

    /// Set the reference fraction in 0..=1, or hide it without losing the pin.
    /// Native HDR10 shows only the current frame. Comparison resumes in SDR.
    pub fn set_comparison(&mut self, split: Option<f32>) -> Result<(), String> {
        self.comparison_mode(split, None)
    }

    /// Gain applies to the absolute RGB difference in the SDR display pass only.
    pub fn comparison_mode(&mut self, split: Option<f32>, gain: Option<u8>) -> Result<(), String> {
        if gain.is_some_and(|n| !matches!(n, 1 | 4 | 16)) {
            return Err("Difference gain must be 1, 4 or 16".into());
        }
        if split.is_some_and(|x| !(0.0..=1.0).contains(&x)) {
            return Err("Comparison split must be between 0 and 1".into());
        }
        let old = self.gpu.reference.as_ref();
        if old.and_then(|r| r.split) == split
            && old.and_then(|r| r.difference.as_ref()).map(|d| d.gain) == gain
        {
            return Ok(());
        }
        let shader = if let Some(gain) = gain {
            let mut diff = match old.and_then(|r| r.difference.as_ref()) {
                Some(shader) => shader.clone(),
                None => gpu::Difference::new(&self.gpu)
                    .map_err(|e| self.device_error("D3D11 difference", e))?,
            };
            diff.gain = gain;
            Some(diff)
        } else {
            None
        };
        let reference = self
            .gpu
            .reference
            .as_mut()
            .ok_or("No reference frame pinned")?;
        let old_shader = std::mem::replace(&mut reference.difference, shader);
        let previous = std::mem::replace(&mut reference.split, split);
        if !self.native_hdr_active()
            && let Err(error) = self.redraw()
        {
            if let Some(reference) = &mut self.gpu.reference {
                reference.split = previous;
                reference.difference = old_shader;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Stop comparing and release the pinned picture.
    pub fn clear_reference(&mut self) -> Result<(), String> {
        let visible = self.gpu.reference.take().is_some_and(|r| r.split.is_some());
        if !visible || self.native_hdr_active() {
            return Ok(());
        }
        self.redraw()
    }

    /// Place a cropped premultiplied BGRA8 subtitle on the video canvas.
    /// The canvas follows zoom and pan. Frame exports omit the entire layer.
    pub fn set_subtitle(
        &mut self,
        pixels: &[u8],
        size: (u32, u32),
        origin: (u32, u32),
        canvas: (u32, u32),
    ) -> Result<(), String> {
        self.gpu
            .set_subtitle(pixels, size, origin, canvas)
            .map_err(|e| self.device_error("Subtitle overlay", e))?;
        self.redraw()
    }

    pub fn clear_subtitle(&mut self) -> Result<(), String> {
        if self.gpu.clear_subtitle() {
            self.redraw()?;
        }
        Ok(())
    }

    /// Overlay a top-down BGRA8 timeline thumbnail at a horizontal fraction of
    /// the video window (0 = left, 1 = right). Hidden on native HDR10 output.
    pub fn set_preview(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        x: f32,
    ) -> Result<(), String> {
        self.gpu
            .set_preview(pixels, width, height, x)
            .map_err(|e| self.device_error("Timeline preview", e))?;
        if self.native_hdr_active() {
            return Ok(());
        }
        self.redraw()
    }

    /// Release the thumbnail and restore the current frame, including on pause.
    pub fn clear_preview(&mut self) -> Result<(), String> {
        if !self.gpu.clear_preview() || self.native_hdr_active() {
            return Ok(());
        }
        self.redraw()
    }

    /// Opt into native HDR10 for 10-bit PQ BT.2020 input. The default is off.
    /// Windows must already have HDR enabled on the current monitor. If native
    /// presentation is unavailable the SDR tone mapping preference applies.
    pub fn set_native_hdr(&mut self, enabled: bool) -> Result<(), String> {
        if self.hdr_monitor.is_some() == enabled {
            return Ok(());
        }
        self.hdr_monitor = enabled.then(HdrMonitor::default);
        self.redraw()
    }

    /// True only while the video surface is configured for PQ BT.2020 output.
    pub fn native_hdr_active(&self) -> bool {
        self.hdr_active && self.target.is_some()
    }

    fn wants_hdr(&mut self, frame: Option<&Frame>) -> bool {
        frame.is_some_and(Frame::is_hdr10)
            && self
                .hdr_monitor
                .as_mut()
                .is_some_and(|m| m.supports_hdr10(self.window.hwnd))
    }

    /// Present a cached frame. Keep it alive for repaint while paused.
    pub fn show(&mut self, image: &Picture) -> Result<(), String> {
        self.show_with(image, Delivery::Latest)
    }

    /// Keep this delivery policy for the current draw only, including HDR fallback.
    pub fn show_with(&mut self, image: &Picture, delivery: Delivery) -> Result<(), String> {
        if !self.gpu.owns(image) {
            return Err("Picture belongs to a different D3D11 device".into());
        }
        self.last = Rc::downgrade(&image.0);
        self.render(delivery)
    }

    fn redraw(&mut self) -> Result<(), String> {
        self.render(Delivery::Latest)
    }

    fn render(&mut self, delivery: Delivery) -> Result<(), String> {
        let (_, _, w, h) = self.rect;
        if w == 0 || h == 0 {
            return Ok(());
        }
        let frame = self.last.upgrade();
        if self.wants_hdr(frame.as_deref()) {
            if self.present(w, h, frame.as_deref(), true, delivery).is_ok() {
                return Ok(());
            }
            // A monitor can report HDR while the swap chain rejects RGB10
            // or its color space. Retry this same frame in SDR.
            if let Some(monitor) = &mut self.hdr_monitor {
                monitor.reject();
            }
        }
        self.present(w, h, frame.as_deref(), false, delivery)
            .map_err(|e| self.device_error("DXGI resize/present", e))
    }

    fn present(
        &mut self,
        w: u32,
        h: u32,
        frame: Option<&Frame>,
        hdr: bool,
        delivery: Delivery,
    ) -> windows::core::Result<()> {
        if self.target.is_none() || self.hdr_active != hdr {
            self.resize_buffers(w, h, hdr)?;
        }
        if let Some(target) = &self.target {
            self.gpu.draw(target, w, h, frame, hdr);
            match delivery {
                Delivery::Latest => self.submit()?,
                Delivery::Ordered { not_before } => {
                    // Protect each visible picture for one refresh. A hidden
                    // or minimized parent may have no usable refresh clock.
                    // Still submit every step, without queuing extra images.
                    self.gpu.finish_inspection(not_before.is_some())?;
                    // When catching up, drawing may start up to 5 ms early.
                    // Do not shorten the preceding picture's display time.
                    if let Some(at) = not_before
                        && let Some(wait) = at.checked_duration_since(Instant::now())
                    {
                        std::thread::sleep(wait);
                    }
                    let sync = u32::from(self.window.visible() && self.window.display_on());
                    self.pending = false;
                    unsafe { self.swap.Present(sync, DXGI_PRESENT(0)).ok()? };
                }
            }
        }
        Ok(())
    }

    fn submit(&mut self) -> windows::core::Result<()> {
        // A blocking Present can hold the playback thread for several hundred
        // milliseconds after decoding a long GOP. Allow newer draws to replace
        // an unsubmitted image without buffering a second copy or losing the
        // last request when input stops.
        let result = unsafe { self.swap.Present(0, DXGI_PRESENT_DO_NOT_WAIT) };
        self.pending = result == DXGI_ERROR_WAS_STILL_DRAWING;
        if self.pending { Ok(()) } else { result.ok() }
    }

    fn device_error(&self, operation: &str, error: Error) -> String {
        match unsafe { self.gpu.device.GetDeviceRemovedReason() } {
            Ok(()) => format!("{operation}: {error}"),
            Err(reason) => format!("{operation}: {error} (D3D11 device lost: {reason})"),
        }
    }
}
