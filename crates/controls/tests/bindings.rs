use std::{env, fs, process};
use vcat_controls::{Cli, Command, Config, Device::*, InputAction, parse_cli, parse_command};

#[test]
fn builtins_match_live_actions_and_input_aliases() {
    let cfg = Config::default();
    assert_eq!(
        cfg.input(Mouse, "RIGHT").unwrap().action,
        InputAction::Review
    );
    assert_eq!(
        cfg.input(Keyboard, "Control + Shift + O").unwrap().action,
        InputAction::OpenFolder
    );
    assert_eq!(
        cfg.input(Keyboard, "ctrl++"),
        cfg.input(Keyboard, "ctrl+plus")
    );
    assert_eq!(
        cfg.input(Mouse, "ctrl+left").unwrap().action,
        InputAction::Pan
    );
    assert_eq!(cfg.binding("Escape"), Some(Command::Quit));
    assert_eq!(cfg.binding(" "), Some(Command::Toggle));
    for device in [Keyboard, Mouse] {
        for (name, action) in device.defaults() {
            assert_eq!(device.normalize(name).unwrap(), *name);
            assert_eq!(cfg.input(device, name).unwrap().text, *action);
        }
    }
    let cfg: Config = r#"
        [keybinds]
        "shift+CTRL+J" = "frame-step 12"
        escape = ""
        "legacy-key" = "mute"
        [mouse]
        "ctrl+right" = "plugin review"
        middle = "fullscreen"
        "wheel-up" = ""
    "#
    .parse()
    .unwrap();
    assert_eq!(cfg.binding("Ctrl+Shift+j"), Some(Command::Step(12)));
    assert_eq!(cfg.binding("esc"), None);
    assert_eq!(cfg.binding("legacy-key"), Some(Command::Mute));
    assert_eq!(
        cfg.input(Mouse, "ctrl+right").unwrap().action,
        InputAction::Command(Command::Plugin("review".into()))
    );
    assert_eq!(
        cfg.input(Mouse, "middle").unwrap().action,
        InputAction::Fullscreen
    );
    assert!(cfg.input(Mouse, "wheel-up").is_none());
    assert_eq!(cfg.binding("up"), Some(Command::VolumeUp));
}

#[test]
fn cli_and_bindings_share_validation() {
    for text in [
        "bind Ctrl+J frame-step -12",
        "bind ctrl++ zoom in",
        "bind alt+e mark 画像 1",
        "mouse-bind Ctrl+Middle fullscreen",
        "mouse-bind wheel-up speed-up",
        "mouse-bind shift+left drag-split",
        "mouse-unbind ctrl+left",
        "unbind esc",
        "profile 編集",
        "profile-save 視聴",
        "profile-delete 視聴",
        "settings profiles",
        "settings plugins",
        "plugins enable review",
        "plugins disable review",
        "plugins set review prefix テイク 2",
        "plugins reset review prefix",
    ] {
        let command = parse_command(text).unwrap();
        let args = std::iter::once("ctl")
            .chain(text.split_whitespace())
            .map(Into::into);
        assert_eq!(parse_cli(args).unwrap(), Cli::Ctl(command.clone()));
        #[cfg(windows)]
        assert_eq!(parse_command(&command.request().unwrap()).unwrap(), command);
    }
    assert_eq!(
        parse_cli(
            ["ctl", "bind", "j", "frame-step -10"]
                .into_iter()
                .map(Into::into)
        )
        .unwrap(),
        Cli::Ctl(Command::Bind(Keyboard, "j".into(), "frame-step -10".into()))
    );
    for text in [
        "bind j",
        "bind ctrl+ play",
        "bind ctrl+ctrl+j toggle",
        "bind bad play",
        "bind f25 play",
        "bind j bind k toggle",
        "mouse-bind left mouse-bind right quit",
        "bind j drag-pan",
        "mouse-bind middle drag-split",
        "bind j speed 100",
        "mouse-bind wall play",
        "mouse-unbind left play",
        "unbind",
        "profile",
        "profile-save  ",
        "profile-delete n\nx",
        "plugins enable ../startup",
        "plugins disable a.b",
        "plugins set name key",
        "plugins set name key unsafe\nquit",
        "plugins reset name bad.key",
        "plugins enable test extra",
    ] {
        assert!(parse_command(text).is_err(), "{text}");
    }
    for text in [
        "mouse.nope='toggle'",
        "mouse.middle=1",
        "mouse.left='invalid'",
        "profile.active='missing'",
        "profiles.default.audio.volume=90",
        "profile.active='x'\nprofiles.x.audio.volume=110",
    ] {
        assert!(text.parse::<Config>().is_err(), "{text}");
    }
}

#[test]
fn named_profiles_round_trip_without_overwriting_the_standard_settings() {
    const CHILD: &str = "VCAT_BINDING_TEST";
    if env::var_os(CHILD).is_none() {
        let path = env::temp_dir().join(format!("vcat プロファイル {}.toml", process::id()));
        let out = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "named_profiles_round_trip_without_overwriting_the_standard_settings",
                "--nocapture",
            ])
            .env(CHILD, &path)
            .env("VCAT_CONFIG", &path)
            .output()
            .unwrap();
        let cleanup = fs::remove_file(path);
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        cleanup.unwrap();
        return;
    }
    let path = Config::path().unwrap();
    assert_eq!(path.as_os_str(), env::var_os(CHILD).unwrap());
    let raw = r#"# preserve
[playback]
resume = false
[audio]
volume = 35
[keybinds]
K = 'mute' # user
n = ""
comma = "frame-step -7" # key
q = "open relative file.mp4"
[mouse]
middle = "fullscreen" # mouse
[plugins]
enabled = ["review"]
[custom]
future = "keep"
[profiles."色確認".video]
tone_mapping = "off"
"#;
    fs::write(&path, raw).unwrap();
    let base = Config::load().unwrap();
    let mut cfg = base.clone();
    cfg.speed = 175;
    cfg.volume = 77;
    cfg.bind(Keyboard, "Ctrl+J", "frame-step -5").unwrap();
    cfg.bind(Keyboard, "k", "").unwrap();
    cfg.bind(Mouse, "middle", "toggle-review").unwrap();
    let name = "試写 1.0";
    let mut named = cfg.save_profile(name, &base).unwrap();
    assert_eq!(named, Config::load().unwrap());
    assert_eq!(named.profile, name);
    assert_eq!(&*named.profiles, ["default", "色確認", name]);
    assert_eq!(named.binding("k"), None);
    assert_eq!(named.binding("n"), None);
    assert_eq!(
        named.binding("q"),
        Some(Command::Open("relative file.mp4".into()))
    );
    assert_eq!(
        named.input(Mouse, "middle").unwrap().action,
        InputAction::Review
    );
    assert_eq!(named.binding("Ctrl+J"), Some(Command::Step(-5)));
    assert!(named.delete_profile(name).is_err());
    assert!(named.delete_profile("default").is_err());
    assert!(named.save_profile("色確認", &named).is_err());
    assert!(named.load_profile("不存在").is_err());
    let previous = named.clone();
    named.speed = 150;
    named.bind(Mouse, "middle", "").unwrap();
    let named = named.save_profile(name, &previous).unwrap();
    assert_eq!(named, Config::load().unwrap());
    assert!(named.input(Mouse, "middle").is_none());
    let partial = named.load_profile("色確認").unwrap();
    assert!(!partial.tone_mapping && !partial.resume);
    assert_eq!(partial.volume, 35);
    partial.remember_profile().unwrap();
    assert_eq!(partial, Config::load().unwrap());
    let mut standard = named.load_profile("default").unwrap();
    assert_eq!(standard.speed, 100);
    assert_eq!(standard.binding("k"), Some(Command::Mute));
    assert_eq!(standard.volume, 35);
    assert_eq!(standard.plugins, ["review"]);
    assert_eq!(
        standard.input(Mouse, "middle").unwrap().action,
        InputAction::Fullscreen
    );
    standard.remember_profile().unwrap();
    let mut restored = standard.clone();
    restored.bind(Keyboard, "n", "next").unwrap();
    restored.save_profile("default", &standard).unwrap();
    assert_eq!(restored.load_profile(name).unwrap().binding("n"), None);
    standard.save_profile("default", &restored).unwrap();
    standard.delete_profile(name).unwrap();
    assert_eq!(standard, base);
    let initial = standard.clone();
    standard.bind(Keyboard, ",", "frame-step -2").unwrap();
    standard.bind(Mouse, "middle", "mute").unwrap();
    // An unrelated shortcut edited externally must not be reverted by Ctrl+S.
    let changed = fs::read_to_string(&path)
        .unwrap()
        .replace("K = 'mute'", "K = 'pause'");
    fs::write(&path, changed).unwrap();
    let updated = standard.save_profile("default", &initial).unwrap();
    assert_eq!(updated.binding("k"), Some(Command::Pause));
    assert_eq!(updated.binding("comma"), Some(Command::Step(-2)));
    let saved = fs::read_to_string(&path).unwrap();
    for snippet in [
        "# preserve",
        "K = 'pause' # user",
        "comma = \"frame-step -2\" # key",
        "middle = \"mute\" # mouse",
        "future = \"keep\"",
        "enabled = [\"review\"]",
    ] {
        assert!(saved.contains(snippet), "{saved}");
    }
    fs::write(&path, "[audio]\nvolume = 501").unwrap();
    assert!(updated.save_profile("default", &updated).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "[audio]\nvolume = 501");
}
