//! TOML settings are saved explicitly. Playback positions use a separate, bounded file.
use crate::{Config, DEFAULT_PROFILE, Device, config::profile_name};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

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

fn table<'a>(parent: &'a mut dyn TableLike, name: &str) -> Result<&'a mut dyn TableLike, String> {
    if !parent.contains_key(name) {
        let mut child = Table::new();
        child.set_implicit(true);
        parent.insert(name, Item::Table(child));
    }
    parent
        .get_mut(name)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("{name} must be a table"))
}

fn put(root: &mut dyn TableLike, section: &str, key: &str, mut v: Value) -> Result<(), String> {
    let section_table = table(root, section)?;
    if let Some(old) = section_table.get_mut(key) {
        let value = old
            .as_value_mut()
            .ok_or_else(|| format!("invalid {section}.{key}"))?;
        *v.decor_mut() = value.decor().clone();
        *value = v;
    } else {
        section_table.insert(key, Item::Value(v));
    }
    Ok(())
}

fn persist(path: &Path, doc: DocumentMut) -> Result<Config, String> {
    let text = doc.to_string();
    let cfg = text.parse::<Config>()?;
    replace(path, &text)?;
    Ok(cfg)
}

fn config_path() -> Result<PathBuf, String> {
    Config::path().ok_or_else(|| "No configuration directory".into())
}

impl Config {
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&config_path()?, &self.profile, None)
            .map(|_| ())
    }

    /// Save the live settings in the current profile, or create and select
    /// a named copy. An existing unrelated profile cannot be overwritten.
    pub fn save_profile(&self, name: &str, baseline: &Self) -> Result<Self, String> {
        self.save_to(&config_path()?, name, Some(baseline))
    }

    fn save_to(&self, path: &Path, name: &str, baseline: Option<&Self>) -> Result<Self, String> {
        profile_name(name)?;
        let mut doc = read(path)?;
        let loaded = Self::from_document(&doc, None)?;
        let new = self.profile != name;
        let exists = loaded.profiles.iter().any(|n| n == name);
        if new && exists {
            return Err("同名のプロファイルがあります。別の名前を指定してください".into());
        }
        if !new && !exists {
            return Err("保存先のプロファイルが削除されています".into());
        }
        let before = match baseline.filter(|cfg| cfg.profile == name) {
            Some(cfg) => cfg,
            None if new => &Self::from_document(&doc, Some(DEFAULT_PROFILE))?,
            None => &Self::from_document(&doc, Some(name))?,
        };
        if name != DEFAULT_PROFILE || doc.contains_key("profile") {
            put(doc.as_table_mut(), "profile", "active", name.into())?;
        }
        let root = if name == DEFAULT_PROFILE {
            doc.as_table_mut() as &mut dyn TableLike
        } else {
            table(table(doc.as_table_mut(), "profiles")?, name)?
        };
        let mut set = |section: &str, key: &str, v: Value| put(root, section, key, v);
        set("playback", "autoplay", self.autoplay.into())?;
        set("playback", "auto_next", self.auto_next.into())?;
        set("playback", "resume", self.resume.into())?;
        set("playback", "speed", (f64::from(self.speed) / 100.).into())?;
        set("playback", "repeat", self.repeat.to_string().into())?;
        set("audio", "track", self.audio_track.to_string().into())?;
        set("audio", "layout", self.audio_layout.name().into())?;
        set(
            "audio",
            "device",
            self.audio_device.as_deref().unwrap_or("default").into(),
        )?;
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
        if new || self.step_rate != before.step_rate {
            set("frame", "step_rate", i64::from(self.step_rate).into())?;
        }
        if new || self.backstep_rate != before.backstep_rate {
            set(
                "frame",
                "backstep_rate",
                i64::from(self.backstep_rate).into(),
            )?;
        }

        // Only write inputs edited in this session. Preserve comments, original
        // key aliases, and unrelated shortcuts edited on disk since startup.
        for device in [Device::Keyboard, Device::Mouse] {
            let section = device.section();
            // The last spelling wins when a file uses aliases of the same key.
            let mut spellings = BTreeMap::new();
            if let Some(t) = root.get(section).and_then(Item::as_table_like) {
                for (key, _) in t.iter() {
                    spellings.insert(device.config_name(key)?, key.to_owned());
                }
            }
            let mut keys: BTreeSet<_> = self
                .inputs(device)
                .chain(before.inputs(device))
                .map(|(key, _)| key)
                .collect();
            if new {
                // Keep disabled defaults disabled even if the base profile
                // later restores those keys.
                keys.extend(device.defaults().iter().map(|(key, _)| *key));
            }
            for key in keys {
                let value = self.input(device, key);
                if !new && value == before.input(device, key) {
                    continue;
                }
                let spelling = spellings.get(key).map_or(key, String::as_str);
                put(
                    root,
                    section,
                    spelling,
                    value.map_or("", |b| b.text.as_str()).into(),
                )?;
            }
        }
        let mut saved = persist(path, doc)?;
        saved.plugins.clone_from(&self.plugins);
        Ok(saved)
    }

    /// Stage the selected settings before changing anything on disk. The
    /// player can reject an unavailable output or invalid track first.
    pub fn load_profile(&self, name: &str) -> Result<Self, String> {
        let mut cfg = Self::from_document(&read(&config_path()?)?, Some(name))?;
        cfg.plugins.clone_from(&self.plugins);
        Ok(cfg)
    }

    pub fn remember_profile(&self) -> Result<(), String> {
        let path = config_path()?;
        let mut doc = read(&path)?;
        let mut latest = Self::from_document(&doc, Some(&self.profile))?;
        latest.plugins.clone_from(&self.plugins);
        if &latest != self {
            return Err("適用中に設定が変更されました。もう一度お試しください".into());
        }
        if Self::from_document(&doc, None)?.profile != self.profile {
            put(
                doc.as_table_mut(),
                "profile",
                "active",
                self.profile.as_str().into(),
            )?;
            persist(&path, doc)?;
        }
        Ok(())
    }

    pub fn delete_profile(&mut self, name: &str) -> Result<(), String> {
        let path = config_path()?;
        let mut doc = read(&path)?;
        if name == DEFAULT_PROFILE
            || self.profile == name
            || Self::from_document(&doc, None)?.profile == name
        {
            return Err("標準設定と使用中のプロファイルは削除できません".into());
        }
        if table(doc.as_table_mut(), "profiles")?
            .remove(name)
            .is_none()
        {
            return Err(format!("プロファイルが見つかりません: {name}"));
        }
        self.profiles = persist(&path, doc)?.profiles;
        Ok(())
    }
}

/// A persistent review point. An occurrence distinguishes frames with identical timestamps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub time: i64,
    pub occurrence: usize,
    pub label: String,
}

impl Marker {
    fn location(file: &Path) -> Result<(PathBuf, String), String> {
        let db = Config::path()
            .ok_or("no configuration directory")?
            .with_extension("markers.toml");
        let (bytes, mtime) = stamp(file).ok_or("cannot identify the current file")?;
        let path = std::path::absolute(file).map_err(|e| e.to_string())?;
        Ok((
            db,
            format!(
                "{}|{bytes}|{mtime}",
                path.to_str().ok_or("invalid media path")?
            ),
        ))
    }
    pub fn load(file: &Path) -> Result<Vec<Self>, String> {
        let (db, key) = Self::location(file)?;
        Self::decode(&read(&db)?, &key)
    }
    fn decode(doc: &DocumentMut, key: &str) -> Result<Vec<Self>, String> {
        let Some(values) = doc.get(key) else {
            return Ok(Vec::new());
        };
        let invalid = "invalid marker list";
        let mut points = Vec::new();
        for v in values.as_array().ok_or(invalid)? {
            let row = v.as_array().ok_or(invalid)?;
            let time = row
                .get(0)
                .and_then(Value::as_integer)
                .filter(|t| *t >= 0)
                .ok_or(invalid)?;
            let occurrence = row
                .get(1)
                .and_then(Value::as_integer)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or(invalid)?;
            let label = row
                .get(2)
                .and_then(Value::as_str)
                .ok_or(invalid)?
                .to_owned();
            if row.len() != 3 || label.chars().any(char::is_control) {
                return Err(invalid.into());
            }
            points.push(Self {
                time,
                occurrence,
                label,
            });
        }
        points.sort_by_key(|p| (p.time, p.occurrence));
        Ok(points)
    }
    pub fn save(file: &Path, points: &[Self]) -> Result<(), String> {
        let (db, key) = Self::location(file)?;
        let mut doc = read(&db)?;
        Self::encode(&mut doc, &key, points);
        replace(&db, &doc.to_string())
    }
    fn encode(doc: &mut DocumentMut, key: &str, points: &[Self]) {
        if points.is_empty() {
            doc.remove(key);
            return;
        }
        let mut rows = Array::new();
        for marker in points {
            let mut row = Array::new();
            row.push(marker.time);
            row.push(marker.occurrence as i64);
            row.push(marker.label.clone());
            rows.push(row);
        }
        doc[key] = Item::Value(Value::Array(rows));
    }
}

#[cfg(test)]
#[test]
fn marked_duplicate_pts_survive_toml_and_are_scoped_to_the_file() {
    let mut doc = DocumentMut::new();
    let key = r"C:\my 日本語\A.mp4|4|5";
    let points = [0, 1].map(|occurrence| Marker {
        time: 1_234_567,
        occurrence,
        label: format!("シーン \"{occurrence}\""),
    });
    Marker::encode(&mut doc, key, &points);
    let mut parsed = doc.to_string().parse::<DocumentMut>().unwrap();
    assert_eq!(Marker::decode(&parsed, key).unwrap(), points);
    assert!(Marker::decode(&parsed, "B").unwrap().is_empty());
    Marker::encode(&mut parsed, key, &[]);
    assert!(!parsed.contains_key(key));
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
        cfg.save_to(&path, DEFAULT_PROFILE, None).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# header") && text.contains("50 # keep"));
        assert_eq!(cfg, text.parse::<Config>().unwrap());
        fs::write(&path, "invalid = [").unwrap();
        assert!(cfg.save_to(&path, DEFAULT_PROFILE, None).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "invalid = [");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn inline_profiles_preserve_unrelated_entries_and_shadowed_aliases() {
        let path = std::env::temp_dir().join(format!("vcat-inline-{}.toml", std::process::id()));
        let raw = r#"
profile = { active = "Test" }
profiles = { Test = { audio = { volume = 40 }, keybinds = { comma = "mute", "," = "play" } }, Other = { playback = { speed = 1.5 } } }
mouse = { left = "pause" } # keep
"#;
        fs::write(&path, raw).unwrap();
        let start: Config = raw.parse().unwrap();
        let mut live = start.clone();
        live.bind(Device::Keyboard, "comma", "toggle").unwrap();
        live.bind(Device::Mouse, "left", "").unwrap();
        live.bind(Device::Mouse, "ctrl+right", "mute").unwrap();
        let result = live.save_to(&path, "Test", Some(&start)).unwrap();
        assert_eq!(live, result);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("comma = \"mute\""));
        assert!(saved.contains("# keep"));
        let doc = read(&path).unwrap();
        let other = Config::from_document(&doc, Some("Other")).unwrap();
        assert_eq!(other.speed, 150);
        assert_eq!(other.input(Device::Mouse, "left").unwrap().text, "pause");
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
