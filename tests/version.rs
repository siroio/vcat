use std::process::Command;

#[test]
fn version_is_available_before_configuration_or_gui_startup() {
    let result = Command::new(env!("CARGO_BIN_EXE_vcat"))
        .arg("--version")
        .env("VCAT_INSTANCE", "invalid/name")
        .env("VCAT_CONFIG", "missing/vcat-version.toml")
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(
        String::from_utf8(result.stdout).unwrap().trim(),
        concat!("vcat ", env!("CARGO_PKG_VERSION"))
    );
    assert!(result.stderr.is_empty());
}
