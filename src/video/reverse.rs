//! Cooperative reverse playback. One decoder, one existing texture budget,
//! and at most one new decoded picture per idle turn of the playback thread.

use super::{Frame, Movie, Presenter, Sample, Stamp};

const LOOKAHEAD: usize = 12;

#[derive(Default)]
pub(super) struct Reverse {
    steps: usize,
    scan: Option<Scan>,
    ready: bool,
    rejoin: bool,
    // D3D11VA already allocates two extra output slices. At most one
    // can survive between decodes alongside the next candidate. Move it
    // into the history only after the cursor frees room for a direction change.
    lead: Option<(Frame, u64, usize)>,
}

impl Reverse {
    pub(super) fn defer(&mut self, prior: (Frame, Option<u64>, usize), capacity: usize) {
        let (frame, Some(n), repeat) = prior else {
            return;
        };
        if n > 1 && (2..=LOOKAHEAD).contains(&capacity) && frame.d3d11().is_some() {
            self.lead = Some((frame, n, repeat));
        }
    }
}

struct Scan {
    anchor: Stamp,
    keep_from: i64,
    last: Option<Stamp>,
    first: Option<i64>,
    candidate: Option<Frame>,
    at_anchor: bool,
}

impl Scan {
    fn new(anchor: Stamp, keep_from: i64) -> Self {
        Self {
            anchor,
            keep_from,
            last: None,
            first: None,
            candidate: None,
            at_anchor: false,
        }
    }

    fn stage(&mut self, movie: &mut Movie, display: &mut Presenter) -> Result<(), String> {
        if let (Some(frame), Some(stamp)) = (self.candidate.take(), self.last) {
            // Only defer a known adjacent picture before the window.
            // An approximate VFR cutoff cannot establish that adjacency.
            if movie.reverse.lead.is_none()
                && movie.history.stage_empty()
                && movie.history.capacity() <= LOOKAHEAD
                && frame.d3d11().is_some()
                && let Some(n) = movie
                    .history
                    .first()
                    .and_then(|s| s.number)
                    .and_then(|n| n.checked_sub(movie.history.capacity() as u64 + 1))
                && n > 1
                && movie.known_stamp(n) == Some(stamp)
            {
                movie.reverse.lead = Some((frame, n, stamp.repeat));
                return Ok(());
            }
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
            if movie.reverse.lead.is_some() || self.last.is_some_and(|s| s.us >= self.keep_from) {
                self.stage(movie, display)?;
            }
            let frame = movie
                .decoder
                .next_frame()?
                .ok_or("End of video before rewind anchor")?;
            let stamp = Stamp::next(self.last, frame.pts_us);
            self.first.get_or_insert(stamp.us);
            if stamp < self.anchor {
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
                *self = Self::new(self.anchor, s.us);
                return Ok(false);
            }
            self.at_anchor = true;
        }
        if movie.history.before() > 0 {
            return Ok(false);
        }
        // For sparse VFR the last candidate can predate the transfer cutoff.
        self.stage(movie, display)?;
        if !movie.history.finish_stage() {
            return Err("No frame before rewind anchor".into());
        }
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
    pub fn set_history_budget(&mut self, bytes: usize) {
        if self.history.set_budget(bytes) {
            // The queued picture used to follow a different tail. Join the
            // new one on demand, without seeking during the budget update.
            self.pending = None;
            self.reverse = Reverse {
                rejoin: true,
                ..Reverse::default()
            };
        }
    }

    pub fn preroll_pending(&self) -> bool {
        if self.reverse.rejoin {
            return self.reverse.scan.is_some();
        }
        if let Some(scan) = &self.reverse.scan {
            return self.history.before() == 0
                || self.history.first().map(Sample::stamp) != Some(scan.anchor)
                || (!scan.at_anchor
                    && (self.history.can_stage()
                        || scan.last.is_none_or(|s| s.us < scan.keep_from)));
        }
        // Two consecutive presses distinguish a run from a single inspection.
        // Don't seek while there is still ample history (e.g. small SD clips).
        self.reverse.steps >= 2
            && !self.reverse.ready
            && (self.reverse.lead.is_none() || self.history.can_stage())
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
        if self.reverse.scan.is_none()
            && let Some((frame, n, repeat)) = self.reverse.lead.take()
            && self.history.first().and_then(|s| s.number) == n.checked_add(1)
            && self.history.can_stage()
        {
            let sample = Movie::upload(frame, Some(n), repeat, display)?;
            let bytes = sample.image.bytes();
            self.history.extend_front(sample, bytes);
        }
        let first = self.history.first().ok_or("No reverse history")?;
        let anchor = first.stamp();
        let mut scan = if let Some(scan) = self.reverse.scan.take() {
            if scan.anchor != anchor || self.history.capacity() == 0 {
                return Err("History changed during rewind".into());
            }
            scan
        } else {
            let capacity = self.history.capacity();
            let extra = usize::from(
                capacity <= LOOKAHEAD && self.decoder.hardware() && first.number.is_some(),
            );
            let keep_from = self.keep_from(anchor, first.number, capacity + extra);
            self.pending = None;
            self.decoder.seek(keep_from.saturating_sub(1))?;
            Scan::new(anchor, keep_from)
        };
        let done = scan.advance(self, display)?;
        if !done {
            self.reverse.scan = Some(scan);
        }
        Ok(done)
    }

    pub(super) fn stop_reversing(&mut self) {
        self.reverse.lead = None;
        self.reverse.steps = 0;
        self.reverse.ready = false;
        if let Some(scan) = self.reverse.scan.as_mut() {
            self.history.cancel_stage();
            scan.candidate = None;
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
            self.reverse.scan = Some(Scan::new(tail, tail.us));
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
            && count > self.history.before()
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
            if self.reverse.scan.is_some() && !self.reverse.rejoin {
                while let Ok(done) = self.scan_one(display) {
                    if done {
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
