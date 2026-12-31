#!/bin/bash
# Build on Apple Silicon. Both the CLI and the app use Homebrew's shared libraries.
set -euo pipefail

die() {
    printf 'vcat: %s\n' "$*" >&2
    exit 1
}

profile=release
build=yes
for arg in "$@"; do
    case "$arg" in
        --debug) profile=debug ;;
        --no-build) build=no ;;
        -h|--help)
            echo "Usage: ./build-macos.sh [--debug] [--no-build]"
            echo "Build and package vcat.app next to the CLI in target/release or target/debug."
            echo "Use --no-build to package the existing CLI. Requires brew install ffmpeg@8 libass."
            exit 0
            ;;
        *) die "unknown argument $arg" ;;
    esac
done

[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || die "run on an Apple Silicon Mac"
cd "$(dirname "$0")"
template=packaging/macos/Info.plist
MACOSX_DEPLOYMENT_TARGET=$(plutil -extract LSMinimumSystemVersion raw -o - "$template")
host=$(sw_vers -productVersion)
[[ ${host%%.*} -ge ${MACOSX_DEPLOYMENT_TARGET%%.*} ]] || die "requires macOS $MACOSX_DEPLOYMENT_TARGET or newer"
FFMPEG_DIR=${FFMPEG_DIR:-$(brew --prefix ffmpeg@8)}
LIBASS_DIR=${LIBASS_DIR:-$(brew --prefix libass)}
export MACOSX_DEPLOYMENT_TARGET FFMPEG_DIR LIBASS_DIR
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target}
[[ -f "$FFMPEG_DIR/lib/libavcodec.dylib" && -f "$LIBASS_DIR/lib/libass.dylib" ]] ||
    die "install the native shared libraries with 'brew install ffmpeg@8 libass'"

if [[ $build == yes ]]; then
    xcrun -sdk macosx metal --version >/dev/null 2>&1 ||
        die "install the Metal compiler from Xcode Settings > Components"
    if [[ $profile == release ]]; then
        cargo build --release --locked --bin vcat
    else
        cargo build --locked --bin vcat
    fi
fi

out="$CARGO_TARGET_DIR/$profile"
cli="$out/vcat"
[[ -x "$cli" ]] || die "missing executable $cli"
[[ $(lipo -archs "$cli") == arm64 ]] || die "expected an arm64 executable at $cli"
# Reject a reused binary built for a newer macOS than the bundle advertises.
otool -l "$cli" | awk -v target="$MACOSX_DEPLOYMENT_TARGET" '
    $1 == "minos" { ok = ($2 + 0 <= target + 0) }
    END { exit !ok }
' || die "check MACOSX_DEPLOYMENT_TARGET=$MACOSX_DEPLOYMENT_TARGET and rebuild $cli"

# Check the actual install names against the SDK symlinks. A stale build may
# have picked up a different Homebrew keg or a static library.
links=$(otool -L "$cli")
printf '%s\n' "$links"
for lib in avformat avcodec avfilter avutil swscale swresample ass; do
    prefix=$FFMPEG_DIR
    if [[ $lib == ass ]]; then prefix=$LIBASS_DIR; fi
    linked=$(awk -v lib="$lib" '
        { sub(/^[[:space:]]+/, ""); sub(/ \(compatibility version .*/, "") }
        $0 ~ "/lib" lib "\\.[0-9.]*dylib$" { print }
    ' <<< "$links")
    [[ "$linked" -ef "$prefix/lib/lib$lib.dylib" ]] ||
        die "expected $cli to link dynamically to $prefix/lib/lib$lib.dylib"
done

stage=$(mktemp -d "$out/.vcat.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/vcat.app"
archive=vcat-macos-arm64.zip
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$cli" "$app/Contents/MacOS/vcat"
version=$(awk -F '"' '/^version[[:space:]]*=/ { print $2; exit }' Cargo.toml)
[[ $("$cli" --version) == "vcat $version" ]] || die "rebuild the CLI for vcat $version"
# CFBundleShortVersionString requires three numeric components even in a beta.
version=${version%%-*}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "expected a numeric package version in Cargo.toml"
sed "s/@VERSION@/$version/g" "$template" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

# Reuse the largest PNG embedded in the existing multi-size vcat icon.
# The first ICO directory entry stores its byte length and offset at byte 14.
read -r size offset < <(od -An -tu4 -j14 -N8 assets/vcat.ico)
dd if=assets/vcat.ico of="$stage/icon.png" bs=1 skip="$offset" count="$size" 2>/dev/null
icons="$stage/vcat.iconset"
mkdir "$icons"
for px in 16 32 128 256 512; do
    sips -z "$px" "$px" "$stage/icon.png" --out "$icons/icon_${px}x$px.png" >/dev/null
    sips -z "$((px*2))" "$((px*2))" "$stage/icon.png" --out "$icons/icon_${px}x$px@2x.png" >/dev/null
done
iconutil -c icns -o "$app/Contents/Resources/vcat.icns" "$icons"

# Sign the copy only. Exercise dyld without the shell's library search paths.
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app"
env -u DYLD_LIBRARY_PATH -u DYLD_FALLBACK_LIBRARY_PATH "$app/Contents/MacOS/vcat" --help >/dev/null
ditto -c -k --keepParent "$app" "$stage/$archive"

# Never merge into a stale bundle, which could leave obsolete files under the seal.
if [[ -e "$out/vcat.app" ]]; then
    existing=$(plutil -extract CFBundleIdentifier raw -o - "$out/vcat.app/Contents/Info.plist")
    [[ $existing == "$(plutil -extract CFBundleIdentifier raw -o - "$template")" ]] ||
        die "unexpected bundle at $out/vcat.app"
    mv "$out/vcat.app" "$stage/previous.app"
fi
mv "$app" "$out/vcat.app"
mv -f "$stage/$archive" "$out/$archive"
printf 'CLI: %s\nApp: %s\nArchive: %s\n' "$cli" "$out/vcat.app" "$out/$archive"
echo "Ad-hoc signed for local use. Runtime dependencies: brew install ffmpeg@8 libass."
