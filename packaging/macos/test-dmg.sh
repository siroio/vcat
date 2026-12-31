#!/bin/bash
# Run in a logged-in test session with ffmpeg (including libx264) on PATH.
set -euo pipefail
source packaging/macos/dmg-common.sh

work=$(mktemp -d "${TMPDIR:-/tmp}/vcat-dmg.XXXXXXXX")
volume="$work/volume"
app="$work/配布用 アプリ/vcat.app"
mounted=no
cleanup() {
    if [[ $mounted == yes ]]; then hdiutil detach "$volume" || return 1; fi
    rm -rf "$work"
}
trap cleanup EXIT

hdiutil verify "$dmg"
mkdir "$volume" "${app%/*}"
hdiutil attach -readonly -nobrowse -mountpoint "$volume" "$dmg"
mounted=yes
[[ $(readlink "$volume/Applications") == /Applications ]] || die "missing Applications shortcut"
[[ -d "$volume/vcat.app" && ! -L "$volume/vcat.app" ]] || die "missing vcat.app on disk image"
ditto "$volume/vcat.app" "$app"
hdiutil detach "$volume"
mounted=no

unset FFMPEG_DIR LIBASS_DIR DYLD_LIBRARY_PATH DYLD_FALLBACK_LIBRARY_PATH
verify_app "$app"
bash packaging/macos/test-app.sh "$app"
printf 'Verified %s after copying the app and ejecting the disk.\n' "$dmg"
