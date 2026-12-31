#!/bin/bash
# Run after build-macos.sh with FFMPEG_DIR and LIBASS_DIR set to the same SDK.
set -euo pipefail
source packaging/macos/dmg-common.sh

[[ ${FFMPEG_DIR:-} == /* && ${LIBASS_DIR:-} -ef $FFMPEG_DIR ]] ||
    die "set FFMPEG_DIR and LIBASS_DIR to one absolute release SDK prefix"
sdk=$(realpath "$FFMPEG_DIR/lib")
mkdir -p dist
stage=$(mktemp -d dist/.vcat.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
image="$stage/image"
app="$image/vcat.app"
cli="$app/Contents/MacOS/vcat"
frameworks="$app/Contents/Frameworks"
mkdir "$image"
ditto target/release/vcat.app "$app"
mkdir "$frameworks"
ditto "$notices" "$app/Contents/Resources/Notices"
ln -s /Applications "$image/Applications"

# Copy the closure of the executable's dependencies. Each destination exists
# before descending into its own dependencies, so shared edges and cycles stop.
bundle_links() {
    local file=$1 prefix commands cmd link name src dest
    local -a changes=()
    if [[ $file == "$cli" ]]; then
        prefix=@loader_path/../Frameworks
    else
        prefix=@loader_path
        changes=(-id "$prefix/${file##*/}")
    fi
    commands=$(otool -l "$file" | awk '
        $1 == "cmd" { cmd = $2 }
        ($1 == "name" && cmd ~ /_DYLIB$/ && cmd != "LC_ID_DYLIB") ||
        ($1 == "path" && cmd == "LC_RPATH") {
            sub(/^[[:space:]]*(name|path)[[:space:]]+/, "")
            sub(/ \(offset [0-9]+\)$/, "")
            print cmd, $0
        }
    ')
    while read -r cmd link; do
        if [[ $cmd == LC_RPATH ]]; then
            changes+=(-delete_rpath "$link")
            continue
        fi
        case "$link" in
            ""|/usr/lib/*|/System/Library/*) continue ;;
            /*.dylib) src=$(realpath "$link") ;;
            *) die "unexpected install name in $file: $link" ;;
        esac
        name=${link##*/}
        [[ ${src%/*} == "$sdk" && "$src" -ef "$sdk/$name" ]] ||
            die "dependency outside release SDK in $file: $link"
        dest="$frameworks/$name"
        if [[ ! -e "$dest" ]]; then
            install -m 755 "$src" "$dest"
            bundle_links "$dest"
        fi
        changes+=(-change "$link" "$prefix/$name")
    done <<< "$commands"
    install_name_tool "${changes[@]}" "$file"
}

bundle_links "$cli"
for lib in "$frameworks"/*.dylib; do
    codesign --force --sign - --timestamp=none "$lib"
done
codesign --force --sign - --timestamp=none "$app"
verify_app "$app"
hdiutil create -volname "vcat $version" -srcfolder "$image" -fs HFS+ -format UDZO "$stage/vcat.dmg"
mv -f "$stage/vcat.dmg" "$dmg"
printf 'Ad-hoc signed vcat.app packaged in %s\n' "$dmg"
