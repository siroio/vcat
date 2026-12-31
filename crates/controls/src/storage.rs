//! TOML settings are saved explicitly. Playback positions use a separate, bounded file.
use crate::{Config, DEFAULT_PROFILE, Device, config::profile_name};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

#[cfg(test)]
mod concurrency;

fn read(path: &Path) -> Result<DocumentMut, String> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

// A writer must hold the reservation from the read through the atomic rename.
// Locking the target itself would leave waiters holding the old file.
fn edit(path: &Path) -> Result<(fs::File, DocumentMut), String> {
    fn reserve(path: &Path) -> io::Result<fs::File> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        #[cfg(windows)]
        let attempt = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
            let lock = path.with_added_extension("vcat-lock");
            let mut options = fs::OpenOptions::new();
            // Only our newly created file is ever marked for deletion. Windows
            // releases it even if the process exits without closing the player.
            options
                .write(true)
                .create_new(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
            move || options.open(&lock)
        };
        #[cfg(not(windows))]
        let attempt = || {
            let dir = fs::File::open(parent)?;
            dir.try_lock().map_err(io::Error::from)?;
            Ok::<_, io::Error>(dir)
        };
        let start = Instant::now();
        loop {
            match attempt() {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::AlreadyExists
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::PermissionDenied
                    ) && start.elapsed() < Duration::from_secs(1) =>
                {
                    std::thread::sleep(Duration::from_millis(2))
                }
                result => return result,
            }
        }
    }
    let guard = reserve(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((guard, read(path)?))
}

fn replace(path: &Path, text: &str) -> Result<(), String> {
    fn write(path: &Path, text: &str) -> io::Result<()> {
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

pub(crate) fn put(
    root: &mut dyn TableLike,
    section: &str,
    key: &str,
    mut v: Value,
) -> Result<(), String> {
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
    /// Persist just the mixer controls on a clean shutdown. No writes while
    /// dragging the volume slider, and no side effects on unsaved settings.
    pub fn remember_audio(&self, before: &Self) -> Result<(), String> {
        if !self.options.remember_volume
            || (self.volume, self.muted) == (before.volume, before.muted)
        {
            return Ok(());
        }
        self.remember_audio_to(&config_path()?, before)
    }

    fn remember_audio_to(&self, path: &Path, before: &Self) -> Result<(), String> {
        let (_guard, mut doc) = edit(path)?;
        let disk = Self::from_document(&doc, Some(&self.profile))?;
        if !disk.options.remember_volume || self.profile != before.profile {
            return Ok(());
        }
        // An older player must not revert a newer change by another instance.
        let volume = self.volume != before.volume && disk.volume == before.volume;
        let muted = self.muted != before.muted && disk.muted == before.muted;
        if !volume && !muted {
            return Ok(());
        }
        let root = if self.profile == DEFAULT_PROFILE {
            doc.as_table_mut() as &mut dyn TableLike
        } else {
            table(table(doc.as_table_mut(), "profiles")?, &self.profile)?
        };
        if volume {
            put(root, "audio", "volume", i64::from(self.volume).into())?;
        }
        if muted {
            put(root, "audio", "muted", self.muted.into())?;
        }
        persist(path, doc).map(|_| ())
    }

    fn use_live_plugins(&mut self, live: &Config) {
        self.plugins.clone_from(&live.plugins);
        self.plugin_options.clone_from(&live.plugin_options);
    }

    // These settings are global. A profile can never turn on new scripts.
    fn save_plugins(
        &self,
        doc: &mut DocumentMut,
        before: &Config,
        disk: &Config,
    ) -> Result<(), String> {
        if self.plugins != before.plugins {
            if disk.plugins != before.plugins && disk.plugins != self.plugins {
                return Err(
                    "他のプレイヤーがプラグイン一覧を変更しました。再起動して確認してください"
                        .into(),
                );
            }
            let names = self.plugins.iter().map(String::as_str).collect::<Array>();
            put(
                doc.as_table_mut(),
                "plugins",
                "enabled",
                Value::Array(names),
            )?;
        }
        if self.plugin_options == before.plugin_options {
            return Ok(());
        }
        let plugins = table(doc.as_table_mut(), "plugins")?;
        let options = table(plugins, "options")?;
        for (name, fields) in &self.plugin_options {
            for (key, value) in fields {
                if before.plugin_options.get(name).and_then(|t| t.get(key)) == Some(value) {
                    continue;
                }
                let val = match value {
                    crate::PluginValue::Integer(n) => Value::from(*n),
                    crate::PluginValue::Boolean(b) => Value::from(*b),
                    crate::PluginValue::Text(s) => Value::from(s.as_str()),
                };
                put(options, name, key, val)?;
            }
        }
        for (name, fields) in &before.plugin_options {
            if let Some(dest) = options.get_mut(name).and_then(Item::as_table_like_mut) {
                for key in fields.keys() {
                    if !self
                        .plugin_options
                        .get(name)
                        .is_some_and(|t| t.contains_key(key))
                    {
                        dest.remove(key);
                    }
                }
                if dest.is_empty() {
                    options.remove(name);
                }
            }
        }
        Ok(())
    }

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
        let (_guard, mut doc) = edit(path)?;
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
        let full = new || baseline.is_none() || doc.is_empty();
        if !full && loaded.profile == name && baseline == Some(self) {
            let mut saved = loaded;
            saved.use_live_plugins(self);
            return Ok(saved);
        }
        self.save_plugins(&mut doc, baseline.unwrap_or(&loaded), &loaded)?;
        if name != DEFAULT_PROFILE || doc.contains_key("profile") {
            put(doc.as_table_mut(), "profile", "active", name.into())?;
        }
        let root = if name == DEFAULT_PROFILE {
            doc.as_table_mut() as &mut dyn TableLike
        } else {
            table(table(doc.as_table_mut(), "profiles")?, name)?
        };
        // New profiles capture the full current state. Saving an existing
        // profile only changes settings edited by this player since loading.
        macro_rules! set {
            ($field:ident, $section:literal, $key:literal, $value:expr) => {
                if full || self.$field != before.$field {
                    put(root, $section, $key, ($value).into())?;
                }
            };
        }
        set!(autoplay, "playback", "autoplay", self.autoplay);
        set!(auto_next, "playback", "auto_next", self.auto_next);
        set!(resume, "playback", "resume", self.resume);
        set!(speed, "playback", "speed", f64::from(self.speed) / 100.);
        set!(repeat, "playback", "repeat", self.repeat.to_string());
        set!(audio_track, "audio", "track", self.audio_track.to_string());
        set!(audio_layout, "audio", "layout", self.audio_layout.name());
        set!(
            audio_device,
            "audio",
            "device",
            self.audio_device.as_deref().unwrap_or("default")
        );
        set!(
            audio_delay,
            "audio",
            "delay_ms",
            i64::from(self.audio_delay)
        );
        set!(volume, "audio", "volume", i64::from(self.volume));
        set!(muted, "audio", "muted", self.muted);
        set!(
            subtitle_track,
            "subtitle",
            "track",
            self.subtitle_track.to_string()
        );
        set!(
            subtitle_delay,
            "subtitle",
            "delay_ms",
            i64::from(self.subtitle_delay)
        );
        set!(
            subtitle_size,
            "subtitle",
            "size",
            i64::from(self.subtitle_size)
        );
        set!(
            hwdec,
            "video",
            "hwdec",
            if self.hwdec { "auto" } else { "no" }
        );
        set!(
            tone_mapping,
            "video",
            "tone_mapping",
            if self.tone_mapping { "auto" } else { "off" }
        );
        set!(native_hdr, "video", "native_hdr", self.native_hdr);
        set!(
            frame_limit_mib,
            "cache",
            "frame_limit_mib",
            self.frame_limit_mib as i64
        );
        set!(step_rate, "frame", "step_rate", i64::from(self.step_rate));
        set!(
            backstep_rate,
            "frame",
            "backstep_rate",
            i64::from(self.backstep_rate)
        );

        self.options.save(root, &before.options, full)?;
        // Merge edits per codec. A reset must mask the default profile's
        // decoder even when a caller cleared its local map altogether.
        for (section, current, previous) in [
            ("video", &self.video_decoders, &before.video_decoders),
            ("audio", &self.audio_decoders, &before.audio_decoders),
        ] {
            let codecs: BTreeSet<_> = current.keys().chain(previous.keys()).collect();
            for codec in codecs {
                if full || current.get(codec) != previous.get(codec) {
                    let decoder = current.get(codec).map_or("auto", String::as_str);
                    put(table(root, section)?, "decoders", codec, decoder.into())?;
                }
            }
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
        saved.use_live_plugins(self);
        Ok(saved)
    }

    /// Stage the selected settings before changing anything on disk. The
    /// player can reject an unavailable output or invalid track first.
    pub fn load_profile(&self, name: &str) -> Result<Self, String> {
        let mut cfg = Self::from_document(&read(&config_path()?)?, Some(name))?;
        cfg.use_live_plugins(self);
        Ok(cfg)
    }

    pub fn remember_profile(&self) -> Result<(), String> {
        let path = config_path()?;
        let (_guard, mut doc) = edit(&path)?;
        let mut latest = Self::from_document(&doc, Some(&self.profile))?;
        latest.use_live_plugins(self);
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
        let (_guard, mut doc) = edit(&path)?;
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
        Self::update(file, |current| {
            if current == points {
                return false;
            }
            current.clear();
            current.extend_from_slice(points);
            true
        })
        .map(drop)
    }
    /// Edit the latest list, including other players' markers. Return true
    /// from the callback when the list needs to be written back.
    pub fn update(
        file: &Path,
        change: impl FnOnce(&mut Vec<Self>) -> bool,
    ) -> Result<Vec<Self>, String> {
        let (db, key) = Self::location(file)?;
        let (_guard, mut doc) = edit(&db)?;
        let mut points = Self::decode(&doc, &key)?;
        if change(&mut points) {
            Self::encode(&mut doc, &key, &points);
            replace(&db, &doc.to_string())?;
        }
        Ok(points)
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
        let (_guard, mut doc) = edit(path)?;
        let previous = doc.remove(key);
        if position > 0 {
            let Some((len, mtime)) = stamp(file) else {
                return Ok(());
            };
            let fields = [position, len, mtime];
            if previous
                .as_ref()
                .and_then(Item::as_array)
                .is_some_and(|values| values.iter().map(Value::as_integer).eq(fields.map(Some)))
            {
                return Ok(());
            }
            let mut values = Array::new();
            for n in fields {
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
    fn a_stale_player_cannot_reenable_scripts_disabled_elsewhere() {
        let path =
            std::env::temp_dir().join(format!("vcat-plugin-conflict-{}.toml", std::process::id()));
        let before = "plugins.enabled = ['first']".parse::<Config>().unwrap();
        let edited = "plugins.enabled = ['first', 'second']"
            .parse::<Config>()
            .unwrap();
        let disk = "plugins.enabled = []";
        fs::write(&path, disk).unwrap();
        assert!(
            edited
                .save_to(&path, DEFAULT_PROFILE, Some(&before))
                .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), disk);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn plugin_edits_are_global_and_survive_profile_saves() {
        let path = std::env::temp_dir().join(format!("vcat-plugins-{}.toml", std::process::id()));
        let start = r#"
profile.active = "Review"
profiles.Review.plugins.enabled = ["not-consented"]
plugins.enabled = ["existing"] # keep
plugins.options.existing.name = "セリフ"
"#;
        let before = start.parse::<Config>().unwrap();
        let edited = r#"
profile.active = "Review"
profiles.Review.plugins.enabled = ["not-consented"]
plugins.enabled = ["existing", "steps"]
plugins.options.existing.name = "セリフ"
plugins.options.steps.frames = -4
plugins.options.steps.pause = true
"#
        .parse::<Config>()
        .unwrap();
        fs::write(&path, start.replace("セリフ", "同時変更")).unwrap();
        edited.save_to(&path, "Review", Some(&before)).unwrap();
        let stored = fs::read_to_string(&path).unwrap();
        let doc = read(&path).unwrap();
        assert_eq!(doc["plugins"]["enabled"].as_array().unwrap().len(), 2);
        assert_eq!(
            doc["plugins"]["options"]["steps"]["frames"].as_integer(),
            Some(-4)
        );
        assert_eq!(
            doc["plugins"]["options"]["steps"]["pause"].as_bool(),
            Some(true)
        );
        assert_eq!(
            doc["plugins"]["options"]["existing"]["name"].as_str(),
            Some("同時変更")
        );
        assert!(stored.contains("# keep"));
        let default = Config::from_document(&doc, Some(DEFAULT_PROFILE)).unwrap();
        assert_eq!(default.plugins, ["existing", "steps"]);
        before.save_to(&path, "Review", Some(&edited)).unwrap();
        let doc = read(&path).unwrap();
        assert!(
            doc["plugins"]["options"]
                .get("steps")
                .is_none_or(|t| t.get("frames").is_none())
        );
        assert_eq!(
            Config::from_document(&doc, None).unwrap().plugins,
            ["existing"]
        );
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
