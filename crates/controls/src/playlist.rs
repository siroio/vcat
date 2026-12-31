#[cfg(target_os = "macos")]
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::{
    cmp::Ordering,
    fs,
    path::{self, Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    files: Arc<Vec<PathBuf>>,
    index: usize,
}

fn path_with_metadata(path: &Path) -> Result<(PathBuf, fs::Metadata), String> {
    let path = path::absolute(path).map_err(|e| e.to_string())?;
    let metadata = path
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, metadata))
}

impl Playlist {
    /// Start a single file without enumerating its directory or filtering its extension.
    /// Call [`Playlist::open`] on the current path in a worker to add siblings later.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let (path, metadata) = path_with_metadata(path)?;
        if !metadata.is_file() {
            return Err(format!("expected a file: {}", path.display()));
        }
        Ok(Self {
            files: Arc::new(vec![path]),
            index: 0,
        })
    }

    /// A direct file selection stays playable even if its directory cannot be listed.
    pub fn open(path: &Path) -> Result<Self, String> {
        let (path, metadata) = path_with_metadata(path)?;
        let dir = if metadata.is_dir() {
            path.as_path()
        } else if metadata.is_file() {
            path.parent().ok_or("no parent directory")?
        } else {
            return Err(format!("expected a file or folder: {}", path.display()));
        };
        // APFS can resolve several spellings of the same file (including
        // composed and decomposed Japanese names). Reuse the directory's
        // inode data, without a stat for every sibling or following symlinks.
        #[cfg(target_os = "macos")]
        let selected = if metadata.is_file() && is_video(&path) {
            path.symlink_metadata().ok().map(|m| m.ino())
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        let mut disk_name = None;
        let mut files = match fs::read_dir(dir) {
            Ok(entries) => entries
                .flatten()
                .filter_map(|entry| {
                    let candidate = entry.path();
                    // DirEntry has the file type from enumeration on Windows.
                    let ty = entry.file_type().ok()?;
                    if !is_video(&candidate)
                        || !(ty.is_file() || (ty.is_symlink() && candidate.is_file()))
                    {
                        return None;
                    }
                    #[cfg(target_os = "macos")]
                    if selected == Some(entry.ino()) && candidate != path {
                        disk_name = Some(candidate.clone());
                    }
                    Some(candidate)
                })
                .collect::<Vec<_>>(),
            Err(_) if metadata.is_file() => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        if metadata.is_file() && !files.contains(&path) {
            // On Windows the user can supply a different case from the directory entry.
            #[cfg(windows)]
            files.retain(|f| !f.as_os_str().eq_ignore_ascii_case(&path));
            #[cfg(target_os = "macos")]
            if let Some(actual) = disk_name {
                // Sort by the on-disk name before restoring the input spelling.
                // Combining characters must not move the selection out of order.
                sort_files(&mut files);
                let index = files.iter().position(|p| *p == actual).unwrap();
                files[index] = path;
                return Ok(Self {
                    files: Arc::new(files),
                    index,
                });
            }
            files.push(path.clone());
        }
        if files.is_empty() {
            return Err(format!("no videos found in {}", dir.display()));
        }
        sort_files(&mut files);
        let index = if metadata.is_file() {
            files.iter().position(|p| p == &path).unwrap()
        } else {
            0
        };
        Ok(Self {
            files: Arc::new(files),
            index,
        })
    }

    pub fn entries(&self) -> &[PathBuf] {
        &self.files
    }

    /// Snapshots share the same list until an edit is made.
    pub fn same_order(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.files, &other.files)
    }

    fn check(&self, n: usize) -> Result<usize, String> {
        n.checked_sub(1)
            .filter(|i| *i < self.len())
            .ok_or_else(|| "playlist index out of range".into())
    }
    pub fn select(&mut self, n: usize) -> Result<(), String> {
        self.index = self.check(n)?;
        Ok(())
    }
    pub fn move_entry(&mut self, from: usize, to: usize) -> Result<(), String> {
        let (a, b) = (self.check(from)?, self.check(to)?);
        if a == b {
            return Ok(());
        }
        let files = Arc::make_mut(&mut self.files);
        let item = files.remove(a);
        files.insert(b, item);
        self.index = if self.index == a {
            b
        } else if a < self.index && self.index <= b {
            self.index - 1
        } else if b <= self.index && self.index < a {
            self.index + 1
        } else {
            self.index
        };
        Ok(())
    }
    pub fn remove_entry(&mut self, n: usize) -> Result<(), String> {
        let index = self.check(n)?;
        if index == self.index {
            return Err("select another video before removing the current entry".into());
        }
        Arc::make_mut(&mut self.files).remove(index);
        self.index -= usize::from(index < self.index);
        Ok(())
    }
    pub fn reverse(&mut self) {
        self.index = self.len() - 1 - self.index;
        Arc::make_mut(&mut self.files).reverse();
    }
    pub fn sort(&mut self) {
        let file = self.current().to_path_buf();
        sort_files(Arc::make_mut(&mut self.files).as_mut_slice());
        self.index = self.entries().iter().position(|f| *f == file).unwrap();
    }

    pub fn current(&self) -> &Path {
        &self.files[self.index]
    }
    pub fn len(&self) -> usize {
        self.files.len()
    }
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
    pub fn index(&self) -> usize {
        self.index
    }
    pub fn rewind(&mut self) -> &Path {
        self.index = 0;
        self.current()
    }

    pub fn next_file(&mut self) -> Option<&Path> {
        if self.index + 1 >= self.files.len() {
            return None;
        }
        self.index += 1;
        Some(self.current())
    }

    pub fn prev_file(&mut self) -> Option<&Path> {
        self.index = self.index.checked_sub(1)?;
        Some(self.current())
    }
}

fn sort_files(files: &mut [PathBuf]) {
    fn name(p: &Path) -> &[u8] {
        p.file_name().unwrap_or_default().as_encoded_bytes()
    }
    files.sort_unstable_by(|a, b| natural(name(a), name(b)).then_with(|| a.cmp(b)));
}

fn is_video(path: &Path) -> bool {
    // AppleDouble metadata files on external drives mirror the movie extension.
    #[cfg(target_os = "macos")]
    if path
        .file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b"._"))
    {
        return false;
    }
    const FORMATS: &[&str] = &[
        "mkv", "mp4", "mov", "m4v", "avi", "webm", "wmv", "flv", "3gp", "3g2", "ts", "m2ts", "mts",
        "m2v", "mpg", "mpeg", "vob", "ogv", "asf", "divx", "f4v", "mxf", "ivf", "rm", "rmvb",
    ];
    path.extension()
        .is_some_and(|ext| FORMATS.iter().any(|s| ext.eq_ignore_ascii_case(s)))
}

// Compare digit runs by significant length first, so very long numbers cannot overflow.
fn natural(mut a: &[u8], mut b: &[u8]) -> Ordering {
    fn number<'a>(s: &mut &'a [u8]) -> &'a [u8] {
        let end = s
            .iter()
            .position(|c| !c.is_ascii_digit())
            .unwrap_or(s.len());
        let (digits, rest) = s.split_at(end);
        *s = rest;
        let start = digits.iter().position(|&c| c != b'0').unwrap_or(end);
        &digits[start..]
    }
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        let cmp = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (x, y) = (number(&mut a), number(&mut b));
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        } else {
            a = &a[1..];
            b = &b[1..];
            x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase())
        };
        if cmp != Ordering::Equal {
            return cmp;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_has_no_integer_limit() {
        assert_eq!(natural(b"s9e10", b"S9e2"), Ordering::Greater);
        assert_eq!(natural(b"1", b"00001"), Ordering::Equal);
        assert_eq!(
            natural(b"9", b"123456789012345678901234567890"),
            Ordering::Less
        );
    }

    #[test]
    fn queue_edits_preserve_playing_file_and_old_ui_snapshots() {
        let list = Playlist {
            files: Arc::new(["1", "2", "10", "11"].map(PathBuf::from).to_vec()),
            index: 1,
        };
        for a in 1..=4 {
            for b in 1..=4 {
                let mut changed = list.clone();
                assert!(list.same_order(&changed));
                changed.move_entry(a, b).unwrap();
                assert_eq!(changed.current(), Path::new("2"));
                assert_eq!(changed.entries()[b - 1], list.entries()[a - 1]);
                changed.reverse();
                assert_eq!(changed.current(), Path::new("2"));
                changed.sort();
                assert_eq!(changed.entries(), list.entries());
                assert!(changed.remove_entry(2).is_err());
                changed.remove_entry(1).unwrap();
                assert_eq!(changed.current(), Path::new("2"));
                assert_eq!(list.len(), 4);
                assert!(changed.move_entry(0, 1).is_err());
                assert!(changed.select(4).is_err());
            }
        }
    }

    #[test]
    fn single_file_selection_defers_siblings_and_preserves_the_current_path() {
        let dir = std::env::temp_dir().join(format!("vcat-single-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let selected = dir.join("第2話.data");
        assert!(Playlist::from_file(&dir).is_err());
        assert!(Playlist::from_file(&selected).is_err());
        for name in ["第1話.mov", "第2話.data", "第3話.data", "第10話.mp4"] {
            fs::write(dir.join(name), []).unwrap();
        }
        let movie = Playlist::from_file(&dir.join("第10話.mp4")).unwrap();
        assert_eq!((movie.len(), movie.index()), (1, 0));
        assert!(movie.current().ends_with("第10話.mp4"));

        // A direct file selection is independent of the extension filter for siblings.
        let mut single = Playlist::from_file(&selected).unwrap();
        assert_eq!((single.len(), single.index()), (1, 0));
        assert_eq!(single.current(), path::absolute(&selected).unwrap());
        assert!(single.next_file().is_none());
        assert!(single.prev_file().is_none());

        let mut expanded = Playlist::open(single.current()).unwrap();
        assert_eq!(expanded.current(), single.current());
        assert_eq!((expanded.len(), expanded.index()), (3, 1));
        assert!(expanded.prev_file().unwrap().ends_with("第1話.mov"));
        assert_eq!(expanded.next_file(), Some(single.current()));
        assert!(expanded.next_file().unwrap().ends_with("第10話.mp4"));
        assert!(expanded.next_file().is_none());
        assert!(expanded.current().ends_with("第10話.mp4"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn finder_sidecars_and_alternate_spellings_do_not_repeat_a_clip() {
        let dir = std::env::temp_dir().join(format!("vcat-finder-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let movie = dir.join("ビデオ10.MOV");
        let second = dir.join("ビデオ2.mov");
        let alias = dir.join("ヒ\u{3099}テ\u{3099}オ10.mov");
        fs::write(&movie, []).unwrap();
        fs::write(&second, []).unwrap();
        fs::write(dir.join("._ビデオ10.MOV"), []).unwrap();
        assert_eq!(Playlist::open(&dir).unwrap().len(), 2);
        if alias.exists() {
            let list = Playlist::open(&alias).unwrap();
            assert_eq!(list.current(), alias);
            assert_eq!((list.len(), list.index()), (2, 1));
        } else {
            // A case-sensitive volume can have two distinct files here.
            fs::write(&alias, []).unwrap();
            assert_eq!(Playlist::open(&alias).unwrap().len(), 3);
            fs::remove_file(&alias).unwrap();
        }
        std::os::unix::fs::symlink(&movie, dir.join("link.mov")).unwrap();
        assert_eq!(Playlist::open(&movie).unwrap().len(), 3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folder_and_selected_file_share_an_order_without_wrapping() {
        let dir = std::env::temp_dir().join(format!("vcat-playlist-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("nested.mp4")).unwrap();
        assert!(Playlist::open(&dir).is_err());
        for name in [
            "第10話.mkv",
            "第2話.MP4",
            "第1話.mov",
            "notes.txt",
            "nested.mp4/sub.mp4",
        ] {
            fs::write(dir.join(name), []).unwrap();
        }
        let list = Playlist::open(&dir).unwrap();
        assert_eq!(list.len(), 3);
        assert!(list.current().ends_with("第1話.mov"));
        let mut list = Playlist::open(&dir.join("第2話.MP4")).unwrap();
        assert_eq!(list.index(), 1);
        assert!(list.next_file().unwrap().ends_with("第10話.mkv"));
        assert!(list.next_file().is_none());
        assert!(list.prev_file().unwrap().ends_with("第2話.MP4"));
        assert!(list.prev_file().unwrap().ends_with("第1話.mov"));
        assert!(list.prev_file().is_none());
        assert_eq!(list.index(), 0);
        fs::remove_dir_all(dir).unwrap();
    }
}
