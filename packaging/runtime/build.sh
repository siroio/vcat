#!/bin/bash
# Builds the replaceable libraries used by the installers. Run on Apple Silicon
# for macOS, or cross-compile for Windows x64 on Ubuntu with MinGW-w64.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
platform=${1:?expected windows or macos}
prefix=${2:?expected an absolute path for a new SDK}
[[ $prefix == /* && $prefix != *" "* && ! -e $prefix ]] || {
    echo "Use a new absolute SDK directory without spaces." >&2
    exit 1
}
jobs=${JOBS:-3}
meson_args=(--wrap-mode=nodownload --prefix "$prefix" --libdir=lib
    --buildtype=release --default-library=static -Dauto_features=disabled)
ffmpeg_args=()
ass_args=(--disable-fontconfig --disable-libunibreak)
filters=atempo,aresample,scale,format,aformat
case "$platform" in
    windows)
        cc=x86_64-w64-mingw32-gcc-win32
        meson_args+=(--cross-file "$here/windows.ini")
        ass_args+=(--host=x86_64-w64-mingw32 --disable-shared --enable-static
            --enable-directwrite --disable-coretext)
        ffmpeg_args+=(--target-os=mingw32 --arch=x86_64 --enable-cross-compile
            --cross-prefix=x86_64-w64-mingw32- --cc="$cc" --cxx=x86_64-w64-mingw32-g++-win32
            --enable-d3d11va --enable-dxva2 --enable-w32threads --enable-libass)
        linker_flags="-static-libgcc -static-libstdc++"
        filters+=,ass
        ;;
    macos)
        [[ $(uname -sm) == "Darwin arm64" ]]
        export MACOSX_DEPLOYMENT_TARGET=15.0
        cc=clang
        ass_args+=(--enable-shared --disable-static --enable-coretext --disable-directwrite)
        ffmpeg_args+=(--enable-videotoolbox --enable-pthreads --install-name-dir="$prefix/lib")
        linker_flags="-Wl,-headerpad_max_install_names"
        ;;
    *) echo "Unsupported target: $platform" >&2; exit 1 ;;
esac

bash "$here/fetch.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
while read -r _ name _; do
    mkdir "$name"
    tar -xzf "$here/archives/$name.tar.gz" --strip-components=1 -C "$name"
done < "$here/sources.sha256"

# Keep machine-local Homebrew and Linux libraries out of the runtime.
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"
unset PKG_CONFIG_PATH
export PATH="$prefix/bin:$PATH"
meson_build() {
    local name=$1
    shift
    meson setup "obj-$name" "$name" "${meson_args[@]}" "$@"
    meson compile -C "obj-$name" -j "$jobs"
    meson install -C "obj-$name" --no-rebuild
}

(
    cd zlib
    if [[ $platform == windows ]]; then export CHOST=x86_64-w64-mingw32; fi
    CC=$cc CFLAGS="-O2 -fPIC" ./configure --static --prefix="$prefix"
    make -j"$jobs" libz.a
    make install
)
meson_build dav1d -Denable_tools=false -Denable_tests=false
meson_build fribidi -Dtests=false -Ddocs=false -Dbin=false
meson_build freetype -Dharfbuzz=disabled -Dzlib=internal
meson_build harfbuzz -Dtests=disabled -Dutilities=disabled -Dsubset=disabled \
    -Draster=disabled -Dvector=disabled -Dgpu=disabled
(
    cd libass
    autoreconf -fi
    CC=$cc LDFLAGS="$linker_flags" ./configure --prefix="$prefix" "${ass_args[@]}"
    make -j"$jobs"
    make install
)
(
    cd ffmpeg
    ./configure --prefix="$prefix" --disable-autodetect --disable-static --enable-shared \
        --disable-gpl --disable-nonfree --disable-debug --disable-doc --disable-network \
        --disable-avdevice --disable-programs --disable-muxers --disable-encoders \
        --disable-filters --enable-filter="$filters" --enable-libdav1d --enable-zlib \
        --pkg-config=pkg-config --pkg-config-flags=--static \
        --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib $linker_flags" \
        "${ffmpeg_args[@]}" || { tail -120 ffbuild/config.log; exit 1; }
    grep -Fx '#define FFMPEG_LICENSE "LGPL version 2.1 or later"' config.h
    require() { grep -Fx "#define CONFIG_$1 1" config_components.h; }
    require ATEMPO_FILTER
    require LIBDAV1D_DECODER
    for codec in H264 HEVC VP9; do
        if [[ $platform == windows ]]; then
            require "${codec}_D3D11VA2_HWACCEL"
        else
            require "${codec}_VIDEOTOOLBOX_HWACCEL"
        fi
    done
    if [[ $platform == windows ]]; then require ASS_FILTER; fi
    make -j"$jobs"
    make install
)

if [[ $platform == windows ]]; then
    # MinGW installs MSVC import libraries alongside the DLLs.
    for lib in avcodec avfilter avformat avutil swresample swscale; do
        if [[ ! -f $prefix/lib/$lib.lib ]]; then
            cp "$prefix/bin/$lib.lib" "$prefix/lib/"
        fi
    done
    for dll in "$prefix"/bin/*.dll; do
        x86_64-w64-mingw32-objdump -p "$dll" | grep 'DLL Name:'
    done
fi
mkdir -p "$prefix/notices"
{
    cat "$here/NOTICE"
    echo
    cat "$here/sources.sha256"
    for file in ffmpeg/COPYING.LGPLv2.1 zlib/LICENSE dav1d/COPYING libass/COPYING \
                freetype/docs/FTL.TXT harfbuzz/COPYING fribidi/AUTHORS fribidi/COPYING; do
        printf '\n\n=== %s ===\n\n' "$file"
        cat "$file"
    done
} > "$prefix/notices/Media.txt"
