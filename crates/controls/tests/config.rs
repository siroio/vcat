use std::{env, fs, process};
use vcat_controls::{Cli, Command, Config, parse_cli, parse_command};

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
fn plugin_names_reject_duplicates_paths_and_extra_arguments() {
    for value in ["42", "['a', 42]", "['a','a']", "['a','A']"] {
        assert!(
            format!("plugins.enabled={value}")
                .parse::<Config>()
                .is_err()
        );
    }
    for name in ["", "a b", "動画", "a.lua", "../a", r"folder\a", "a:b"] {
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
    fs::create_dir(dir.join("vcat")).unwrap();
    let mut child = process::Command::new(env::current_exe().unwrap());
    child
        .arg("config_location_and_override")
        .env("APPDATA", &dir)
        .env("VCAT_TEST_EXPECT_PATH", dir.join("vcat/config.toml"))
        .env_remove("VCAT_CONFIG");
    assert!(
        child
            .env("VCAT_TEST_EXPECT_RATE", "30")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(dir.join("vcat/config.toml"), "frame.step_rate=42").unwrap();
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
