use std::{env, fs, process};
use vcat_controls::Config;

#[test]
fn config_location_and_override() {
    // Use child processes so the test never mutates concurrent environment variables.
    if let Ok(expected) = env::var("VCAT_TEST_EXPECT_RATE") {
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
            .env("VCAT_CONFIG", custom)
            .env("VCAT_TEST_EXPECT_RATE", "59")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_dir_all(dir).unwrap();
}
