//! D3D11 video presentation on the playback thread.
//!
//! The decoder and renderer share a device and its immediate context. No
//! decoded surfaces or CPU buffers are retained after an upload returns.

mod gpu;
mod window;

#[cfg(test)]
mod tests;

use std::ffi::c_void;
use std::rc::{Rc, Weak};

pub use gpu::Picture;
use gpu::{Frame, Gpu};
use window::VideoWindow;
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

/// DXGI's local-memory snapshot for this process on the playback adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBudget {
    /// Target assigned by the OS, in bytes.
    pub budget_bytes: u64,
    /// Process-wide usage on this adapter, including decoder and UI resources.
    /// This can exceed the current budget.
    pub usage_bytes: u64,
}

impl MemoryBudget {
    fn from_dxgi(info: DXGI_QUERY_VIDEO_MEMORY_INFO) -> Option<Self> {
        (info.Budget != 0).then_some(Self {
            budget_bytes: info.Budget,
            usage_bytes: info.CurrentUsage,
        })
    }
}

/// Keep the presenter, pictures and the child HWND on the playback thread.
pub struct Presenter {
    // Release all back-buffer references before destroying the HWND.
    target: Option<ID3D11RenderTargetView>,
    swap: IDXGISwapChain1,
    adapter: Option<IDXGIAdapter3>,
    gpu: Gpu,
    window: VideoWindow,
    rect: (i32, i32, u32, u32),
    last: Weak<Frame>,
}

impl Presenter {
    /// Creates a hidden video child. Call `resize` with the video area in pixels.
    ///
    /// # Safety
    /// `parent_hwnd` must identify this application's live GPUI window.
    /// Its UI thread must keep pumping messages during creation and teardown.
    pub unsafe fn new(parent_hwnd: isize) -> Result<Self, String> {
        let gpu = Gpu::new().map_err(|e| format!("D3D11 initialization: {e}"))?;
        let window =
            VideoWindow::new(HWND(parent_hwnd as _)).map_err(|e| format!("Video window: {e}"))?;
        let (swap, adapter) = gpu
            .swap_chain(window.0)
            .map_err(|e| format!("DXGI swap chain: {e}"))?;
        Ok(Self {
            target: None,
            swap,
            adapter,
            gpu,
            window,
            rect: (0, 0, 0, 0),
            last: Weak::new(),
        })
    }

    /// Borrowed ID3D11Device. AddRef before transferring a reference to FFmpeg.
    pub fn device(&self) -> *mut c_void {
        self.gpu.device.as_raw()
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
    pub fn pump(&mut self) {
        self.window.pump();
    }

    /// Coordinates are in the parent client area. Zero size hides the child.
    pub fn resize(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<(), String> {
        if w.max(h) > D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION {
            return Err(format!("Invalid video window size {w}x{h}"));
        }
        if self.rect == (x, y, w, h) {
            return Ok(());
        }
        self.window
            .position(x, y, w, h)
            .map_err(|e| format!("SetWindowPos: {e}"))?;
        if w != 0 && h != 0 && (self.rect.2 != w || self.rect.3 != h) {
            // draw() unbinds the render target; this is its last reference.
            self.target = None;
            self.rect = (0, 0, 0, 0);
            self.target = Some(
                self.resize_buffers(w, h)
                    .map_err(|e| self.device_error("DXGI resize", e))?,
            );
        }
        self.rect = (x, y, w, h);
        self.redraw()
    }

    fn resize_buffers(&self, w: u32, h: u32) -> windows::core::Result<ID3D11RenderTargetView> {
        unsafe {
            self.swap
                .ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            self.gpu.target(&back)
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
    /// Disabling this bypasses HDR processing. It does not enable HDR output.
    pub fn set_tone_mapping(&mut self, enabled: bool) -> Result<(), String> {
        if self.gpu.tone_mapping == enabled {
            return Ok(());
        }
        self.gpu.tone_mapping = enabled;
        self.redraw()
    }

    /// Present a cached frame. Keep it alive for repaint while paused.
    pub fn show(&mut self, image: &Picture) -> Result<(), String> {
        if !self.gpu.owns(image) {
            return Err("Picture belongs to a different D3D11 device".into());
        }
        self.last = Rc::downgrade(&image.0);
        self.redraw()
    }

    fn redraw(&self) -> Result<(), String> {
        let (_, _, w, h) = self.rect;
        if w == 0 || h == 0 {
            return Ok(());
        }
        if let Some(target) = &self.target {
            self.gpu.draw(target, w, h, self.last.upgrade().as_deref());
            // Playback timing comes from the player clock. Keep no extra
            // refresh interval queued for interactive frame stepping.
            unsafe { self.swap.Present(0, DXGI_PRESENT(0)).ok() }
                .map_err(|e| self.device_error("DXGI present", e))?;
        }
        Ok(())
    }

    fn device_error(&self, operation: &str, error: Error) -> String {
        match unsafe { self.gpu.device.GetDeviceRemovedReason() } {
            Ok(()) => format!("{operation}: {error}"),
            Err(reason) => format!("{operation}: {error} (D3D11 device lost: {reason})"),
        }
    }
}
