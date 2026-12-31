#!/bin/bash
# The source release contains these same tarballs and scripts for offline rebuilds.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p archives
while read -r digest name repo tag commit; do
    path="archives/$name.tar.gz"
    if [[ ! -f $path ]]; then
        echo "Fetching $repo $tag"
        curl -fsSL --proto '=https' --retry 3 "https://codeload.github.com/$repo/tar.gz/$commit" -o "$path.part"
        printf '%s  %s\n' "$digest" "$path.part" | shasum -a 256 -c -
        mv "$path.part" "$path"
    else
        printf '%s  %s\n' "$digest" "$path" | shasum -a 256 -c -
    fi
done < sources.sha256
