use std::collections::VecDeque;

/// DXGI usage already includes our history. Keep headroom for decoder
/// surfaces and resize buffers even if Windows lowers our budget.
pub fn available_history(limit: usize, current: usize, budget: u64, usage: u64) -> usize {
    let reserved = (budget / 10).min(64 * 1024 * 1024);
    let other = usage.saturating_sub(current as u64);
    limit.min(budget.saturating_sub(reserved).saturating_sub(other) as usize)
}

/// Consecutive frames in presentation order. The cursor moves independently
/// from the decoder, which is always positioned just beyond the tail.
pub struct History<T> {
    frames: VecDeque<(T, usize)>,
    cursor: usize,
    bytes: usize,
    budget: usize,
}

impl<T> History<T> {
    pub fn new(budget: usize) -> Self {
        Self {
            frames: VecDeque::new(),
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
    pub fn extra_bytes(&self) -> usize {
        self.bytes - self.frames.get(self.cursor).map_or(0, |p| p.1)
    }
    pub fn at_end(&self) -> bool {
        self.cursor + 1 >= self.frames.len()
    }
    pub fn can_keep_previous(&self) -> bool {
        self.frames
            .back()
            .is_some_and(|(_, bytes)| *bytes <= self.budget)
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
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.trim(budget);
    }
    pub fn clear(&mut self) {
        self.frames.clear();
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
        while self.cursor > 0 && self.extra_bytes() > limit {
            self.bytes -= self.frames.pop_front().unwrap().1;
            self.cursor -= 1;
        }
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
        h.set_budget(0);
        assert_eq!(h.current(), Some(&3));
        assert!(h.advance(false));
        assert_eq!(h.current(), Some(&4));
        assert_eq!(h.extra_bytes(), 0);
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
}
