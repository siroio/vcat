use std::collections::VecDeque;

/// DXGI usage already includes our history. Keep headroom for decoder
/// surfaces and resize buffers even if Windows lowers our budget.
pub fn available_history(limit: usize, current: usize, budget: u64, usage: u64) -> usize {
    let reserved = (budget / 10).min(64 * 1024 * 1024);
    let other = usage.saturating_sub(current as u64);
    limit.min(budget.saturating_sub(reserved).saturating_sub(other) as usize)
}

/// Consecutive frames in presentation order. During a reverse scan, earlier
/// pictures share the same budget but stay hidden until the gap is closed.
pub struct History<T> {
    frames: VecDeque<(T, usize)>,
    earlier: VecDeque<(T, usize)>,
    cursor: usize,
    bytes: usize,
    budget: usize,
}

impl<T> History<T> {
    pub fn new(budget: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            earlier: VecDeque::new(),
            cursor: 0,
            bytes: 0,
            budget,
        }
    }
    pub fn current(&self) -> Option<&T> {
        self.frames.get(self.cursor).map(|(frame, _)| frame)
    }
    pub fn next(&self) -> Option<&T> {
        self.frames.get(self.cursor + 1).map(|(frame, _)| frame)
    }
    pub fn first(&self) -> Option<&T> {
        self.frames.front().map(|(frame, _)| frame)
    }
    pub fn last(&self) -> Option<&T> {
        self.frames.back().map(|(frame, _)| frame)
    }
    pub fn before(&self) -> usize {
        self.cursor
    }
    pub fn after(&self) -> usize {
        self.frames.len().saturating_sub(self.cursor + 1)
    }
    pub fn capacity(&self) -> usize {
        self.frames.back().map_or(0, |f| self.budget / f.1.max(1))
    }
    pub fn newest_first(&mut self) -> impl Iterator<Item = &mut T> {
        self.frames.iter_mut().rev().map(|(frame, _)| frame)
    }
    pub fn select(&mut self, matches: impl Fn(&T) -> bool) -> bool {
        let Some(index) = self.frames.iter().position(|(s, _)| matches(s)) else {
            return false;
        };
        self.cursor = index;
        self.trim(self.budget);
        true
    }
    pub fn extra_bytes(&self) -> usize {
        self.bytes - self.frames.get(self.cursor).map_or(0, |p| p.1)
    }
    pub fn at_end(&self) -> bool {
        self.cursor + 1 >= self.frames.len()
    }
    pub fn advance(&mut self, back: bool) -> bool {
        match (back, self.cursor, self.at_end()) {
            (true, 0, _) | (false, _, true) => return false,
            (true, _, _) => self.cursor -= 1,
            (false, _, _) => self.cursor += 1,
        }
        self.trim(self.budget);
        true
    }
    /// Reclaim the far end of a rewound window if dropping staged and
    /// earlier pictures wasn't enough. The caller must realign the decoder
    /// when the last picture in the window changes.
    pub fn set_budget(&mut self, budget: usize) -> bool {
        self.budget = budget;
        self.trim(budget);
        let shortened = self.extra_bytes() > budget;
        while self.extra_bytes() > budget {
            debug_assert!(!self.at_end());
            self.bytes -= self.frames.pop_back().unwrap().1;
        }
        shortened
    }
    pub fn clear(&mut self) {
        self.frames.clear();
        self.earlier.clear();
        self.cursor = 0;
        self.bytes = 0;
    }
    /// The current picture is required for display even at a zero history budget.
    /// A change in storage layout starts a new window so every position obeys the limit.
    pub fn append(&mut self, frame: T, bytes: usize) {
        debug_assert!(self.at_end());
        if self.frames.back().is_some_and(|f| f.1 != bytes) {
            self.clear();
        }
        self.frames.push_back((frame, bytes));
        self.bytes += bytes;
        self.cursor = self.frames.len() - 1;
        self.trim(self.budget);
    }
    pub fn trim(&mut self, limit: usize) {
        while !self.earlier.is_empty() && self.extra_bytes() > limit {
            self.bytes -= self.earlier.pop_front().unwrap().1;
        }
        while self.cursor > 0 && self.extra_bytes() > limit {
            self.bytes -= self.frames.pop_front().unwrap().1;
            self.cursor -= 1;
        }
    }

    /// Keep one frame for an immediate direction change until the cursor
    /// reaches the front. Older staged frames can roll out on dense VFR.
    pub fn can_stage(&self) -> bool {
        self.cursor == 0 || self.cursor + self.earlier.len() + 1 < self.capacity()
    }

    /// Retire the farthest future picture *before* the next upload so its
    /// texture can be reused. Returns true if the forward tail changed.
    pub fn reserve_stage(&mut self) -> bool {
        if self.can_stage()
            && !self.at_end()
            && self
                .frames
                .front()
                .is_some_and(|(_, bytes)| self.extra_bytes().saturating_add(*bytes) > self.budget)
        {
            self.bytes -= self.frames.pop_back().unwrap().1;
            return true;
        }
        false
    }

    pub fn extend_front(&mut self, frame: T, bytes: usize) {
        debug_assert!(self.earlier.is_empty());
        if self.stage(frame, bytes)
            && let Some(entry) = self.earlier.pop_front()
        {
            self.frames.push_front(entry);
            self.cursor += 1;
        }
    }

    pub fn stage(&mut self, frame: T, bytes: usize) -> bool {
        if !self.can_stage()
            || self.frames.front().is_none_or(|f| f.1 != bytes)
            || self.budget < bytes
        {
            return false;
        }
        self.reserve_stage();
        self.earlier.push_back((frame, bytes));
        self.bytes += bytes;
        self.trim(self.budget);
        true
    }

    pub fn cancel_stage(&mut self) {
        for (_, bytes) in self.earlier.drain(..) {
            self.bytes -= bytes;
        }
    }

    pub fn finish_stage(&mut self) -> bool {
        if self.earlier.is_empty() || self.cursor != 0 {
            return false;
        }
        // The decoder has reached the displayed frame, which is the new tail.
        while self.frames.len() > 1 {
            self.bytes -= self.frames.pop_back().unwrap().1;
        }
        self.cursor += self.earlier.len();
        self.earlier.append(&mut self.frames);
        std::mem::swap(&mut self.frames, &mut self.earlier);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_pressure_shrinks_history_without_losing_the_cursor() {
        assert_eq!(available_history(128, 40, 1000, 900), 40);
        assert_eq!(available_history(128, 40, 1000, 1100), 0);
        assert_eq!(available_history(32, 40, 1000, 400), 32);
        let mut h = History::new(100);
        for n in 1..=4 {
            h.append(n, 20);
        }
        h.advance(true);
        assert!(h.set_budget(0));
        assert_eq!(h.current(), Some(&3));
        assert!(!h.advance(false));
        assert_eq!(h.extra_bytes(), 0);
    }

    #[test]
    fn lower_limit_keeps_the_nearest_forward_steps() {
        let mut h = History::new(60);
        for n in 1..=7 {
            h.append(n, 10);
        }
        assert!(h.select(|&n| n == 3));
        assert!(!h.set_budget(40));
        assert!(h.set_budget(25));
        assert_eq!(h.current(), Some(&3));
        assert_eq!(h.last(), Some(&5));
        assert_eq!(h.extra_bytes(), 20);
        assert!(h.advance(false));
        assert_eq!(h.current(), Some(&4));
        assert!(!h.set_budget(25));
    }

    #[test]
    fn seeking_back_and_forth_never_throws_away_the_frontier() {
        let mut h = History::new(8);
        for n in 0..=103 {
            h.append(n, 2);
        }
        for expected in (99..103).rev() {
            assert!(h.advance(true));
            assert_eq!(h.current(), Some(&expected));
        }
        assert!(!h.advance(true));
        assert_eq!(h.extra_bytes(), 8);
        for expected in 100..=103 {
            assert!(h.advance(false));
            assert_eq!(h.current(), Some(&expected));
        }
        assert!(!h.advance(false));
        h.append(104, 2);
        assert_eq!(h.extra_bytes(), 8);
        h.trim(2);
        assert_eq!(h.extra_bytes(), 2);
        assert!(h.advance(true));
        assert_eq!(h.current(), Some(&103));
    }
    #[test]
    fn zero_or_small_budget_still_allows_playback() {
        for limit in [0, 1] {
            let mut h = History::new(limit);
            for i in 0..1000 {
                h.append(i, 2);
            }
            assert_eq!(h.current(), Some(&999));
            assert_eq!(h.extra_bytes(), 0);
            assert!(!h.advance(true));
        }
    }
    #[test]
    fn resolution_change_drops_incompatible_history() {
        let mut h = History::new(10);
        h.append(1, 10);
        h.append(2, 10);
        h.append(3, 3);
        assert_eq!(h.extra_bytes(), 0);
        assert!(!h.advance(true));
    }

    #[test]
    fn reserving_a_texture_releases_only_the_unneeded_future_before_upload() {
        let mut h = History::new(8);
        for n in 5..=9 {
            h.append(n, 2);
        }
        assert!(h.advance(true));
        assert!(!h.reserve_stage());
        assert_eq!(h.last(), Some(&9));
        assert!(h.advance(true));
        assert!(h.reserve_stage());
        assert!(!h.reserve_stage());
        assert_eq!(h.current(), Some(&7));
        assert_eq!(h.next(), Some(&8));
        assert_eq!(h.last(), Some(&8));
        assert_eq!(h.extra_bytes(), 6);
        h.extend_front(4, 2);
        assert_eq!(h.first(), Some(&4));
        assert_eq!(h.current(), Some(&7));
        assert_eq!(h.next(), Some(&8));
        assert_eq!(h.extra_bytes(), 8);
    }

    #[test]
    fn extending_the_front_preserves_the_current_picture_and_one_forward_step() {
        let mut h = History::new(6);
        for n in 5..=8 {
            h.append(n, 2);
        }
        assert!(h.advance(true));
        h.extend_front(4, 2);
        assert_eq!(h.first(), Some(&5));
        assert!(h.advance(true));
        h.extend_front(4, 2);
        assert_eq!(h.first(), Some(&4));
        assert_eq!(h.current(), Some(&6));
        assert_eq!(h.next(), Some(&7));
        assert_eq!(h.extra_bytes(), 6);
        assert!(h.earlier.is_empty());
    }

    #[test]
    fn staged_history_is_invisible_until_complete_and_shares_the_budget() {
        let mut h = History::new(8);
        for i in 5..=9 {
            h.append(i, 2);
        }
        assert!(!h.stage(1, 2));
        for _ in 0..2 {
            assert!(h.advance(true));
        }
        assert!(h.stage(0, 2));
        assert!(!h.can_stage());
        assert_eq!(h.next(), Some(&8));
        assert!(!h.finish_stage());
        for _ in 0..2 {
            assert!(h.advance(true));
        }
        assert!(!h.stage(1, 3));
        for i in 1..5 {
            assert!(h.stage(i, 2));
            assert!(!h.advance(true));
            assert_eq!(h.current(), Some(&5));
            assert!(h.extra_bytes() <= 8);
        }
        h.set_budget(4);
        assert!(h.finish_stage());
        assert_eq!(h.before(), 2);
        assert_eq!(h.current(), Some(&5));
        assert!(h.advance(true));
        assert_eq!(h.current(), Some(&4));
        assert!(h.advance(true));
        assert_eq!(h.current(), Some(&3));
        assert!(!h.advance(true));
        assert!(h.stage(2, 2));
        h.cancel_stage();
        assert!(!h.finish_stage());
        assert!(h.extra_bytes() <= 4);
        assert!(h.stage(2, 2));
        h.set_budget(0);
        assert!(!h.finish_stage());
        assert!(!h.stage(2, 2));
        assert_eq!(h.current(), Some(&3));
    }
}
