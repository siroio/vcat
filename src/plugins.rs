//! Explicitly enabled Lua 5.4 extensions. No Lua VM on the default path.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use mlua::{
    ChunkMode, Error, Function, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState,
};
use vcat_controls::{Command, Config, PluginValue, parse_command, plugin_name};

use crate::player::Snapshot;

#[derive(Default)]
pub struct Plugins {
    commands: BTreeMap<String, Callback>,
    events: Vec<(String, Callback)>,
    pub scripts: Option<Arc<Scripts>>,
}

/// Only metadata crosses to the UI. Never create a Lua VM to discover files.
pub type Scripts = BTreeMap<String, Result<Script, String>>;

#[derive(Clone, PartialEq)]
pub struct Script {
    pub defaults: BTreeMap<String, PluginValue>,
    pub labels: BTreeMap<String, String>,
    pub commands: Vec<String>,
}

impl Script {
    pub fn value<'a>(
        name: &str,
        key: &str,
        default: &'a PluginValue,
        cfg: Option<&'a Config>,
    ) -> &'a PluginValue {
        cfg.and_then(|c| c.plugin_options.get(name)?.get(key))
            // An older version of a script may have used a different type.
            .filter(|v| std::mem::discriminant(*v) == std::mem::discriminant(default))
            .unwrap_or(default)
    }
}

struct Callback {
    owner: String,
    lua: Lua,
    function: Function,
}

fn limit(lua: &Lua) -> mlua::Result<()> {
    let start = Instant::now();
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(2000),
        move |_, _| {
            if start.elapsed() > Duration::from_millis(10) {
                Err(Error::runtime("Lua callback exceeded 10 ms"))
            } else {
                Ok(VmState::Continue)
            }
        },
    )
}

impl Callback {
    fn call(
        &self,
        state: &Snapshot,
        arg: Option<&str>,
        scripts: Option<&Scripts>,
    ) -> mlua::Result<Value> {
        let t = self.lua.create_table()?;
        if let Some(Ok(script)) = scripts.and_then(|s| s.get(&self.owner))
            && !script.defaults.is_empty()
        {
            let options = self.lua.create_table()?;
            for (key, default) in &script.defaults {
                let value = Script::value(&self.owner, key, default, state.settings.as_deref());
                match value {
                    PluginValue::Boolean(v) => options.set(key.as_str(), *v)?,
                    PluginValue::Integer(v) => options.set(key.as_str(), *v)?,
                    PluginValue::Text(v) => options.set(key.as_str(), v.as_str())?,
                }
            }
            t.set("options", options)?;
        }
        t.set("file", state.file.as_str())?;
        t.set("width", state.size.0)?;
        t.set("height", state.size.1)?;
        t.set("hardware", state.hardware)?;
        t.set("position_us", state.position)?;
        t.set("duration_us", state.duration)?;
        t.set("volume", state.volume)?;
        t.set("muted", state.muted)?;
        t.set("skipped", state.skipped)?;
        t.set("cache_bytes", state.cache)?;
        t.set("marker_count", state.review.markers.len())?;
        t.set("chapter_count", state.review.chapters.len())?;
        t.set("audio_channels", state.audio_format.0)?;
        t.set("audio_rate", state.audio_format.1)?;
        t.set(
            "audio_tracks",
            self.lua
                .create_sequence_from(state.audio_labels.iter().map(String::as_str))?,
        )?;
        t.set(
            "subtitle_tracks",
            self.lua
                .create_sequence_from(state.sub_labels.iter().map(String::as_str))?,
        )?;
        if let Some(path) = &state.compare_file {
            t.set("compare_file", path.to_string_lossy().as_ref())?;
            t.set("compare_offset", state.compare_offset)?;
        }
        t.set("frame", state.frame)?;
        t.set("position", state.position as f64 / 1e6)?;
        t.set("duration", state.duration as f64 / 1e6)?;
        t.set("playing", state.playing)?;
        t.set("index", state.index)?;
        t.set("count", state.count)?;
        let span = state.review.span;
        t.set("loop_a", span.a.map(|us| us as f64 / 1e6))?;
        t.set("loop_b", span.b.map(|us| us as f64 / 1e6))?;
        t.set("loop_active", span.active)?;
        t.set("zoom", state.review.zoom)?;
        t.set("pan_x", state.review.x)?;
        t.set("pan_y", state.review.y)?;
        if let Some(pin) = state.review.reference {
            t.set("reference", pin.us as f64 / 1e6)?;
            t.set("reference_frame", pin.number)?;
            t.set("reference_occurrence", pin.occurrence)?;
            if pin.visible && !state.native_hdr_active {
                t.set(
                    "compare_mode",
                    if pin.difference_gain.is_some() {
                        "diff"
                    } else {
                        "wipe"
                    },
                )?;
                t.set("compare_gain", pin.difference_gain)?;
            }
            t.set(
                "compare",
                (pin.visible && !state.native_hdr_active).then_some(pin.split),
            )?;
        }
        t.set("indexing", state.indexing)?;
        t.set("pending_frame", state.pending_frame)?;
        t.set("indexed_frames", state.indexed)?;
        if let Some(cfg) = state.settings.as_ref() {
            t.set("profile", cfg.profile.as_str())?;
            t.set("speed", f64::from(cfg.speed) / 100.)?;
            t.set("audio_track", state.audio_track)?;
            t.set("audio_layout", cfg.audio_layout.name())?;
            t.set("audio_delay", cfg.audio_delay)?;
            t.set("subtitle_delay", cfg.subtitle_delay)?;
            t.set("repeat_mode", cfg.repeat.to_string())?;
            t.set(
                "audio_device",
                cfg.audio_device.as_deref().unwrap_or("default"),
            )?;
            t.set("subtitle", state.subtitle)?;
            t.set("subtitle_text", state.caption.as_str())?;
            t.set("hdr", state.hdr)?;
        }
        // Scoped lookups borrow a snapshot only for this callback. No eager
        // path table and no retained Arc to an entire previous playlist.
        self.lua.scope(|scope| {
            t.set(
                "file_at",
                scope.create_function(|_, i: usize| {
                    Ok(i.checked_sub(1)
                        .and_then(|n| state.playlist.as_ref()?.entries().get(n))
                        .map(|p| p.to_string_lossy().into_owned()))
                })?,
            )?;
            t.set(
                "marker_at",
                scope.create_function(|lua, i: usize| {
                    let Some(m) = i.checked_sub(1).and_then(|i| state.review.markers.get(i)) else {
                        return Ok(None);
                    };
                    let row = lua.create_table()?;
                    row.set("position", m.time as f64 / 1e6)?;
                    row.set("position_us", m.time)?;
                    row.set("occurrence", m.occurrence)?;
                    row.set("label", m.label.as_str())?;
                    Ok(Some(row))
                })?,
            )?;
            t.set(
                "chapter_at",
                scope.create_function(|lua, i: usize| {
                    let Some((time, title)) =
                        i.checked_sub(1).and_then(|i| state.review.chapters.get(i))
                    else {
                        return Ok(None);
                    };
                    let row = lua.create_table()?;
                    row.set("position", *time as f64 / 1e6)?;
                    row.set("position_us", *time)?;
                    row.set("title", title.as_str())?;
                    Ok(Some(row))
                })?,
            )?;
            limit(&self.lua)?;
            self.function.call((t, arg))
        })
    }
}

impl Plugins {
    pub fn directory() -> Result<PathBuf, String> {
        Config::path()
            .map(|path| path.with_file_name("plugins"))
            .ok_or_else(|| "設定フォルダーが見つかりません".into())
    }

    fn catalog(&mut self) -> &mut Scripts {
        Arc::make_mut(self.scripts.get_or_insert_with(Arc::default))
    }

    pub fn load(config: &Config) -> Self {
        let mut plugins = Self::default();
        if !config.plugins.is_empty()
            && let Ok(dir) = Self::directory()
        {
            for name in &config.plugins {
                if let Err(err) = plugins.add(&dir, name) {
                    diagnostic!("{err}");
                    plugins.catalog().insert(name.clone(), Err(err));
                }
            }
        }
        plugins
    }

    /// Replace all active VMs only after the last script has been checked.
    pub fn reload(&mut self, config: &Config) -> Result<(), String> {
        let dir = Self::directory()?;
        let mut staged = Self::default();
        for name in &config.plugins {
            staged.add(&dir, name)?;
        }
        *self = staged;
        Ok(())
    }

    pub fn names(&self) -> String {
        self.commands.keys().cloned().collect::<Vec<_>>().join("\n")
    }

    pub fn listens_to(&self, event: &str) -> bool {
        self.events.iter().any(|(name, _)| name == event)
    }

    fn add(&mut self, dir: &Path, name: &str) -> Result<(), String> {
        let path = dir.join(format!("{}.lua", plugin_name(name)?));
        let source = fs::read_to_string(&path).map_err(|e| format!("{name}.lua: {e}"))?;
        self.register(&source, name)
            .map_err(|e| format!("{name}.lua: {e}"))
    }

    pub fn set_enabled(
        &mut self,
        cfg: &mut Config,
        name: String,
        enable: bool,
    ) -> Result<(), String> {
        let index = cfg
            .plugins
            .iter()
            .position(|p| p.eq_ignore_ascii_case(&name));
        if enable && index.is_none() {
            if let Err(error) = self.add(&Self::directory()?, &name) {
                self.catalog().insert(name, Err(error.clone()));
                return Err(error);
            }
            cfg.plugins.push(name);
        } else if !enable && let Some(index) = index {
            let id = cfg.plugins.remove(index);
            self.commands.retain(|_, callback| callback.owner != id);
            self.events.retain(|(_, callback)| callback.owner != id);
            self.catalog().remove(&id);
        }
        Ok(())
    }

    pub fn set_option(
        &self,
        cfg: &mut Config,
        name: String,
        key: String,
        input: Option<String>,
    ) -> Result<(), String> {
        if let Some(input) = input {
            let default = self
                .scripts
                .as_ref()
                .and_then(|all| all.get(&name)?.as_ref().ok()?.defaults.get(&key))
                .ok_or_else(|| format!("有効な設定がありません: {name}.{key}"))?;
            let value = default.parse_input(&input)?;
            cfg.plugin_options
                .entry(name)
                .or_default()
                .insert(key, value);
        } else if let Some(values) = cfg.plugin_options.get_mut(&name) {
            values.remove(&key);
            if values.is_empty() {
                cfg.plugin_options.remove(&name);
            }
        }
        Ok(())
    }

    fn register(&mut self, source: &str, name: &str) -> mlua::Result<()> {
        let lua = Lua::new_with(
            StdLib::MATH | StdLib::STRING | StdLib::TABLE | StdLib::UTF8,
            LuaOptions::default(),
        )?;
        lua.set_memory_limit(8 * 1024 * 1024)?;
        // Plugins are trusted, local code. Keep the API small and bound
        // accidental loops. This is not a security boundary.
        for key in [
            "load",
            "dofile",
            "loadfile",
            "pcall",
            "xpcall",
            "collectgarbage",
            "setmetatable",
        ] {
            lua.globals().raw_remove(key)?;
        }
        limit(&lua)?;
        let exports: Table = lua
            .load(source)
            .set_name(name)
            .set_mode(ChunkMode::Text)
            .eval()?;
        let mut defaults = BTreeMap::new();
        if let Some(options) = exports.get::<Option<Table>>("options")? {
            for pair in options.pairs::<Value, Value>() {
                let (Value::String(key), value) = pair? else {
                    return Err(Error::runtime("option keys must be strings"));
                };
                let key = key.to_str()?;
                plugin_name(&key).map_err(Error::runtime)?;
                let value = match value {
                    Value::Boolean(v) => PluginValue::Boolean(v),
                    Value::Integer(n) => PluginValue::Integer(n),
                    Value::String(text) => PluginValue::Text(
                        PluginValue::text(&text.to_str()?)
                            .map_err(Error::runtime)?
                            .to_owned(),
                    ),
                    _ => {
                        return Err(Error::runtime(
                            "expected a boolean, integer or string in options",
                        ));
                    }
                };
                defaults.insert(key.to_owned(), value);
            }
        }
        let mut labels = BTreeMap::new();
        if let Some(titles) = exports.get::<Option<Table>>("option_labels")? {
            for pair in titles.pairs::<String, String>() {
                let (key, label) = pair?;
                if !defaults.contains_key(&key) || label.trim().is_empty() {
                    return Err(Error::runtime(format!("invalid option label: {key}")));
                }
                PluginValue::text(&label).map_err(Error::runtime)?;
                labels.insert(key, label);
            }
        }
        let mut callbacks = Vec::new();
        let mut commands = BTreeMap::new();
        if let Some(table) = exports.get::<Option<Table>>("commands")? {
            for item in table.pairs::<String, Function>() {
                let (key, function) = item?;
                if key.contains(' ') {
                    return Err(Error::runtime(
                        "spaces are not allowed in a plugin command name",
                    ));
                }
                parse_command(&format!("plugin {key}")).map_err(Error::runtime)?;
                if self.commands.contains_key(&key) {
                    return Err(Error::runtime(format!("duplicate command: {key}")));
                }
                commands.insert(
                    key,
                    Callback {
                        owner: name.into(),
                        lua: lua.clone(),
                        function,
                    },
                );
            }
        }
        if let Some(table) = exports.get::<Option<Table>>("events")? {
            for item in table.pairs::<String, Function>() {
                let (key, function) = item?;
                if !matches!(
                    key.as_str(),
                    "open"
                        | "play"
                        | "pause"
                        | "step"
                        | "seek"
                        | "eof"
                        | "compare"
                        | "markers"
                        | "audio-recovered"
                        | "video-recovered"
                        | "audio"
                        | "subtitle"
                ) {
                    return Err(Error::runtime(format!("unknown event: {key}")));
                }
                callbacks.push((
                    key,
                    Callback {
                        owner: name.into(),
                        lua: lua.clone(),
                        function,
                    },
                ));
            }
        }
        self.catalog().insert(
            name.into(),
            Ok(Script {
                defaults,
                labels,
                commands: commands.keys().cloned().collect(),
            }),
        );
        self.events.extend(callbacks);
        self.commands.extend(commands);
        Ok(())
    }

    pub fn run(&self, invocation: &str, state: &Snapshot) -> Result<Vec<Command>, String> {
        let (name, arg) = invocation
            .split_once(' ')
            .map_or((invocation, None), |(name, arg)| (name, Some(arg)));
        let callback = self
            .commands
            .get(name)
            .ok_or_else(|| format!("unknown plugin command: {name}"))?;
        let value = callback
            .call(state, arg, self.scripts.as_deref())
            .map_err(|e| e.to_string())?;
        let mut commands = Vec::new();
        let mut push = |value: Value| -> Result<(), String> {
            let Value::String(text) = value else {
                return Err("expected a command string".into());
            };
            if text.as_bytes().len() > 16_384 {
                return Err("plugin command is too long".into());
            }
            let command = parse_command(&text.to_str().map_err(|e| e.to_string())?)?;
            if matches!(
                command,
                Command::Plugin(_)
                    | Command::EnablePlugin(..)
                    | Command::PluginOption(..)
                    | Command::ReloadPlugins
                    | Command::Quit
            ) {
                return Err("plugins cannot call or reload plugins or quit".into());
            }
            if matches!(
                commands.last(),
                Some(Command::Review(vcat_controls::Review::FrameSeek(_)))
            ) {
                return Err("frame-seek must be last in a Lua command list".into());
            }
            commands.push(command);
            Ok(())
        };
        match value {
            Value::Nil => (),
            Value::Table(list) => {
                let len = list.raw_len();
                if len > 16 {
                    return Err("a plugin may return up to 16 commands".into());
                }
                for key in list.pairs::<Value, Value>() {
                    if !matches!(key.map_err(|e| e.to_string())?.0, Value::Integer(i) if i > 0 && i <= len as i64)
                    {
                        return Err("Lua commands must form a dense array starting at 1".into());
                    }
                }
                for i in 1..=len {
                    push(list.raw_get(i).map_err(|e| e.to_string())?)?;
                }
            }
            value => push(value)?,
        }
        Ok(commands)
    }

    pub fn notify(&mut self, name: &str, state: &Snapshot) {
        self.events.retain(|(key, callback)| {
            if key == name
                && let Err(err) = callback.call(state, None, self.scripts.as_deref())
            {
                diagnostic!("Disabled {key} handler: {err}");
                return false;
            }
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_options_are_typed_current_and_private_to_each_script() {
        let mut p = Plugins::default();
        p.register(
            r#"return { options = {frames = 5, direction = true, caption = "A"},
            commands = {skip = function(s)
                local n = s.options.frames
                if not s.options.direction then n = -n end
                s.options.frames = 999
                return {"mark " .. s.options.caption, "frame-step " .. n}
            end}}"#,
            "jump",
        )
        .unwrap();
        p.register(
            r#"return { options = {frames = 2},
            commands = {other = function(s)
                assert(s.options.caption == nil)
                return "frame-step " .. s.options.frames
            end}}"#,
            "other",
        )
        .unwrap();
        let mut state = Snapshot::default();
        assert_eq!(p.run("skip", &state).unwrap()[1], Command::Step(5));
        state.settings = Some(std::sync::Arc::new(
            r#"plugins.options.jump = {frames=7, direction=false, caption='テイク 1'}"#
                .parse()
                .unwrap(),
        ));
        let expected = vec![parse_command("mark テイク 1").unwrap(), Command::Step(-7)];
        assert_eq!(p.run("skip", &state).unwrap(), expected);
        assert_eq!(p.run("skip", &state).unwrap(), expected);
        assert_eq!(p.run("other", &state).unwrap(), [Command::Step(2)]);
    }

    #[test]
    fn malformed_option_declarations_never_register_commands() {
        let mut p = Plugins::default();
        for value in [
            "{x={}}",
            "{x=function() end}",
            "{['bad.key']=1}",
            "{[1]=2}",
            "{x=1}, option_labels={unknown='test'}",
        ] {
            let source =
                format!("return {{ options={value}, commands={{ test=function() end }} }}");
            assert!(p.register(&source, "invalid").is_err(), "{value}");
            assert!(p.names().is_empty());
        }
    }

    #[test]
    fn step_sample_accepts_overrides_without_reloading_its_vm() {
        let mut plugins = Plugins::default();
        plugins
            .register(include_str!("../examples/step.lua"), "step")
            .unwrap();
        let script = plugins.scripts.as_ref().unwrap()["step"].as_ref().unwrap();
        assert_eq!(script.labels["frames"], "移動コマ数");
        let mut state = Snapshot::default();
        assert_eq!(plugins.run("skip", &state).unwrap(), [Command::Step(10)]);
        state.settings = Some(
            r#"plugins.options.step = {frames=6, backward=true, marker='見直し'}"#
                .parse::<Config>()
                .unwrap()
                .into(),
        );
        assert_eq!(
            plugins.run("skip", &state).unwrap(),
            [Command::Step(-6), parse_command("mark 見直し").unwrap()]
        );
    }

    #[test]
    fn callbacks_use_current_state_and_can_return_a_builtin_command() {
        let mut p = Plugins::default();
        p.register(include_str!("../examples/review.lua"), "review")
            .unwrap();
        let mut state = Snapshot {
            position: 1_250_000,
            ..Snapshot::default()
        };
        assert_eq!(p.run("mark", &state), Ok(vec![]));
        state.position = 2_000_000;
        assert_eq!(p.run("jump", &state), Ok(vec![Command::Seek(1_250_000)]));
        p.notify("open", &state);
        assert_eq!(p.run("jump", &state), Ok(vec![]));
        assert!(p.run("bad", &state).is_err());
    }

    #[test]
    fn review_commands_see_the_exact_loop_and_index_state() {
        let mut p = Plugins::default();
        p.register(
            r#"return {commands={again=function(s)
            if s.loop_active and s.zoom == 175 and s.indexing then
                return "frame-seek " .. s.pending_frame
            end
            if s.loop_a and s.loop_b then return "loop on" end
            return "loop a"
        end}}"#,
            "review",
        )
        .unwrap();
        let mut s = Snapshot::default();
        assert_eq!(
            p.run("again", &s).unwrap(),
            vec![parse_command("loop a").unwrap()]
        );
        let info = std::sync::Arc::make_mut(&mut s.review);
        info.span.a = Some(0);
        info.span.b = Some(2_000_000);
        info.zoom = 175;
        assert_eq!(
            p.run("again", &s).unwrap(),
            vec![parse_command("loop on").unwrap()]
        );
        std::sync::Arc::make_mut(&mut s.review).span.active = true;
        s.indexing = true;
        s.pending_frame = Some(12);
        assert_eq!(
            p.run("again", &s).unwrap(),
            vec![parse_command("frame-seek 12").unwrap()]
        );
    }

    #[test]
    fn command_lists_are_bounded_and_checked_before_execution() {
        let mut p = Plugins::default();
        p.register(
            r#"return {commands={
            empty=function() return {} end,
            list=function(s, arg)
                assert(s.marker_at(1).label == "カット")
                assert(s.chapter_at(1).title == "章")
                assert(s.marker_at(0) == nil)
                return {"pause","mark " .. arg, "frame-seek 1"}
            end,
            sparse=function() return {[2]="play"} end,
            keys=function() return {a="play"} end,
            recursive=function() return {"pause", "plugin list"} end,
            reload=function() return "plugins reload" end,
            enable=function() return "plugins enable untrusted" end,
            options=function() return "plugins set other key value" end,
            bad=function() return {"frame-seek 4", "mark"} end,
            long=function() local a = {} for i=1,17 do a[i]="play" end return a end
        }}"#,
            "batch",
        )
        .unwrap();
        let mut s = Snapshot::default();
        let info = std::sync::Arc::make_mut(&mut s.review);
        info.markers = vec![vcat_controls::Marker {
            time: 0,
            occurrence: 0,
            label: "カット".into(),
        }]
        .into();
        info.chapters = vec![(0, "章".to_string())].into();
        assert_eq!(p.run("empty", &s), Ok(vec![]));
        assert_eq!(
            p.run("list 新規 4", &s).unwrap(),
            vec![
                Command::Pause,
                parse_command("mark 新規 4").unwrap(),
                parse_command("frame-seek 1").unwrap()
            ]
        );
        for name in [
            "sparse",
            "keys",
            "recursive",
            "reload",
            "enable",
            "options",
            "bad",
            "long",
        ] {
            assert!(p.run(name, &s).is_err(), "{name}");
        }
    }

    #[test]
    fn plugin_errors_and_loops_are_contained() {
        let mut p = Plugins::default();
        assert!(p.register("while true do end", "loop").is_err());
        assert!(
            p.register("return { events = { typo = function() end } }", "bad")
                .is_err()
        );
        p.register(
            r#"return {commands={
            again=function() return 'plugin again' end,
            fail=function() error('test') end,
            ok=function() return 'frame-step -5' end
        }}"#,
            "test",
        )
        .unwrap();
        let s = Snapshot::default();
        assert!(p.run("again", &s).is_err());
        assert!(p.run("fail", &s).is_err());
        assert_eq!(p.run("ok", &s), Ok(vec![Command::Step(-5)]));
    }
}
