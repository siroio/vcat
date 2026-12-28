//! TOML settings are saved explicitly. Playback positions use a separate, bounded file.
use crate::Config;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use toml_edit::{Array, DocumentMut, Item, Table, Value};

fn read(path: &Path) -> Result<DocumentMut, String> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn replace(path: &Path, text: &str) -> Result<(), String> {
    fn write(path: &Path, text: &str) -> io::Result<()> {
        let parent = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = file
            .write_all(text.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        let result = result.and_then(|_| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

impl Config {
    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or("No configuration directory")?;
        self.save_to(&path)
    }
    fn save_to(&self, path: &Path) -> Result<(), String> {
        let mut doc = read(path)?;
        let mut set = |section: &str, key: &str, mut v: Value| -> Result<(), String> {
            if !doc.contains_key(section) {
                doc[section] = Item::Table(Table::new());
            }
            let table = doc[section]
                .as_table_like_mut()
                .ok_or_else(|| format!("{section} must be a table"))?;
            if let Some(old) = table.get_mut(key) {
                let value = old
                    .as_value_mut()
                    .ok_or_else(|| format!("invalid {section}.{key}"))?;
                *v.decor_mut() = value.decor().clone();
                *value = v;
            } else {
                table.insert(key, Item::Value(v));
            }
            Ok(())
        };
        set("playback", "autoplay", self.autoplay.into())?;
        set("playback", "auto_next", self.auto_next.into())?;
        set("playback", "resume", self.resume.into())?;
        set("playback", "speed", (f64::from(self.speed) / 100.).into())?;
        set("playback", "repeat", self.repeat.to_string().into())?;
        set("audio", "track", self.audio_track.to_string().into())?;
        set("audio", "delay_ms", i64::from(self.audio_delay).into())?;
        set("audio", "volume", i64::from(self.volume).into())?;
        set("audio", "muted", self.muted.into())?;
        set("subtitle", "track", self.subtitle_track.to_string().into())?;
        set(
            "subtitle",
            "delay_ms",
            i64::from(self.subtitle_delay).into(),
        )?;
        set("subtitle", "size", i64::from(self.subtitle_size).into())?;
        set(
            "video",
            "hwdec",
            Value::from(if self.hwdec { "auto" } else { "no" }),
        )?;
        set(
            "video",
            "tone_mapping",
            Value::from(if self.tone_mapping { "auto" } else { "off" }),
        )?;
        set("video", "native_hdr", self.native_hdr.into())?;
        set(
            "cache",
            "frame_limit_mib",
            (self.frame_limit_mib as i64).into(),
        )?;
        let text = doc.to_string();
        text.parse::<Config>()?;
        replace(path, &text)
    }
}

#[derive(Default)]
pub struct Positions {
    path: Option<PathBuf>,
}

fn stamp(file: &Path) -> Option<(i64, i64)> {
    let meta = fs::metadata(file).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((
        i64::try_from(meta.len()).ok()?,
        i64::try_from(modified.as_nanos()).ok()?,
    ))
}
impl Positions {
    pub fn new() -> Self {
        Self {
            path: Config::path().map(|p| p.with_extension("positions.toml")),
        }
    }
    pub fn lookup(&self, file: &Path) -> Option<i64> {
        let doc = read(self.path.as_ref()?).ok()?;
        let values = doc.get(file.to_str()?)?.as_array()?;
        let (len, mtime) = stamp(file)?;
        if values.get(1)?.as_integer()? != len || values.get(2)?.as_integer()? != mtime {
            return None;
        }
        values.get(0)?.as_integer().filter(|us| *us > 0)
    }
    /// Re-read on the infrequent write path so different instances do not
    /// replace the entire history with a snapshot taken at startup.
    pub fn save(&self, file: &Path, position: i64) -> Result<(), String> {
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        let Some(key) = file.to_str() else {
            return Ok(());
        };
        let mut doc = read(path)?;
        let previous = doc.remove(key);
        if position > 0 {
            let Some((len, mtime)) = stamp(file) else {
                return Ok(());
            };
            let mut values = Array::new();
            for n in [position, len, mtime] {
                values.push(n);
            }
            doc[key] = Item::Value(Value::Array(values));
        } else if previous.is_none() {
            return Ok(());
        }
        while doc.len() > 200 {
            let oldest = doc.iter().next().unwrap().0.to_string();
            doc.remove(&oldest);
        }
        replace(path, &doc.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_preserves_comments_keybindings_and_plugin_sections() {
        let path = std::env::temp_dir().join(format!("vcat-edit-{}.toml", std::process::id()));
        fs::write(
            &path,
            "# header\n[audio]\nvolume = 20 # keep\n[keybinds]\nk='play'\n[plugins]\nenabled=['review']\n",
        )
        .unwrap();
        let mut cfg = fs::read_to_string(&path)
            .unwrap()
            .parse::<Config>()
            .unwrap();
        cfg.volume = 50;
        cfg.speed = 125;
        cfg.subtitle_delay = 350;
        cfg.save_to(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# header") && text.contains("50 # keep"));
        assert_eq!(cfg, text.parse::<Config>().unwrap());
        fs::write(&path, "invalid = [").unwrap();
        assert!(cfg.save_to(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "invalid = [");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn completed_or_replaced_files_do_not_resume() {
        let file = std::env::temp_dir().join(format!("vcat 動画 {}.mp4", std::process::id()));
        let path = file.with_extension("positions.toml");
        let p = Positions {
            path: Some(path.clone()),
        };
        fs::write(&file, "a").unwrap();
        p.save(&file, 12345).unwrap();
        assert_eq!(p.lookup(&file), Some(12345));
        fs::write(&file, "replaced").unwrap();
        assert_eq!(p.lookup(&file), None);
        p.save(&file, 600).unwrap();
        p.save(&file, 0).unwrap();
        assert_eq!(p.lookup(&file), None);
        fs::remove_file(file).unwrap();
        fs::remove_file(path).unwrap();
    }
}
