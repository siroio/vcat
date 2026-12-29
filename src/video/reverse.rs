//! Cooperative reverse playback. One decoder, one existing texture budget,
//! and at most one new decoded picture per idle turn of the playback thread.

use super::{Frame, Movie, Presenter, Stamp};
use crate::history::available_history;
use std::{collections::VecDeque, time::Duration};

// A larger user-selected history can cover the first GOP scan on slower GPUs.
// Avoid borrowing additional decoder slices when that window is already large.
pub(super) const LOOKAHEAD: usize = 24;
const BORROW_WINDOW: usize = 12;

struct Deferred {
    frame: Frame,
    stamp: Stamp,
    next: Stamp,
}

// References into the decoder's existing texture array. Only retain a
// contiguous run of skipped pictures. The following stamp is known from
// decoding, even after a time seek with no index or with duplicate PTS.
fn defer(lead: &mut VecDeque<Deferred>, item: Deferred, slots: usize) {
    if lead.back().is_some_and(|prior| prior.next != item.stamp) {
        lead.clear();
    }
    lead.push_back(item);
    while lead.len() > slots {
        lead.pop_front();
    }
}

// Although the decoder array is fixed, a driver can charge extra LOCAL
// memory for each slice in use. Beyond the original single lead, reserve
// the renderer's full window first, then allow at most half that many
// slices, and at most 64 MiB of estimated additional residency.
fn hold_limit(capacity: usize, bytes: usize, slots: usize, available: usize) -> usize {
    if !(2..=BORROW_WINDOW).contains(&capacity) || bytes == 0 {
        return 0;
    }
    const MIB: usize = 1024 * 1024;
    let spare = available
        .saturating_sub(capacity.saturating_mul(bytes))
        .min(64 * MIB);
    let per_slice = bytes.div_ceil(MIB).saturating_mul(MIB);
    slots.min(1 + (capacity / 2).min(spare / per_slice))
}

// Only use existing surfaces. A full UHD history can overlap a long
// dependency scan with up to 14 already allocated decoder slices. Reserve
// the history first and account for drivers charging LOCAL per active slice.
fn paced_limit(capacity: usize, bytes: usize, slots: usize, available: usize) -> usize {
    if !(5..=BORROW_WINDOW).contains(&capacity) || bytes == 0 || slots <= 1 {
        return hold_limit(capacity, bytes, slots, available);
    }
    const MIB: usize = 1024 * 1024;
    let full = capacity >= 128 * MIB / bytes;
    let max_slots = if full {
        // Cap the combined window at the horizon used by the scan clock.
        let limit = if bytes > 16 * MIB { 13 } else { 14 };
        limit.min(LOOKAHEAD - capacity)
    } else {
        capacity.min(7)
    };
    let spare = available
        .saturating_sub(capacity.saturating_mul(bytes))
        .min(if full { 13 * 24 * MIB } else { 144 * MIB });
    let per_slice = bytes.div_ceil(MIB).saturating_mul(MIB);
    slots.min(max_slots).min(spare / per_slice)
}

// Use the small window when two successive scans can fit comfortably.
// A preceding GOP of 120 pictures leaves room for both windows (up to
// 48 pictures) and reordering in the measured 180-picture allowance.
// Estimates only affect residency, never the requested frame or its order.
fn short_scan(anchor: i64, from: i64, fps: f64, keyframe: impl Fn(i64) -> Option<i64>) -> bool {
    let Some(first) = keyframe(from) else {
        return false;
    };
    let depth = |end: i64, start| (end.saturating_sub(start) as f64 * fps / 1e6).round();
    depth(anchor, first) <= 180.0
        && (first == 0 || keyframe(first - 1).is_some_and(|prev| depth(first, prev) <= 120.0))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Input {
    #[default]
    Idle,
    Single,
    Continuous,
}

#[derive(Default)]
pub(super) struct Reverse {
    input: Input,
    scan: Option<Scan>,
    ready: bool,
    rejoin: bool,
    lead: VecDeque<Deferred>,
}

impl Reverse {
    #[cfg(test)]
    pub(super) fn retained(&self) -> usize {
        self.lead.len() + self.scan.as_ref().map_or(0, |scan| scan.lead.len())
    }

    pub(super) fn defer(&mut self, prior: (Frame, Option<u64>, usize), next: Stamp, slots: usize) {
        let (frame, _, repeat) = prior;
        if slots == 0 || frame.d3d11().is_none() {
            self.lead.clear();
            return;
        }
        let stamp = Stamp {
            us: frame.pts_us,
            repeat,
        };
        defer(&mut self.lead, Deferred { frame, stamp, next }, slots);
    }

    // A dense VFR interval can evict pictures at the front while filling
    // the window. Never bridge that gap with an earlier decoder slice.
    pub(super) fn validate_lead(&mut self, first: Stamp, slots: usize) {
        if self.lead.len() > slots || self.lead.back().is_some_and(|s| s.next != first) {
            self.lead.clear();
        }
    }
}

// A seek need not have a frame index. In that case only use the fast
// path for an uninterrupted run of actual PTS, including several full
// frames before the first borrowed slice. The previous frame's duration
// can change on VFR. Its rounded endpoint may differ from the next PTS by
// one microsecond. Never infer a frame number here.
fn consecutive_after_cutoff(last: Option<Stamp>, stamp: Stamp, cutoff: i64, duration: i64) -> bool {
    if stamp.us < cutoff {
        return true;
    }
    if duration <= 0 || stamp.repeat != 0 {
        return false;
    }
    if let Some(last) = last.filter(|s| s.us >= cutoff) {
        stamp.us > last.us && stamp.us.saturating_sub(last.us).abs_diff(duration) <= 1
    } else {
        stamp.us.saturating_sub(cutoff) <= duration.saturating_add(1)
    }
}

// A pruned B-frame prefix can return one picture for several source
// intervals. Pace by the time it covered so the GPU queue doesn't fill
// ahead of the next draw. Frame selection never uses this estimate.
fn scan_delay(budget: Duration, left: u64, stride: u32) -> Duration {
    let share = budget / left.clamp(1, u32::MAX as u64) as u32;
    share.saturating_mul(stride).min(Duration::from_millis(8))
}

// Distribute a slow prefix over the remaining flips. Time estimates only
// schedule work. Frame selection always uses the full stamp.
fn behind_quota(horizon: usize, ready: usize, advanced: i64, total: i64) -> bool {
    if !(4..=LOOKAHEAD).contains(&horizon) || ready > horizon || total <= 0 {
        return false;
    }
    let turns = horizon + 1;
    i128::from(advanced) * (turns as i128) < i128::from(total) * ((turns - ready) as i128)
}

struct Scan {
    horizon: usize,
    anchor: Stamp,
    keep_from: Stamp,
    borrow_from: Stamp,
    discard_before: i64,
    expected: Option<u64>,
    slots: usize,
    last: Option<Stamp>,
    first: Option<i64>,
    stride: u32,
    candidate: Option<Frame>,
    at_anchor: bool,
    lead: VecDeque<Deferred>,
}

impl Scan {
    fn new(anchor: Stamp, keep_from: Stamp, slots: usize) -> Self {
        Self {
            anchor,
            keep_from,
            horizon: 0,
            borrow_from: keep_from,
            discard_before: 0,
            expected: None,
            slots,
            last: None,
            first: None,
            stride: 1,
            candidate: None,
            at_anchor: false,
            lead: VecDeque::new(),
        }
    }

    fn stage(&mut self, movie: &mut Movie, display: &mut Presenter) -> Result<(), String> {
        if let (Some(frame), Some(stamp)) = (self.candidate.take(), self.last) {
            movie.history.reserve_stage();
            let sample = Movie::upload(frame, None, stamp.repeat, display)?;
            let bytes = sample.image.bytes();
            if !movie.history.stage(sample, bytes) {
                return Err("History layout changed during rewind".into());
            }
        }
        Ok(())
    }

    fn advance(&mut self, movie: &mut Movie, display: &mut Presenter) -> Result<bool, String> {
        if !self.at_anchor {
            let previous_duration = self.candidate.as_ref().map(|f| f.duration_us);
            if self.last.is_some_and(|s| s >= self.keep_from) {
                self.stage(movie, display)?;
            }
            // Only the suffix adjacent to the next window is needed. Let
            // the decoder reuse older speculative slices under pressure.
            while !self.lead.is_empty() && movie.decoder.dependency_pool_full() {
                self.lead.pop_front();
            }
            let frame = movie
                .decoder
                .next_dependency(self.discard_before)?
                .ok_or("End of video before rewind anchor")?;
            let slots = self.slots.min(movie.decoder.rewind_slots());
            if movie.reverse.lead.len() + self.lead.len() > slots {
                return Err("Decoder output pool changed during rewind".into());
            }
            let stamp = Stamp::next(self.last, frame.pts_us);
            if self.first.is_none() {
                self.first = Some(stamp.us);
                self.horizon = movie.history.before() + movie.reverse.lead.len();
            }
            self.stride = match self.last {
                Some(prev) if frame.pruned_prefix() && stamp.us < self.discard_before => {
                    let span = stamp.us.saturating_sub(prev.us);
                    ((span as f64 * movie.decoder.fps() / 1e6).round() as u32).max(1)
                }
                _ => 1,
            };
            if frame.pruned_prefix()
                && self.expected.is_none()
                && !consecutive_after_cutoff(
                    self.last,
                    stamp,
                    self.discard_before,
                    previous_duration.unwrap_or_else(|| (1e6 / movie.decoder.fps()).round() as i64),
                )
            {
                return Err("Irregular timestamps in rewind guard".into());
            }
            if stamp >= self.borrow_from
                && let Some(expected) = &mut self.expected
            {
                if movie.known_stamp(*expected) != Some(stamp) {
                    return Err("Dependency scan lost a picture".into());
                }
                *expected += 1;
                self.discard_before = 0;
            }
            if stamp < self.anchor {
                // The first PTS after a seek can be a partial group. Its
                // occurrence within the group is not yet reliable.
                if slots > movie.reverse.lead.len()
                    && let (Some(prior), Some(previous)) = (self.candidate.take(), self.last)
                    && (self.first != Some(previous.us) || previous.us <= 0)
                    && ((!frame.pruned_prefix() && self.expected.is_none())
                        || previous >= self.borrow_from)
                    && prior.d3d11().is_some()
                {
                    defer(
                        &mut self.lead,
                        Deferred {
                            frame: prior,
                            stamp: previous,
                            next: stamp,
                        },
                        slots - movie.reverse.lead.len(),
                    );
                }
                self.last = Some(stamp);
                self.candidate = Some(frame);
                return Ok(false);
            }
            if stamp != self.anchor {
                return Err("Rewind anchor changed".into());
            }
            if let Some(s) = self.last
                && self.first == Some(s.us)
                && s.us > 0
                && s < self.keep_from
            {
                // The only preceding PTS could be split by a keyframe.
                movie.decoder.seek(s.us - 1)?;
                *self = Self::new(
                    self.anchor,
                    Stamp {
                        us: s.us,
                        repeat: 0,
                    },
                    self.slots,
                );
                return Ok(false);
            }
            self.at_anchor = true;
        }
        if movie.history.before() > 0 || !movie.reverse.lead.is_empty() {
            return Ok(false);
        }
        // For sparse VFR the last candidate can predate the transfer cutoff.
        self.stage(movie, display)?;
        if !movie.history.finish_stage() {
            return Err("No frame before rewind anchor".into());
        }
        movie.reverse.lead = std::mem::take(&mut self.lead);
        movie.reverse.validate_lead(
            movie.history.first().unwrap().stamp(),
            movie.decoder.rewind_slots(),
        );
        let number = movie
            .current()
            .and_then(|s| s.number)
            .or_else(|| movie.known_number(self.anchor));
        if let Some(n) = number {
            movie.seed_tail(n);
        } else {
            movie.next_number = None;
        }
        // The decoder has just read the (still displayed) tail. No seek is
        // needed if the user immediately steps forward or resumes playback.
        Ok(true)
    }
}

impl Movie {
    pub(super) fn rewind_slots(&self, display: &Presenter) -> usize {
        let sustained = self.reverse.input == Input::Continuous;
        let slots = if sustained {
            self.decoder.rewind_slots()
        } else {
            self.decoder.step_slots()
        };
        let capacity = self.history.capacity();
        if slots == 0 || !(2..=BORROW_WINDOW).contains(&capacity) {
            return 0;
        }
        let bytes = self.history.first().unwrap().image.bytes();
        let available = display.memory_budget().map_or(0, |m| {
            available_history(
                usize::MAX,
                self.history.extra_bytes(),
                m.budget_bytes,
                m.usage_bytes,
            )
        });
        if sustained {
            paced_limit(capacity, bytes, slots, available)
        } else {
            hold_limit(capacity, bytes, slots, available)
        }
    }

    pub fn set_history_budget(&mut self, bytes: usize) {
        let previous = self.history.capacity();
        let shortened = self.history.set_budget(bytes);
        if shortened || (self.history.capacity() != previous && self.reverse.scan.is_some()) {
            // The queued picture used to follow a different tail. Join the
            // new one on demand, without seeking during the budget update.
            self.pending = None;
            self.history.cancel_stage();
            self.reverse = Reverse {
                rejoin: true,
                ..Reverse::default()
            };
        } else if self.history.capacity() != previous {
            self.reverse.lead.clear();
        }
    }

    // The next scan can decode dependencies while the cursor frees room to
    // copy deferred pictures. Its anchor stays fixed across those transfers.
    fn rewind_anchor(&self) -> Option<(Stamp, Option<u64>)> {
        let first = self.history.first()?;
        let lead = &self.reverse.lead;
        let stamp = lead.front().map_or_else(|| first.stamp(), |s| s.stamp);
        let number = first.number.and_then(|n| n.checked_sub(lead.len() as u64));
        Some((stamp, number))
    }

    pub fn preroll_behind(&self) -> bool {
        let Some(scan) = &self.reverse.scan else {
            return false;
        };
        let (Some(first), Some(last)) = (scan.first, scan.last) else {
            return false;
        };
        !self.reverse.rejoin
            && !scan.at_anchor
            && scan.slots > 0
            && behind_quota(
                scan.horizon,
                self.history.before() + self.reverse.lead.len(),
                last.us.saturating_sub(first),
                scan.anchor.us.saturating_sub(first),
            )
    }

    // A long dependency scan can otherwise fill the driver's command queue
    // with dozens of 4K decodes, delaying unrelated flips and allocating
    // large temporary buffers. Spread the scan and the final texture copies
    // over the display time left in the current window. Never use a timing
    // estimate to select an actual frame.
    pub fn preroll_interval(&self, until_step: Duration, interval: Duration) -> Duration {
        let Some(scan) = &self.reverse.scan else {
            return Duration::ZERO;
        };
        let Some(last) = scan.last else {
            return Duration::ZERO;
        };
        if self.reverse.rejoin
            || scan.at_anchor
            || !self.decoder.hardware()
            || (!self.reverse.lead.is_empty() && self.history.can_stage())
        {
            return Duration::ZERO;
        }
        let count = self
            .known_number(scan.anchor)
            .zip(self.known_number(last))
            .and_then(|(end, at)| end.checked_sub(at))
            .unwrap_or_else(|| {
                let span = scan.anchor.us.saturating_sub(last.us);
                (span as f64 * self.decoder.fps() / 1e6).ceil() as u64
            });
        // Leave one interval of headroom for the window change.
        let ready = self.history.before() + self.reverse.lead.len();
        let budget = until_step + interval * ready.saturating_sub(1).min(LOOKAHEAD) as u32;
        // Leave one eighth for the draw and the decoder's reorder delay.
        scan_delay(budget - budget / 8, count, scan.stride)
    }

    // When a small hardware window has to decode a long prefix, racing
    // to make up time can put the next draw behind an entire decode batch.
    // Reserve a fraction of each interval proportional to the scan depth.
    // 150 us per source picture is the measured pacing allowance for UHD.
    // The clock bounds this delay separately from the actual flip interval.
    pub fn rewind_spacing(&self) -> Duration {
        let Some(scan) = self.reverse.scan.as_ref().filter(|s| s.slots > 0) else {
            return Duration::ZERO;
        };
        let Some(first) = scan.first else {
            return Duration::ZERO;
        };
        let span = scan.anchor.us.saturating_sub(first);
        let depth = (span as f64 * self.decoder.fps() / 1e6) as u32;
        Duration::from_micros(150) * depth
    }

    pub fn prepare_rewind(&mut self) {
        self.reverse.input = Input::Continuous;
    }

    // Preserve an incomplete scan for the next press, but stop scheduling
    // additional decodes as soon as the key or mouse button is released.
    pub fn suspend_rewind(&mut self) {
        self.reverse.input = Input::Idle;
    }

    pub fn preroll_pending(&self) -> bool {
        if self.reverse.rejoin {
            return self.reverse.scan.is_some();
        }
        if self.reverse.input == Input::Idle {
            return false;
        }
        if let Some(scan) = &self.reverse.scan {
            // These slices already belong to the current window. Wait for
            // a step to free a history slot before advancing the decoder.
            if !self.reverse.lead.is_empty()
                && !self.history.can_stage()
                && self.decoder.dependency_pool_full()
            {
                return false;
            }
            // A short decode can reach the next window while the previous
            // one still owns its borrowed slices. Wait until the cursor frees
            // them before decoding pictures that must survive the handoff.
            let cutoff = if self.reverse.lead.is_empty() {
                scan.keep_from
            } else {
                scan.borrow_from
            };
            return self.history.before() == 0
                || self.rewind_anchor().map(|(stamp, _)| stamp) != Some(scan.anchor)
                || (!scan.at_anchor
                    && (self.history.can_stage() || scan.last.is_none_or(|s| s < cutoff)));
        }
        // A single tap in normal playback should not start a long GOP scan.
        // In review mode prepare as soon as the first step frees space.
        (self.reverse.input != Input::Single || self.review_mode)
            && (!self.reverse.ready || !self.reverse.lead.is_empty())
            && self.history.before() <= LOOKAHEAD
            && self.history.capacity() >= 2
            && self.history.first().is_some_and(|s| s.number != Some(1))
    }

    /// Run only after the player found its command queue empty. A speculative
    /// failure cannot invalidate the displayed picture or spin the idle loop.
    pub fn preroll(&mut self, display: &mut Presenter) {
        if !self.preroll_pending() {
            return;
        }
        if self.reverse.rejoin {
            if self.rejoin_one().is_err() {
                self.reverse.scan = None;
            }
            return;
        }
        match self.scan_one(display) {
            Ok(true) => {
                self.reverse.ready = true;
                self.prerolls += 1;
            }
            Ok(false) => (),
            Err(_) => {
                self.history.cancel_stage();
                self.reverse = Reverse {
                    rejoin: true,
                    ..Reverse::default()
                };
            }
        }
    }

    // A large NV12 pool can cost a full 4K picture for every active slice.
    // Keep the wider allowance across an expensive boundary. Never retire
    // a slice that still belongs to the preceding scan.
    fn scan_slots(&self, anchor: Stamp, number: Option<u64>, slots: usize) -> usize {
        let capacity = self.history.capacity();
        if capacity < 10 || slots <= 8 {
            return slots;
        }
        let small = self.decoder.step_slots();
        if small == 0 || self.reverse.lead.len() > small {
            return slots;
        }
        let start = self.keep_from(anchor, number, 2 * (capacity + slots));
        if short_scan(
            anchor.us,
            start.us.saturating_sub(1),
            self.decoder.fps(),
            |us| self.decoder.keyframe_hint(us),
        ) {
            small
        } else {
            slots
        }
    }

    fn scan_one(&mut self, display: &mut Presenter) -> Result<bool, String> {
        // The decoder will seek below. Only now may we retire the far
        // end of the cached future to make room for the preceding picture.
        if self.history.can_stage()
            && let Some(Deferred { frame, stamp, next }) = self.reverse.lead.pop_back()
        {
            let first = self.history.first().ok_or("No reverse history")?;
            let number = first.number.and_then(|n| n.checked_sub(1));
            if first.stamp() != next
                || number == Some(0)
                || number
                    .and_then(|n| self.known_stamp(n))
                    .is_some_and(|verified| verified != stamp)
            {
                return Err("Rewind history is no longer adjacent".into());
            }
            let expected = first.image.bytes();
            self.history.reserve_stage();
            let sample = Movie::upload(frame, number, stamp.repeat, display)?;
            let bytes = sample.image.bytes();
            if bytes != expected {
                return Err("Rewind layout changed".into());
            }
            self.history.extend_front(sample, bytes);
            if self.reverse.scan.is_some() {
                return Ok(false);
            }
        }
        let mut scan = if let Some(scan) = self.reverse.scan.take() {
            let (anchor, _) = self.rewind_anchor().ok_or("No reverse history")?;
            if scan.anchor != anchor || self.history.capacity() == 0 {
                return Err("History changed during rewind".into());
            }
            scan
        } else {
            let slots = self.rewind_slots(display);
            let accelerate = self.reverse.input == Input::Continuous && slots > 0;
            while self.reverse.lead.len() > slots {
                self.reverse.lead.pop_front();
            }
            let (anchor, number) = self.rewind_anchor().ok_or("No reverse history")?;
            let capacity = self.history.capacity();
            let slots = if accelerate {
                self.scan_slots(anchor, number, slots)
            } else {
                slots
            };
            let keep_from = self.keep_from(anchor, number, capacity);
            self.pending = None;
            let start = if accelerate {
                self.keep_from(anchor, number, capacity + slots)
            } else {
                keep_from
            };
            self.decoder.seek(start.us.saturating_sub(1))?;
            let mut scan = Scan::new(anchor, keep_from, slots);
            scan.borrow_from = start;
            if accelerate {
                if self.known_number(anchor).is_some() {
                    // Check every retained PTS and occurrence against the prefix.
                    if let Some(first) = self.known_number(start)
                        && let Some(cutoff) = self.known_time(first.saturating_sub(4))
                        && cutoff > 0
                    {
                        scan.discard_before = cutoff;
                        scan.expected = Some(first);
                    }
                } else {
                    // Without an index, require a continuous guard interval
                    // and abandon speculative work on VFR or duplicate PTS.
                    let guard = (5e6 / self.decoder.fps()).ceil() as i64;
                    scan.discard_before = start.us.saturating_sub(guard).max(0);
                }
            }
            scan
        };
        let done = scan.advance(self, display)?;
        if !done {
            self.reverse.scan = Some(scan);
        }
        Ok(done)
    }

    pub(super) fn stop_reversing(&mut self) {
        self.reverse.lead.clear();
        self.reverse.input = Input::Idle;
        self.reverse.ready = false;
        if let Some(scan) = self.reverse.scan.as_mut() {
            self.history.cancel_stage();
            scan.candidate = None;
            scan.lead.clear();
            if std::mem::take(&mut scan.at_anchor) {
                scan.last = Some(scan.anchor);
            }
            self.reverse.rejoin = true;
        }
    }

    /// Changing direction mid-scan can still consume the cached future while
    /// the decoder catches up. Compare both PTS and occurrence at the tail.
    fn rejoin_one(&mut self) -> Result<(), String> {
        let tail = self.history.last().ok_or("No forward history")?.stamp();
        if self.reverse.scan.is_none() {
            // Interrupted by a budget change or a failed speculative scan.
            self.decoder.seek(tail.us.saturating_sub(1))?;
            self.reverse.scan = Some(Scan::new(tail, tail, 0));
        }
        let scan = self.reverse.scan.as_mut().unwrap();
        let frame = self
            .decoder
            .next_frame()?
            .ok_or("End of video before current frame")?;
        let stamp = Stamp::next(scan.last, frame.pts_us);
        if stamp > tail {
            return Err("Could not return to the current frame".into());
        }
        if stamp == tail {
            self.next_number = self
                .history
                .last()
                .and_then(|s| s.number)
                .and_then(|n| n.checked_add(1));
            self.reverse = Reverse::default();
        } else {
            scan.last = Some(stamp);
        }
        Ok(())
    }

    pub(super) fn align_decoder(&mut self) -> Result<(), String> {
        while self.reverse.rejoin {
            self.rejoin_one()?;
        }
        Ok(())
    }

    pub(super) fn step_back(
        &mut self,
        count: usize,
        display: &mut Presenter,
    ) -> Result<(), String> {
        if count > 1
            && count > self.history.before() + self.reverse.lead.len()
            && let Some(n) = self.current().and_then(|s| s.number)
        {
            let dest = n.saturating_sub(count as u64).max(1);
            if let Some(stamp) = self.known_stamp(dest) {
                return self.refill(stamp, false, Some(dest), display);
            }
        }
        self.reverse.input = match self.reverse.input {
            Input::Idle => Input::Single,
            Input::Single => Input::Continuous,
            active => active,
        };
        for _ in 0..count {
            if self.history.advance(true) {
                self.cache_hits += 1;
                if std::mem::take(&mut self.reverse.ready) {
                    self.preroll_hits += 1;
                }
                continue;
            }
            let Some(current) = self.current() else { break };
            if current.number == Some(1) {
                break;
            }
            let (stamp, number) = (current.stamp(), current.number);
            // A burst of single-step commands can leave no idle time.
            // Finish the existing scan or start the same window on demand.
            if !self.reverse.rejoin
                && (self.reverse.scan.is_some()
                    || !self.reverse.lead.is_empty()
                    || (count == 1
                        && self.reverse.input == Input::Continuous
                        && self.rewind_slots(display) > 0))
            {
                while let Ok(done) = self.scan_one(display) {
                    if done || self.history.before() > 0 {
                        break;
                    }
                }
                if self.history.advance(true) {
                    self.refills += 1;
                    continue;
                }
            }
            let input = self.reverse.input;
            self.refill(stamp, true, number, display)?;
            self.reverse.input = input;
        }
        Ok(())
    }
}

#[test]
fn an_unindexed_dependency_scan_rejects_gaps_and_repeated_timestamps() {
    let pts = |us| Stamp { us, repeat: 0 };
    let valid = |prev, current| consecutive_after_cutoff(prev, current, 100_000, 33_333);
    assert!(valid(None, pts(50_000)));
    assert!(valid(Some(pts(40_000)), pts(133_333)));
    assert!(valid(Some(pts(133_333)), pts(166_667)));
    assert!(!valid(Some(pts(133_333)), pts(200_000)));
    assert!(consecutive_after_cutoff(
        Some(pts(133_333)),
        pts(200_000),
        100_000,
        66_667
    ));
    assert!(!consecutive_after_cutoff(
        Some(pts(133_333)),
        pts(200_000),
        100_000,
        66_665
    ));
    assert!(!consecutive_after_cutoff(
        Some(pts(133_333)),
        pts(133_333),
        100_000,
        1
    ));
    assert!(!valid(Some(pts(133_333)), pts(130_000)));
    assert!(!valid(Some(pts(99_999)), pts(166_667)));
    assert!(!valid(
        Some(pts(133_333)),
        Stamp {
            us: 133_333,
            repeat: 1
        }
    ));
}

#[test]
fn short_scans_require_a_bounded_prefix_and_a_short_preceding_gop() {
    let frame = 40_000;
    let fits = |anchor: i64, keys: &[i64]| {
        short_scan(anchor * frame, (anchor - 48) * frame - 1, 25.0, |at| {
            keys.iter().rev().map(|t| t * frame).find(|&us| us <= at)
        })
    };
    assert!(fits(180, &[0]));
    assert!(!fits(181, &[0]));
    assert!(fits(284, &[0, 120, 240]));
    assert!(fits(350, &[0, 120, 240]));
    assert!(!fits(350, &[0, 180]));
    assert!(!fits(350, &[0, 240]));
    assert!(!fits(350, &[240]));
    assert!(!fits(350, &[]));
}

#[test]
fn a_long_scan_shares_work_across_the_remaining_flips() {
    // Ten turns, 200 source intervals. Before the third flip, 60 should
    // have been covered, regardless of how many B frames were discarded.
    assert!(behind_quota(9, 7, 59, 200));
    assert!(!behind_quota(9, 7, 60, 200));
    assert!(behind_quota(9, 0, 199, 200));
    assert!(!behind_quota(9, 0, 200, 200));
    assert!(!behind_quota(9, 12, 0, 200));
    assert!(!behind_quota(2, 2, 0, 200));
    assert!(!behind_quota(9, 0, 0, 0));
    assert!(!behind_quota(24, 0, i64::MAX, i64::MAX));
}

#[test]
fn skipped_dependencies_do_not_compress_the_preroll_schedule() {
    let ms = Duration::from_millis;
    // With 180 nominal frames left and 360 ms available, one frame costs
    // 2 ms. A decode that advances by three frames consumes three shares.
    assert_eq!(scan_delay(ms(360), 180, 1), ms(2));
    assert_eq!(scan_delay(ms(360), 180, 3), ms(6));
    assert_eq!(scan_delay(ms(360), 180, u32::MAX), ms(8));
    assert_eq!(scan_delay(ms(4), 0, 1), ms(4));
    assert_eq!(scan_delay(Duration::ZERO, 180, 2), Duration::ZERO);
}

#[test]
fn borrowed_slices_respect_decoder_limits_and_reserved_memory() {
    const MIB: usize = 1024 * 1024;
    let frame = 12 * MIB;
    assert_eq!(hold_limit(10, frame, 0, usize::MAX), 0);
    assert_eq!(hold_limit(0, frame, 6, usize::MAX), 0);
    assert_eq!(hold_limit(14, frame, 6, usize::MAX), 0);
    assert_eq!(hold_limit(10, frame, 6, 0), 1);
    assert_eq!(hold_limit(10, frame, 6, 131 * MIB), 1);
    assert_eq!(hold_limit(10, frame, 6, 144 * MIB), 3);
    assert_eq!(hold_limit(10, frame, 6, usize::MAX), 6);
    assert_eq!(hold_limit(4, frame, 6, usize::MAX), 3);
    assert_eq!(hold_limit(10, frame, 2, usize::MAX), 2);
    assert_eq!(hold_limit(10, 32 * MIB, 6, usize::MAX), 3);
}

#[test]
fn held_rewind_only_borrows_spare_slices_with_headroom() {
    const MIB: usize = 1024 * 1024;
    let frame = 12 * MIB;
    assert_eq!(paced_limit(10, frame, 12, usize::MAX), 12);
    assert_eq!(paced_limit(10, frame, 1, usize::MAX), 1);
    assert_eq!(paced_limit(5, 2 * frame, 12, usize::MAX), 12);
    assert_eq!(paced_limit(5, 2 * frame, 14, usize::MAX), 13);
    assert_eq!(paced_limit(5, 2 * frame, 13, 432 * MIB - 1), 12);
    assert_eq!(paced_limit(5, 2 * frame, 13, 432 * MIB), 13);
    assert_eq!(paced_limit(5, 2 * frame, 12, 264 * MIB), 6);
    // A 10-picture NV12 history can cover one 24-picture interval on
    // low-delay H.264. Extra history, pressure and smaller decoder pools
    // must each reduce the number of borrowed slices.
    assert_eq!(paced_limit(10, frame, 16, usize::MAX), 14);
    assert_eq!(paced_limit(10, frame, 14, 288 * MIB), 14);
    assert_eq!(paced_limit(10, frame, 14, 288 * MIB - 1), 13);
    assert_eq!(paced_limit(10, frame, 13, usize::MAX), 13);
    assert_eq!(paced_limit(11, frame, 14, usize::MAX), 13);
    assert_eq!(paced_limit(12, frame, 14, usize::MAX), 12);
    for capacity in 2..(128 * MIB / frame) {
        // A smaller user-selected window must also limit retained slices.
        assert!(paced_limit(capacity, frame, 12, usize::MAX) <= capacity);
    }
    assert_eq!(paced_limit(5, frame, 12, usize::MAX), 5);
    assert_eq!(paced_limit(10, frame, 3, usize::MAX), 3);
    assert_eq!(paced_limit(10, frame, 12, 144 * MIB), 2);
    assert_eq!(paced_limit(10, frame, 12, 120 * MIB), 0);
    assert_eq!(paced_limit(4, frame, 12, usize::MAX), 3);
    assert_eq!(paced_limit(13, frame, 12, usize::MAX), 0);
    assert_eq!(paced_limit(10, 0, 12, usize::MAX), 0);
    assert_eq!(paced_limit(10, frame, 0, usize::MAX), 0);
}
