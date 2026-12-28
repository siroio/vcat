use std::{
    env,
    path::{Path, PathBuf},
};

fn ffmpeg_dir() -> PathBuf {
    if let Some(path) = env::var_os("FFMPEG_DIR") {
        return path.into();
    }
    // A linked worktree can share its checkout's local SDK.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .map(|p| p.join(".local/ffmpeg-master-latest-win64-lgpl-shared"))
        .find(|p| p.is_dir())
        .expect("Set FFMPEG_DIR to the FFmpeg shared SDK containing include/, lib/ and bin/")
}

fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-changed=src/bridge.c");
    println!("cargo:rerun-if-changed=src/tempo.c");
    println!("cargo:rerun-if-changed=src/subtitles.c");
    println!("cargo:rerun-if-changed=src/subtitles/ass.c");
    let sdk = ffmpeg_dir();
    println!(
        "cargo:rustc-env=VCAT_TEST_FFMPEG={}",
        sdk.join("bin/ffmpeg.exe").display()
    );
    println!("cargo:rerun-if-changed={}", sdk.join("include").display());
    cc::Build::new()
        .std("c11")
        .file("src/bridge.c")
        .file("src/tempo.c")
        .file("src/subtitles.c")
        .file("src/subtitles/ass.c")
        .include(sdk.join("include"))
        .compile("vcat_ffmpeg");

    println!(
        "cargo:rustc-link-search=native={}",
        sdk.join("lib").display()
    );
    for lib in [
        "avformat",
        "avcodec",
        "avfilter",
        "avutil",
        "swscale",
        "swresample",
        "dxguid",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
