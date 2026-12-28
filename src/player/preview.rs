//! Demand-driven, one thumbnail in flight. Neither the playback decoder nor
//! the GPU history is disturbed by hovering over the ruler.
use std::{
    path::Path,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Duration,
};
use vcat_decode::Decoder;
use vcat_render::Presenter;

type Pixels = (u32, u32, Vec<u8>);
struct Worker {
    ask: Sender<(u64, i64)>,
    result: Receiver<(u64, Result<Pixels, String>)>,
}

impl Worker {
    fn start(path: &Path) -> Result<Self, String> {
        let (ask, requests) = mpsc::channel();
        let (tx, result) = mpsc::sync_channel(1);
        let path = path.to_owned();
        thread::Builder::new()
            .name("vcat-thumbnail".into())
            .spawn(move || {
                let mut decoder = None;
                while let Ok(request) = requests.recv_timeout(Duration::from_secs(2)) {
                    let (seq, time) = requests.try_iter().last().unwrap_or(request);
                    let pixels = (|| {
                        if decoder.is_none() {
                            decoder = Some(Decoder::open_worker(&path)?)
                        }
                        decoder.as_mut().unwrap().thumbnail(time)
                    })();
                    if tx.send((seq, pixels)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { ask, result })
    }
}

#[derive(Default)]
pub(super) struct Preview {
    worker: Option<Worker>,
    ticket: u64,
    position: Option<f32>,
    shown: bool,
}
impl Preview {
    pub fn active(&self) -> bool {
        self.worker.is_some() && self.position.is_some() && !self.shown
    }
    pub fn clear(&mut self, display: &mut Presenter) {
        self.ticket = self.ticket.wrapping_add(1);
        self.position = None;
        if std::mem::take(&mut self.shown) {
            let _ = display.clear_preview();
        }
    }
    pub fn request(&mut self, display: &mut Presenter, path: &Path, time: i64, x: f32) {
        self.clear(display);
        if display.native_hdr_active() {
            return;
        }
        self.position = Some(x);
        let msg = (self.ticket, time);
        if self
            .worker
            .as_ref()
            .is_some_and(|w| w.ask.send(msg).is_ok())
        {
            return;
        }
        self.worker = Worker::start(path).ok();
        if let Some(w) = &self.worker {
            let _ = w.ask.send(msg);
        }
    }
    pub fn poll(&mut self, display: &mut Presenter) {
        let Some(w) = &self.worker else { return };
        match w.result.try_recv() {
            Ok((seq, frame)) if self.ticket == seq => {
                if let (Some(x), Ok((width, height, pixels))) = (self.position, frame) {
                    self.shown = display.set_preview(&pixels, width, height, x).is_ok();
                }
                if !self.shown {
                    self.position = None;
                }
            }
            Err(TryRecvError::Disconnected) => self.worker = None,
            _ => {}
        }
    }
}
