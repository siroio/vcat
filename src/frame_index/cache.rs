//! An optional, disposable prefix of decoded timestamps. Fixed slots bound
//! disk use without a global catalogue, locks, or scanning other files.

use std::{
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use vcat_decode::TimestampDecoder;

const MAGIC: &[u8; 8] = b"VCATIDX1";
const HEADER: usize = MAGIC.len() + 16;
const SLOTS: u64 = 16;
const MAX_FILE: usize = 4 * 1024 * 1024;
pub(super) const MAX_TIMES: usize = (MAX_FILE - HEADER) / 8;

// A replacement can preserve the original length and modification time.
// Also sample the beginning, middle and end. Do this on the worker only.
fn fingerprint(source: &Path) -> io::Result<u64> {
    let mut file = File::open(source)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut key = DefaultHasher::new();
    source.canonicalize()?.hash(&mut key);
    metadata.len().hash(&mut key);
    metadata.modified()?.hash(&mut key);
    metadata.created().ok().hash(&mut key);
    TimestampDecoder::versions().hash(&mut key);
    let mut sample = [0; 4096];
    let size = metadata.len().min(sample.len() as u64);
    let last = metadata.len() - size;
    for offset in [0, last / 2, last] {
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut sample[..size as usize])?;
        key.write(&sample[..size as usize]);
    }
    Ok(key.finish())
}

fn checksum(data: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(data);
    hash.finish()
}

pub(super) struct Cache {
    enabled: Arc<AtomicBool>,
    path: PathBuf,
    key: u64,
    data: Vec<u8>,
    saved: usize,
    written: Option<Instant>,
}

impl Cache {
    pub(super) fn new(source: &Path, dir: &Path, enabled: Arc<AtomicBool>) -> Option<Self> {
        if !enabled.load(Ordering::Acquire) {
            return None;
        }
        let key = fingerprint(source).ok()?;
        let path = dir.join(format!("{:02x}.vci", key % SLOTS));
        let mut data = Vec::from(*MAGIC);
        data.extend(key.to_le_bytes());
        Some(Self {
            enabled,
            path,
            key,
            data,
            saved: 0,
            written: None,
        })
    }

    pub(super) fn load(&mut self) -> Option<Vec<i64>> {
        let file = File::open(&self.path).ok()?;
        let mut data = Vec::new();
        file.take(MAX_FILE as u64 + 1).read_to_end(&mut data).ok()?;
        if data.len() > MAX_FILE || data.len() <= HEADER || !data.starts_with(&self.data) {
            return None;
        }
        let tail = data.split_off(data.len() - 8);
        if tail != checksum(&data).to_le_bytes() {
            return None;
        }
        let (chunks, remainder) = data[self.data.len()..].as_chunks::<8>();
        let times = chunks
            .iter()
            .copied()
            .map(i64::from_le_bytes)
            .collect::<Vec<_>>();
        if !remainder.is_empty() || !times.is_sorted() || !self.enabled.load(Ordering::Acquire) {
            return None;
        }
        self.saved = data.len();
        self.data = data;
        Some(times)
    }

    pub(super) fn extend(&mut self, times: &[i64]) {
        let remaining = (MAX_FILE - self.data.len() - 8) / 8;
        self.data
            .extend(times.iter().take(remaining).flat_map(|t| t.to_le_bytes()));
    }

    // Coalesce many nearby requests, then save the final tail before idle.
    pub(super) fn finish(&mut self, source: &Path) -> io::Result<()> {
        self.written = None;
        self.save(source)
    }

    pub(super) fn save(&mut self, source: &Path) -> io::Result<()> {
        if self.data.len() <= HEADER - 8
            || self.saved == self.data.len()
            || (self.data.len() < self.saved + 8192
                && self
                    .written
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(1)))
            || !self.enabled.load(Ordering::Acquire)
            || self.key != fingerprint(source)?
        {
            return Ok(());
        }
        self.written = Some(Instant::now());
        fs::create_dir_all(self.path.parent().unwrap())?;
        // A second process or a cancelled worker may still be writing to
        // this slot. Never truncate another writer's file or publish a prefix
        // without a checksum. Races can only turn a later read into a miss.
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        let mut file = File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(&self.data)?;
            file.write_all(&checksum(&self.data).to_le_bytes())?;
            drop(file);
            if self.enabled.load(Ordering::Acquire) {
                fs::rename(&tmp, &self.path)?;
                self.saved = self.data.len();
            } else {
                fs::remove_file(&tmp)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_replaced_and_disabled_indexes_are_ignored() {
        let dir = std::env::temp_dir().join(format!("vcat-index-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("動画.mkv");
        fs::write(&source, b"sample A").unwrap();
        let enabled = Arc::new(AtomicBool::new(true));
        let fresh = || Cache::new(&source, &dir, enabled.clone()).unwrap();
        let mut original = fresh();
        let times = [0, 0, 80_000, 80_000, 200_000];
        original.extend(&times);
        original.save(&source).unwrap();
        assert_eq!(fresh().load(), Some(times.to_vec()));
        let bytes = fs::read(&original.path).unwrap();
        let mut damaged = bytes.clone();
        damaged[16] ^= 1;
        fs::write(&original.path, &damaged).unwrap();
        assert_eq!(fresh().load(), None);
        fs::write(&original.path, &bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(fresh().load(), None);
        fs::write(&original.path, &bytes).unwrap();
        let mut disabled = fresh();
        disabled.extend(&[0, 1, 2]);
        enabled.store(false, Ordering::Release);
        disabled.save(&source).unwrap();
        assert_eq!(fs::read(&original.path).unwrap(), bytes);
        assert!(Cache::new(&source, &dir, enabled.clone()).is_none());
        enabled.store(true, Ordering::Release);
        let before = fs::metadata(&source).unwrap().modified().unwrap();
        fs::write(&source, b"sample B").unwrap();
        File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(before)
            .unwrap();
        let mut replacement = fresh();
        assert_ne!(replacement.key, original.key);
        replacement.path = original.path.clone(); // Force a slot collision.
        assert_eq!(replacement.load(), None);
        replacement.extend(&vec![0; MAX_TIMES + 100]);
        replacement.save(&source).unwrap();
        assert_eq!(fs::metadata(&original.path).unwrap().len(), MAX_FILE as u64);
        fs::remove_file(original.path).unwrap();
        fs::remove_file(source).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
