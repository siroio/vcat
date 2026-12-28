use std::{
    cmp::Ordering,
    fs,
    path::{self, Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct Playlist {
    files: Vec<PathBuf>,
    index: usize,
}

impl Playlist {
    /// A direct file selection stays playable even if its directory cannot be listed.
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = path::absolute(path).map_err(|e| e.to_string())?;
        let metadata = path
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let dir = if metadata.is_dir() {
            path.as_path()
        } else if metadata.is_file() {
            path.parent().ok_or("no parent directory")?
        } else {
            return Err(format!("expected a file or folder: {}", path.display()));
        };
        let mut files = match fs::read_dir(dir) {
            Ok(entries) => entries
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    // DirEntry has the file type from enumeration on Windows.
                    let ty = entry.file_type().ok()?;
                    (is_video(&path) && (ty.is_file() || (ty.is_symlink() && path.is_file())))
                        .then_some(path)
                })
                .collect::<Vec<_>>(),
            Err(_) if metadata.is_file() => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        if metadata.is_file() && !files.contains(&path) {
            // On Windows the user can supply a different case from the directory entry.
            #[cfg(windows)]
            files.retain(|f| !f.as_os_str().eq_ignore_ascii_case(&path));
            files.push(path.clone());
        }
        if files.is_empty() {
            return Err(format!("no videos found in {}", dir.display()));
        }
        files.sort_unstable_by(|a, b| {
            fn name(p: &Path) -> &[u8] {
                p.file_name().unwrap().as_encoded_bytes()
            }
            natural(name(a), name(b)).then_with(|| a.cmp(b))
        });
        let index = if metadata.is_file() {
            files.iter().position(|p| p == &path).unwrap()
        } else {
            0
        };
        Ok(Self { files, index })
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

fn is_video(path: &Path) -> bool {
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
