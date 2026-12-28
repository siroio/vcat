use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/video.hlsl");
    println!("cargo:rerun-if-env-changed=GPUI_FXC_PATH");

    // Share GPUI's Windows SDK compiler selection. Ship the bytecode in the
    // executable so starting the player never compiles a shader from source.
    let fxc = env::var_os("GPUI_FXC_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            let sdk = find_msvc_tools::find_windows_sdk(&env::var("CARGO_CFG_TARGET_ARCH").ok()?)?;
            sdk.path()
                .map(|dir| dir.join("fxc.exe"))
                .find(|path| path.is_file())
        })
        .expect("Install the Windows SDK or set GPUI_FXC_PATH to fxc.exe");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (entry, profile) in [
        ("vertex", "vs_4_0"),
        ("pixel", "ps_4_0"),
        ("hdr", "ps_4_0"),
        ("divider", "ps_4_0"),
        ("difference", "ps_4_0"),
        ("preview", "ps_4_0"),
        ("subtitle", "ps_4_0"),
    ] {
        let status = Command::new(&fxc)
            .args(["/nologo", "/O3", "/T", profile, "/E", entry, "/Fo"])
            .arg(out.join(format!("{entry}.cso")))
            .arg("src/video.hlsl")
            .status()
            .unwrap_or_else(|e| panic!("Failed to run {}: {e}", fxc.display()));
        assert!(status.success(), "Compiling the {entry} shader failed");
    }
}
