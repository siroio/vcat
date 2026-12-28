//! Optional GUI smoke test for audio controls and persisted playback settings.
use std::{
    env, fs,
    os::windows::process::CommandExt,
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
        let ffmpeg = env::var_os("FFMPEG_DIR")
            .map(|p| PathBuf::from(p).join("bin/ffmpeg.exe"))
            .unwrap_or_else(|| PathBuf::from("ffmpeg.exe"));
        let result = Command::new(ffmpeg)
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
            .args(["-c:v", "ffv1", "-g", "15", "-c:a", "pcm_s16le"])
            .arg(session.dir.join("silent.mkv"))
            .creation_flags(0x08000000)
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vcat"));
        cmd.env("VCAT_INSTANCE", format!("features-{}", std::process::id()))
            .env("VCAT_CONFIG", self.dir.join("config.toml"))
            .creation_flags(0x08000000);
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
#[ignore = "opens two Windows player sessions and requires ffmpeg.exe and an audio endpoint"]
fn audio_controls_and_resume_survive_restart() {
    let mut app = Session::new();
    app.launch();
    for page in ["playback", "video", "audio", "subtitle", "keys", "off"] {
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
    app.quit();
}
