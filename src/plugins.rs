//! Explicitly enabled Lua 5.4 extensions. No Lua VM on the default path.
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    time::{Duration, Instant},
};

use mlua::{ChunkMode, Error, Function, HookTriggers, Lua, LuaOptions, StdLib, Table, VmState};
use vcat_controls::{Command, Config, parse_command};

use crate::player::Snapshot;

#[derive(Default)]
pub struct Plugins {
    commands: BTreeMap<String, Callback>,
    events: Vec<(String, Callback)>,
}

struct Callback {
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
    fn call(&self, state: &Snapshot) -> mlua::Result<Option<String>> {
        let t = self.lua.create_table()?;
        t.set("file", state.file.as_str())?;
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
            t.set(
                "compare",
                (pin.visible && !state.native_hdr_active).then_some(pin.split),
            )?;
        }
        t.set("indexing", state.indexing)?;
        t.set("pending_frame", state.pending_frame)?;
        t.set("indexed_frames", state.indexed)?;
        if let Some(cfg) = state.settings.as_ref() {
            t.set("speed", f64::from(cfg.speed) / 100.)?;
            t.set("audio_track", state.audio_track)?;
            t.set(
                "audio_device",
                cfg.audio_device.as_deref().unwrap_or("default"),
            )?;
            t.set("subtitle", state.subtitle)?;
            t.set("subtitle_text", state.caption.as_str())?;
            t.set("hdr", state.hdr)?;
        }
        limit(&self.lua)?;
        self.function.call(t)
    }
}

impl Plugins {
    pub fn load(config: &Config) -> Self {
        let mut plugins = Self::default();
        if let Some(path) = Config::path() {
            let dir = path.with_file_name("plugins");
            for name in &config.plugins {
                let file = dir.join(format!("{name}.lua"));
                if let Err(err) = plugins.add(&file) {
                    eprintln!("{}: {err}", file.display());
                }
            }
        }
        plugins
    }

    fn add(&mut self, path: &Path) -> mlua::Result<()> {
        let source = fs::read_to_string(path)?;
        self.register(&source, &path.to_string_lossy())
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
        let mut callbacks = Vec::new();
        let mut commands = BTreeMap::new();
        if let Some(table) = exports.get::<Option<Table>>("commands")? {
            for item in table.pairs::<String, Function>() {
                let (key, function) = item?;
                parse_command(&format!("plugin {key}")).map_err(Error::runtime)?;
                if self.commands.contains_key(&key) {
                    return Err(Error::runtime(format!("duplicate command: {key}")));
                }
                commands.insert(
                    key,
                    Callback {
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
                    "open" | "play" | "pause" | "step" | "seek" | "eof"
                ) {
                    return Err(Error::runtime(format!("unknown event: {key}")));
                }
                callbacks.push((
                    key,
                    Callback {
                        lua: lua.clone(),
                        function,
                    },
                ));
            }
        }
        self.events.extend(callbacks);
        self.commands.extend(commands);
        Ok(())
    }

    pub fn run(&self, name: &str, state: &Snapshot) -> Result<Option<Command>, String> {
        let callback = self
            .commands
            .get(name)
            .ok_or_else(|| format!("unknown plugin command: {name}"))?;
        let Some(text) = callback.call(state).map_err(|err| err.to_string())? else {
            return Ok(None);
        };
        match parse_command(&text)? {
            Command::Plugin(_) | Command::Quit => {
                Err("plugins cannot invoke another plugin or quit".into())
            }
            command => Ok(Some(command)),
        }
    }

    pub fn notify(&mut self, name: &str, state: &Snapshot) {
        self.events.retain(|(key, callback)| {
            if key == name
                && let Err(err) = callback.call(state)
            {
                eprintln!("Disabled {key} handler: {err}");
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
    fn callbacks_use_current_state_and_can_return_a_builtin_command() {
        let mut p = Plugins::default();
        p.register(include_str!("../examples/review.lua"), "review")
            .unwrap();
        let mut state = Snapshot {
            position: 1_250_000,
            ..Snapshot::default()
        };
        assert_eq!(p.run("mark", &state), Ok(None));
        state.position = 2_000_000;
        assert_eq!(p.run("jump", &state), Ok(Some(Command::Seek(1_250_000))));
        p.notify("open", &state);
        assert_eq!(p.run("jump", &state), Ok(None));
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
            Some(parse_command("loop a").unwrap())
        );
        let info = std::sync::Arc::make_mut(&mut s.review);
        info.span.a = Some(0);
        info.span.b = Some(2_000_000);
        info.zoom = 175;
        assert_eq!(
            p.run("again", &s).unwrap(),
            Some(parse_command("loop on").unwrap())
        );
        std::sync::Arc::make_mut(&mut s.review).span.active = true;
        s.indexing = true;
        s.pending_frame = Some(12);
        assert_eq!(
            p.run("again", &s).unwrap(),
            Some(parse_command("frame-seek 12").unwrap())
        );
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
        assert_eq!(p.run("ok", &s), Ok(Some(Command::Step(-5))));
    }
}
