//! Optional GUI and CLI test. The player and all helpers use a private control pipe.
#![cfg(windows)]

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
    player: Option<Child>,
}

impl Session {
    fn new() -> Self {
        let dir = env::temp_dir().join(format!("vcat 字幕テスト {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self { dir, player: None }
    }

    fn vcat(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vcat"));
        command
            .env("VCAT_INSTANCE", format!("captions-{}", std::process::id()))
            .env("VCAT_CONFIG", self.dir.join("config.toml"))
            .creation_flags(0x08000000); // CREATE_NO_WINDOW for helper consoles.
        command
    }

    fn start(&mut self) {
        fs::write(
            self.dir.join("config.toml"),
            "playback.autoplay=false\nvideo.hwdec='no'\n",
        )
        .unwrap();
        fs::write(
            self.dir.join("第2話 動画.srt"),
            concat!(
                "1\n00:00:00,000 --> 00:00:01,000\n冒頭\n\n",
                "2\n00:00:01,000 --> 00:00:01,800\n次の字幕\n\n",
                "3\n00:00:01,100 --> 00:00:01,700\n重なる行\n\n",
                "4\n00:00:02,500 --> 00:00:04,000\n終盤\n",
            ),
        )
        .unwrap();
        fs::write(
            self.dir.join("第2話 動画.ja.vtt"),
            "WEBVTT\n\n00:00.000 --> 00:04.000\n言語付き字幕\n",
        )
        .unwrap();
        fs::write(
            self.dir.join("追加 字幕.ass"),
            concat!(
                "[Script Info]\nScriptType: v4.00+\n[Events]\n",
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                "Dialogue: 0,0:00:01.00,0:00:03.80,Default,,0,0,0,,{\\i1}追加\\N二行目\n",
            ),
        )
        .unwrap();
        let embedded = self.dir.join("source.srt");
        fs::write(
            &embedded,
            concat!(
                "1\n00:00:00,000 --> 00:00:02,000\n内蔵前半\n\n",
                "2\n00:00:02,000 --> 00:00:04,000\n内蔵後半\n",
            ),
        )
        .unwrap();

        let video = self.dir.join("第2話 動画.mkv");
        fs::write(self.dir.join("第3話 動画.mkv"), b"broken").unwrap();
        let ffmpeg = env::var_os("FFMPEG_DIR")
            .map(|dir| PathBuf::from(dir).join("bin/ffmpeg.exe"))
            .unwrap_or_else(|| "ffmpeg.exe".into());
        let output = Command::new(ffmpeg)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=320x180:r=25:d=4",
                "-i",
            ])
            .arg(embedded)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:s:0",
                "-an",
                "-c:v",
                "mpeg4",
                "-g",
                "10",
                "-c:s",
                "srt",
                "-metadata:s:s:0",
                "language=jpn",
            ])
            .arg(&video)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        self.player = Some(
            self.vcat()
                .arg(video)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        self.wait_for("state", "paused");
    }

    fn ctl(&self, args: &[&str]) -> String {
        let out = self.vcat().arg("ctl").args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Only the CLI's final newline is framing. Preserve actual cue line breaks and tabs.
        let text = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
        text.strip_suffix('\n').unwrap_or(&text).to_owned()
    }

    fn wait_for(&mut self, key: &str, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(
                self.player.as_mut().unwrap().try_wait().unwrap().is_none(),
                "player exited"
            );
            let out = self.vcat().args(["ctl", "get", key]).output().unwrap();
            let value = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
            if out.status.success() && value.strip_suffix('\n').unwrap_or(&value) == expected {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected {key}={expected:?}, got {value:?}, stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut player) = self.player.take()
            && player.try_wait().ok().flatten().is_none()
        {
            let _ = self.vcat().args(["ctl", "quit"]).output();
            for _ in 0..50 {
                if player.try_wait().ok().flatten().is_some() {
                    break;
                }
                sleep(Duration::from_millis(40));
            }
            let _ = player.kill();
            let _ = player.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
#[ignore = "launches a Windows desktop player and requires ffmpeg.exe"]
fn paused_text_follows_track_selection_delay_and_seeks() {
    let mut session = Session::new();
    session.start();
    session.ctl(&["subtitle", "auto"]);
    session.wait_for("subtitle-text", "冒頭");
    assert_eq!(session.ctl(&["get", "subtitle"]), "1");
    let tracks = session.ctl(&["get", "subtitle-tracks"]);
    let labels: Vec<_> = tracks.lines().collect();
    assert_eq!(labels.len(), 3, "{tracks}");
    assert_eq!(labels[0], "1\t第2話 動画.srt");
    assert_eq!(labels[1], "2\t第2話 動画.ja.vtt");
    assert!(
        labels[2].starts_with("3\t") && labels[2].contains("jpn"),
        "{tracks}"
    );

    // Delay changes the active cue even with playback paused on the same frame.
    session.ctl(&["seek", "1.04"]);
    session.wait_for("subtitle-text", "次の字幕");
    let position = session.ctl(&["get", "position"]);
    session.ctl(&["subtitle-delay", "200"]);
    session.wait_for("subtitle-text", "冒頭");
    assert_eq!(session.ctl(&["get", "position"]), position);
    session.ctl(&["seek", "1.4"]);
    session.wait_for("subtitle-text", "次の字幕\n重なる行");
    session.ctl(&["subtitle-delay", "0"]);

    session.ctl(&["subtitle", "off"]);
    assert_eq!(session.ctl(&["get", "subtitle-text"]), "");
    session.ctl(&["subtitle", "2"]);
    session.wait_for("subtitle-text", "言語付き字幕");
    session.ctl(&["subtitle", "3"]);
    session.wait_for("subtitle-text", "内蔵前半");
    session.ctl(&["seek", "3.2"]);
    session.wait_for("subtitle-text", "内蔵後半");
    session.ctl(&["subtitle", "1"]);
    session.wait_for("subtitle-text", "終盤");

    let extra = session.dir.join("追加 字幕.ass");
    session.ctl(&["subtitle-add", extra.to_str().unwrap()]);
    session.wait_for("subtitle-text", "追加\n二行目");
    assert_eq!(session.ctl(&["get", "subtitle"]), "4");
    session.ctl(&["seek", "0"]);
    session.wait_for("subtitle-text", "");
    session.ctl(&["subtitle", "auto"]);
    session.wait_for("subtitle-text", "冒頭");
    assert_eq!(session.ctl(&["get", "state"]), "paused");

    // A failed playlist transition must leave no cues or tracks from episode 2.
    let next = session.vcat().args(["ctl", "next"]).output().unwrap();
    assert!(!next.status.success());
    assert_eq!(session.ctl(&["get", "subtitle-text"]), "");
    assert_eq!(session.ctl(&["get", "subtitle-tracks"]), "");
    session.ctl(&["prev"]);
    session.wait_for("subtitle-text", "冒頭");
}
