//! Continuous single-frame inspection runs on the existing playback thread.
use super::{Answer, Command, Movie, Player, Presenter};
use std::time::{Duration, Instant};

// The first step is immediate. The player owns repeat timing independently
// of the keyboard repeat rate, and never accumulates a queue of stale steps.
pub(super) struct Rewind {
    next: Instant,
    cadence: Instant,
    interval: Duration,
    decode_at: Instant,
    flush_at: Option<Instant>,
    first: bool,
}

impl Rewind {
    fn new(pressed: Instant, fps: u32) -> Self {
        let next = pressed + Duration::from_millis(500);
        Self {
            next,
            cadence: next,
            // A quick tap should not launch a speculative keyframe seek.
            decode_at: pressed + Duration::from_millis(55),
            flush_at: Some(pressed + Duration::from_millis(115)),
            first: true,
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

    fn advance(&mut self, now: Instant, gpu_busy: bool) {
        self.first = false;
        // Don't pile more work on an outstanding draw at a GOP boundary.
        // Let a short delay wash out over several frames once the GPU is
        // ready again. Only carry time debt, never queued input or pictures.
        let debt = (self.interval * 6).min(Duration::from_millis(200));
        self.cadence = (self.cadence + self.interval).max(now - debt);
        let gap = if gpu_busy {
            self.interval
        } else {
            self.interval * 3 / 4
        };
        self.next = self.cadence.max(now + gap);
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
            let result = self.rewind_one();
            self.publish_result(&result);
            if let Some(hold) = &mut self.rewind {
                let busy = self
                    .display
                    .as_ref()
                    .is_some_and(|d| !d.preroll_ready(false));
                hold.advance(Instant::now(), busy);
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
            hold.advance(due + frame / 5, false);
        }
        // A single longer GPU wait should not shift all following steps.
        let planned = hold.next;
        hold.advance(planned + frame * 3 / 4, false);
        assert!(hold.next > planned + frame);
        hold.advance(hold.next, false);
        hold.advance(hold.next, false);
        assert_eq!(hold.next, planned + frame * 3);
        // A slow seek must not build a queue of input to replay on release.
        let late = hold.next + frame * 10;
        hold.advance(late, false);
        assert!(hold.next >= late + frame / 2 && hold.next <= late + frame);
    }
}

#[test]
fn busy_gpu_gets_a_full_period_before_the_clock_recovers() {
    let mut hold = Rewind::new(Instant::now(), 30);
    let mut at = hold.next;
    let period = hold.interval;
    for _ in 0..12 {
        at += period / 4;
        hold.advance(at, true);
        assert_eq!(hold.next, at + period);
        at = hold.next;
    }
    hold.advance(at, false);
    assert_eq!(hold.next, at + period * 3 / 4);
    for _ in 0..30 {
        let before = hold.next;
        hold.advance(before, false);
        assert!(hold.next >= before + period * 3 / 4);
    }
    let before = hold.next;
    hold.advance(before, false);
    assert_eq!(hold.next, before + period);
}
