//! Continuous single-frame inspection runs on the existing playback thread.
use super::{Answer, Command, Movie, Player, Presenter};
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Win32::{
    Foundation::HANDLE,
    System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        THREAD_PRIORITY_NORMAL,
    },
};

// The first step is immediate. The player owns repeat timing independently
// of the keyboard repeat rate, and never accumulates a queue of stale steps.
pub(super) struct Rewind {
    next: Instant,
    pub(super) not_before: Option<Instant>,
    cadence: Instant,
    interval: Duration,
    decode_at: Instant,
    flush_at: Option<Instant>,
    first: bool,
    scan_started: Option<Instant>,
    switched: bool,
    #[cfg(windows)]
    restore: Option<HANDLE>,
}

impl Rewind {
    fn new(pressed: Instant, fps: u32) -> Self {
        let next = pressed + Duration::from_millis(500);
        Self {
            next,
            cadence: next,
            not_before: None,
            // A quick tap should not launch a speculative keyframe seek.
            decode_at: pressed + Duration::from_millis(55),
            flush_at: Some(pressed + Duration::from_millis(115)),
            first: true,
            scan_started: None,
            switched: false,
            #[cfg(windows)]
            restore: None,
            interval: Duration::from_secs_f64(1.0 / f64::from(fps.max(1))),
        }
    }

    // Called only with an empty input queue. Windows channel timeouts can
    // round a 33 ms deadline up to the next system timer tick. Bound the
    // short, high-resolution sleep so release and seek stay responsive.
    fn due(&mut self, movie: &mut Movie, display: &mut Presenter) -> bool {
        let now = Instant::now();
        if self.first && now >= self.decode_at {
            movie.prepare_rewind();
        }
        let pending = movie.preroll_pending();
        // The tap is already visible. On a shallow history, allow a short
        // grace period. Otherwise extend only while measured progress says
        // the current window would empty before the scan can finish.
        let deadline = if self.first && pending {
            // Immediately past a keyframe, the entire preceding GOP can
            // fall on the first uncached step. Share that wait with the
            // first repeat while the press is still interruptible.
            let shallow = movie.history.before();
            let grace = if (1..=3).contains(&shallow)
                && now >= self.next
                && movie.rewind_depth() > Movie::LONG_PREFIX
                && self.scan_started.is_some_and(|at| {
                    // Cancel the 20% drawing reserve for this estimate.
                    movie.needs_rewind_headroom(now - at, (now - self.next) * 5 / 4)
                }) {
                500
            } else if shallow <= 1 {
                120
            } else if now >= self.next
                && self
                    .scan_started
                    .is_some_and(|at| movie.needs_rewind_headroom(now - at, self.interval))
            {
                180
            } else {
                0
            };
            self.next + Duration::from_millis(grace)
        } else {
            self.next
        };
        if now >= deadline {
            // Spend a small, bounded part of the next period on an overdue
            // scan. Check input again after each picture instead of finishing
            // the whole prefix synchronously at the last cached frame.
            if pending
                && self.wait_for_scan(now - deadline, movie.history.before(), movie.overdue_scan())
            {
                self.scan_one(movie, display, now);
                self.decode_at = now;
                return false;
            }
            // A handoff may have left almost no time for the new prefix.
            // The same applies when all decoder slices were still in use.
            if self.first || self.switched || !pending {
                movie.pace_remaining_scan();
            }
            if self.first {
                self.cadence = now;
            }
            return true;
        }
        // During the initial key delay there are no flips to drive the
        // command queue. Submit small batches of preroll work so the first
        // few repeats don't have to wait for all of them at once.
        if self.first && self.flush_at.is_none_or(|at| now >= at) {
            self.flush_at = display
                .preroll_ready(self.flush_at.is_some())
                .then_some(now + Duration::from_millis(18));
        }
        if pending && now >= self.decode_at {
            if !self.scan_one(movie, display, now) {
                return false;
            }
            let mut gap = movie.preroll_interval(deadline - now, self.scan_period(now));
            if self.first {
                // Use the key delay to get ahead before the first flip.
                gap = gap * 7 / 10;
            }
            self.decode_at = self.decode_at.max(now - Duration::from_millis(2)) + gap;
        } else {
            let wake = if self.decode_at > now && (pending || self.first) {
                self.decode_at.min(deadline)
            } else {
                deadline
            };
            std::thread::sleep((wake - now).min(Duration::from_millis(4)));
        }
        false
    }

    fn scan_period(&self, now: Instant) -> Duration {
        // While catching up, a cached picture may be on screen for only
        // the minimum presentation interval. Budget for that case.
        if !self.first && now > self.cadence + self.interval {
            self.interval * 3 / 4
        } else {
            self.interval
        }
    }

    fn lag(&self) -> Duration {
        self.next.saturating_duration_since(self.cadence)
    }

    fn scan_one(&mut self, movie: &mut Movie, display: &mut Presenter, now: Instant) -> bool {
        if !movie.reserve_preroll(display, self.lag() > self.interval * 2) {
            return false;
        }
        if self.first {
            self.scan_started.get_or_insert(now);
        }
        self.switched |= movie.preroll(display);
        true
    }

    // At the front of the history a synchronous step would decode the
    // whole remaining prefix. Keep polling the release command between
    // pictures even after the presentation deadline has passed.
    fn wait_for_scan(&self, late: Duration, cached: usize, overdue: Option<(usize, u32)>) -> bool {
        if cached == 0 {
            return true;
        }
        if self.first || self.switched {
            return false;
        }
        let Some((n @ 1.., depth)) = overdue else {
            return false;
        };
        // The scan horizon is bounded by the size of one reverse window.
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        // Recheck the actual quota and user input after every decode.
        let per_picture = Duration::from_millis(5);
        let limit = if n <= 3 {
            Duration::from_millis(240) / n
        } else {
            let share = per_picture * depth.div_ceil(n);
            share.saturating_sub(self.interval).clamp(
                self.interval.min(Duration::from_millis(27)),
                Duration::from_millis(70),
            )
        };
        // Share the work beyond the first 300 pictures over the whole
        // window. A fixed total allowance leaves the final flip waiting
        // for most of a very long GOP. Still bound each cached flip.
        let extra = per_picture * depth.saturating_sub(300) / n;
        // If several flips have already fallen behind, the decoder is
        // taking longer per picture than the nominal allowance. Share that
        // delay before the final cached picture. The caller rechecks the
        // current scan's quota and release commands after every picture.
        late < (limit.max(extra) + self.lag()).min(Duration::from_millis(650))
    }

    // Prioritize a sustained hold over competing normal work. Leave taps
    // and threads with a non-default priority alone.
    #[cfg(windows)]
    fn begin_repeat(&mut self) {
        if self.first {
            // SAFETY: Rewind is !Send, so the pseudo-handle refers to the
            // same playback thread here and on drop.
            unsafe {
                let thread = GetCurrentThread();
                if GetThreadPriority(thread) == THREAD_PRIORITY_NORMAL.0
                    && SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL).is_ok()
                {
                    self.restore = Some(thread);
                }
            }
        }
    }

    fn advance_scan(&mut self, now: Instant, depth: u32) {
        // A full UHD window needs some spacing even when catching up.
        self.advance(now, Duration::from_micros(100) * depth);
        let period = self.interval;
        let lag = (now + period).saturating_duration_since(self.cadence);
        // Small scheduling errors can be corrected on the next flip.
        // Repay larger delays gradually while the scan is expensive.
        let recovery = if lag < period / 2 {
            lag
        } else {
            lag / (depth / 5).max(1)
        };
        let aim = self.next.max(now + (period - recovery.min(period / 4)));
        let prepare = (period / 6).min(Duration::from_millis(5));
        self.next = aim - prepare;
        self.not_before = Some(aim);
    }

    fn advance(&mut self, now: Instant, work: Duration) {
        self.first = false;
        self.switched = false;
        // Spread the cost of a heavy window over the rest of the GOP.
        // Only carry time debt, never queued input or pictures.
        // On a long hold, allow a series of small overruns to be
        // recovered over up to 180 pictures. Do not carry this much
        // debt across a single long stall (e.g. after system suspend).
        let debt = if now.saturating_duration_since(self.next) <= self.interval * 2 {
            (self.interval * 45).min(Duration::from_millis(1_500))
        } else {
            (self.interval * 24).min(Duration::from_millis(800))
        };
        self.cadence = (self.cadence + self.interval).max(now - debt);
        // Overlap preparation with the last few milliseconds of the
        // previous flip only while late. The presenter enforces the floor.
        let floor = self.interval * 3 / 4;
        let prepare = (self.interval / 8).min(Duration::from_millis(4));
        let gap = work.clamp(floor - prepare, self.interval);
        self.next = self.cadence.max(now + gap);
        self.not_before = (self.next < now + floor).then_some(now + floor);
    }
}

#[cfg(windows)]
impl Drop for Rewind {
    fn drop(&mut self) {
        if let Some(thread) = self.restore {
            // SAFETY: this guard cannot move off the playback thread.
            unsafe {
                if GetThreadPriority(thread) == THREAD_PRIORITY_ABOVE_NORMAL.0 {
                    let _ = SetThreadPriority(thread, THREAD_PRIORITY_NORMAL);
                }
            }
        }
    }
}

impl Player {
    pub(super) fn start_rewind(&mut self) -> Answer {
        if self.rewind.is_some() {
            return Ok(String::new());
        }
        // Sample on the player thread immediately before the first step.
        // A pending seek can still present between arming the observer
        // and processing the press. That flip belongs to the setup.
        #[cfg(all(test, windows))]
        if let Some(tx) = &self.observer {
            tx.send(super::tests::Presentation::read(self)).unwrap();
        }
        self.rewind = Some(Rewind::new(Instant::now(), self.config.backstep_rate));
        self.rewind_one()
    }

    pub(super) fn stop_rewind(&mut self) {
        if self.rewind.take().is_some()
            && let Some(movie) = &mut self.movie
        {
            movie.suspend_rewind();
        }
    }

    pub(super) fn repeat_rewind(&mut self) {
        let (Some(hold), Some(movie), Some(display)) =
            (&mut self.rewind, &mut self.movie, &mut self.display)
        else {
            self.stop_rewind();
            return;
        };
        if hold.due(movie, display) {
            #[cfg(windows)]
            hold.begin_repeat();
            let result = self.rewind_one();
            self.publish_result(&result);
            if let Some(hold) = &mut self.rewind {
                let depth = self.movie.as_ref().map_or(0, Movie::rewind_depth);
                if depth > 0 {
                    hold.advance_scan(Instant::now(), depth);
                } else {
                    let busy = self
                        .display
                        .as_ref()
                        .is_some_and(|d| !d.preroll_ready(false));
                    hold.advance(
                        Instant::now(),
                        if busy { hold.interval } else { Duration::ZERO },
                    );
                }
            }
        }
    }

    fn rewind_one(&mut self) -> Answer {
        let current = |player: &Self| {
            player
                .movie
                .as_ref()?
                .current()
                .map(|s| (s.us, s.occurrence()))
        };
        let before = current(self);
        let result = self.execute(Command::Step(-1));
        #[cfg(all(test, windows))]
        if result.is_ok()
            && let Some(tx) = &self.observer
        {
            let _ = tx.send(super::tests::Presentation::read(self));
        }
        if result.is_err()
            || before == current(self)
            || self
                .movie
                .as_ref()
                .and_then(Movie::current)
                .is_none_or(|s| s.number == Some(1))
        {
            self.stop_rewind();
        }
        result
    }
}

#[cfg(windows)]
#[test]
fn held_rewind_restores_the_playback_thread_priority() {
    // SAFETY: This pseudo-handle refers to the current test thread.
    let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
    let original = priority();
    {
        let mut hold = Rewind::new(Instant::now(), 30);
        assert_eq!(priority(), original);
        hold.begin_repeat();
        let expected = if original == THREAD_PRIORITY_NORMAL.0 {
            THREAD_PRIORITY_ABOVE_NORMAL.0
        } else {
            original
        };
        assert_eq!(priority(), expected);
        let mut nested = Rewind::new(Instant::now(), 24);
        nested.begin_repeat();
        drop(nested);
        assert_eq!(priority(), expected);
    }
    assert_eq!(priority(), original);
}

#[test]
fn scan_draws_start_early_but_deadlines_never_move_a_picture_forward() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let start = hold.next;
    let period = hold.interval;
    hold.advance_scan(start, 210);
    let target = start + period;
    assert!(hold.next < target);
    assert_eq!(hold.not_before, Some(target));

    // Amortize a late flip across the prefix instead of jumping straight
    // from an expensive batch to the minimum possible interval.
    let late = target + period * 3;
    hold.advance_scan(late, 180);
    let gap = hold.not_before.unwrap() - late;
    assert!(gap > period * 9 / 10 && gap < period);
    assert!(hold.next < late + gap);
    assert!(hold.next >= late + period * 3 / 4 - Duration::from_millis(5));
}

#[test]
fn late_scans_reserve_time_for_drawing_while_catching_up() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let start = hold.next;
    let period = hold.interval;
    hold.advance_scan(start, 200);
    assert_eq!(hold.scan_period(start + period / 2), period);
    let late = start + period * 6;
    hold.advance_scan(late, 200);
    assert_eq!(hold.scan_period(late), period * 3 / 4);
    assert!(hold.not_before.unwrap() >= late + period * 3 / 4);
}

#[test]
fn sustained_scan_lag_can_be_recovered_without_a_burst() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let start = hold.next;
    let period = hold.interval;
    let mut now = start;
    // A sustained scan has accumulated a second of small delays.
    for i in 0..=100 {
        now = start + (period + Duration::from_millis(10)) * i;
        hold.advance_scan(now, 180);
        assert!(hold.not_before.unwrap() >= now + period * 3 / 4);
    }
    assert_eq!(hold.cadence, start + period * 101);
    for i in 101..=250 {
        let goal = hold.not_before.unwrap();
        assert!(goal >= now + period * 3 / 4);
        now = goal;
        hold.advance_scan(now, 250 - i);
    }
    assert_eq!(now, start + period * 250);
    // A single long suspension must never cause seconds of catch-up.
    let late = now + Duration::from_secs(5);
    hold.advance_scan(late, 200);
    assert!(hold.cadence >= late - Duration::from_millis(800));
}

#[test]
fn a_busy_decoder_spreads_missed_work_before_the_cache_runs_out() {
    // Fifteen flips to decode a 150-picture prefix. Model four players
    // sharing a busy decoder without tying the test to wall-clock jitter.
    for rate in [24, 30] {
        let mut hold = Rewind::new(Instant::now(), rate);
        let mut at = hold.next;
        let mut done = 0;
        let mut longest = Duration::ZERO;
        let cost = Duration::from_millis(11);
        for turn in 1..=15 {
            hold.advance_scan(at, 150);
            let last = at;
            while done < turn * 10
                && (at < hold.next || hold.wait_for_scan(at - hold.next, 1, Some((15, 150))))
            {
                at += cost;
                done += 1;
            }
            at = at.max(hold.not_before.unwrap());
            longest = longest.max(at - last);
        }
        // The last uncached flip has to finish any outstanding work.
        longest = longest.max(cost * (150 - done));
        assert!(longest <= cost * 20, "{rate} fps: {longest:?}");
        // Being behind cannot justify reading beyond the current quota.
        assert!(!hold.wait_for_scan(Duration::ZERO, 1, None));
        assert!(!hold.wait_for_scan(Duration::from_millis(650), 1, Some((15, 150))));
        hold.switched = true;
        assert!(!hold.wait_for_scan(Duration::ZERO, 1, Some((15, 150))));
    }
}

#[test]
fn a_deep_prefix_gets_more_time_before_the_last_cached_flip() {
    let mut hold = Rewind::new(Instant::now(), 30);
    hold.advance(hold.next, Duration::ZERO);
    let late = Duration::from_millis(55);
    assert!(!hold.wait_for_scan(late, 10, Some((24, 180))));
    assert!(hold.wait_for_scan(late, 10, Some((24, 480))));
    assert!(!hold.wait_for_scan(late, 10, None));
    assert!(!hold.wait_for_scan(Duration::from_millis(70), 10, Some((24, 480))));
    assert!(hold.wait_for_scan(Duration::from_millis(135), 10, Some((24, 960))));
    assert!(!hold.wait_for_scan(Duration::from_millis(138), 10, Some((24, 960))));
    assert!(!hold.wait_for_scan(Duration::from_millis(650), 10, Some((24, u32::MAX))));
    hold.switched = true;
    assert!(!hold.wait_for_scan(late, 10, Some((24, 480))));
}

#[test]
fn an_expensive_prefix_shares_time_even_with_a_short_playback_history() {
    let mut hold = Rewind::new(Instant::now(), 30);
    hold.advance(hold.next, Duration::ZERO);
    let late = Duration::from_millis(100);
    assert!(!hold.wait_for_scan(late, 5, Some((7, 300))));
    assert!(hold.wait_for_scan(late, 5, Some((7, 470))));
    assert!(hold.wait_for_scan(late, 2, Some((3, 470))));
    assert!(!hold.wait_for_scan(late, 5, Some((20, 470))));
    assert!(hold.wait_for_scan(Duration::from_millis(260), 1, Some((2, 480))));
    assert!(!hold.wait_for_scan(Duration::from_millis(450), 1, Some((2, 480))));
    assert!(hold.wait_for_scan(Duration::from_millis(600), 1, Some((2, 960))));
    assert!(!hold.wait_for_scan(Duration::from_millis(650), 1, Some((2, u32::MAX))));
    assert!(hold.wait_for_scan(Duration::from_millis(275), 2, Some((3, 480))));
    assert!(!hold.wait_for_scan(Duration::from_millis(300), 2, Some((3, 480))));
    assert!(hold.wait_for_scan(Duration::from_millis(600), 2, Some((3, 960))));
    assert!(!hold.wait_for_scan(Duration::from_millis(650), 2, Some((3, u32::MAX))));
    assert!(hold.wait_for_scan(Duration::from_millis(350), 1, Some((1, 480))));
    assert!(!hold.wait_for_scan(Duration::from_millis(650), 1, Some((1, 480))));
    assert!(!hold.wait_for_scan(late, 1, None));
    hold.switched = true;
    assert!(!hold.wait_for_scan(late, 1, Some((2, 470))));
}

#[test]
fn an_overdue_handoff_never_spends_the_next_windows_quota() {
    let mut hold = Rewind::new(Instant::now(), 30);
    hold.advance(hold.next, Duration::ZERO);
    let late = Duration::from_millis(20);
    assert!(hold.wait_for_scan(late, 2, Some((12, 120))));
    assert!(!hold.wait_for_scan(Duration::from_millis(30), 2, Some((12, 120))));
    assert!(hold.wait_for_scan(Duration::from_millis(160), 1, Some((1, 120))));
    assert!(!hold.wait_for_scan(Duration::from_millis(240), 1, Some((1, 120))));
    assert!(!hold.wait_for_scan(Duration::from_millis(90), 3, Some((3, 120))));
    hold.switched = true;
    assert!(!hold.wait_for_scan(late, 2, Some((12, 120))));
    assert!(hold.wait_for_scan(late, 0, Some((12, 120))));
    hold.advance(hold.next, Duration::ZERO);
    assert!(hold.wait_for_scan(late, 2, Some((12, 120))));
    assert!(!hold.wait_for_scan(Duration::from_millis(40), 2, Some((12, 120))));
}

#[test]
fn reverse_clock_keeps_order_and_bounds_late_repeats() {
    let pressed = Instant::now();
    for rate in [1, 15, 24, 25, 30, 60, 1000] {
        let mut hold = Rewind::new(pressed, rate);
        let first = hold.next;
        let frame = Duration::from_secs_f64(1.0 / rate as f64);
        assert!(first >= pressed + Duration::from_millis(250));
        // A little scheduling jitter must not accumulate over a long press.
        for i in 0..150 {
            let due = first + frame * i;
            assert_eq!(hold.next, due);
            hold.advance(due + frame / 5, Duration::ZERO);
        }
        // A single longer GPU wait should not shift all following steps.
        let planned = hold.next;
        hold.advance(planned + frame * 3 / 4, Duration::ZERO);
        assert!(hold.next > planned + frame);
        for _ in 0..2 {
            hold.advance(hold.not_before.unwrap_or(hold.next), Duration::ZERO);
        }
        assert_eq!(hold.next, planned + frame * 3);
        // A slow seek must not build a queue of input to replay on release.
        let late = hold.next + frame * 10;
        hold.advance(late, Duration::ZERO);
        assert!(hold.next >= late + frame / 2 && hold.next <= late + frame);
    }
}

#[test]
fn a_heavy_window_can_recover_without_changing_the_next_idle_cadence() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let start = hold.next;
    let period = hold.interval;
    let mut now = start;
    // A long dependency scan can use several extra milliseconds per
    // frame. Recover over the cheap part of the GOP, never in a burst.
    for _ in 0..40 {
        now += Duration::from_millis(6);
        hold.advance(now, period);
        now = hold.next;
    }
    for _ in 40..100 {
        hold.advance(now, Duration::ZERO);
        now = hold.not_before.unwrap_or(hold.next);
    }
    assert_eq!(now, start + period * 100);
    let late = now + Duration::from_secs(3);
    hold.advance(late, Duration::ZERO);
    assert!(hold.cadence >= late - Duration::from_millis(800));
}

#[test]
fn busy_gpu_gets_a_full_period_before_the_clock_recovers() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let mut at = hold.next;
    let period = hold.interval;
    for _ in 0..12 {
        at += period / 4;
        hold.advance(at, period);
        assert_eq!(hold.next, at + period);
        at = hold.next;
    }
    hold.advance(at, Duration::ZERO);
    assert_eq!(hold.not_before, Some(at + period * 3 / 4));
    for _ in 0..30 {
        let before = hold.not_before.unwrap_or(hold.next);
        hold.advance(before, Duration::ZERO);
        assert!(hold.not_before.unwrap_or(hold.next) >= before + period * 3 / 4);
    }
    let before = hold.next;
    hold.advance(before, Duration::ZERO);
    assert_eq!(hold.next, before + period);
}

#[test]
fn an_empty_window_stays_interruptible_past_the_deadline() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let late = Duration::from_secs(1);
    assert!(hold.wait_for_scan(late, 0, None));
    assert!(!hold.wait_for_scan(Duration::ZERO, 1, Some((12, 120))));
    hold.advance(hold.next, Duration::ZERO);
    assert!(hold.wait_for_scan(late, 0, Some((12, 120))));
    assert!(hold.wait_for_scan(late, 0, None));
    assert!(!hold.wait_for_scan(late, 1, Some((12, 120))));
    assert!(hold.wait_for_scan(Duration::from_millis(10), 1, Some((12, 120))));
    assert!(!hold.wait_for_scan(Duration::from_millis(40), 1, Some((12, 120))));
    assert!(!hold.wait_for_scan(Duration::ZERO, 1, None));
}

#[test]
fn a_late_flip_can_start_drawing_during_the_minimum_display_interval() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let period = hold.interval;
    let late = hold.next + period * 18;
    hold.advance(late, Duration::ZERO);
    let floor = late + period * 3 / 4;
    assert!(
        hold.next < floor,
        "reserve time for drawing before the flip"
    );
    assert!(floor - hold.next <= Duration::from_millis(4));
    assert_eq!(hold.not_before, Some(floor));
    assert_eq!(hold.cadence, late - period * 17);
}

#[test]
fn scan_pressure_reserves_time_between_the_minimum_and_a_full_period() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let late = hold.next + hold.interval;
    let work = hold.interval * 9 / 10;
    hold.advance(late, work);
    assert_eq!(hold.next, late + work);
    let now = hold.next;
    hold.advance(now, Duration::MAX);
    assert_eq!(hold.next, now + hold.interval);
}
