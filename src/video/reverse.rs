//! Cooperative reverse playback. One decoder, one existing texture budget,
//! and at most one new decoded picture per idle turn of the playback thread.

use super::{Frame, Movie, Presenter, Refill, Stamp};
use crate::history::available_history;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

// A larger user-selected history can cover the first GOP scan on slower GPUs.
// Avoid borrowing additional decoder slices when that window is already large.
pub(super) const LOOKAHEAD: usize = 24;
const SCAN_HORIZON: usize = 28;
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
// dependency scan with up to 18 already allocated decoder slices. Reserve
// the history first and account for drivers charging LOCAL per active slice.
fn paced_limit(capacity: usize, bytes: usize, slots: usize, available: usize) -> usize {
    if !(5..=BORROW_WINDOW).contains(&capacity) || bytes == 0 || slots <= 1 {
        return hold_limit(capacity, bytes, slots, available);
    }
    const MIB: usize = 1024 * 1024;
    let full = capacity >= 128 * MIB / bytes;
    let max_slots = if full {
        // Cap the combined window at the horizon used by the scan clock.
        if bytes > 16 * MIB {
            15.min(LOOKAHEAD - capacity)
        } else {
            18.min(SCAN_HORIZON - capacity)
        }
    } else {
        capacity.min(7)
    };
    let spare = available
        .saturating_sub(capacity.saturating_mul(bytes))
        .min(if full { 15 * 24 * MIB } else { 144 * MIB });
    let per_slice = bytes.div_ceil(MIB).saturating_mul(MIB);
    slots.min(max_slots).min(spare / per_slice)
}

// Normal playback already has a copy of the current and previous
// pictures. Drop that overlap at handoff. Keep the usual limit of eleven
// outputs unless a very long prefix calls for up to two windows.
// A smaller user budget never enables the extended playback window.
fn played_limit(
    capacity: usize,
    bytes: usize,
    slots: usize,
    available: usize,
    deep: bool,
) -> usize {
    if !(5..=BORROW_WINDOW).contains(&capacity) || bytes == 0 {
        return 0;
    }
    let normal = slots.saturating_sub(2).min(11).min(capacity + 1);
    let wanted = if deep && capacity >= 128 * 1024 * 1024 / bytes {
        slots.min(2 * (capacity + 1)).min(LOOKAHEAD + 2 - capacity)
    } else {
        normal
    };
    wanted.min((available / bytes).saturating_sub(capacity))
}

// Use the small window when two successive scans can fit comfortably.
// A preceding GOP of 120 pictures leaves room for both windows (up to
// 48 pictures) and reordering in the measured 180-picture allowance.
// Estimates only affect residency, never the requested frame or its order.
fn short_scan(
    anchor: i64,
    from: i64,
    fps: f64,
    playback_end: Option<i64>,
    keyframe: impl Fn(i64) -> Option<i64>,
) -> bool {
    const PREFIX: f64 = 180.0;
    let Some(first) = keyframe(from) else {
        return false;
    };
    let depth = |end: i64, start| (end.saturating_sub(start) as f64 * fps / 1e6).round();
    if depth(anchor, first) > PREFIX
        || (first != 0 && keyframe(first - 1).is_none_or(|prev| depth(first, prev) > 120.0))
    {
        return false;
    }
    // During playback, use the container index to recognize a long GOP
    // early. Shrinking the display window only at its tail can leave the
    // retired textures resident while the first reverse scan refills it.
    if let Some(end) = playback_end {
        let probe = first.saturating_add(((PREFIX + 1.0) * 1e6 / fps).ceil() as i64);
        if probe < end && keyframe(probe) == Some(first) {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Input {
    #[default]
    Idle,
    Single,
    Continuous,
    // A paused time jump just past a keyframe has little or no history.
    // Allow one prefix scan after the user stops scrubbing.
    Priming(Instant),
}

impl Input {
    fn use_rewind_window(self) -> bool {
        matches!(self, Self::Priming(_) | Self::Continuous)
    }
}

#[derive(Default)]
pub(super) struct Reverse {
    // A suffix of normal playback, including the displayed frame. Only
    // the tail not already present in History becomes a lead on reversal.
    pub(super) played: VecDeque<(Stamp, Frame)>,
    input: Input,
    scan: Option<Scan>,
    ready: bool,
    rejoin: bool,
    retired_tail: bool,
    exact_key: Option<Stamp>,
    lead: VecDeque<Deferred>,
}

impl Reverse {
    pub(super) fn holds_played(&self) -> bool {
        self.played.len() >= 5
    }

    // Never bridge a gap caused by trimming, a seek or a layout change.
    fn handoff(&mut self, first: Stamp, overlap: usize) {
        let n = self.played.len().saturating_sub(overlap + 1);
        if n > 0 && self.played[n].0 == first && self.lead.is_empty() && self.scan.is_none() {
            self.played.truncate(n);
            let mut next = first;
            while let Some((stamp, frame)) = self.played.pop_back() {
                self.lead.push_front(Deferred { frame, stamp, next });
                next = stamp;
            }
        }
        self.played.clear();
    }

    #[cfg(all(test, windows))]
    pub(super) fn pruned_lead(&self) -> bool {
        self.lead.iter().any(|item| item.frame.pruned_prefix())
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn scan_start(&self) -> Option<i64> {
        self.scan.as_ref()?.first
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn pruned_scan(&self) -> bool {
        self.scan
            .as_ref()
            .is_some_and(|scan| scan.pruned_until.is_some())
    }

    #[cfg(test)]
    pub(super) fn retained(&self) -> usize {
        self.played.len() + self.lead.len() + self.scan.as_ref().map_or(0, |scan| scan.lead.len())
    }

    pub(super) fn defer(&mut self, prior: (Frame, Option<u64>, usize), next: Stamp, slots: usize) {
        let (frame, _, repeat) = prior;
        if slots == 0 || !frame.has_surface() {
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

// A 30 fps Matroska track can carry a 33 ms duration on every packet,
// while consecutive timestamps alternate between 33 and 34 ms intervals.
// Require an exact match on both rounded ticks, never a wider tolerance.
fn verified_interval(
    decoder: &vcat_decode::Decoder,
    last: Option<Stamp>,
    stamp: Stamp,
    cutoff: i64,
    duration: i64,
) -> bool {
    if consecutive_after_cutoff(last, stamp, cutoff, duration) {
        return true;
    }
    let Some(prev) = last.filter(|_| stamp.repeat == 0) else {
        return false;
    };
    decoder
        .previous_tick(stamp.us, duration)
        .is_some_and(|tick| prev.us == tick || (prev.us < tick && tick < cutoff))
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
    if !(1..=SCAN_HORIZON).contains(&horizon) || ready > horizon || total <= 0 {
        return false;
    }
    // Leave half a turn for the last dependency and texture copies.
    // With only one or two cached pictures, use equal shares instead.
    let half_turns = 2 * horizon + if horizon < 3 { 2 } else { 1 };
    let due = (2 * (horizon + 1 - ready)).min(half_turns);
    i128::from(advanced) * (half_turns as i128) < i128::from(total) * due as i128
}

// Near the start of a GOP the next seek would otherwise back up into
// the preceding GOP with a few surplus pictures. Cover that short part
// in one or two smaller windows and leave a full window to hide the long
// seek. Keep one picture after the keyframe for a possibly split PTS
// group. This is a retention hint, never a seek or frame selection.
fn aligned_window(depth: usize, capacity: usize, slots: usize) -> usize {
    let width = capacity + slots;
    if slots < 8 {
        return width;
    }
    let minimum = capacity.max(width / 2);
    let left = depth.saturating_sub(width + 1);
    let take = if left > width { left - minimum } else { left };
    if take < minimum {
        width
    } else {
        take.min(width)
    }
}

struct Scan {
    horizon: usize,
    pace_from: Option<i64>,
    pruned_until: Option<i64>,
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
            pace_from: None,
            pruned_until: None,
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

    fn depth(&self, fps: f64) -> u32 {
        self.first.map_or(0, |first| {
            let span = self.anchor.us.saturating_sub(first);
            (span as f64 * fps / 1e6).round() as u32
        })
    }

    // A small surface pool already limits outstanding work. With a
    // wider pool, keep the GPU queue bounded on a deep scan or while
    // catching up, even when the next seek is closer to a keyframe.
    fn limit_decode_queue(&self, fps: f64, lagging: bool) -> bool {
        self.slots > 8 && !self.at_anchor && (lagging || self.depth(fps) > 125)
    }

    // Measure only the work and display time left after the key delay
    // or after waiting for the previous window to release its slices.
    fn rebase(&mut self, ready: usize) {
        if let Some(last) = self.last {
            self.pace_from = Some(last.us);
            self.horizon = ready.saturating_sub(1);
        }
    }

    fn needs_headroom(&self, elapsed: Duration, runway: Duration) -> bool {
        let (Some(first), Some(last)) = (self.first, self.last) else {
            return false;
        };
        let done = last.us.saturating_sub(first);
        let left = self.anchor.us.saturating_sub(last.us);
        // Reserve a fifth of the remaining display time for rendering.
        left > 0 && elapsed.as_secs_f64() * left as f64 > 0.8 * runway.as_secs_f64() * done as f64
    }

    fn behind(&self, ready: usize) -> bool {
        if self.horizon < 3 && self.pace_from.is_none() {
            return false;
        }
        let (Some(from), Some(last)) = (self.pace_from.or(self.first), self.last) else {
            return false;
        };
        // Non-reference B pictures can be skipped only in the prefix.
        // Give a full-rate interval in the retained tail twice the weight.
        let remaining = |at: i64| {
            let tail = self
                .pruned_until
                .map_or(0, |cutoff| self.anchor.us.saturating_sub(at.max(cutoff)));
            self.anchor.us.saturating_sub(at).saturating_add(tail)
        };
        let total = remaining(from);
        behind_quota(
            self.horizon,
            ready,
            total.saturating_sub(remaining(last.us)),
            total,
        )
    }

    fn stage(&mut self, movie: &mut Movie, display: &mut Presenter) -> Result<(), String> {
        if let (Some(frame), Some(stamp)) = (self.candidate.take(), self.last) {
            movie.history.reserve_stage();
            let sample = Movie::upload(&frame, None, stamp.repeat, display)?;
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
            if self.candidate.is_some() && self.lead.len() + movie.reverse.lead.len() >= self.slots
            {
                self.lead.pop_front();
            }
            let frame = movie
                .decoder
                .next_dependency_recycling(self.discard_before, &mut self.lead, |item| {
                    &mut item.frame
                })?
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
            if frame.pruned_prefix() && self.discard_before > 0 {
                self.pruned_until = Some(self.discard_before);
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
                && !verified_interval(
                    &movie.decoder,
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
                    && (self.discard_before == 0 || previous.us >= self.discard_before)
                    && ((!frame.pruned_prefix() && self.expected.is_none())
                        || previous >= self.borrow_from)
                    && prior.has_surface()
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
        // Aim for a full final scan even if some earlier slices were
        // reclaimed. Only drop pictures at the far end so the stamp
        // checked at the handoff is unchanged.
        let capacity = movie.history.capacity();
        if self.slots > 0
            && self.first.is_some_and(|us| us > 0)
            && movie.history.before() == capacity
            && !self.lead.is_empty()
        {
            let depth = self.depth(movie.decoder.fps()) as usize;
            let keep = aligned_window(depth, capacity, self.slots);
            let retained = capacity + self.lead.len();
            self.lead.drain(..retained.saturating_sub(keep));
        }
        movie.reverse.lead = std::mem::take(&mut self.lead);
        movie.reverse.validate_lead(
            movie.history.first().unwrap().stamp(),
            movie.decoder.rewind_slots(),
        );
        let number = movie
            .current()
            .and_then(|s| s.number)
            .or_else(|| movie.known_number(self.anchor))
            .or_else(|| {
                // Without an index the tail may be unknown, but a scan
                // back to the origin can identify the entire contiguous
                // window, including slices still waiting for upload.
                let (first, _) = movie.rewind_anchor()?;
                (first.us == 0 && movie.known_stamp(1) == Some(first))
                    .then(|| 1 + movie.runway() as u64)
            });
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
    // Beyond this many dependencies, a short playback history can be
    // consumed before even the first reverse window finishes decoding.
    pub(crate) const LONG_PREFIX: u32 = 240;

    // A near-keyframe scan fits in the initial repeat delay. Farther in
    // the GOP, keep recent outputs in their original decoder array and
    // reduce the number of separate textures used for display.
    pub(super) fn remember_played(&mut self, frame: Frame, display: &Presenter) {
        let current = self.current().unwrap();
        let stamp = current.stamp();
        let capacity = self.history.capacity();
        let decoder = &self.decoder;
        let slots = decoder.playback_slots();
        if self.companion.is_some()
            || !(5..=BORROW_WINDOW).contains(&capacity)
            || slots < 6
            || !current.image.recyclable()
            || !self.reverse.lead.is_empty()
            || self.reverse.scan.is_some()
            || short_scan(
                stamp.us,
                stamp.us,
                decoder.fps(),
                decoder.duration_us(),
                |us| decoder.keyframe_hint(us),
            )
        {
            self.reverse.played.clear();
            return;
        }
        // Probe one window behind the playhead so the expensive tail
        // survives until the next GOP has enough pictures of its own.
        let prior = self.keep_from(stamp, current.number, LOOKAHEAD);
        let deep = self.prefix_exceeds(prior.us, Self::LONG_PREFIX);
        let slots = played_limit(
            capacity,
            current.image.bytes(),
            slots,
            self.history_headroom(display),
            deep,
        );
        if slots < 6 || (self.review_mode && slots <= capacity + 1) {
            self.reverse.played.clear();
            return;
        }
        let recent = &mut self.reverse.played;
        if recent.back().is_some_and(|(last, _prior)| {
            // D3D11VA outputs may only be borrowed within the same texture
            // array. VideoToolbox reports no spare decoder slots.
            #[cfg(windows)]
            if _prior.d3d11().map(|p| p.0) != frame.d3d11().map(|p| p.0) {
                return true;
            }
            Stamp::next(Some(*last), stamp.us) != stamp
        }) {
            recent.clear();
        }
        recent.push_back((stamp, frame));
        while recent.len() > slots {
            recent.pop_front();
        }
    }

    // Compare every picture after the cutoff with the presentation index
    // when available. Without it, require contiguous, unambiguous PTS.
    pub(super) fn guarded_dependency(
        &mut self,
        previous: Option<Stamp>,
        cutoff: i64,
        duration: i64,
        expected: &mut Option<impl Iterator<Item = i64>>,
    ) -> Option<Frame> {
        // These earlier outputs are disposable until the jump succeeds.
        let frame = self
            .decoder
            .next_dependency_recycling(cutoff, &mut self.reverse.lead, |s| &mut s.frame)
            .ok()??;
        if cutoff == 0 {
            return Some(frame);
        }
        if let Some(times) = expected {
            return (frame.pts_us < cutoff || times.next() == Some(frame.pts_us)).then_some(frame);
        }
        let stamp = Stamp::next(previous, frame.pts_us);
        (!frame.pruned_prefix()
            || verified_interval(&self.decoder, previous, stamp, cutoff, duration))
        .then_some(frame)
    }

    fn prefix_exceeds(&self, target: i64, count: u32) -> bool {
        self.decoder
            .keyframe_hint(target.saturating_sub(1))
            .is_some_and(|key| {
                let span = target.saturating_sub(key);
                (span as f64 * self.decoder.fps() / 1e6).round() > f64::from(count)
            })
    }

    pub fn long_prunable_seek(&self, target: i64) -> bool {
        self.history.capacity() <= BORROW_WINDOW
            && self.decoder.can_prune()
            && self.prefix_exceeds(target, Self::LONG_PREFIX)
    }

    fn history_headroom(&self, display: &Presenter) -> usize {
        display.memory_budget().map_or(0, |m| {
            available_history(
                usize::MAX,
                self.history.extra_bytes(),
                m.budget_bytes,
                m.usage_bytes,
            )
        })
    }

    pub(super) fn near_long_gop(&self, target: i64) -> bool {
        self.near_prefix_above(target, Self::LONG_PREFIX)
    }

    fn near_prefix_above(&self, target: i64, threshold: u32) -> bool {
        if self.prefix_exceeds(target, threshold) {
            return true;
        }
        // After the jump, a full history can still be followed by a scan
        // into the preceding GOP. Include both when checking the boundary.
        let capacity = self.history.capacity().min(BORROW_WINDOW);
        let horizon = (capacity + self.decoder.rewind_slots()).min(SCAN_HORIZON);
        let recent = self.keep_from(
            Stamp {
                us: target,
                repeat: 0,
            },
            None,
            capacity + horizon,
        );
        self.prefix_exceeds(recent.us, threshold)
    }

    // A deep jump has already decoded the neighbours that would otherwise
    // require another full prefix scan after just a few reverse steps.
    // Only a restartable jump can retain more than the step limit.
    // Report eligibility separately: a short numbered seek can borrow
    // a few outputs without starting any work on the previous GOP.
    pub(super) fn jump_window(
        &self,
        display: &Presenter,
        target: i64,
        numbered: bool,
    ) -> (usize, bool) {
        let slots = self.decoder.step_slots();
        // Reordering limits this jump to one or two slices on some
        // codecs. Eligibility depends on the pool, retention on step_slots.
        if self.decoder.rewind_slots() >= 4
            && (5..=BORROW_WINDOW).contains(&self.history.capacity())
            && self.companion.is_none()
            && self.near_long_gop(target)
        {
            // For very deep jumps, prepare the full first window while
            // the decoder is already passing through its pictures.
            let limit = if self.near_prefix_above(target, 300) {
                self.decoder.rewind_slots()
            } else {
                slots
            };
            (self.limit_slots(display, limit, true), true)
        } else if numbered {
            (self.limit_slots(display, slots, false), false)
        } else {
            (0, false)
        }
    }

    // The previous GOP may still dominate the first rewind after
    // landing a few pictures past a new keyframe.
    pub(super) fn prime_boundary(&mut self, display: &Presenter, exact_key: Option<Stamp>) {
        let Some((anchor, number)) = self.rewind_anchor() else {
            return;
        };
        if anchor.us <= 0
            // Include a verified keyframe at the very start of history.
            || self.prefix_exceeds(anchor.us.saturating_add(1), 120)
            || (!self.reverse.lead.is_empty() && self.history.can_stage())
        {
            return;
        }
        let slots = self.limit_slots(display, self.decoder.rewind_slots(), true);
        let from = self.keep_from(anchor, number, self.history.capacity() + slots);
        if slots > 0 && self.prefix_exceeds(from.us, Self::LONG_PREFIX) {
            self.reverse.exact_key = exact_key;
            self.reverse.input = Input::Priming(Instant::now() + Duration::from_millis(110));
        }
    }

    pub(super) fn rewind_slots(&self, display: &Presenter) -> usize {
        if self.reverse.input.use_rewind_window() {
            self.limit_slots(display, self.decoder.rewind_slots(), true)
        } else {
            self.limit_slots(display, self.decoder.step_slots(), false)
        }
    }

    fn limit_slots(&self, display: &Presenter, slots: usize, wide: bool) -> usize {
        let capacity = self.history.capacity();
        if slots == 0 || !(2..=BORROW_WINDOW).contains(&capacity) {
            return 0;
        }
        let bytes = self.history.first().unwrap().image.bytes();
        let available = self.history_headroom(display);
        if wide {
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
            if matches!(self.reverse.input, Input::Priming(_)) {
                self.reverse.input = Input::Idle;
            }
            self.reverse.played.clear();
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

    fn runway(&self) -> usize {
        self.history.before() + self.reverse.lead.len()
    }

    pub fn pace_remaining_scan(&mut self) {
        let ready = self.runway();
        if let Some(scan) = &mut self.reverse.scan {
            scan.rebase(ready);
        }
    }

    pub fn needs_rewind_headroom(&self, elapsed: Duration, interval: Duration) -> bool {
        self.rewind_depth() > 150
            && self.reverse.scan.as_ref().is_some_and(|scan| {
                scan.needs_headroom(elapsed, interval * self.runway().min(LOOKAHEAD) as u32)
            })
    }

    /// Number of flips available to cover an overdue scan, and its
    /// approximate depth in source pictures. Used for scheduling only.
    pub fn overdue_scan(&self) -> Option<(usize, u32)> {
        let scan = self.reverse.scan.as_ref()?;
        // VideoToolbox has no loan slots. Spread a late dependency scan
        // over the cached steps instead of blocking on the last one.
        let paced = scan.slots > 0 || (cfg!(target_os = "macos") && self.decoder.hardware());
        (!self.reverse.rejoin && !scan.at_anchor && paced && scan.behind(self.runway()))
            .then(|| (scan.horizon, scan.depth(self.decoder.fps())))
    }

    // The driver may still be draining an earlier scan. Let the
    // playback loop poll input before submitting more video work.
    pub fn reserve_preroll(&self, display: &mut Presenter, lagging: bool) -> bool {
        if !self.reverse.rejoin
            && let Some(scan) = &self.reverse.scan
            && scan.limit_decode_queue(self.decoder.fps(), lagging)
            && !display.reserve_decode()
        {
            std::thread::sleep(Duration::from_micros(350));
            return false;
        }
        true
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
        // VideoToolbox returns a completed picture on each receive.
        // There is no pending driver upload queue to throttle between
        // pictures. The worker still polls input after every decode.
        if self.reverse.rejoin
            || scan.at_anchor
            || (cfg!(target_os = "macos") && scan.slots == 0)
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
        let ready = self.runway();
        let budget = until_step + interval * ready.saturating_sub(1).min(LOOKAHEAD) as u32;
        // Leave headroom for drawing and decoding reordered pictures.
        scan_delay(budget * 7 / 10, count, scan.stride)
    }

    // Nominal source intervals are used for pacing only.
    pub fn rewind_depth(&self) -> u32 {
        let Some(scan) = self.reverse.scan.as_ref().filter(|s| s.slots > 0) else {
            return 0;
        };
        scan.depth(self.decoder.fps())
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
        match self.reverse.input {
            Input::Idle => return false,
            Input::Priming(at) => {
                // Do not upload extra history or fill the output queue
                // until the user actually asks to go backwards.
                if self.reverse.ready
                    || self.companion.is_some()
                    || Instant::now() < at
                    || self.reverse.scan.as_ref().is_some_and(|s| {
                        s.at_anchor || s.last.is_some_and(|last| last >= s.borrow_from)
                    })
                {
                    return false;
                }
            }
            _ => (),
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
            && self.rewind_anchor().is_some_and(|(_, n)| {
                n != Some(1) || (!self.reverse.lead.is_empty() && self.history.can_stage())
            })
    }

    /// Run only after the player found its command queue empty. A speculative
    /// failure cannot invalidate the displayed picture or spin the idle loop.
    /// Returns true when the next window has become available.
    pub fn preroll(&mut self, display: &mut Presenter) -> bool {
        if !self.preroll_pending() {
            return false;
        }
        if self.reverse.rejoin {
            if self.rejoin_one().is_err() {
                self.reverse.scan = None;
            }
            return false;
        }
        match self.scan_one(display) {
            Ok(true) => {
                self.reverse.ready = true;
                self.prerolls += 1;
                true
            }
            Ok(false) => {
                if matches!(self.reverse.input, Input::Priming(_)) && !self.preroll_pending() {
                    self.reverse.input = Input::Idle;
                    display.finish_preroll();
                }
                false
            }
            Err(_) => {
                self.history.cancel_stage();
                self.reverse = Reverse {
                    rejoin: true,
                    ..Reverse::default()
                };
                false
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
            None,
            |us| self.decoder.keyframe_hint(us),
        ) {
            small
        } else {
            slots
        }
    }

    // VideoToolbox has no spare D3D-style output pool, but can still discard
    // non-reference pictures before the retained suffix. The suffix must
    // pass the same presentation-order checks, including duplicate PTS.
    fn can_scan_prefix(&self, slots: usize) -> bool {
        slots > 0
            || (cfg!(target_os = "macos")
                && self.history.capacity() >= 2
                && self.decoder.can_prune())
    }

    fn scan_one(&mut self, display: &mut Presenter) -> Result<bool, String> {
        // A new scan normally realigns the decoder after we retire
        // a future picture. At frame one there is no next scan.
        let mut retired = false;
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
            retired = self.history.reserve_stage();
            let sample = Movie::upload(&frame, number, stamp.repeat, display)?;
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
            let accelerate = self.reverse.input.use_rewind_window() && self.can_scan_prefix(slots);
            while self.reverse.lead.len() > slots {
                self.reverse.lead.pop_front();
            }
            let (anchor, number) = self.rewind_anchor().ok_or("No reverse history")?;
            if number == Some(1) {
                // Finish transferring the remaining slices before rejoining
                // on the next forward request, even if the user stops early.
                self.reverse.retired_tail |= retired;
                return Ok(false);
            }
            let capacity = self.history.capacity();
            let slots = if accelerate {
                self.scan_slots(anchor, number, slots)
            } else {
                slots
            };
            let keep_from = self.keep_from(anchor, number, capacity);
            self.pending = None;
            self.reverse.retired_tail = false;
            let start = if accelerate {
                self.keep_from(anchor, number, capacity + slots)
            } else {
                keep_from
            };
            // A reordered MP4 can start with negative DTS, so a container
            // keyframe hint may be unavailable. A unique starting PTS in a
            // verified presentation index is enough to seek inclusively.
            // Otherwise keep the earlier seek to count duplicate timestamps.
            let indexed_start = cfg!(target_os = "macos")
                && accelerate
                && start.repeat == 0
                && self.known_number(anchor).is_some()
                && self
                    .known_number(start)
                    .and_then(|n| self.known_time(n + 1))
                    .is_some_and(|t| t > start.us);
            self.decoder.seek(if indexed_start {
                start.us
            } else {
                start.us.saturating_sub(1)
            })?;
            let mut scan = Scan::new(anchor, keep_from, slots);
            scan.borrow_from = start;
            if accelerate {
                if self.known_number(anchor).is_some() {
                    // Check every retained PTS and occurrence against the prefix.
                    if let Some(first) = self.known_number(start)
                        && let Some(cutoff) = self.known_time(first.saturating_sub(4))
                        && cutoff > 0
                    {
                        // With no borrowed surfaces the index covers every
                        // retained picture. One microsecond handles rounding
                        // the original packet ticks to the display clock.
                        scan.discard_before = if indexed_start {
                            start.us.saturating_sub(1)
                        } else {
                            cutoff
                        };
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
        self.reverse.played.clear();
        self.reverse.lead.clear();
        self.reverse.input = Input::Idle;
        self.reverse.ready = false;
        if std::mem::take(&mut self.reverse.retired_tail) {
            self.pending = None;
            self.reverse.rejoin = true;
        }
        if let Some(scan) = self.reverse.scan.as_mut() {
            self.history.cancel_stage();
            scan.candidate = None;
            scan.lead.clear();
            if std::mem::take(&mut scan.at_anchor) {
                scan.last = Some(scan.anchor);
            }
            self.reverse.rejoin = true;
            // A forward request can arrive halfway through preparing
            // the preceding GOP. Rejoin from a nearer indexed keyframe
            // to avoid decoding across the whole boundary.
            if let Some(tail) = self.history.last()
                && let Some(key) = self.decoder.keyframe_hint(tail.us.saturating_sub(1))
                && scan.last.is_some_and(|s| s.us < key)
            {
                self.reverse.scan = None;
            }
        }
    }

    /// Changing direction mid-scan can still consume the cached future while
    /// the decoder catches up. Compare both PTS and occurrence at the tail.
    fn rejoin_one(&mut self) -> Result<(), String> {
        let tail = self.history.last().ok_or("No forward history")?.stamp();
        // A verified keyframe has no earlier picture at the same time.
        // Rejoin there even if the preceding GOP is only partly decoded.
        let exact = self.reverse.exact_key.take() == Some(tail);
        if exact || self.reverse.scan.is_none() {
            self.decoder.seek(if exact {
                tail.us
            } else {
                tail.us.saturating_sub(1)
            })?;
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
        if let Some(first) = self.history.first() {
            self.reverse.handoff(first.stamp(), self.history.before());
        }
        if count > 1
            && count > self.history.before() + self.reverse.lead.len()
            && let Some(n) = self.current().and_then(|s| s.number)
        {
            let dest = n.saturating_sub(count as u64).max(1);
            if let Some(stamp) = self.known_stamp(dest) {
                return self.refill(stamp, Refill::Inspect(None), Some(dest), display);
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
                        && self.reverse.input.use_rewind_window()
                        && self.can_scan_prefix(self.rewind_slots(display))))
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
            self.refill(stamp, Refill::Before, number, display)?;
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
        short_scan(
            anchor * frame,
            (anchor - 48) * frame - 1,
            25.0,
            None,
            |at| keys.iter().rev().map(|t| t * frame).find(|&us| us <= at),
        )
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
fn playback_can_see_a_long_gop_before_reaching_its_tail() {
    let frame = 40_000;
    let short = |at: i64, end: Option<i64>, keys: &[i64]| {
        short_scan(at * frame, at * frame, 25.0, end.map(|n| n * frame), |us| {
            keys.iter().rev().map(|k| k * frame).find(|&t| t <= us)
        })
    };
    assert!(!short(5, Some(300), &[0]));
    assert!(!short(121, Some(600), &[0, 120, 420]));
    assert!(short(5, Some(180), &[0]));
    assert!(short(5, Some(600), &[0, 180, 360]));
    assert!(short(121, Some(600), &[0, 120, 240]));
    // A time seek and an unknown duration use only the current prefix.
    assert!(short(5, None, &[0]));
    assert!(!short(181, None, &[0]));
}

#[test]
fn a_tight_pool_can_leave_one_full_window_before_the_previous_gop() {
    // The decoder retained only ten out of eleven possible slices.
    // Keep ten history pictures here so that the next 21-picture scan
    // still starts within this GOP, just after its keyframe.
    assert_eq!(aligned_window(32, 10, 11), 10);
    assert_eq!(aligned_window(22, 10, 11), 21);
}

#[test]
fn the_last_window_stays_full_when_the_prefix_is_shortened() {
    // 5 copies + 13 borrowed surfaces. A 44-picture prefix used to leave
    // 8 pictures in the next GOP on every repeat of its expensive scan.
    for (depth, capacity, slots) in [
        (44usize, 5usize, 13usize),
        (43, 10, 8),
        (52, 10, 11),
        (60, 10, 14),
    ] {
        let width = capacity + slots;
        let mut left = depth;
        while left > width + 1 {
            let count = aligned_window(left, capacity, slots);
            assert!((capacity.max(width / 2)..=width).contains(&count));
            left -= count;
        }
        assert_eq!(left, width + 1);
        assert_eq!(aligned_window(left, capacity, slots), width);
    }
    // Tiny / partial windows and long prefixes cannot donate any slots.
    for depth in [0, 1, 18, 19, 21, 54, 245, usize::MAX] {
        assert_eq!(aligned_window(depth, 5, 13), 18);
    }
    assert_eq!(aligned_window(15, 5, 3), 8);
}

#[test]
fn the_last_cached_step_does_not_inherit_a_full_batch() {
    // At the penultimate turn of a 19-step scan, leave about half of
    // a turn for the window change. One full turn used to mean 13 decodes.
    assert!(behind_quota(18, 1, 228, 240));
    assert!(!behind_quota(18, 1, 234, 240));
    assert!(!behind_quota(18, 0, 240, 240));
}

#[test]
fn a_hold_after_playback_splits_remaining_work_across_the_last_two_flips() {
    let at = |us| Stamp { us, repeat: 0 };
    let mut scan = Scan::new(at(240), at(230), 12);
    scan.first = Some(0);
    scan.horizon = 2;
    scan.last = Some(at(160));
    // No overrun on a short, ordinary scan.
    assert!(!scan.behind(2));
    scan.rebase(2);
    assert!(scan.behind(1));
    scan.last = Some(at(199));
    assert!(scan.behind(1));
    scan.last = Some(at(200));
    assert!(!scan.behind(1));
    assert!(scan.behind(0));
    scan.last = Some(at(240));
    assert!(!scan.behind(0));
}

#[test]
fn the_first_repeat_paces_only_the_remaining_prefix() {
    let at = |us| Stamp { us, repeat: 0 };
    let mut scan = Scan::new(at(240_000), at(230_000), 12);
    scan.first = Some(0);
    scan.horizon = 9;
    scan.last = Some(at(160_000));
    scan.rebase(5);
    // Four cached steps and the handoff remain, with 80 units of work.
    assert!(scan.behind(4));
    scan.last = Some(at(180_000));
    assert!(!scan.behind(4));
    assert!(scan.behind(3));
    assert_eq!(
        scan.first,
        Some(0),
        "the true seek origin is still needed for duplicate PTS"
    );
}

#[test]
fn the_unpruned_tail_gets_more_time_than_skipped_b_pictures() {
    let at = |us| Stamp { us, repeat: 0 };
    let mut scan = Scan::new(at(240), at(230), 12);
    scan.first = Some(0);
    scan.horizon = 18;
    scan.last = Some(at(120));
    assert!(!scan.behind(10));
    scan.pruned_until = Some(210);
    assert!(scan.behind(10));
    scan.last = Some(at(135));
    assert!(!scan.behind(10));
}

#[test]
fn a_lagging_scan_limits_decodes_even_after_the_prefix_shortens() {
    let at = |us| Stamp { us, repeat: 0 };
    let mut scan = Scan::new(at(4_000_000), at(3_700_000), 18);
    scan.first = Some(0);
    assert!(!scan.limit_decode_queue(30., false));
    assert!(scan.limit_decode_queue(30., true));
    assert!(scan.limit_decode_queue(60., false));
    scan.at_anchor = true;
    assert!(!scan.limit_decode_queue(30., true));
    scan.at_anchor = false;
    scan.slots = 8;
    assert!(!scan.limit_decode_queue(60., true));
}

#[test]
fn only_a_slow_first_scan_needs_extra_headroom() {
    let at = |us| Stamp { us, repeat: 0 };
    let mut scan = Scan::new(at(8_000_000), at(7_900_000), 14);
    scan.first = Some(0);
    scan.last = Some(at(3_000_000));
    let elapsed = Duration::from_millis(400);
    let runway = Duration::from_millis(300);
    assert!(scan.needs_headroom(elapsed, runway));
    scan.last = Some(at(7_000_000));
    assert!(!scan.needs_headroom(elapsed, runway));
    scan.last = Some(at(8_000_000));
    assert!(!scan.needs_headroom(elapsed, Duration::ZERO));
}

#[test]
fn a_long_scan_shares_work_across_the_remaining_flips() {
    // Nine cached turns plus half a turn for the handoff. The third
    // target is 6/19 of the prefix, even if B pictures were skipped.
    assert!(behind_quota(9, 7, 63, 200));
    assert!(!behind_quota(9, 7, 64, 200));
    assert!(behind_quota(9, 0, 199, 200));
    assert!(!behind_quota(9, 0, 200, 200));
    assert!(!behind_quota(9, 12, 0, 200));
    assert!(!behind_quota(0, 0, 0, 200));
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
fn normal_and_deep_playback_leave_room_for_the_history_and_decoder() {
    const MIB: usize = 1024 * 1024;
    let nv12 = 12 * MIB;
    let p010 = 24 * MIB;
    for (capacity, bytes, slots, normal, deep) in [
        (10, nv12, 16, 11, 16),
        (10, nv12, 11, 9, 11),
        (5, p010, 16, 6, 12),
        (5, nv12, 16, 6, 6),
        (12, nv12, 16, 11, 14),
        (4, p010, 16, 0, 0),
        (10, nv12, 0, 0, 0),
    ] {
        assert_eq!(
            played_limit(capacity, bytes, slots, usize::MAX, false),
            normal
        );
        assert_eq!(played_limit(capacity, bytes, slots, usize::MAX, true), deep);
    }
    assert_eq!(played_limit(5, p010, 16, 5 * p010, true), 0);
    assert_eq!(played_limit(5, p010, 16, 13 * p010 - 1, true), 7);
    assert_eq!(played_limit(10, nv12, 16, 24 * nv12, true), 14);
}

#[test]
fn held_rewind_only_borrows_spare_slices_with_headroom() {
    const MIB: usize = 1024 * 1024;
    let frame = 12 * MIB;
    assert_eq!(paced_limit(10, frame, 12, usize::MAX), 12);
    assert_eq!(paced_limit(10, frame, 1, usize::MAX), 1);
    assert_eq!(paced_limit(5, 2 * frame, 12, usize::MAX), 12);
    assert_eq!(paced_limit(5, 2 * frame, 14, usize::MAX), 14);
    assert_eq!(paced_limit(5, 2 * frame, 16, usize::MAX), 15);
    assert_eq!(paced_limit(5, 2 * frame, 15, 480 * MIB - 1), 14);
    assert_eq!(paced_limit(5, 2 * frame, 15, 480 * MIB), 15);
    assert_eq!(paced_limit(5, 2 * frame, 13, 432 * MIB - 1), 12);
    assert_eq!(paced_limit(5, 2 * frame, 13, 432 * MIB), 13);
    assert_eq!(paced_limit(5, 2 * frame, 12, 264 * MIB), 6);
    // The larger window is reserved for a checked decoder and enough
    // headroom for both the history and the active slices.
    assert_eq!(paced_limit(10, frame, 16, usize::MAX), 16);
    assert_eq!(paced_limit(10, frame, 18, 336 * MIB), 18);
    assert_eq!(paced_limit(10, frame, 18, 336 * MIB - 1), 17);
    assert_eq!(paced_limit(10, frame, 18, 288 * MIB), 14);
    assert_eq!(paced_limit(10, frame, 14, 288 * MIB), 14);
    assert_eq!(paced_limit(10, frame, 14, 288 * MIB - 1), 13);
    assert_eq!(paced_limit(10, frame, 13, usize::MAX), 13);
    assert_eq!(paced_limit(11, frame, 18, usize::MAX), 17);
    assert_eq!(paced_limit(12, frame, 18, usize::MAX), 16);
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
