//! Exact presentation order for jumps outside the movie's already known prefix.
//! No worker, file handle or index allocation until a user requests it.
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use vcat_controls::Config;
use vcat_decode::TimestampDecoder;

mod cache;
use cache::Cache;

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
    persistent: Arc<AtomicBool>,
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
    /// Borrow display order starting with the first occurrence at or after us.
    pub fn starting_at(&self, us: i64) -> impl Iterator<Item = i64> + '_ {
        let i = self.times.partition_point(|&t| t < us);
        self.times[i..].iter().copied()
    }
    /// A partial index must include the successor to rule out a repeated PTS.
    pub fn unique(&self, us: i64) -> bool {
        let mut times = self.starting_at(us);
        times.next() == Some(us) && times.next().is_some_and(|next| next > us)
    }
    pub fn cancel(&mut self) {
        // Already indexed timestamps remain valid for this movie.
        self.set_persistent(false);
        self.worker = None;
        self.target = None;
    }
    /// Keep indexed timestamps while dropping the request sender to wake
    /// the worker. A final batch can arrive just before its Ready message.
    pub fn release_idle(&mut self) {
        if let Some(target) = self.target {
            let n = self.len();
            if self.time(n).is_none_or(|stamp| !target.reached(n, stamp)) {
                return;
            }
            self.target = None;
        }
        self.worker = None;
    }
    pub fn set_persistent(&self, enabled: bool) {
        if let Some(w) = &self.worker {
            w.persistent.store(enabled, Ordering::Release);
        }
    }
    pub fn request(&mut self, path: &Path, target: Target, resume: bool) -> Result<(), String> {
        let cache_dir = resume
            .then(Config::path)
            .flatten()
            .map(|p| p.with_extension("frame-index"));
        self.request_with_cache(path, target, cache_dir)
    }
    pub(crate) fn request_with_cache(
        &mut self,
        path: &Path,
        target: Target,
        cache_dir: Option<PathBuf>,
    ) -> Result<(), String> {
        self.set_persistent(cache_dir.is_some());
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
        let persistent = Arc::new(AtomicBool::new(cache_dir.is_some()));
        let enabled = persistent.clone();
        let seed = cache_dir
            .filter(|_| self.times.len() < cache::MAX_TIMES)
            .map(|dir| (dir, self.times.clone()));
        thread::Builder::new()
            .name("vcat-index".into())
            .spawn(move || {
                let cache = seed.and_then(|(dir, prefix)| {
                    let mut cache = Cache::new(&path, &dir, enabled)?;
                    cache.extend(&prefix);
                    Some(cache)
                });
                if let Err(message) = scan(path, length, tail, target, rx, &tx, cache) {
                    let _ = tx.send(Update::Error(message));
                }
            })
            .map_err(|e| e.to_string())?;
        self.worker = Some(Worker {
            requests,
            updates,
            persistent,
        });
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
    mut cache: Option<Cache>,
) -> Result<(), String> {
    if count == 0
        && let Some(times) = cache.as_mut().and_then(Cache::load)
    {
        count = times.len() as u64;
        last = stamp(&times, count);
        if updates.send(Update::Times(times)).is_err() {
            return Ok(());
        }
    }
    // No decoder is needed for a hit, even on the first request after reopen.
    let mut decoder = None;
    let mut batch = Vec::with_capacity(1024);
    let mut start = Instant::now();
    loop {
        match requests.try_recv() {
            Ok(request) => goal = requests.try_iter().last().unwrap_or(request),
            Err(TryRecvError::Disconnected) => return Ok(()),
            Err(TryRecvError::Empty) => {}
        }
        let ready = last.is_some_and(|s| goal.reached(count, s));
        if !batch.is_empty()
            && (batch.len() == 1024 || ready || start.elapsed() >= Duration::from_millis(50))
        {
            if let Some(cache) = &mut cache {
                cache.extend(&batch);
                if ready {
                    let _ = cache.save(&path);
                }
            }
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
                Err(_) => {
                    drop(decoder);
                    if let Some(cache) = &mut cache {
                        let _ = cache.finish(&path);
                    }
                    return Ok(());
                }
            }
        }
        if decoder.is_none() {
            let mut d = TimestampDecoder::open(&path)?;
            if let Some((us, repeat)) = last {
                // Restore the tail after idle or reopening, including exactly
                // the right occurrence in a group of repeated timestamps.
                d.seek(us.saturating_sub(1))?;
                let mut seen = 0;
                loop {
                    match requests.try_recv() {
                        Ok(request) => goal = request,
                        Err(TryRecvError::Disconnected) => return Ok(()),
                        Err(TryRecvError::Empty) => {}
                    }
                    let t = d.next_timestamp()?.ok_or("missing index anchor")?;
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
            decoder = Some(d);
        }
        let Some(us) = decoder.as_mut().unwrap().next_timestamp()? else {
            if let Some(cache) = &mut cache {
                cache.extend(&batch);
                let _ = cache.finish(&path);
            }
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
            assert!(index.request(Path::new("unused"), t, false).is_err());
            assert!(index.worker.is_none());
            assert!(index.target.is_none());
        }
    }

    #[test]
    fn reversing_releases_only_an_idle_worker_and_keeps_the_index() {
        for ready in [false, true] {
            let (requests, rx) = mpsc::channel();
            let (tx, updates) = mpsc::sync_channel(4);
            let target = Target::Number(3);
            let mut index = FrameIndex {
                target: Some(target),
                worker: Some(Worker {
                    requests,
                    updates,
                    persistent: Arc::new(AtomicBool::new(false)),
                }),
                ..Default::default()
            };
            index.release_idle();
            assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
            tx.send(Update::Times(vec![0, 40_000, 40_000])).unwrap();
            if ready {
                tx.send(Update::Ready(target)).unwrap();
            }
            assert!(index.poll().unwrap());
            index.release_idle();
            assert!(matches!(rx.try_recv(), Err(TryRecvError::Disconnected)));
            assert!(index.target.is_none());
            assert_eq!(index.time(3), Some((40_000, 1)));
            assert_eq!(index.number(40_000, 0), Some(2));
        }
    }

    #[test]
    fn unique_time_requires_a_strictly_later_successor() {
        let index = FrameIndex {
            times: vec![0, 33_333, 33_333, 70_000, 100_000],
            ..Default::default()
        };
        assert!(index.unique(0));
        assert!(!index.unique(33_333));
        assert!(!index.unique(60_000));
        assert!(index.unique(70_000));
        assert!(!index.unique(100_000));
        assert!(!index.unique(100_001));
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
