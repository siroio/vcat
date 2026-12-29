//! Continuous single-frame inspection runs on the existing playback thread.
use super::{Answer, Command, Movie, Player, Presenter};
use std::time::{Duration, Instant};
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
        // With just one cached neighbour, give a long first GOP a little
        // longer to prepare. The tap itself has already been displayed.
        let deadline = if self.first && pending && movie.history.before() <= 1 {
            self.next + Duration::from_millis(120)
        } else {
            self.next
        };
        if now >= deadline {
            // Spend a small, bounded part of the next period on an overdue
            // scan. Check input again after each picture instead of finishing
            // the whole prefix synchronously at the last cached frame.
            if pending
                && self.wait_for_scan(
                    now - deadline,
                    movie.history.before(),
                    movie.preroll_behind(),
                )
            {
                movie.preroll(display);
                self.decode_at = now;
                return false;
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
            movie.preroll(display);
            let gap = movie.preroll_interval(deadline - now, self.interval);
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

    // At the front of the history a synchronous step would decode the
    // whole remaining prefix. Keep polling the release command between
    // pictures even after the presentation deadline has passed.
    fn wait_for_scan(&self, late: Duration, cached: usize, behind: bool) -> bool {
        cached == 0
            || (!self.first && behind && late < (self.interval / 2).min(Duration::from_millis(13)))
    }

    // Prioritize a sustained hold over competing normal work. Leave taps
    // and threads with a non-default priority alone.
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

    fn advance(&mut self, now: Instant, work: Duration) {
        self.first = false;
        // Spread the cost of a heavy window over the rest of the GOP.
        // Only carry time debt, never queued input or pictures.
        let debt = (self.interval * 24).min(Duration::from_millis(800));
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
            hold.begin_repeat();
            let result = self.rewind_one();
            self.publish_result(&result);
            if let Some(hold) = &mut self.rewind {
                let busy = self
                    .display
                    .as_ref()
                    .is_some_and(|d| !d.preroll_ready(false));
                let work = if busy {
                    hold.interval
                } else {
                    self.movie
                        .as_ref()
                        .map_or(Duration::ZERO, Movie::rewind_spacing)
                };
                hold.advance(Instant::now(), work);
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
        #[cfg(test)]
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
    assert!(hold.wait_for_scan(late, 0, false));
    assert!(!hold.wait_for_scan(Duration::ZERO, 1, true));
    hold.advance(hold.next, Duration::ZERO);
    assert!(hold.wait_for_scan(late, 0, true));
    assert!(hold.wait_for_scan(late, 0, false));
    assert!(!hold.wait_for_scan(late, 1, true));
    assert!(hold.wait_for_scan(Duration::from_millis(10), 1, true));
    assert!(!hold.wait_for_scan(Duration::from_millis(13), 1, true));
    assert!(!hold.wait_for_scan(Duration::ZERO, 1, false));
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
