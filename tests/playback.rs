//! Optional end-to-end test. Runs a real GPUI player on an isolated control pipe.
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

struct Player {
    process: Child,
    dir: PathBuf,
}

fn vcat() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vcat"));
    cmd.env("VCAT_INSTANCE", format!("smoke-{}", std::process::id()))
        .creation_flags(0x08000000); // CREATE_NO_WINDOW suppresses the helper console.
    cmd
}

impl Player {
    fn ctl(&self, args: &[&str]) -> String {
        let out = vcat().arg("ctl").args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }
    fn get(&self, name: &str) -> String {
        self.ctl(&["get", name])
    }

    fn wait_for(&mut self, key: &str, value: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            assert!(self.process.try_wait().unwrap().is_none(), "player exited");
            let out = vcat().args(["ctl", "get", key]).output().unwrap();
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == value {
                return;
            }
            sleep(Duration::from_millis(30));
        }
        panic!("expected {key}={value}, got {}", self.ctl(&["status"]));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if self.process.try_wait().ok().flatten().is_none() {
            let _ = vcat().args(["ctl", "quit"]).output();
            for _ in 0..50 {
                if self.process.try_wait().ok().flatten().is_some() {
                    break;
                }
                sleep(Duration::from_millis(40));
            }
            // Only the test's own child can be terminated here.
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
        for path in [
            "第2話 動画.mp4",
            "第10話 動画.mp4",
            "sparse.mkv",
            "duplicate.mkv",
            "config.toml",
            "config.positions.toml",
            "config.markers.toml",
            "確認用 72.png",
            "plugins/review.lua",
        ] {
            let _ = fs::remove_file(self.dir.join(path));
        }
        let _ = fs::remove_dir(self.dir.join("plugins"));
        let _ = fs::remove_dir(&self.dir);
    }
}

fn generate(output: &Path, options: &[&str]) {
    let ffmpeg = env::var_os("FFMPEG_DIR")
        .map(|p| PathBuf::from(p).join("bin/ffmpeg.exe"))
        .unwrap_or_else(|| PathBuf::from("ffmpeg.exe"));
    let result = Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=25:d=4",
        ])
        .args(options)
        .arg(output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "launches a Windows desktop player and requires ffmpeg.exe"]
fn controls_seek_rewind_and_file_boundaries() {
    let dir = env::temp_dir().join(format!("vcat playback {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("plugins")).unwrap();
    fs::write(
        dir.join("plugins/review.lua"),
        include_str!("../examples/review.lua"),
    )
    .unwrap();
    let config = dir.join("config.toml");
    fs::write(
        &config,
        "playback.autoplay=false\ncache.frame_limit_mib=0\nplugins.enabled=['review']\n",
    )
    .unwrap();

    let first = dir.join("第2話 動画.mp4");
    generate(&first, &["-c:v", "mpeg4", "-bf", "2", "-g", "12"]);
    fs::copy(&first, dir.join("第10話 動画.mp4")).unwrap();
    let process = vcat()
        .env("VCAT_CONFIG", &config)
        .arg(&first)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut player = Player { process, dir };
    player.wait_for("count", "2");
    assert_eq!(player.get("file"), first.to_string_lossy());
    assert_eq!(player.get("frame"), "1");
    player.ctl(&["frame-step", "40"]);
    assert_eq!(player.get("frame"), "41");
    player.ctl(&["plugin", "mark"]);
    player.ctl(&["frame-step", "-14"]);
    assert_eq!(player.get("cache-bytes"), "0");
    assert_eq!(player.get("frame"), "27");
    assert_eq!(player.get("position"), "1.040000");
    player.ctl(&["plugin", "jump"]);
    assert_eq!(player.get("frame"), "41");
    player.ctl(&["volume", "43"]);
    player.ctl(&["mute"]);
    assert_eq!(player.get("muted"), "true");
    player.ctl(&["volume-up"]);
    assert_eq!(player.get("volume"), "48");
    assert_eq!(player.get("muted"), "false");

    // A fresh, unindexed absolute jump must finish before the next CLI
    // command. Shell pipelines must never save the old picture.
    player.ctl(&["frame-seek", "72"]);
    let still = player.dir.join("確認用 72.png");
    player.ctl(&["snapshot", still.to_str().unwrap()]);
    assert_eq!(player.get("pending-frame"), "0");
    assert_eq!(player.get("frame"), "72");
    assert_eq!(player.get("position"), "2.840000");
    assert_eq!(&fs::read(&still).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    player.ctl(&["mark", "フレーム 72"]);
    player.ctl(&["frame-step", "-30"]);
    assert_eq!(player.get("frame"), "42");
    player.ctl(&["mark-go", "1"]);
    assert_eq!(player.get("frame"), "72");
    player.ctl(&["seek", "3.2"]);
    // A previous, unrelated error must not poison a new index request.
    let out = vcat()
        .args(["ctl", "playlist-select", "50"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(player.get("frame"), "81");
    let out = vcat().args(["ctl", "frame-seek", "200"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(player.get("frame"), "81");

    player.ctl(&["seek", "3.95"]);
    player.ctl(&["play"]);
    player.wait_for("index", "2");
    player.ctl(&["repeat", "all"]);
    player.ctl(&["seek", "3.95"]);
    player.wait_for("index", "1");
    player.ctl(&["repeat", "one"]);
    player.ctl(&["seek", "3.95"]);
    player.wait_for("refills", "2");
    assert_eq!(player.get("index"), "1");
    assert_eq!(player.get("state"), "playing");
    player.ctl(&["pause"]);

    // With zero history every reverse step forces a real seek. Even a
    // predecessor further away than the prefetch window must be retained.
    for (name, filter, expected) in [
        (
            "sparse.mkv",
            "select='not(mod(n,25))'",
            [0, 1000000, 2000000, 3000000],
        ),
        ("duplicate.mkv", "setpts=floor(N/2)*2", [0, 0, 80000, 80000]),
    ] {
        let path = player.dir.join(name);
        generate(
            &path,
            &["-vf", filter, "-fps_mode", "passthrough", "-c:v", "ffv1"],
        );
        player.ctl(&["open", path.to_str().unwrap()]);
        for index in [1, 2, 3, 2, 1, 0, 1, 2, 3] {
            let prior: usize = player.get("frame").parse().unwrap();
            player.ctl(&["frame-step", if index + 1 > prior { "1" } else { "-1" }]);
            assert_eq!(player.get("frame"), (index + 1).to_string(), "{name}");
            assert_eq!(
                player.get("position"),
                format!("{:.6}", expected[index] as f64 / 1e6),
                "{name}"
            );
        }
    }
}
