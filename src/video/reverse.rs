//! Cooperative reverse playback. One decoder, one existing texture budget,
//! and at most one new decoded picture per idle turn of the playback thread.

use super::{Frame, Movie, Presenter, Stamp};
use crate::history::available_history;
use std::collections::VecDeque;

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

#[derive(Default)]
pub(super) struct Reverse {
    steps: usize,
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

struct Scan {
    anchor: Stamp,
    keep_from: i64,
    slots: usize,
    last: Option<Stamp>,
    first: Option<i64>,
    candidate: Option<Frame>,
    at_anchor: bool,
    lead: VecDeque<Deferred>,
}

impl Scan {
    fn new(anchor: Stamp, keep_from: i64, slots: usize) -> Self {
        Self {
            anchor,
            keep_from,
            slots,
            last: None,
            first: None,
            candidate: None,
            at_anchor: false,
            lead: VecDeque::new(),
        }
    }

    fn stage(&mut self, movie: &mut Movie, display: &mut Presenter) -> Result<(), String> {
        if let (Some(frame), Some(stamp)) = (self.candidate.take(), self.last) {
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
            if self.last.is_some_and(|s| s.us >= self.keep_from) {
                self.stage(movie, display)?;
            }
            let frame = movie
                .decoder
                .next_frame()?
                .ok_or("End of video before rewind anchor")?;
            let slots = self.slots.min(movie.decoder.rewind_slots());
            if movie.reverse.lead.len() + self.lead.len() > slots {
                return Err("Decoder output pool changed during rewind".into());
            }
            let stamp = Stamp::next(self.last, frame.pts_us);
            self.first.get_or_insert(stamp.us);
            if stamp < self.anchor {
                // The first PTS after a seek can be a partial group. Its
                // occurrence within the group is not yet reliable.
                if slots > movie.reverse.lead.len()
                    && let (Some(prior), Some(previous)) = (self.candidate.take(), self.last)
                    && (self.first != Some(previous.us) || previous.us <= 0)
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
                && s.us < self.keep_from
            {
                // The only preceding PTS could be split by a keyframe.
                movie.decoder.seek(s.us - 1)?;
                *self = Self::new(self.anchor, s.us, self.slots);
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
        let slots = self.decoder.rewind_slots();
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
        hold_limit(capacity, bytes, slots, available)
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

    pub fn preroll_pending(&self) -> bool {
        if self.reverse.rejoin {
            return self.reverse.scan.is_some();
        }
        if let Some(scan) = &self.reverse.scan {
            return self.history.before() == 0
                || self.rewind_anchor().map(|(stamp, _)| stamp) != Some(scan.anchor)
                || (!scan.at_anchor
                    && (self.history.can_stage()
                        || scan.last.is_none_or(|s| s.us < scan.keep_from)));
        }
        // A single tap in normal playback should not start a long GOP scan.
        // In review mode prepare as soon as the first step frees space.
        self.reverse.steps >= if self.review_mode { 1 } else { 2 }
            && !self.reverse.ready
            && (self.reverse.lead.is_empty() || self.history.can_stage())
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
            let sample = Movie::upload(frame, number, stamp.repeat, display)?;
            let bytes = sample.image.bytes();
            if bytes != first.image.bytes() {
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
            while self.reverse.lead.len() > slots {
                self.reverse.lead.pop_front();
            }
            let (anchor, number) = self.rewind_anchor().ok_or("No reverse history")?;
            let capacity = self.history.capacity();
            let keep_from = self.keep_from(anchor, number, capacity);
            self.pending = None;
            self.decoder.seek(keep_from.saturating_sub(1))?;
            Scan::new(anchor, keep_from, slots)
        };
        let done = scan.advance(self, display)?;
        if !done {
            self.reverse.scan = Some(scan);
        }
        Ok(done)
    }

    pub(super) fn stop_reversing(&mut self) {
        self.reverse.lead.clear();
        self.reverse.steps = 0;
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
            self.reverse.scan = Some(Scan::new(tail, tail.us, 0));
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
        self.reverse.steps = self.reverse.steps.saturating_add(1);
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
            // A rapid burst can outrun idle preparation. Finish the same
            // decode, rather than seeking back to the keyframe a second time.
            if (self.reverse.scan.is_some() || !self.reverse.lead.is_empty())
                && !self.reverse.rejoin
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
            let steps = self.reverse.steps;
            self.refill(stamp, true, number, display)?;
            self.reverse.steps = steps;
        }
        Ok(())
    }
}

#[cfg(test)]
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
