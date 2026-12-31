//! Optional Windows integration tests for simultaneous launches and CLI routing.
#![cfg(windows)]

use std::{
    env, fs, io,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn until<T>(what: &str, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(25));
    }
}

// Keep every child under a guard, including short-lived CLI helpers.
struct Process(Child);

impl Process {
    fn start(cmd: &mut Command) -> Self {
        Self(cmd.creation_flags(0x08000000).spawn().unwrap()) // CREATE_NO_WINDOW
    }

    fn exited(&mut self) -> bool {
        if let Some(status) = self.0.try_wait().unwrap() {
            assert!(status.success(), "process {}: {status}", self.0.id());
            return true;
        }
        false
    }

    fn finish(&mut self) {
        until("process exit", || self.exited().then_some(()));
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            for _ in 0..80 {
                if matches!(self.0.try_wait(), Ok(Some(_))) {
                    break;
                }
                sleep(Duration::from_millis(25));
            }
        }
    }
}

struct Fixture {
    dir: PathBuf,
    prefix: String,
}

impl Fixture {
    fn new(test: &str) -> Self {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let prefix = format!("{test}-{:x}-{:x}", std::process::id(), t.as_nanos());
        let dir = env::temp_dir().join(format!("vcat {prefix}"));
        fs::create_dir(&dir).unwrap();
        let fixture = Self { dir, prefix };
        fs::write(
            fixture.dir.join("config.toml"),
            "playback.autoplay=false\nplayback.resume=false\naudio.muted=true\nvideo.hwdec='no'\n",
        )
        .unwrap();
        let ffmpeg = env::var_os("FFMPEG_DIR")
            .map(|dir| PathBuf::from(dir).join("bin/ffmpeg.exe"))
            .unwrap_or_else(|| "ffmpeg.exe".into());
        Process::start(
            Command::new(ffmpeg)
                .args(["-v", "error", "-nostdin", "-n", "-f", "lavfi", "-i"])
                .args(["testsrc2=s=160x90:r=25:d=1", "-c:v", "ffv1"])
                .arg(fixture.dir.join("動画 1.mkv")),
        )
        .finish();
        fixture
    }

    fn vcat(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vcat"));
        cmd.env("VCAT_INSTANCE", format!("{}-{name}", self.prefix))
            .env("VCAT_CONFIG", self.dir.join("config.toml"));
        cmd
    }

    fn open(&self, name: &str, file: &str) -> Process {
        Process::start(
            self.vcat(name)
                .arg("--")
                .arg(self.dir.join(file))
                .stdout(Stdio::null()),
        )
    }

    fn request(&self, name: &str, args: &[&str]) -> Option<String> {
        let mut ctl = Process::start(
            self.vcat(name)
                .arg("ctl")
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        );
        let status = until("CLI response", || ctl.0.try_wait().unwrap());
        status.success().then(|| {
            io::read_to_string(ctl.0.stdout.take().unwrap())
                .unwrap()
                .trim_end()
                .to_owned()
        })
    }

    fn ctl(&self, name: &str, args: &[&str]) -> String {
        self.request(name, args)
            .unwrap_or_else(|| panic!("{name}: {args:?} failed"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for file in [
            "動画 1.mkv",
            "動画 2.mkv",
            "config.toml",
            "config.markers.toml",
        ] {
            let _ = fs::remove_file(self.dir.join(file));
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

#[test]
#[ignore = "opens a Windows player and requires ffmpeg.exe"]
fn simultaneous_opens_forward_to_one_player() {
    let f = Fixture::new("same");
    // Start both before polling either pipe. The scheduler decides who wins.
    let files = ["動画 1.mkv", "動画 2.mkv"];
    fs::copy(f.dir.join(files[0]), f.dir.join(files[1])).unwrap();
    let mut players = files.map(|file| f.open("shared", file));
    let client = until("one launcher to exit", || {
        players.iter_mut().position(Process::exited)
    });
    let owner = &mut players[1 - client];
    assert!(!owner.exited());
    assert_eq!(
        f.ctl("shared", &["get", "file"]),
        f.dir.join(files[client]).to_string_lossy()
    );
    f.ctl("shared", &["frame-step", "2"]);
    // Only manipulate the window from this test, even if another player
    // happens to have a file open with the same name.
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SMTO_ABORTIFHUNG,
            SW_HIDE, SW_MINIMIZE, SendMessageTimeoutW, ShowWindowAsync, WM_CLOSE,
        },
        core::{HSTRING, PCWSTR},
    };
    let title = HSTRING::from(format!("{} - vcat", files[client]));
    let hwnd = until("player window", || {
        let mut previous = None;
        loop {
            let mut pid = 0;
            // SAFETY: title lives through the call. Query only top-level
            // windows and verify the owner before acting on the handle.
            unsafe {
                let hwnd = FindWindowExW(None, previous, PCWSTR::null(), &title).ok()?;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == owner.0.id() && IsWindowVisible(hwnd).as_bool() {
                    return Some(hwnd);
                }
                previous = Some(hwnd);
            }
        }
    });
    // Editors can hide the entire GUI when launching a background job.
    // Ordinary queries must leave it hidden until activation is requested.
    for mode in [SW_MINIMIZE, SW_HIDE] {
        // SAFETY: the test owns the player throughout this check.
        unsafe {
            let _ = ShowWindowAsync(hwnd, mode);
        }
        until("minimized or hidden", || unsafe {
            let ready = if mode == SW_HIDE {
                !IsWindowVisible(hwnd).as_bool()
            } else {
                IsIconic(hwnd).as_bool()
            };
            ready.then_some(())
        });
        assert_eq!(f.ctl("shared", &["get", "frame"]), "3");
        if mode == SW_HIDE {
            assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
        }
        Process::start(&mut f.vcat("shared")).finish();
        until("restored", || unsafe {
            (IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()).then_some(())
        });
        assert!(!owner.exited());
        assert_eq!(f.ctl("shared", &["get", "state"]), "paused");
        assert_eq!(f.ctl("shared", &["get", "frame"]), "3");
    }

    // The native close button does not pass through the control pipe.
    // Start the next file before waiting for the previous process to exit.
    // SAFETY: hwnd still belongs to the player under test.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_CLOSE,
            Default::default(),
            Default::default(),
            SMTO_ABORTIFHUNG,
            3000,
            None,
        )
    };
    assert_ne!(sent.0, 0);
    let mut reopened = f.open("shared", files[1 - client]);
    owner.finish();
    until("file after window close", || {
        assert!(!reopened.exited());
        (f.request("shared", &["get", "state"]).as_deref() == Some("paused")).then_some(())
    });
    assert_eq!(
        f.ctl("shared", &["get", "file"]),
        f.dir.join(files[1 - client]).to_string_lossy()
    );

    f.ctl("shared", &["quit"]);
    // A successful CLI quit must release the name before the launcher returns.
    let mut next = Process::start(&mut f.vcat("shared"));
    reopened.finish();
    until("replacement player", || {
        assert!(!next.exited());
        (f.request("shared", &["get", "state"]).as_deref() == Some("idle")).then_some(())
    });
    f.ctl("shared", &["quit"]);
    next.finish();
}

#[test]
#[ignore = "opens a Windows player and requires ffmpeg.exe"]
fn player_survives_errors_after_the_launcher_closes_its_pipe() {
    let f = Fixture::new("pipe");
    let name = "editor";
    let movie = f.dir.join("動画 1.mkv");
    let mut owner = Process::start(
        f.vcat(name)
            .arg(&movie)
            .stdout(Stdio::null())
            .stderr(Stdio::piped()),
    );
    until("opened from editor", || {
        assert!(!owner.exited());
        (f.request(name, &["get", "state"]).as_deref() == Some("paused")).then_some(())
    });

    // A detached editor job can outlive the reader of its diagnostics.
    drop(owner.0.stderr.take().unwrap());
    let missing = f.dir.join("missing.mkv");
    let open = f.request(name, &["open", missing.to_str().unwrap()]);
    assert!(open.is_none());
    assert!(f.ctl(name, &["get", "error"]).contains("missing.mkv"));
    f.ctl(name, &["frame-step", "1"]);
    assert_eq!(f.ctl(name, &["get", "frame"]), "2");
    assert_eq!(f.ctl(name, &["get", "error"]), "");
    f.ctl(name, &["quit"]);
    owner.finish();
}

#[test]
#[ignore = "opens two Windows players and requires ffmpeg.exe"]
fn distinct_instances_keep_independent_playheads_and_lifetimes() {
    let f = Fixture::new("case");
    let mut a = f.open("review", "動画 1.mkv");
    let mut b = f.open("Review", "動画 1.mkv");
    for name in ["review", "Review"] {
        until("paused player", || {
            assert!(!a.exited() && !b.exited());
            (f.request(name, &["get", "state"]).as_deref() == Some("paused")).then_some(())
        });
    }
    // Both windows start on the same picture, with the same default name.
    let export = |name| PathBuf::from(f.ctl(name, &["snapshot"]));
    let (left, right) = std::thread::scope(|scope| {
        let a = scope.spawn(|| export("review"));
        let b = export("Review");
        (a.join().unwrap(), b)
    });
    let folder = f.dir.join("vcat-frames");
    assert_eq!(left.parent(), Some(folder.as_path()));
    assert_eq!(right.parent(), Some(folder.as_path()));
    assert_ne!(left, right);
    let png = fs::read(&left).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(png, fs::read(&right).unwrap());
    fs::remove_file(left).unwrap();
    fs::remove_file(right).unwrap();
    fs::remove_dir(folder).unwrap();

    f.ctl("review", &["frame-step", "8"]);
    f.ctl("Review", &["frame-step", "3"]);
    assert_eq!(f.ctl("review", &["get", "frame"]), "9");
    assert_eq!(f.ctl("Review", &["get", "frame"]), "4");

    // Both windows have loaded the old list. B's earlier marker shifts
    // the index of A's selection on disk while A is still looking at it.
    assert!(f.ctl("Review", &["get", "markers"]).is_empty());
    f.ctl("review", &["mark", "later"]);
    f.ctl("Review", &["mark", "earlier"]);
    let both = f.ctl("Review", &["get", "markers"]);
    assert_eq!(both.lines().count(), 2);
    assert!(both.lines().next().unwrap().ends_with("\tearlier"));
    f.ctl("review", &["mark-remove", "1"]);
    let remaining = f.ctl("review", &["get", "markers"]);
    assert_eq!(remaining.lines().count(), 1);
    assert!(remaining.ends_with("\tearlier"));

    f.ctl("review", &["backstep-rate", "24"]);
    f.ctl("Review", &["subtitle-delay", "125"]);
    f.ctl("review", &["save-settings"]);
    f.ctl("Review", &["save-settings"]);
    assert_eq!(f.ctl("Review", &["get", "backstep-rate"]), "30");
    let saved = fs::read_to_string(f.dir.join("config.toml")).unwrap();
    let config = saved.parse::<vcat_controls::Config>().unwrap();
    assert_eq!((config.backstep_rate, config.subtitle_delay), (24, 125));

    f.ctl("review", &["quit"]);
    a.finish();
    assert!(f.request("review", &["get", "state"]).is_none());
    f.ctl("Review", &["frame-step", "-1"]);
    assert_eq!(f.ctl("Review", &["get", "frame"]), "3");
    f.ctl("Review", &["quit"]);
    b.finish();
}
