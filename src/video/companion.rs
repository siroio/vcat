//! A silent second movie follows the displayed primary frame. Its decoder
//! owns one lookahead and no pixel history. Only an explicit frame offset
//! needs a rolling window of presentation timestamps.
use super::{Movie, Sample, Stamp};
use std::{collections::VecDeque, path::Path, sync::Arc};
use vcat_controls::Config;
use vcat_decode::{Decoder, Frame, TimestampDecoder};
use vcat_render::Presenter;

const JUMP: i64 = 2_000_000;
const MAX_OFFSET: usize = 1000;

struct Timing {
    decoder: TimestampDecoder,
    stamps: VecDeque<Stamp>,
    from_start: bool,
    ended: bool,
}

impl Timing {
    fn new(path: &Path) -> Result<Self, String> {
        Ok(Self {
            decoder: TimestampDecoder::open(path)?,
            stamps: VecDeque::new(),
            from_start: true,
            ended: false,
        })
    }

    fn reset(&mut self, start: i64) -> Result<(), String> {
        self.decoder.seek(start)?;
        self.stamps.clear();
        self.from_start = start == 0;
        self.ended = false;
        Ok(())
    }

    fn advance(&mut self) -> Result<(), String> {
        if let Some(us) = self.decoder.next_timestamp()? {
            let stamp = Stamp::next(self.stamps.back().copied(), us);
            if self.stamps.back().is_some_and(|last| stamp < *last) {
                return Err("Non-monotonic timestamps in comparison video".into());
            }
            self.stamps.push_back(stamp);
            if self.stamps.len() > 2 * MAX_OFFSET + 64 {
                self.stamps.pop_front();
                self.from_start = false;
            }
        } else {
            self.ended = true;
        }
        Ok(())
    }

    // Pick the picture covering the primary PTS, then move by real B pictures.
    // Neither a frame-rate ratio nor millisecond rounding can handle VFR or
    // multiple pictures starting at the same timestamp.
    fn shifted(&mut self, at: Stamp, offset: i16) -> Result<Stamp, String> {
        let mut window = JUMP;
        let mut retried_from_zero = false;
        if !self.ended && at.us > self.stamps.back().map_or(0, |s| s.us).saturating_add(JUMP) {
            self.reset(at.us.saturating_sub(window).max(0))?;
        }
        loop {
            while !self.ended && self.stamps.back().is_none_or(|s| *s <= at) {
                self.advance()?;
            }
            let before = self.stamps.partition_point(|s| *s <= at);
            let base = before.saturating_sub(1);
            let earlier = usize::from(offset.min(0).unsigned_abs());
            // A keyframe at the start of a seek can be in the middle of a
            // group with equal PTS. Include a predecessor before using it.
            let incomplete = before == 0
                || base <= earlier
                || self
                    .stamps
                    .get(base - earlier)
                    .zip(self.stamps.front())
                    .is_some_and(|(s, first)| s.us == first.us);
            if incomplete && !self.from_start {
                if retried_from_zero {
                    return Err("Too many identical timestamps in the comparison video".into());
                }
                window = window.saturating_mul(2);
                let start = at.us.saturating_sub(window).max(0);
                self.reset(start)?;
                retried_from_zero = start == 0;
                continue;
            }
            let target = base.saturating_add_signed(isize::from(offset));
            if !self.ended && target >= self.stamps.len() {
                self.advance()?;
                continue;
            }
            return self
                .stamps
                .get(target)
                .or_else(|| self.stamps.back())
                .copied()
                .ok_or_else(|| "No comparison frames".into());
        }
    }
}

struct Next {
    frame: Frame,
    stamp: Stamp,
    number: Option<u64>,
}

pub struct Companion {
    pub path: Arc<Path>,
    pub offset: i16,
    pub visible: bool,
    decoder: Decoder,
    timing: Option<Timing>,
    next: Option<Next>,
    sample: Option<Sample>,
    limit: usize,
}

impl Companion {
    fn open(path: &Path, cfg: &Config, display: &Presenter) -> Result<Self, String> {
        if !path.is_file() {
            return Err(format!("比較用の動画が見つかりません。 {}", path.display()));
        }
        let (decoder, frame) = Movie::read_first(path, cfg.hwdec, display.decoder_device())?;
        let stamp = Stamp::next(None, frame.pts_us);
        Ok(Self {
            path: path.into(),
            offset: 0,
            visible: true,
            decoder,
            timing: None,
            next: Some(Next {
                frame,
                stamp,
                number: Some(1),
            }),
            sample: None,
            limit: cfg.frame_limit_mib.saturating_mul(1024 * 1024),
        })
    }

    pub fn current(&self) -> &Sample {
        self.sample
            .as_ref()
            .expect("comparison is published only after the first picture")
    }

    pub fn set_limit(&mut self, bytes: usize) {
        self.limit = bytes;
    }

    fn read(&mut self, prev: Option<Stamp>, number: Option<u64>) -> Result<(), String> {
        self.next = self.decoder.next_frame()?.map(|frame| Next {
            stamp: Stamp::next(prev, frame.pts_us),
            frame,
            number,
        });
        Ok(())
    }

    fn update(&mut self, mut at: Stamp, display: &mut Presenter) -> Result<bool, String> {
        if let Some(end) = self.decoder.duration_us()
            && at.us >= end
        {
            at = Stamp {
                us: (end - 1).max(0),
                repeat: usize::MAX,
            };
        }
        if self.offset != 0 {
            if self.timing.is_none() {
                self.timing = Some(Timing::new(&self.path)?);
            }
            at = self.timing.as_mut().unwrap().shifted(at, self.offset)?;
        }
        let current = self.sample.as_ref().map(Sample::stamp);
        let backwards = current.is_some_and(|s| at < s);
        let far = self
            .next
            .as_ref()
            .is_some_and(|n| at.us > n.stamp.us.saturating_add(JUMP));
        let reposition = backwards || far;
        if reposition {
            let start = at.us.saturating_sub(1).max(0);
            self.decoder.seek(start)?;
            self.read(None, (start == 0).then_some(1))?;
        }
        let mut chosen = None;
        while let Some(next) = &self.next {
            if next.stamp > at && (chosen.is_some() || (!reposition && current.is_some())) {
                break;
            }
            let next = self.next.take().unwrap();
            self.read(Some(next.stamp), next.number.map(|n| n + 1))?;
            chosen = Some(next);
        }
        if let Some(next) = chosen {
            let sample = Movie::upload(&next.frame, next.number, next.stamp.repeat, display)?;
            if sample.image.bytes() > self.limit {
                return Err("比較には参照動画 1 コマ分の履歴容量が必要です".into());
            }
            self.sample = Some(sample);
            Ok(true)
        } else if current.is_none() || reposition {
            Err("No reference frame at this position".into())
        } else {
            Ok(false)
        }
    }
}

impl Movie {
    pub fn compare_file(
        &mut self,
        path: &Path,
        cfg: &Config,
        display: &mut Presenter,
    ) -> Result<(), String> {
        let at = self.current().ok_or("no current frame")?.stamp();
        let mut other = Companion::open(path, cfg, display)?;
        other.update(at, display)?;
        display.pin_picture(&other.current().image)?;
        self.companion = Some(Box::new(other));
        Ok(())
    }

    pub fn compare_offset(&mut self, frames: i16, display: &mut Presenter) -> Result<(), String> {
        let at = self.current().ok_or("no current frame")?.stamp();
        let other = self
            .companion
            .as_mut()
            .ok_or("先に比較用の動画を開いてください")?;
        let old = other.offset;
        other.offset = frames;
        if frames == 0 {
            other.timing = None;
        }
        if let Err(e) = other.update(at, display) {
            other.offset = old;
            return Err(e);
        }
        display.queue_reference(&other.current().image)?;
        self.show(display)
    }

    pub fn comparison_visible(
        &mut self,
        visible: bool,
        display: &mut Presenter,
    ) -> Result<(), String> {
        let at = self.current().ok_or("no current frame")?.stamp();
        if let Some(other) = &mut self.companion {
            if visible && !other.visible && other.update(at, display)? {
                display.queue_reference(&other.current().image)?;
            }
            other.visible = visible;
        }
        Ok(())
    }

    pub(super) fn sync_comparison(&mut self, display: &mut Presenter) -> Result<(), String> {
        let Some(at) = self.current().map(Sample::stamp) else {
            return Ok(());
        };
        if let Some(other) = self.companion.as_mut().filter(|o| o.visible) {
            match other.update(at, display) {
                Ok(true) => display.queue_reference(&other.current().image)?,
                Ok(false) => (),
                Err(e) => {
                    // A broken B stream must not pause A or its audio clock.
                    self.companion = None;
                    self.comparison_error = Some(e);
                    display.clear_reference()?;
                }
            }
        }
        Ok(())
    }
}
