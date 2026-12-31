use std::{env, fs, process};
use vcat_controls::{Cli, Command, Config, Repeat, VOLUME_STEP, parse_cli, parse_command};

#[test]
fn volume_mute_and_repeat_have_matching_config_and_key_commands() {
    let defaults = Config::default();
    assert_eq!(
        (defaults.volume, defaults.muted, defaults.repeat),
        (30, false, Repeat::Off)
    );
    assert_eq!(VOLUME_STEP, 5);
    assert_eq!(defaults.binding("up"), Some(Command::VolumeUp));
    assert_eq!(defaults.binding("down"), Some(Command::VolumeDown));
    assert_eq!(defaults.binding("M"), Some(Command::Mute));
    let cfg: Config = r#"
        [audio]
        volume = 0
        muted = true
        [playback]
        repeat = "one"
        [keybinds]
        up = "volume 50"
        r = "repeat all"
    "#
    .parse()
    .unwrap();
    assert_eq!((cfg.volume, cfg.muted, cfg.repeat), (0, true, Repeat::One));
    assert_eq!(cfg.binding("up"), Some(Command::Volume(50)));
    assert_eq!(cfg.binding("r"), Some(Command::Repeat(Repeat::All)));
    for text in [
        "audio.volume=-1",
        "audio.volume=101",
        "audio.volume=0.5",
        "audio.muted=1",
        "audio.volume='50'",
        "playback.repeat='yes'",
        "playback.repeat=false",
        "keybinds.m='volume 101'",
    ] {
        assert!(text.parse::<Config>().is_err(), "{text}");
    }
}

#[test]
fn a_new_player_starts_at_the_beginning_and_honours_explicit_preferences() {
    let empty: Config = "".parse().unwrap();
    assert!(!empty.resume);
    let existing: Config = "playback.resume = true\naudio.volume = 0".parse().unwrap();
    assert!(existing.resume);
    assert_eq!(existing.volume, 0);
}

#[test]
fn options_accept_only_useful_ranges_and_can_disable_recall() {
    let cfg: Config = "audio.remember_volume=false\naudio.volume_step=2\nframe.step_rate=24\nplayback.seek_seconds=15".parse().unwrap();
    assert_eq!(cfg.options.volume_step, 2);
    assert!(!cfg.options.remember_volume);
    assert_eq!(cfg.options.seek_seconds, 15);
}

#[test]
fn playback_commands_validate_values_at_the_cli() {
    for (text, cmd) in [
        ("volume 0", Command::Volume(0)),
        ("volume 50", Command::Volume(50)),
        ("volume 100", Command::Volume(100)),
        ("volume-up", Command::VolumeUp),
        ("volume-down", Command::VolumeDown),
        ("mute", Command::Mute),
        ("repeat one", Command::Repeat(Repeat::One)),
        ("repeat all", Command::Repeat(Repeat::All)),
        ("repeat off", Command::Repeat(Repeat::Off)),
    ] {
        assert_eq!(parse_command(text).unwrap(), cmd);
        let args = std::iter::once("ctl")
            .chain(text.split_whitespace())
            .map(Into::into);
        assert_eq!(parse_cli(args).unwrap(), Cli::Ctl(cmd));
    }
    for bad in [
        "volume",
        "volume 101",
        "volume -1",
        "volume 0.1",
        "mute on",
        "volume-up 5",
        "repeat",
        "repeat once",
    ] {
        assert!(parse_command(bad).is_err(), "{bad}");
    }
}

#[test]
fn plugins_are_opt_in_and_share_the_control_parser() {
    assert!(Config::default().plugins.is_empty());
    let cfg: Config = r#"
        [plugins]
        enabled = ["review", "B_2-more"]
        [keybinds]
        r = "plugin review"
    "#
    .parse()
    .unwrap();
    assert_eq!(cfg.plugins, ["review", "B_2-more"]);
    let command = Command::Plugin("review".into());
    assert_eq!(cfg.binding("r").as_ref(), Some(&command));
    assert_eq!(parse_command("plugin review").unwrap(), command);
    let args = ["ctl", "plugin", "review"];
    assert_eq!(
        parse_cli(args.into_iter().map(Into::into)).unwrap(),
        Cli::Ctl(command)
    );
}

#[test]
fn plugin_names_reject_duplicates_and_paths_while_calls_accept_text() {
    for value in ["42", "['a', 42]", "['a','a']", "['a','A']", "['a b']"] {
        assert!(
            format!("plugins.enabled={value}")
                .parse::<Config>()
                .is_err()
        );
    }
    for name in ["", "動画", "a.lua", "../a", r"folder\a", "a:b"] {
        assert!(
            format!("plugins.enabled=['{name}']")
                .parse::<Config>()
                .is_err()
        );
        assert!(
            format!("keybinds.r='plugin {name}'")
                .parse::<Config>()
                .is_err()
        );
        assert!(parse_command(&format!("plugin {name}")).is_err());
        assert!(parse_cli(["ctl", "plugin", name].into_iter().map(Into::into)).is_err());
    }
    assert!(parse_command("plugin").is_err());
    assert!(parse_command("plugin a bad\ntext").is_err());
    assert!(parse_command(&format!("plugin a {}", "x".repeat(4096))).is_err());
    let expected = Command::Plugin("a b 参照".to_string());
    assert_eq!(parse_command("plugin a b 参照").unwrap(), expected);
    let cfg = "keybinds.r='plugin a b 参照'".parse::<Config>().unwrap();
    assert_eq!(cfg.binding("r"), Some(expected.clone()));
    assert_eq!(
        parse_cli(
            ["ctl", "plugin", "a", "b", "参照"]
                .into_iter()
                .map(Into::into)
        )
        .unwrap(),
        Cli::Ctl(expected)
    );
}

#[test]
fn config_location_and_override() {
    // Use child processes so the test never mutates concurrent environment variables.
    if let Ok(expected) = env::var("VCAT_TEST_EXPECT_RATE") {
        assert_eq!(
            Config::path(),
            env::var_os("VCAT_TEST_EXPECT_PATH").map(Into::into)
        );
        assert_eq!(
            Config::load().unwrap().step_rate,
            expected.parse::<u32>().unwrap()
        );
        return;
    }

    let dir = env::temp_dir().join(format!("vcat-config-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    #[cfg(target_os = "macos")]
    let expected = dir.join("Library/Application Support/vcat/config.toml");
    #[cfg(not(target_os = "macos"))]
    let expected = dir.join("vcat/config.toml");
    fs::create_dir_all(expected.parent().unwrap()).unwrap();
    let mut child = process::Command::new(env::current_exe().unwrap());
    child
        .arg("config_location_and_override")
        .env("APPDATA", &dir)
        .env("HOME", &dir)
        .env("VCAT_TEST_EXPECT_PATH", &expected)
        .env_remove("VCAT_CONFIG");
    assert!(
        child
            .env("VCAT_TEST_EXPECT_RATE", "30")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(&expected, "frame.step_rate=42").unwrap();
    assert!(
        child
            .env("VCAT_TEST_EXPECT_RATE", "42")
            .output()
            .unwrap()
            .status
            .success()
    );
    let custom = dir.join("設定 1.toml");
    fs::write(&custom, "frame.step_rate=59").unwrap();
    assert!(
        child
            .env("VCAT_TEST_EXPECT_PATH", &custom)
            .env("VCAT_CONFIG", custom)
            .env("VCAT_TEST_EXPECT_RATE", "59")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_dir_all(dir).unwrap();
}
