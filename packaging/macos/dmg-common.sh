#!/bin/bash
# Shared by build-dmg.sh and test-dmg.sh from the repository root.
die() {
    printf 'vcat: %s\n' "$*" >&2
    exit 1
}

[[ $# == 1 && $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] ||
    die "usage: bash $0 VERSION"
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || die "run on an Apple Silicon Mac"
version=$1
dmg="dist/vcat-$version-macos-arm64.dmg"
notices=target/notices
[[ -d "$notices" && -n $(find "$notices" -type f -size +0c) ]] || die "missing notices in $notices"

# Check the signed copy independently of the build SDK. otool -L includes
# each dylib's own install name as well as its dependencies.
verify_app() {
    local app=$1 file prefix links link name lib reported_version
    local cli="$app/Contents/MacOS/vcat" frameworks="$app/Contents/Frameworks"
    local plist="$app/Contents/Info.plist"
    codesign --verify --deep --strict --verbose=2 "$app"
    diff -r "$notices" "$app/Contents/Resources/Notices"
    [[ $(plutil -extract CFBundleShortVersionString raw -o - "$plist") == "${version%%-*}" ]] ||
        die "wrong bundle version in $plist"
    [[ $(plutil -extract LSMinimumSystemVersion raw -o - "$plist") == 15.0 ]] ||
        die "wrong minimum macOS version in $plist"

    for file in "$cli" "$frameworks"/*.dylib; do
        [[ -f "$file" && ! -L "$file" && $(lipo -archs "$file") == arm64 ]] ||
            die "expected a bundled arm64 binary at $file"
        otool -l "$file" | awk '
            $1 == "minos" { ok = ($2 + 0 <= 15) }
            $2 == "LC_RPATH" { rpath = 1 }
            END { exit (!ok || rpath) }
        ' || die "incompatible deployment target or leftover rpath in $file"

        links=$(otool -L "$file" | awk 'NR > 1 {
            sub(/^[[:space:]]+/, ""); sub(/ \(compatibility version .*/, ""); print
        }')
        prefix=@loader_path
        if [[ $file == "$cli" ]]; then
            prefix=@loader_path/../Frameworks
            for lib in avformat avcodec avfilter avutil swscale swresample ass; do
                grep -Eq "^@loader_path/\.\./Frameworks/lib$lib\.[0-9.]*dylib$" <<< "$links" ||
                    die "missing bundled lib$lib in $cli"
            done
        fi
        while IFS= read -r link; do
            case "$link" in /usr/lib/*|/System/Library/*) continue ;; esac
            name=${link##*/}
            [[ $link == "$prefix/$name" && $name == *.dylib && -f "$frameworks/$name" ]] ||
                die "external or unresolved dependency in $file: $link"
        done <<< "$links"
    done

    env -i PATH=/usr/bin:/bin HOME="$HOME" "$cli" --help >/dev/null
    reported_version=$(env -i PATH=/usr/bin:/bin HOME="$HOME" "$cli" --version)
    [[ $reported_version == "vcat $version" ]] || die "unexpected executable version: $reported_version"
}
