# Release media libraries

The `media-sources.tar` attached to each vcat release includes the build recipe, licenses and the seven unmodified source archives. Each line of `sources.sha256` records the SHA-256, component name, GitHub repository, version and exact commit. `fetch.sh` verifies every archive, downloading only missing files.

FFmpeg is pinned to a development snapshot. The installer tests require its MP4 index to expose a usable origin for B-frame videos so long-GOP rewind can keep the end of the preceding group.

Run these commands from the directory containing this README. Choose a new, absolute SDK directory without spaces. The recipes use the sources from `archives` and do not require a network connection once the build tools and archives are present.

## Windows x64

Cross-compile the libraries on Ubuntu 24.04 with the Win32-thread variant of MinGW-w64.

```sh
sudo apt-get install build-essential g++-mingw-w64-x86-64-win32 nasm meson ninja-build libtool autoconf automake pkg-config curl libdigest-sha-perl
bash build.sh windows "$PWD/sdk"
```

Use the resulting SDK on Windows by setting `FFMPEG_DIR` to the directory containing `include`, `lib` and `bin`. The player loads six DLLs from the application directory. libass and its font dependencies are compiled into the replaceable avfilter DLL.

## Apple Silicon

Use macOS 15 or later with Xcode Command Line Tools.

```sh
brew install autoconf automake libtool meson ninja pkgconf
bash build.sh macos "$PWD/sdk"
```

Set both `FFMPEG_DIR` and `LIBASS_DIR` to the absolute path of this SDK. The release app uses six FFmpeg dynamic libraries and libass in `Contents/Frameworks`. The packaging scripts in the tagged vcat source rewrite their install names, sign the bundled libraries, then sign the application.

## Configuration

The FFmpeg configure command and all platform-specific switches are in `build.sh`. It uses LGPL shared libraries with local demuxers and decoders, dav1d, D3D11VA or VideoToolbox, resampling, scaling and the filters used by the player. Encoding programs and network access are disabled. Test media is generated separately.

`JOBS` selects the number of parallel build tasks (default 3). The source archives are identical for both platforms. See `notices/Media.txt` in the generated SDK for credits and license texts.
