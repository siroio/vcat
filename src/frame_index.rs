//! Exact presentation order for jumps outside the movie's already known prefix.
//! No worker, file handle or index allocation until a user requests it.
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use vcat_decode::Decoder;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Number(u64),
    Time(i64, usize),
}

impl Target {
    fn reached(self, n: u64, stamp: (i64, usize)) -> bool {
        match self {
            Self::Number(number) => n >= number,
            Self::Time(us, k) => stamp >= (us, k),
        }
    }
}
enum Update {
    Times(Vec<i64>),
    Ready(Target),
    End,
    Error(String),
}

struct Worker {
    requests: Sender<Target>,
    updates: Receiver<Update>,
}

#[derive(Default)]
pub struct FrameIndex {
    times: Vec<i64>,
    worker: Option<Worker>,
    pub target: Option<Target>,
    complete: bool,
}

fn ordinal(times: &[i64], us: i64, occurrence: usize) -> Option<u64> {
    let first = times.partition_point(|&t| t < us);
    let i = first.checked_add(occurrence)?;
    (times.get(i) == Some(&us)).then_some(i as u64 + 1)
}

fn stamp(times: &[i64], n: u64) -> Option<(i64, usize)> {
    let i = usize::try_from(n.checked_sub(1)?).ok()?;
    let us = *times.get(i)?;
    Some((us, i - times[..i].partition_point(|&t| t < us)))
}

impl FrameIndex {
    pub fn len(&self) -> u64 {
        self.times.len() as u64
    }
    pub fn number(&self, us: i64, occurrence: usize) -> Option<u64> {
        ordinal(&self.times, us, occurrence)
    }
    pub fn time(&self, n: u64) -> Option<(i64, usize)> {
        stamp(&self.times, n)
    }
    pub fn cancel(&mut self) {
        // Already indexed timestamps remain valid for this movie.
        self.worker = None;
        self.target = None;
    }
    pub fn request(&mut self, path: &Path, target: Target) -> Result<(), String> {
        if self.complete {
            return Err("frame not found in this video".into());
        }
        // Only unresolved targets reach this point. A gap behind the
        // high-water mark cannot be filled by decoding more pictures.
        if self
            .time(self.len())
            .is_some_and(|s| target.reached(self.len(), s))
        {
            return Err("frame timestamp not found in the display index".into());
        }
        if self.target == Some(target) {
            return Ok(());
        }
        if let Some(w) = &self.worker
            && w.requests.send(target).is_ok()
        {
            self.target = Some(target);
            return Ok(());
        }
        let (requests, rx) = mpsc::channel();
        let (tx, updates) = mpsc::sync_channel(4);
        let length = self.len();
        let tail = self.time(length);
        let path = path.to_owned();
        thread::Builder::new()
            .name("vcat-index".into())
            .spawn(move || {
                if let Err(message) = scan(path, length, tail, target, rx, &tx) {
                    let _ = tx.send(Update::Error(message));
                }
            })
            .map_err(|e| e.to_string())?;
        self.worker = Some(Worker { requests, updates });
        self.target = Some(target);
        Ok(())
    }
    pub fn poll(&mut self) -> Result<bool, String> {
        let Some(w) = &self.worker else {
            return Ok(false);
        };
        let mut changed = false;
        for _ in 0..8 {
            match w.updates.try_recv() {
                Ok(Update::Times(batch)) => {
                    self.times.extend(batch);
                    changed = true;
                }
                Ok(Update::Ready(t)) => {
                    if self.target == Some(t) {
                        self.target = None;
                        changed = true;
                    }
                }
                Ok(Update::End) => {
                    self.complete = true;
                    self.cancel();
                    return Ok(true);
                }
                Ok(Update::Error(e)) => {
                    self.cancel();
                    return Err(e);
                }
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    if self.target.take().is_some() {
                        return Err("frame index stopped".into());
                    }
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        Ok(changed)
    }
}

fn scan(
    path: PathBuf,
    mut count: u64,
    mut last: Option<(i64, usize)>,
    mut goal: Target,
    requests: Receiver<Target>,
    updates: &SyncSender<Update>,
) -> Result<(), String> {
    // Bounded CPU decoder. No renderer or frame buffers cross threads.
    let mut decoder = Decoder::open_worker(&path)?;
    if let Some((us, repeat)) = last {
        // Re-open at the tail after an idle period. Never assume average fps.
        decoder.seek(us.saturating_sub(1))?;
        let mut seen = 0;
        loop {
            match requests.try_recv() {
                Ok(request) => goal = request,
                Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => {}
            }
            let t = decoder.next_timestamp()?.ok_or("missing index anchor")?;
            if t > us {
                return Err("could not recover frame index anchor".into());
            }
            if t == us {
                if seen == repeat {
                    break;
                }
                seen += 1;
            }
        }
    }
    let mut batch = Vec::with_capacity(256);
    let mut start = Instant::now();
    loop {
        match requests.try_recv() {
            Ok(request) => goal = requests.try_iter().last().unwrap_or(request),
            Err(TryRecvError::Disconnected) => return Ok(()),
            Err(TryRecvError::Empty) => {}
        }
        let ready = last.is_some_and(|s| goal.reached(count, s));
        if !batch.is_empty()
            && (batch.len() == 256 || ready || start.elapsed() >= Duration::from_millis(50))
        {
            if updates
                .send(Update::Times(std::mem::take(&mut batch)))
                .is_err()
            {
                return Ok(());
            }
            start = Instant::now();
        }
        if ready {
            if updates.send(Update::Ready(goal)).is_err() {
                return Ok(());
            }
            // Reuse the decoder for rapid successive requests. Release it after idle.
            match requests.recv_timeout(Duration::from_secs(2)) {
                Ok(t) => {
                    goal = t;
                    continue;
                }
                Err(_) => return Ok(()),
            }
        }
        let Some(us) = decoder.next_timestamp()? else {
            if !batch.is_empty() {
                let _ = updates.send(Update::Times(batch));
            }
            let _ = updates.send(Update::End);
            return Ok(());
        };
        if last.is_some_and(|(t, _)| t > us) {
            return Err("timestamps go backwards; frame number unavailable".into());
        }
        let repeat = last.filter(|(t, _)| *t == us).map_or(0, |(_, n)| n + 1);
        last = Some((us, repeat));
        batch.push(us);
        count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_timestamp_behind_index_tail_does_not_restart_a_scan() {
        let mut index = FrameIndex {
            times: vec![0, 40_000, 80_000],
            ..Default::default()
        };
        for t in [Target::Time(40_000, 1), Target::Time(60_000, 0)] {
            assert!(index.request(Path::new("unused"), t).is_err());
            assert!(index.worker.is_none());
            assert!(index.target.is_none());
        }
    }

    #[test]
    fn ordinals_are_one_based_and_disambiguate_duplicates() {
        let times = [0, 33_333, 50_000, 50_000, 50_000, 499_500, 2_000_000];
        for i in 1..=times.len() as u64 {
            let (us, k) = stamp(&times, i).unwrap();
            assert_eq!(ordinal(&times, us, k), Some(i));
        }
        assert_eq!(stamp(&times, 5), Some((50_000, 2)));
        assert_eq!(ordinal(&times, 50_000, 3), None);
        assert_eq!(ordinal(&times, 49_999, 0), None);
        assert_eq!(stamp(&times, 0), None);
        assert_eq!(stamp(&times, 8), None);
        assert!(!Target::Time(50_000, 1).reached(3, (50_000, 0)));
    }
}
