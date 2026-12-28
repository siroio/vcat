use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/vcat.ico");
    println!("cargo:rerun-if-changed=assets/vcat.rc");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");

    // Outside a developer shell the SDK tools are usually absent from PATH.
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default())
                .join("Windows Kits/10")
        });
    let host = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "x64",
    };
    let rc = fs::read_dir(sdk.join("bin"))
        .ok()
        .and_then(|dirs| {
            dirs.flatten()
                .map(|dir| dir.path().join(host).join("rc.exe"))
                .filter(|path| path.is_file())
                .max()
        })
        .unwrap_or_else(|| PathBuf::from("rc.exe"));

    let res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("vcat.res");
    let status = Command::new(&rc)
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg("assets/vcat.rc")
        .status()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", rc.display()));
    assert!(status.success(), "Compiling the vcat icon failed");
    println!("cargo:rustc-link-arg-bin=vcat={}", res.display());
}
