//! Optional GUI smoke test for audio controls and persisted playback settings.
mod support;

use std::{
    env, fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

struct Session {
    dir: PathBuf,
    child: Option<Child>,
}

impl Session {
    fn new() -> Self {
        let dir = env::temp_dir().join(format!("vcat features {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let session = Self { dir, child: None };
        fs::write(session.dir.join("config.toml"), "playback.autoplay=false\n").unwrap();

        // 30 fps puts 1.5 s exactly on a frame boundary. Both audio tracks
        // are silent even if the system playback device is at full volume.
        let result = support::ffmpeg()
            .args(["-v", "error", "-nostdin"])
            .args(["-f", "lavfi", "-i", "color=s=320x180:r=30:d=12"])
            .args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=12"])
            .args(["-f", "lavfi", "-i", "anullsrc=r=44100:cl=mono:d=12"])
            .args(["-map", "0:v", "-map", "1:a", "-map", "2:a"])
            .args([
                "-metadata:s:a:0",
                "title=Original",
                "-metadata:s:a:1",
                "title=Commentary",
            ])
            .args([
                "-c:v",
                "ffv1",
                "-g",
                "15",
                "-c:a:0",
                "aac",
                "-c:a:1",
                "pcm_s16le",
            ])
            .arg(session.dir.join("silent.mkv"))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        session
    }

    fn vcat(&self) -> Command {
        let mut cmd = support::player();
        cmd.env("VCAT_INSTANCE", format!("features-{}", std::process::id()))
            .env("VCAT_CONFIG", self.dir.join("config.toml"));
        cmd
    }

    fn launch(&mut self) {
        assert!(self.child.is_none());
        self.child = Some(
            self.vcat()
                .arg(self.dir.join("silent.mkv"))
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                panic!("player exited during startup: {status}");
            }
            let out = self.vcat().args(["ctl", "get", "state"]).output().unwrap();
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "paused" {
                return;
            }
            assert!(Instant::now() < until, "player did not pause: {out:?}");
            sleep(Duration::from_millis(40));
        }
    }

    fn ctl(&self, args: &[&str]) -> String {
        let out = self.vcat().arg("ctl").args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn expect(&self, name: &str, value: &str) {
        assert_eq!(self.ctl(&["get", name]), value, "get {name}");
    }

    fn quit(&mut self) {
        self.ctl(&["quit"]);
        let until = Instant::now() + Duration::from_secs(8);
        let child = self.child.as_mut().unwrap();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "player exit: {status}");
                self.child = None;
                return;
            }
            assert!(Instant::now() < until, "player did not quit");
            sleep(Duration::from_millis(40));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // On a failed assertion, only clean up the child and directory created here.
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(files) = fs::read_dir(&self.dir) {
            for file in files.flatten() {
                let _ = fs::remove_file(file.path());
            }
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

#[test]
#[ignore = "opens player sessions and requires FFmpeg and an audio endpoint"]
fn audio_controls_and_resume_survive_restart() {
    let mut app = Session::new();
    app.launch();
    app.ctl(&["volume", "14"]);
    app.ctl(&["mute"]);
    app.ctl(&["speed", "1.75"]);
    app.ctl(&["seek", "1.5"]);
    app.quit();
    app.launch();
    // A regular close remembers audio, without storing other unsaved settings.
    app.expect("volume", "14");
    app.expect("muted", "true");
    app.expect("speed", "1.00");
    app.expect("position", "0.000000");
    app.expect("resume", "false");
    app.ctl(&["set", "audio.unmute_on_adjust", "off"]);
    app.ctl(&["set", "audio.volume_step", "2"]);
    app.ctl(&["volume-up"]);
    app.expect("volume", "16");
    app.expect("muted", "true");
    app.ctl(&["set", "playback.speed_step", "5"]);
    app.ctl(&["speed-down"]);
    app.expect("speed", "0.95");
    app.ctl(&["set", "subtitle.color", "amber"]);
    app.ctl(&["set", "playback.seek_seconds", "2"]);
    app.ctl(&["seek-forward"]);
    app.expect("position", "2.000000");
    app.ctl(&["seek-backward"]);
    app.expect("position", "0.000000");
    app.ctl(&["step-rate", "24"]);
    for page in [
        "playback",
        "video",
        "audio",
        "decoders",
        "mixer",
        "subtitle",
        "keys",
        "interface",
        "updates",
        "profiles",
        "off",
    ] {
        app.ctl(&["settings", page]);
        sleep(Duration::from_millis(100));
        app.expect("state", "paused");
    }
    let tracks = app.ctl(&["get", "audio-tracks"]);
    let lines: Vec<_> = tracks.lines().collect();
    assert_eq!(lines.len(), 2, "{tracks}");
    for (line, number, title) in [(lines[0], "1", "Original"), (lines[1], "2", "Commentary")] {
        let (id, label) = line.split_once('\t').expect("track number and label");
        assert_eq!(id, number);
        assert!(label.contains(title), "{label}");
    }

    app.ctl(&["seek", "1.5"]);
    app.expect("position", "1.500000");
    app.expect("video-codec", "ffv1");
    app.expect("audio-codec", "aac");
    assert!(app.ctl(&["get", "decoders"]).contains("aac_fixed"));
    app.ctl(&["set", "video.decoders.ffv1", "cpu"]);
    app.ctl(&["set", "video.threads", "1"]);
    app.expect("video-threads", "1");
    app.ctl(&["set", "audio.decoders.aac", "aac_fixed"]);
    app.expect("audio-decoder", "aac_fixed");
    // Bad requests must not change either the live decoder or the saved choice.
    for (name, value) in [
        ("audio.decoders.aac", "mp3"),
        ("video.decoders.ffv1", "h264"),
    ] {
        let reply = app
            .vcat()
            .args(["ctl", "set", name, value])
            .output()
            .unwrap();
        assert!(!reply.status.success());
    }
    app.expect("audio-decoder", "aac_fixed");
    app.expect("video.decoders.ffv1", "cpu");
    app.ctl(&["set", "audio.sample_rate", "44100"]);
    app.ctl(&["set", "audio.buffer_ms", "120"]);
    app.ctl(&["set", "audio.balance", "-25"]);
    app.ctl(&["set", "audio.stereo", "swap"]);
    app.ctl(&["set", "audio.bass_db", "4"]);
    app.expect("audio-rate", "44100");
    app.expect("audio-decoder", "aac_fixed");
    app.expect("position", "1.500000");
    app.expect("audio-device", "default");
    let devices = app.ctl(&["get", "audio-devices"]);
    let (device, name) = devices.lines().next().unwrap().split_once('\t').unwrap();
    assert!(!device.is_empty() && !name.is_empty());
    app.ctl(&["audio-device", device]);
    app.expect("audio-device", device);
    app.expect("position", "1.500000");
    app.ctl(&["audio-device", "default"]);
    app.expect("audio-device", "default");
    app.ctl(&["speed", "2.0"]);
    app.expect("speed", "2.00");
    for (selection, active) in [("1", "1"), ("2", "2"), ("off", "0"), ("2", "2")] {
        app.ctl(&["audio-track", selection]);
        app.expect("audio-track", active);
        app.expect("position", "1.500000");
    }
    app.expect("audio-decoder", "pcm_s16le");
    app.ctl(&["audio-delay", "200"]);
    app.expect("audio-delay", "200");
    app.ctl(&["resume", "on"]);
    app.ctl(&["save-settings"]);
    app.quit();

    app.launch();
    app.expect("position", "1.500000");
    app.expect("speed", "2.00");
    app.expect("audio-track", "2");
    app.expect("audio-delay", "200");
    app.expect("audio.volume_step", "2");
    app.expect("audio.stereo", "swap");
    app.expect("audio.balance", "-25");
    app.expect("audio.bass_db", "4");
    app.expect("audio.buffer_ms", "120");
    app.expect("audio-rate", "44100");
    app.expect("video-threads", "1");
    app.ctl(&["audio-track", "1"]);
    app.expect("audio-decoder", "aac_fixed");
    app.expect("position", "1.500000");
    app.expect("subtitle.color", "amber");
    app.expect("step-rate", "24");
    app.ctl(&["set", "audio.remember_volume", "off"]);
    app.ctl(&["save-settings"]);
    app.ctl(&["volume", "5"]);
    app.ctl(&["mute"]);
    app.quit();
    app.launch();
    app.expect("volume", "16");
    app.expect("muted", "true");
    app.quit();
}
