//! Only the selected ASS track starts a rasterizer, and only on its first
//! visible event. A single request may be outstanding. A seek, delay change
//! or track switch cannot queue obsolete frames behind a slow font lookup.
use super::*;
use std::ops::Range;
use vcat_decode::subtitles::{AssRenderer, Image};
use vcat_render::Presenter;

#[cfg(test)]
#[path = "../../tests/support/subtitles.rs"]
mod fixtures;

#[cfg(test)]
mod tests;

struct Request {
    script: Arc<AssScript>,
    canvas: (u32, u32),
    us: i64,
    valid: Range<i64>,
    animated: bool,
}

struct Painted {
    request: Request,
    image: Option<Arc<Image>>,
}

struct Worker {
    requests: Sender<Request>,
    results: Receiver<Result<Painted, String>>,
    busy: bool,
    last: Option<Painted>,
}

impl Worker {
    fn start() -> Self {
        let (requests, rx) = mpsc::channel::<Request>();
        let (tx, results) = mpsc::channel();
        thread::spawn(move || {
            let mut renderer: Option<AssRenderer> = None;
            for request in rx {
                let mut render = || {
                    let canvas = request.canvas;
                    let script = request.script.clone();
                    let renderer = match &mut renderer {
                        Some(r) => {
                            r.update(script, canvas)?;
                            r
                        }
                        slot => slot.insert(AssRenderer::new(script, canvas)?),
                    };
                    renderer.render(request.us)
                };
                let result = render().map(|image| Painted {
                    request,
                    image: image.map(Arc::new),
                });
                let failed = result.is_err();
                if tx.send(result).is_err() || failed {
                    break;
                }
            }
        });
        Self {
            requests,
            results,
            busy: false,
            last: None,
        }
    }

    fn sample(&mut self, request: Request, playing: bool) -> Result<Option<Arc<Image>>, String> {
        const STOPPED: &str = "ASS の描画処理が停止しました";
        if self.busy {
            match self.results.try_recv() {
                Ok(result) => {
                    self.busy = false;
                    self.last = Some(result?);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return Err(STOPPED.into()),
            }
        }
        let current = self.last.as_ref().filter(|frame| {
            let prev = &frame.request;
            prev.canvas == request.canvas
                && prev.valid.contains(&request.us)
                && (!prev.animated
                    || prev.us.abs_diff(request.us) <= if playing { 250_000 } else { 0 })
        });
        // Keep static subtitles untouched for the whole set of overlapping
        // events. Repaint animation at most once per 16 ms of playback.
        if !self.busy
            && current.is_none_or(|frame| {
                !Arc::ptr_eq(&frame.request.script, &request.script)
                    || request.animated && frame.request.us.abs_diff(request.us) >= 16_000
            })
        {
            self.requests.send(request).map_err(|_| STOPPED)?;
            self.busy = true;
        }
        Ok(current.and_then(|p| p.image.clone()))
    }
}

#[derive(Default)]
pub(super) struct Overlay {
    worker: Option<Worker>,
    displayed: Option<Arc<Image>>,
    dirty: bool,
    pub(super) failed: bool,
}

impl Overlay {
    pub(super) fn reset(&mut self) {
        self.worker = None;
        self.failed = false;
        self.dirty |= self.displayed.take().is_some();
    }

    fn image(
        &mut self,
        window: &mut Window,
        us: i64,
        aspect: f32,
        playing: bool,
    ) -> Result<Option<Arc<Image>>, String> {
        if us < window.start || us > window.end {
            return Ok(None);
        }
        if !window.images.is_empty() {
            let past = window.images.partition_point(|b| b.start_us <= us);
            return Ok(window.images[..past]
                .last()
                .filter(|b| us < b.end_us)
                .and_then(|b| b.image.clone()));
        }
        window.text_at(us);
        if !window.active {
            return Ok(None);
        }
        let Some(script) = &window.script else {
            return Ok(None);
        };
        let script = script.as_ref().map_err(Clone::clone)?;
        // A square-pixel canvas follows the displayed aspect ratio, including
        // anamorphic video. Bound scratch memory even for 4K/8K sources.
        let (w, h) = if aspect >= 1. {
            (1920., 1080.)
        } else {
            (1080., 1920.)
        };
        let canvas = (
            (h * aspect).round().clamp(1., w) as u32,
            (w / aspect).round().clamp(1., h) as u32,
        );
        let request = Request {
            script: script.clone(),
            canvas,
            us,
            valid: window.valid.clone(),
            animated: window.animated,
        };
        self.worker
            .get_or_insert_with(Worker::start)
            .sample(request, playing)
    }
}

impl Subtitles {
    pub fn overlay_active(&self) -> bool {
        self.index > 0
            && match self.tracks[self.index - 1].kind {
                Kind::Text => false,
                Kind::Bitmap => true,
                Kind::Ass => !self.overlay.failed,
            }
    }

    /// The newly created D3D device does not have our retained overlay yet.
    pub fn invalidate_overlay(&mut self) {
        self.overlay.dirty = true;
        self.overlay.failed = false;
    }

    pub fn present(&mut self, us: i64, aspect: f32, playing: bool, display: &mut Presenter) {
        if self.overlay.failed || (!self.overlay_active() && !self.overlay.dirty) {
            return;
        }
        let next = if self.overlay_active() {
            self.overlay.image(&mut self.window, us, aspect, playing)
        } else {
            Ok(None)
        };
        if let Err(e) = next.and_then(|image| {
            if let Some(image) = image {
                if self
                    .overlay
                    .displayed
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, &image))
                {
                    self.invalidate_overlay();
                }
                if self.overlay.dirty {
                    display.set_subtitle(&image.pixels, image.size, image.origin, image.canvas)?;
                    self.overlay.displayed = Some(image);
                }
            } else if self.overlay.displayed.take().is_some() || self.overlay.dirty {
                display.clear_subtitle()?;
            }
            self.overlay.dirty = false;
            Ok(())
        }) {
            self.overlay.reset();
            self.overlay.failed = true;
            let _ = display.clear_subtitle();
            self.error = Some(
                if self.index > 0 && self.tracks[self.index - 1].kind == Kind::Ass {
                    format!("ASS をテキストで表示します。{e}")
                } else {
                    format!("画像字幕を表示できません。{e}")
                },
            );
        }
    }
}
