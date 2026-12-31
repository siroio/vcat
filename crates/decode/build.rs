use std::{
    env,
    path::{Path, PathBuf},
};

fn ffmpeg_dir(macos: bool) -> PathBuf {
    if let Some(path) = env::var_os("FFMPEG_DIR") {
        return path.into();
    }
    if macos {
        return PathBuf::from("/opt/homebrew/opt/ffmpeg@8");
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
    let macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let sdk = ffmpeg_dir(macos);
    let tool = if macos {
        "bin/ffmpeg"
    } else {
        "bin/ffmpeg.exe"
    };
    println!(
        "cargo:rustc-env=VCAT_TEST_FFMPEG={}",
        sdk.join(tool).display()
    );
    println!("cargo:rerun-if-changed={}", sdk.join("include").display());
    let mut native = cc::Build::new();
    let subtitles = if macos {
        // The stable FFmpeg ASS filter requires a filename. Use libass
        // directly so that script updates and fonts never touch disk.
        println!("cargo:rerun-if-env-changed=LIBASS_DIR");
        let ass = env::var_os("LIBASS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/opt/homebrew/opt/libass"));
        native.include(ass.join("include"));
        println!("cargo:rerun-if-changed={}", ass.join("include").display());
        println!(
            "cargo:rustc-link-search=native={}",
            ass.join("lib").display()
        );
        "src/subtitles/libass.c"
    } else {
        "src/subtitles/ass.c"
    };
    println!("cargo:rerun-if-changed={subtitles}");
    native
        .std("c11")
        .file("src/bridge.c")
        .file("src/tempo.c")
        .file("src/subtitles.c")
        .file(subtitles)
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
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
    if macos {
        println!("cargo:rustc-link-lib=ass");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
    } else {
        println!("cargo:rustc-link-lib=dxguid");
    }
}
