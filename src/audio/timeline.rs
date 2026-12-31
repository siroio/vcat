//! Translate Core Audio sample time to the number of media frames heard.
use std::collections::VecDeque;

pub const BUFFER_COUNT: usize = 4;

struct Span {
    start: i64,
    end: i64,
    media_start: i64,
}

// An output callback returns a buffer when the device has acquired it. It
// may not be audible yet. Keep the whole queue's scheduled timestamps, even
// when a fast device has already returned all the buffers to the worker.
#[derive(Default)]
pub struct Timeline {
    queue: VecDeque<Span>,
    time: i64,
    pub played: i64,
    pub written: i64,
}

impl Timeline {
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn full(&self) -> bool {
        self.queue.len() == BUFFER_COUNT
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.time = 0;
        self.played = 0;
        self.written = 0;
    }

    pub fn enqueue(&mut self, scheduled: Option<i64>, frames: i64) {
        debug_assert!(!self.full() && frames > 0);
        // Before Start the queue may have no valid sample time. Buffers
        // play in FIFO order. A positive scheduling gap is device silence.
        let earliest = self.queue.back().map_or(self.time, |last| last.end);
        let start = scheduled.unwrap_or(earliest).max(earliest);
        self.queue.push_back(Span {
            start,
            end: start.saturating_add(frames),
            media_start: self.written,
        });
        self.written += frames;
    }

    pub fn advance(&mut self, time: i64) -> i64 {
        self.time = self.time.max(time);
        while let Some(first) = self.queue.front() {
            if self.time < first.start {
                break;
            }
            self.played = first.media_start + (self.time.min(first.end) - first.start);
            if self.time < first.end {
                break;
            }
            self.queue.pop_front();
        }
        self.played
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_audio_clock_counts_samples_heard_instead_of_buffers_released() {
        let mut clock = Timeline::default();
        clock.enqueue(Some(120), 960);
        clock.enqueue(Some(1080), 960);
        assert_eq!(clock.written, 1920);
        for (time, played) in [(-40, 0), (120, 0), (300, 180), (1080, 960), (1240, 1120)] {
            assert_eq!(clock.advance(time), played);
        }
        // Clock adjustments must not cause a backward jump in the video.
        assert_eq!(clock.advance(1120), 1120);
        assert_eq!(clock.advance(2200), 1920);
        assert!(clock.is_empty());
    }

    #[test]
    fn queue_starvation_does_not_count_silence_as_media() {
        let mut clock = Timeline::default();
        clock.enqueue(None, 480);
        clock.enqueue(Some(1024), 240);
        assert_eq!(clock.advance(740), 480);
        assert_eq!(clock.advance(1144), 600);
        assert_eq!(clock.advance(3000), 720);
        clock.enqueue(None, 240);
        assert_eq!(clock.advance(3100), 820);
    }

    #[test]
    fn seek_restarts_a_full_queue_from_zero_even_after_a_partial_buffer() {
        let mut clock = Timeline::default();
        for i in 0..BUFFER_COUNT {
            assert!(!clock.full());
            clock.enqueue(None, 16 + i as i64);
        }
        assert!(clock.full());
        assert_eq!(clock.advance(16), 16);
        assert!(!clock.full());
        clock.clear();
        assert!(clock.is_empty());
        assert_eq!(clock.written, 0);
        clock.enqueue(None, 32);
        assert_eq!(clock.advance(7), 7);
    }
}
