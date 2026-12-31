//! ARC returns one retained object per successful create or upload. Neither the
//! context nor textures cross Rust threads. Queued commands hold their own refs.
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr::{self, NonNull},
};

use super::scene::{Layout, Scene};
use crate::MemoryBudget;

unsafe extern "C" {
    pub(super) fn vcat_host_create(view: *mut c_void) -> isize;
    pub(super) fn vcat_host_remove(token: isize);
    fn vcat_metal_available() -> c_int;
    fn vcat_metal_create(
        shader: *const u8,
        len: usize,
        error: *mut c_char,
        size: usize,
    ) -> *mut c_void;
    fn vcat_metal_error(context: *mut c_void, error: *mut c_char, size: usize);
    fn vcat_metal_release(object: *mut c_void);
    fn vcat_metal_status(context: *mut c_void) -> u32;
    fn vcat_metal_memory(context: *mut c_void, budget: *mut u64, usage: *mut u64);
    fn vcat_metal_detach(context: *mut c_void, token: isize);
    fn vcat_metal_layout(
        context: *mut c_void,
        token: isize,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        peak: f32,
    ) -> c_int;
    fn vcat_metal_rgb(
        context: *mut c_void,
        pixels: *const u8,
        width: u32,
        height: u32,
        rgb10: c_int,
        layout: *mut Layout,
    ) -> *mut c_void;
    fn vcat_metal_video(
        context: *mut c_void,
        source: *mut c_void,
        width: u32,
        height: u32,
        layout: *mut Layout,
    ) -> *mut c_void;
    fn vcat_metal_draw(
        context: *mut c_void,
        picture: *mut c_void,
        reference: *mut c_void,
        subtitle: *mut c_void,
        preview: *mut c_void,
        scene: *const Scene,
        width: u32,
        height: u32,
        target: c_int,
        hdr: c_int,
        ordered: c_int,
        readback: *mut [u8; 4],
    ) -> c_int;
    fn vcat_metal_copy_png(bytes: *const u8, length: usize) -> c_int;
}

fn message(error: &[c_char]) -> String {
    // SAFETY: the private bridge writes an error with snprintf to a nonempty
    // zeroed buffer, including a terminating nul on truncation.
    unsafe { CStr::from_ptr(error.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

struct Object(NonNull<c_void>);

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: Object owns the +1 from a __bridge_retained return.
        unsafe { vcat_metal_release(self.0.as_ptr()) }
    }
}

pub(super) struct Metal(Object);
pub(super) struct Texture(Object);
pub(super) const FAILED: u32 = 1;
pub(super) const EDR: u32 = 2;
pub(super) const VISIBLE: u32 = 4;
pub(super) const BUSY: u32 = 8;

pub(super) enum Target<'a> {
    Layer,
    Offscreen,
    Capture(&'a mut [[u8; 4]]),
}

pub(super) enum Submission {
    Accepted,
    Retry,
    Hidden,
}

impl Metal {
    pub fn available() -> bool {
        unsafe { vcat_metal_available() != 0 }
    }

    pub fn new() -> Result<Self, String> {
        let shader = include_bytes!(concat!(env!("OUT_DIR"), "/video.metallib"));
        let mut error = [0; 1024];
        // SAFETY: both slices live until the bridge has loaded the library.
        let raw = unsafe {
            vcat_metal_create(
                shader.as_ptr(),
                shader.len(),
                error.as_mut_ptr(),
                error.len(),
            )
        };
        NonNull::new(raw)
            .map(|p| Self(Object(p)))
            .ok_or_else(|| message(&error))
    }

    pub fn raw(&self) -> *mut c_void {
        self.0.0.as_ptr()
    }

    pub fn error(&self) -> String {
        let mut error = [0; 1024];
        unsafe { vcat_metal_error(self.raw(), error.as_mut_ptr(), error.len()) };
        message(&error)
    }

    pub fn status(&self) -> u32 {
        unsafe { vcat_metal_status(self.raw()) }
    }

    pub fn memory(&self) -> Option<MemoryBudget> {
        let (mut budget_bytes, mut usage_bytes) = (0, 0);
        unsafe { vcat_metal_memory(self.raw(), &mut budget_bytes, &mut usage_bytes) };
        (budget_bytes != 0).then_some(MemoryBudget {
            budget_bytes,
            usage_bytes,
        })
    }

    pub fn configure(&self, host: isize, (x, y, w, h): (i32, i32, u32, u32), peak: f32) -> bool {
        unsafe { vcat_metal_layout(self.raw(), host, x, y, w, h, peak) != 0 }
    }

    pub fn detach(&self, host: isize) {
        unsafe { vcat_metal_detach(self.raw(), host) }
    }

    pub fn rgb(
        &self,
        bytes: &[u8],
        w: u32,
        h: u32,
        deep: bool,
    ) -> Result<(Texture, Layout), String> {
        if bytes.len() != w as usize * h as usize * 4 {
            return Err("Expected four bytes per RGB pixel".into());
        }
        let mut layout = Layout::default();
        // SAFETY: width and height have been validated. The native upload
        // synchronously copies exactly width * height pixels.
        let raw =
            unsafe { vcat_metal_rgb(self.raw(), bytes.as_ptr(), w, h, deep.into(), &mut layout) };
        self.upload(raw, layout)
    }

    pub unsafe fn video(
        &self,
        buffer: *mut c_void,
        w: u32,
        h: u32,
    ) -> Result<(Texture, Layout), String> {
        let mut layout = Layout::default();
        // SAFETY: caller keeps a CVPixelBuffer alive through the upload.
        let raw = unsafe { vcat_metal_video(self.raw(), buffer, w, h, &mut layout) };
        self.upload(raw, layout)
    }

    fn upload(&self, raw: *mut c_void, layout: Layout) -> Result<(Texture, Layout), String> {
        NonNull::new(raw)
            .map(|p| (Texture(Object(p)), layout))
            .ok_or_else(|| self.error())
    }

    pub fn draw(
        &self,
        textures: [&Texture; 4],
        scene: &Scene,
        (w, h): (u32, u32),
        target: Target<'_>,
        ordered: bool,
    ) -> Result<Submission, String> {
        let (id, out) = match target {
            Target::Layer => (0, ptr::null_mut()),
            Target::Offscreen => (1, ptr::null_mut()),
            Target::Capture(pixels) => {
                assert_eq!(pixels.len(), w as usize * h as usize);
                (2, pixels.as_mut_ptr())
            }
        };
        let [a, b, sub, preview] = textures.map(|t| t.0.0.as_ptr());
        // Only the current frame may back unbound slots. Passing null also
        // avoids a second retained decoder reference for the same picture.
        let other = |p| if p == a { ptr::null_mut() } else { p };
        // SAFETY: Metal copies the scene, and retains image wrappers through
        // GPU completion. Readback waits for the complete texture copy.
        let result = unsafe {
            vcat_metal_draw(
                self.raw(),
                a,
                other(b),
                other(sub),
                other(preview),
                scene,
                w,
                h,
                id,
                (scene.mode[2] > 0.).into(),
                ordered.into(),
                out,
            )
        };
        match result {
            1 => Ok(Submission::Accepted),
            0 => Ok(Submission::Retry),
            2 => Ok(Submission::Hidden),
            _ => Err(self.error()),
        }
    }
}

pub(crate) fn copy_png(png: &[u8]) -> Result<(), String> {
    // SAFETY: NSData owns its copy before the pasteboard operation is queued.
    if unsafe { vcat_metal_copy_png(png.as_ptr(), png.len()) } != 0 {
        Ok(())
    } else {
        Err("Could not copy the frame to the macOS pasteboard".into())
    }
}
