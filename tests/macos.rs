//! Native macOS smoke test. Run from a logged-in session with a Metal display.
#![cfg(target_os = "macos")]

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const FILES: [&str; 3] = ["第1話 動画.mp4", "第2話 動画.mp4", "第10話 動画.mp4"];

fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(25));
    }
}

// A launcher that fails to forward an open may itself become a GUI process.
// Bound its lifetime, too, and only kill our own children if a check fails.
struct Process(Child);

impl Process {
    fn start(cmd: &mut Command) -> Self {
        Self(cmd.stdin(Stdio::null()).spawn().unwrap())
    }

    fn wait(&mut self) -> ExitStatus {
        until("process exit", || self.0.try_wait().unwrap())
    }

    fn finish(&mut self) {
        let status = self.wait();
        assert!(
            status.success(),
            "process {} exited with {status}",
            self.0.id()
        );
    }

    fn running(&mut self) {
        if let Some(status) = self.0.try_wait().unwrap() {
            panic!("player {} exited early with {status}", self.0.id());
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct Fixture {
    dir: PathBuf,
    prefix: String,
}

impl Fixture {
    fn new() -> Self {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let prefix = format!("mac-{:x}-{id:x}", std::process::id());
        let dir = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("vcat 映像 {prefix}"));
        fs::create_dir(&dir).unwrap();
        let fixture = Self { dir, prefix };
        let ffmpeg = env::var_os("FFMPEG_DIR")
            .map(|dir| PathBuf::from(dir).join("bin/ffmpeg"))
            .filter(|file| file.is_file())
            .unwrap_or_else(|| "ffmpeg".into());
        let first = fixture.dir.join(FILES[0]);
        // Exercise VideoToolbox when available. A build without libx264 can
        // still cover software decoding, frame reordering and GOP boundaries.
        let encode = |codec| {
            Process::start(
                Command::new(&ffmpeg)
                    .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
                    .args(["testsrc2=s=320x180:r=25:d=4", "-an", "-c:v", codec])
                    .args([
                        "-threads", "1", "-pix_fmt", "yuv420p", "-g", "12", "-bf", "2",
                    ])
                    .arg(&first),
            )
        };
        if !encode("libx264").wait().success() {
            encode("mpeg4").finish();
        }
        for file in &FILES[1..] {
            fs::copy(&first, fixture.dir.join(file)).unwrap();
        }
        fixture
    }

    fn player(&self, name: &str, hwdec: &str) -> Player {
        let config = self.dir.join(format!("{hwdec}.toml"));
        let settings = format!(
            "playback.autoplay=false\nplayback.resume=false\naudio.muted=true\nvideo.hwdec='{hwdec}'\n"
        );
        fs::write(&config, settings).unwrap();
        Player {
            name: format!("{}-{name}", self.prefix),
            config,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Player {
    name: String,
    config: PathBuf,
}

impl Player {
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vcat"));
        cmd.env("VCAT_INSTANCE", &self.name)
            .env("VCAT_CONFIG", &self.config);
        cmd
    }

    fn open(&self, path: &Path) -> Process {
        Process::start(self.command().arg("--").arg(path))
    }

    fn request(&self, args: &[&str]) -> Option<String> {
        let mut ctl = Process::start(
            self.command()
                .arg("ctl")
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        );
        ctl.wait().success().then(|| {
            io::read_to_string(ctl.0.stdout.take().unwrap())
                .unwrap()
                .trim_end()
                .to_owned()
        })
    }

    fn ctl(&self, args: &[&str]) -> String {
        self.request(args)
            .unwrap_or_else(|| panic!("{} failed {args:?}", self.name))
    }

    fn get(&self, key: &str) -> String {
        self.ctl(&["get", key])
    }

    fn ready(&self, owner: &mut Process, file: &Path) {
        until("paused player and folder scan", || {
            owner.running();
            (self.request(&["get", "count"])?.as_str() == "3"
                && self.get("state") == "paused"
                && self.get("file") == file.to_string_lossy())
            .then_some(())
        });
        assert_eq!(self.get("frame"), "1");
    }

    fn wait_for_presentation(&self) {
        until("a drawable submitted to the window's CAMetalLayer", || {
            (self.get("presented").parse::<u32>().unwrap() > 0).then_some(())
        });
    }

    fn snapshot(&self, path: &Path) -> Vec<u8> {
        self.ctl(&["snapshot", path.to_str().unwrap()]);
        let bytes = fs::read(path).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&bytes[16..20], &320u32.to_be_bytes());
        assert_eq!(&bytes[20..24], &180u32.to_be_bytes());
        bytes
    }
}

#[test]
#[ignore = "opens native macOS windows and requires Metal and ffmpeg"]
fn named_players_control_frames_and_relaunch() {
    let f = Fixture::new();
    let [first, second, tenth] = FILES.map(|file| f.dir.join(file));
    // The two socket names must stay distinct on case-insensitive volumes.
    let a = f.player("deck", "auto");
    let b = f.player("Deck", "no");
    let mut owner = a.open(&f.dir);
    a.ready(&mut owner, &first);
    a.wait_for_presentation();
    let mut peer = b.open(&second);
    b.ready(&mut peer, &second);
    b.wait_for_presentation();
    assert_eq!(
        a.get("playlist"),
        format!(
            "1\t{}\n2\t{}\n3\t{}",
            first.display(),
            second.display(),
            tenth.display()
        )
    );
    assert_eq!(a.get("hwdec"), "auto");
    assert_eq!(b.get("hwdec"), "no");
    let decoder = a.get("decoder");
    eprintln!("Automatic decoder selected {decoder}");
    assert!(matches!(decoder.as_str(), "videotoolbox" | "cpu"));
    assert_eq!(b.get("decoder"), "cpu");
    b.ctl(&["frame-step", "5"]);
    assert_eq!(b.get("frame"), "6");
    let codec = b.get("video-codec");
    assert!(matches!(codec.as_str(), "h264" | "mpeg4"));
    let key = format!("video.decoders.{codec}");
    b.ctl(&["set", &key, "cpu"]);
    b.ctl(&["set", "video.threads", "1"]);
    assert_eq!(b.get("video-threads"), "1");
    assert_eq!(b.get("frame"), "6");
    assert_eq!(b.get("state"), "paused");
    assert_eq!(b.get(&key), "cpu");
    assert_eq!(a.get(&key), "auto");

    // A snapshot issued immediately after frame-seek must see the new frame.
    a.ctl(&["frame-seek", "72"]);
    let still = a.snapshot(&f.dir.join("確認 72.png"));
    assert_eq!(a.get("pending-frame"), "0");
    assert_eq!(a.get("frame"), "72");
    assert_eq!(a.get("position"), "2.840000");
    a.ctl(&["frame-step", "8"]);
    assert_eq!(a.get("frame"), "80");
    assert!(
        still != a.snapshot(&f.dir.join("確認 80.png")),
        "stale snapshot after frame-step"
    );
    a.ctl(&["frame-step", "-8"]);
    assert_eq!(a.get("frame"), "72");
    assert!(
        still == a.snapshot(&f.dir.join("戻り 72.png")),
        "reverse step restored a different picture"
    );

    a.ctl(&["rewind", "on"]);
    // Wait past the initial single step without assuming a particular GPU rate.
    until("continuous rewind", || {
        (a.get("frame").parse::<u32>().unwrap() <= 70).then_some(())
    });
    a.ctl(&["rewind", "off"]);
    assert_eq!(a.get("rewinding"), "false");
    let stopped = a.get("frame");
    assert!(stopped.parse::<u32>().unwrap() <= 70);
    Process::start(&mut a.command()).finish();
    owner.running();
    assert_eq!(a.get("frame"), stopped);

    // A second invocation with a relative path targets the existing window.
    Process::start(a.command().current_dir(&f.dir).arg("--").arg(FILES[1])).finish();
    a.ready(&mut owner, &second);
    a.ctl(&["next"]);
    assert_eq!(a.get("file"), tenth.to_string_lossy());
    a.ctl(&["volume", "14"]);
    a.ctl(&["mute"]);
    a.ctl(&["speed", "1.25"]);
    assert_eq!(a.get("muted"), "true");
    a.ctl(&["quit"]);
    // Acknowledging quit must release the name even during GUI teardown.
    let mut replacement = a.open(&first);
    owner.finish();
    a.ready(&mut replacement, &first);
    assert_eq!(a.get("volume"), "14");
    assert_eq!(a.get("muted"), "true");
    assert_eq!(a.get("speed"), "1.00");
    a.ctl(&["quit"]);
    replacement.finish();
    assert!(a.request(&["get", "state"]).is_none());

    peer.running();
    assert_eq!(b.get("file"), second.to_string_lossy());
    assert_eq!(b.get("frame"), "6");
    b.ctl(&["frame-step", "-1"]);
    assert_eq!(b.get("frame"), "5");
    b.ctl(&["quit"]);
    peer.finish();
}
