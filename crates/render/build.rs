use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        return build_metal();
    }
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

fn build_metal() {
    println!("cargo:rerun-if-changed=src/macos/metal.m");
    println!("cargo:rerun-if-changed=src/macos/video.metal");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    cc::Build::new()
        .file("src/macos/metal.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .compile("vcat_metal");
    println!("cargo:rustc-link-lib=objc");
    for framework in [
        "AppKit",
        "Metal",
        "QuartzCore",
        "CoreFoundation",
        "CoreGraphics",
        "CoreVideo",
        "Foundation",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let air = out.join("video.air");
    let library = out.join("video.metallib");
    let tool = |name: &str| {
        let mut xcrun = Command::new("xcrun");
        xcrun.args(["--sdk", "macosx", name]);
        xcrun
    };
    // The command-line tools alone may lack Apple's optional Metal toolchain.
    // Embed source for those machines. A real shader compile error is fatal.
    if tool("metal")
        .arg("--version")
        .output()
        .is_ok_and(|v| v.status.success())
    {
        assert!(
            tool("metal")
                .args(["-c", "src/macos/video.metal", "-o"])
                .arg(&air)
                .status()
                .expect("Running metal failed")
                .success(),
            "Compiling the Metal shader failed"
        );
        assert!(
            tool("metallib")
                .arg(&air)
                .arg("-o")
                .arg(&library)
                .status()
                .expect("Running metallib failed")
                .success(),
            "Linking the Metal library failed"
        );
    } else {
        println!(
            "cargo:warning=Metal toolchain unavailable. The video shader will compile at runtime."
        );
        std::fs::copy("src/macos/video.metal", library).expect("Embedding Metal shader failed");
    }
}
