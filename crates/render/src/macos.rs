//! Apple Silicon presentation. Hardware frames are shared with VideoToolbox.
//! The worker never dereferences the host NSView or waits for a layout block.
mod native;
mod scene;

use std::{
    cell::Cell,
    ffi::c_void,
    marker::PhantomData,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use crate::{Delivery, MemoryBudget};
use native::{Metal, Submission, Target, Texture};
use scene::{Crop, Scene, Video};

pub(crate) use native::copy_png;

type Rect = (i32, i32, u32, u32);

/// Main-thread guard for the GPUI NSView. The playback worker receives only
/// an integer token. Closed views cannot be accessed by queued resizes.
pub struct VideoHost {
    token: isize,
    _main_thread: PhantomData<Rc<()>>,
}

impl VideoHost {
    /// Register a live GPUI view on the AppKit main thread.
    ///
    /// # Safety
    /// The argument must be a valid NSView pointer on the current main thread.
    pub unsafe fn new(parent: isize) -> Result<Self, String> {
        let token = unsafe { native::vcat_host_create(parent as *mut c_void) };
        if token == 0 {
            return Err("Creating an AppKit video host requires a live main-thread NSView".into());
        }
        Ok(Self {
            token,
            _main_thread: PhantomData,
        })
    }

    pub fn handle(&self) -> isize {
        self.token
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        // SAFETY: the handle is created on the main thread and is !Send.
        unsafe { native::vcat_host_remove(self.token) }
    }
}

struct Frame {
    texture: Texture,
    video: Cell<Video>,
    device: Weak<Metal>,
}

pub struct Picture(Rc<Frame>);

impl Picture {
    /// Includes both planes and decoder padding. A cached VideoToolbox frame
    /// is charged against the byte budget even when no copy was made.
    pub fn bytes(&self) -> usize {
        self.0.video.get().layout.bytes
    }

    pub fn recyclable(&self) -> bool {
        let layout = self.0.video.get().layout;
        layout.shared != 0 && layout.bytes <= 32 * 1024 * 1024
    }

    pub fn display_aspect(&self) -> f32 {
        self.0.video.get().aspect()
    }

    pub fn set_video_info(
        &mut self,
        color_space: i32,
        color_range: i32,
        sar_num: i32,
        sar_den: i32,
    ) {
        let mut video = self.0.video.get();
        video.range = color_range;
        video.matrix = color_space;
        video.aspect = if sar_num > 0 && sar_den > 0 {
            (sar_num as u32, sar_den as u32)
        } else {
            (1, 1)
        };
        self.0.video.set(video);
    }

    pub fn set_hdr_info(&mut self, transfer: i32, primaries: i32, peak_nits: f32) {
        let mut video = self.0.video.get();
        video.transfer = transfer;
        video.primaries = primaries;
        video.peak = if transfer == 16 && (1.0..=10000.0).contains(&peak_nits) {
            peak_nits.max(100.)
        } else {
            1000.
        };
        self.0.video.set(video);
    }
}

struct Reference {
    frame: Rc<Frame>,
    split: Option<f32>,
    gain: Option<u8>,
}

struct Subtitle {
    image: Picture,
    origin: (u32, u32),
    canvas: (u32, u32),
}

struct Preview {
    image: Picture,
    x: f32,
}

/// Prepared while GPUI creates the parent. No AppKit access on this thread.
pub struct PreparedPresenter(Rc<Metal>);

impl PreparedPresenter {
    /// Non-null requests VideoToolbox. The decoder treats this as opaque.
    pub fn decoder_device(&self) -> *mut c_void {
        self.0.raw()
    }

    /// Connect a prepared device to a video host. The first resize installs
    /// the layer directly at its final physical size.
    ///
    /// # Safety
    /// The token must come from a live VideoHost for this GPUI window.
    pub unsafe fn attach(
        self,
        host: isize,
        _initial: Option<(u32, u32)>,
    ) -> Result<Presenter, String> {
        if host == 0 {
            return Err("Missing AppKit video host".into());
        }
        Ok(self.bind(host, (0, 0, 0, 0)))
    }

    /// Use this same device for decoding and for a noninteractive Metal target.
    pub fn offscreen(self, width: u32, height: u32) -> Result<Presenter, String> {
        validate(width, height)?;
        Ok(self.bind(0, (0, 0, width, height)))
    }

    fn bind(self, host: isize, rect: Rect) -> Presenter {
        Presenter {
            gpu: self.0,
            host,
            rect,
            layout: None,
            crop: Crop::FULL,
            last: Weak::new(),
            reference: None,
            subtitle: None,
            preview: None,
            tone_mapping: true,
            native_hdr: false,
            edr_failed: false,
            pending: false,
            display_flags: 0,
            accepted: 0,
        }
    }
}

pub struct Presenter {
    gpu: Rc<Metal>,
    host: isize,
    rect: Rect,
    layout: Option<(Rect, f32)>,
    crop: Crop,
    last: Weak<Frame>,
    reference: Option<Reference>,
    subtitle: Option<Subtitle>,
    preview: Option<Preview>,
    tone_mapping: bool,
    native_hdr: bool,
    edr_failed: bool,
    pending: bool,
    display_flags: u32,
    accepted: u32,
}

fn validate(w: u32, h: u32) -> Result<(), String> {
    if w.min(h) == 0 || w.max(h) > 16384 {
        Err(format!("Invalid frame size {w}x{h}"))
    } else {
        Ok(())
    }
}

impl Presenter {
    pub fn prepare() -> Result<PreparedPresenter, String> {
        Ok(PreparedPresenter(Rc::new(Metal::new()?)))
    }

    /// # Safety
    /// See [PreparedPresenter::attach].
    pub unsafe fn new(host: isize) -> Result<Self, String> {
        unsafe { Self::prepare()?.attach(host, None) }
    }

    pub fn metal_available() -> bool {
        Metal::available()
    }

    /// A real GPU render target for tests or noninteractive inspection.
    /// No NSApplication, visible window or display is required.
    pub fn offscreen(width: u32, height: u32) -> Result<Self, String> {
        Self::prepare()?.offscreen(width, height)
    }

    pub fn device(&self) -> *mut c_void {
        self.gpu.raw()
    }
    pub fn decoder_device(&self) -> *mut c_void {
        self.device()
    }
    pub fn memory_budget(&self) -> Option<MemoryBudget> {
        self.gpu.memory()
    }
    pub fn device_lost(&self) -> bool {
        self.gpu.status() & native::FAILED != 0
    }

    fn wrap(&self, size: (u32, u32), (texture, layout): (Texture, scene::Layout)) -> Picture {
        Picture(Rc::new(Frame {
            texture,
            video: Cell::new(Video::new(size, layout)),
            device: Rc::downgrade(&self.gpu),
        }))
    }

    /// Retain a shared NV12/P010 VideoToolbox buffer through GPU completion.
    ///
    /// # Safety
    /// buffer must be a valid CVPixelBufferRef, immutable until the last
    /// retained reference has been released by VideoToolbox and the renderer.
    pub unsafe fn upload_videotoolbox(
        &mut self,
        buffer: *mut c_void,
        width: u32,
        height: u32,
    ) -> Result<Picture, String> {
        validate(width, height)?;
        if buffer.is_null() {
            return Err("Null VideoToolbox pixel buffer".into());
        }
        let texture = unsafe { self.gpu.video(buffer, width, height)? };
        Ok(self.wrap((width, height), texture))
    }

    pub fn upload_bgra(
        &mut self,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Picture, String> {
        validate(width, height)?;
        Ok(self.wrap((width, height), self.gpu.rgb(bytes, width, height, false)?))
    }

    pub fn upload_rgb10(
        &mut self,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Picture, String> {
        validate(width, height)?;
        Ok(self.wrap((width, height), self.gpu.rgb(bytes, width, height, true)?))
    }

    // History keeps the decoder buffers. Metal plane views are created at
    // draw time, so there is no pending batch of texture copies to flush.
    pub fn finish_preroll(&mut self) {}
    pub fn preroll_ready(&self, _submit: bool) -> bool {
        self.gpu.status() & native::BUSY == 0
    }
    pub fn reserve_decode(&mut self) -> bool {
        // A full graphics queue controls presentation only. The decoder
        // returns synchronously completed images, so a seek must not spin
        // waiting for an unrelated drawable while the window is hidden.
        true
    }

    /// Accepted Metal submissions, not a claim about monitor scanout.
    pub fn present_count(&self) -> Result<u32, String> {
        if self.device_lost() {
            Err(self.gpu.error())
        } else {
            Ok(self.accepted)
        }
    }

    pub fn present_pending(&self) -> bool {
        self.pending
    }

    pub fn pump(&mut self) -> Result<(), String> {
        let flags = self.gpu.status();
        if flags & native::FAILED != 0 {
            return Err(self.gpu.error());
        }
        // Remember occlusion without drawing a hidden frame. Only transitions
        // back to visible and relevant HDR display changes need a fresh draw.
        let changed = flags ^ self.display_flags;
        self.display_flags = flags;
        let restored = changed & flags & native::VISIBLE != 0;
        let hdr_changed = changed & native::EDR != 0
            && self.native_hdr
            && !self.edr_failed
            && self.last.upgrade().is_some_and(|f| f.video.get().hdr10());
        if self.pending || restored || hdr_changed {
            self.redraw()?;
        }
        Ok(())
    }

    pub fn resize(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<(), String> {
        if w.max(h) > 16384 {
            return Err(format!("Invalid video window size {w}x{h}"));
        }
        if self.rect == (x, y, w, h) {
            return Ok(());
        }
        self.rect = (x, y, w, h);
        self.redraw()
    }

    pub fn set_tone_mapping(&mut self, enable: bool) -> Result<(), String> {
        if self.tone_mapping == enable {
            return Ok(());
        }
        self.tone_mapping = enable;
        self.redraw()
    }

    pub fn set_native_hdr(&mut self, enable: bool) -> Result<(), String> {
        if self.native_hdr == enable {
            return Ok(());
        }
        self.native_hdr = enable;
        self.edr_failed = false;
        self.redraw()
    }

    pub fn native_hdr_active(&self) -> bool {
        self.layout.is_some_and(|(_, peak)| peak > 0.)
    }

    pub fn set_view(&mut self, zoom: f32, x: f32, y: f32) -> Result<(), String> {
        let crop = Crop::new(zoom, x, y)?;
        if crop == self.crop {
            return Ok(());
        }
        self.crop = crop;
        self.redraw()
    }

    fn check(&self, image: &Picture) -> Result<(), String> {
        if image.0.device.as_ptr() != Rc::as_ptr(&self.gpu) {
            Err("Picture belongs to a different Metal presenter".into())
        } else {
            Ok(())
        }
    }

    pub fn pin_reference(&mut self) -> Result<usize, String> {
        let current = self.last.upgrade().ok_or("No video frame to pin")?;
        self.pin_picture(&Picture(current))
    }

    pub fn pin_picture(&mut self, image: &Picture) -> Result<usize, String> {
        self.check(image)?;
        let previous = self.reference.replace(Reference {
            frame: image.0.clone(),
            split: Some(0.5),
            gain: None,
        });
        if !self.native_hdr_active()
            && let Err(e) = self.redraw()
        {
            self.reference = previous;
            return Err(e);
        }
        Ok(image.bytes())
    }

    pub fn queue_reference(&mut self, image: &Picture) -> Result<(), String> {
        self.check(image)?;
        self.reference
            .as_mut()
            .ok_or("No reference frame pinned")?
            .frame = image.0.clone();
        Ok(())
    }

    pub fn set_comparison(&mut self, split: Option<f32>) -> Result<(), String> {
        self.comparison_mode(split, None)
    }

    pub fn comparison_mode(&mut self, split: Option<f32>, gain: Option<u8>) -> Result<(), String> {
        if gain.is_some_and(|v| !matches!(v, 1 | 4 | 16)) {
            return Err("Difference gain must be 1, 4 or 16".into());
        }
        if split.is_some_and(|x| !(0.0..=1.0).contains(&x)) {
            return Err("Comparison split must be between 0 and 1".into());
        }
        let previous = self
            .reference
            .as_ref()
            .map_or((None, None), |r| (r.split, r.gain));
        if previous == (split, gain) {
            return Ok(());
        }
        let r = self.reference.as_mut().ok_or("No reference frame pinned")?;
        (r.split, r.gain) = (split, gain);
        if !self.native_hdr_active()
            && let Err(e) = self.redraw()
        {
            if let Some(r) = &mut self.reference {
                (r.split, r.gain) = previous;
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn clear_reference(&mut self) -> Result<(), String> {
        if self.reference.take().is_some_and(|r| r.split.is_some()) && !self.native_hdr_active() {
            self.redraw()?;
        }
        Ok(())
    }

    pub fn set_subtitle(
        &mut self,
        pixels: &[u8],
        size: (u32, u32),
        origin: (u32, u32),
        canvas: (u32, u32),
    ) -> Result<(), String> {
        if size.0 > canvas.0.saturating_sub(origin.0) || size.1 > canvas.1.saturating_sub(origin.1)
        {
            return Err("Subtitle outside its canvas".into());
        }
        let image = self.upload_bgra(pixels, size.0, size.1)?;
        self.subtitle = Some(Subtitle {
            image,
            origin,
            canvas,
        });
        self.redraw()
    }

    pub fn clear_subtitle(&mut self) -> Result<(), String> {
        if self.subtitle.take().is_some() {
            self.redraw()?;
        }
        Ok(())
    }

    pub fn set_preview(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        x: f32,
    ) -> Result<(), String> {
        if !x.is_finite() {
            return Err("Preview position must be finite".into());
        }
        let image = self.upload_bgra(pixels, width, height)?;
        self.preview = Some(Preview {
            image,
            x: x.clamp(0., 1.),
        });
        if !self.native_hdr_active() {
            self.redraw()?;
        }
        Ok(())
    }

    pub fn clear_preview(&mut self) -> Result<(), String> {
        if self.preview.take().is_some() && !self.native_hdr_active() {
            self.redraw()?;
        }
        Ok(())
    }

    pub fn show(&mut self, image: &Picture) -> Result<(), String> {
        self.show_with(image, Delivery::Latest)
    }

    pub fn show_with(&mut self, image: &Picture, delivery: Delivery) -> Result<(), String> {
        self.check(image)?;
        self.last = Rc::downgrade(&image.0);
        self.render(delivery)
    }

    fn redraw(&mut self) -> Result<(), String> {
        self.render(Delivery::Latest)
    }

    fn configure(&mut self, video: Option<Video>) -> Result<(), String> {
        if self.host == 0 {
            return Ok(());
        }
        let mut rect = self.rect;
        if video.is_none() || rect.2.min(rect.3) == 0 {
            if self.layout.is_none() {
                return Ok(());
            }
            rect = (0, 0, 0, 0);
        }
        let mut peak = video
            .filter(|v| {
                self.native_hdr
                    && !self.edr_failed
                    && self.display_flags & native::EDR != 0
                    && v.hdr10()
                    && rect.2 > 0
            })
            .map_or(0., |v| v.peak);
        if self.layout == Some((rect, peak)) {
            return Ok(());
        }
        if !self.gpu.configure(self.host, rect, peak) {
            if peak == 0. || !self.gpu.configure(self.host, rect, 0.) {
                return Err(self.gpu.error());
            }
            self.edr_failed = true;
            peak = 0.;
        }
        self.layout = Some((rect, peak));
        Ok(())
    }

    fn scene<'a>(&'a self, frame: &'a Frame, size: (u32, u32)) -> (Scene, [&'a Texture; 4]) {
        let edr = self.native_hdr_active();
        let current = frame
            .video
            .get()
            .source(size, self.crop, self.tone_mapping && !edr);
        let mut scene = Scene {
            current,
            mode: [-1., 0., f32::from(edr), 0.],
            ..Scene::default()
        };
        let mut textures = [&frame.texture; 4];
        if !edr {
            if let Some(r) = &self.reference
                && let Some(split) = r.split
            {
                let reference = r
                    .frame
                    .video
                    .get()
                    .source(size, self.crop, self.tone_mapping);
                scene.compare(reference, size.0, split, r.gain);
                textures[1] = &r.frame.texture;
            }
            if let Some(thumb) = &self.preview {
                scene.preview = scene::preview_rect(size, thumb.image.display_aspect(), thumb.x);
                textures[3] = &thumb.image.0.texture;
            }
        }
        if let Some(sub) = &self.subtitle {
            scene.subtitle = self.crop.subtitle(
                current.bounds,
                sub.origin,
                sub.image.0.video.get().size,
                sub.canvas,
            );
            textures[2] = &sub.image.0.texture;
        }
        (scene, textures)
    }

    fn render(&mut self, delivery: Delivery) -> Result<(), String> {
        self.pending = false;
        self.display_flags = self.gpu.status();
        let frame = self.last.upgrade();
        self.configure(frame.as_ref().map(|f| f.video.get()))?;
        let (_, _, w, h) = self.rect;
        let Some(frame) = frame.filter(|_| w.min(h) > 0) else {
            return Ok(());
        };
        let (scene, images) = self.scene(&frame, (w, h));
        if let Delivery::Ordered {
            not_before: Some(at),
        } = delivery
            && let Some(delay) = at.checked_duration_since(Instant::now())
        {
            std::thread::sleep(delay);
        }
        let ordered = matches!(delivery, Delivery::Ordered { .. });
        let start = Instant::now();
        loop {
            let target = if self.host == 0 {
                Target::Offscreen
            } else {
                Target::Layer
            };
            match self.gpu.draw(images, &scene, (w, h), target, ordered)? {
                Submission::Accepted => {
                    // The layer can become visible while an ordered step
                    // awaits main-thread layout. This frame already covers
                    // that transition. Avoid submitting it again in pump().
                    if self.host != 0 {
                        self.display_flags |= native::VISIBLE;
                    }
                    self.accepted = self.accepted.wrapping_add(1);
                }
                Submission::Hidden => {
                    // Visibility can change after status() and again before the
                    // next pump. Redraw the paused frame when visible again.
                    self.display_flags &= !native::VISIBLE;
                }
                Submission::Retry if ordered => {
                    // A resize may still be crossing the main queue. An ordered
                    // step cannot be silently replaced by a later picture.
                    if start.elapsed() >= Duration::from_millis(250) {
                        return Err("Metal drawable unavailable during frame step".into());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Submission::Retry => self.pending = true,
            }
            return Ok(());
        }
    }

    pub(crate) fn capture(&self) -> Result<Readback, String> {
        let frame = self.last.upgrade().ok_or("No video frame to capture")?;
        let video = frame.video.get();
        let scene = Scene::capture(video);
        self.readback(&scene, [&frame.texture; 4], video.size, video.aspect)
    }

    fn readback(
        &self,
        scene: &Scene,
        images: [&Texture; 4],
        size: (u32, u32),
        pixel_aspect: (u32, u32),
    ) -> Result<Readback, String> {
        let len = size.0 as usize * size.1 as usize;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(len)
            .map_err(|e| format!("Frame capture: {e}"))?;
        pixels.resize(len, [0; 4]);
        if !matches!(
            self.gpu
                .draw(images, scene, size, Target::Capture(&mut pixels), false)?,
            Submission::Accepted
        ) {
            return Err("Metal readback was not submitted".into());
        }
        Ok(Readback {
            size,
            pixel_aspect,
            pixels,
        })
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        if self.host != 0 {
            self.gpu.detach(self.host);
        }
    }
}

pub(crate) struct Readback {
    size: (u32, u32),
    pub pixel_aspect: (u32, u32),
    pixels: Vec<[u8; 4]>,
}

impl Readback {
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    pub fn rows(&self) -> impl Iterator<Item = &[[u8; 4]]> {
        self.pixels.chunks_exact(self.size.0 as usize)
    }
}

#[cfg(test)]
mod tests;
