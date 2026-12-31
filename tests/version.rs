use std::process::Command;

#[cfg(windows)]
#[test]
fn direct_file_associations_do_not_create_a_console_before_main() {
    // Explorer decides whether to create a console from the PE header, before
    // the player sees arguments. A hidden shortcut cannot fix a direct open.
    let image = std::fs::read(env!("CARGO_BIN_EXE_vcat")).unwrap();
    let pe = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
    let subsystem = pe + 24 + 68;
    assert_eq!(
        u16::from_le_bytes(image[subsystem..subsystem + 2].try_into().unwrap()),
        2, // IMAGE_SUBSYSTEM_WINDOWS_GUI
        "Windows would allocate a console when opening a movie"
    );
}

#[cfg(windows)]
#[test]
fn gui_executable_reports_command_errors_to_the_callers_stderr() {
    let output = Command::new(env!("CARGO_BIN_EXE_vcat"))
        .args(["ctl", "volume", "not-a-number"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.starts_with(b"vcat: "));
}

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
