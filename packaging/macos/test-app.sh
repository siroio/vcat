#!/bin/bash
# Check the packaged app via Launch Services in a logged-in test session.
# Use an isolated instance and config. Finder and the CLI must reach the same owner.
set -euo pipefail
app=${1:?pass the path to vcat.app}
app=$(cd "$app" && pwd -P)
cli="$app/Contents/MacOS/vcat"
work=$(mktemp -d "${TMPDIR:-/tmp}/vcat.XXXXXXXX")
work=$(cd "$work" && pwd -P)
export VCAT_CONFIG="$work/config.toml" VCAT_INSTANCE="bundle-$$"
cleanup() {
    "$cli" ctl quit 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT

get() { "$cli" ctl get "$1"; }
wait_for() {
    local key=$1 expected=$2 value=""
    for ((i=0; i<100; i++)); do
        if value=$(get "$key" 2>/dev/null) && [[ $value == "$expected" ]]; then return; fi
        sleep 0.1
    done
    printf 'Expected %s=%s, got %s\n' "$key" "$expected" "$value" >&2
    "$cli" ctl status >&2 || true
    exit 1
}
wait_for_draw() {
    local before=$1 count
    for ((i=0; i<100; i++)); do
        count=$(get presented)
        if (( count > before )); then
            echo "Metal presentations accepted: $count"
            return
        fi
        sleep 0.05
    done
    echo "No Metal presentation after $before" >&2
    exit 1
}

printf '%s\n' 'playback.autoplay=false' 'audio.muted=true' \
    'plugins.enabled=["review"]' > "$VCAT_CONFIG"
mkdir "$work/試験" "$work/plugins"
cp "$(dirname "$0")/../../examples/review.lua" "$work/plugins/"
cp "$(dirname "$0")/../../examples/step.lua" "$work/plugins/"
media="$work/試験/映像 #1.mp4"
second="$work/試験/映像 #2.mp4"
ffmpeg -v error -nostdin -f lavfi -i 'testsrc2=s=640x360:r=30:d=3' \
    -f lavfi -i 'anullsrc=r=48000:cl=stereo:d=3' -c:a aac \
    -c:v libx264 -preset veryfast -g 30 -bf 3 -pix_fmt yuv420p "$media"
cp "$media" "$second"
open -n -a "$app" --env "VCAT_INSTANCE=$VCAT_INSTANCE" --env "VCAT_CONFIG=$VCAT_CONFIG" "$second"
wait_for file "$second"
wait_for state paused
wait_for decoder videotoolbox
wait_for_draw 0

"$cli" ctl frame-seek 65
wait_for frame 65
wait_for video-codec h264
"$cli" ctl set video.threads 2
"$cli" ctl set video.decoders.h264 cpu
wait_for video-decoder h264
wait_for decoder cpu
wait_for video-threads 2
wait_for frame 65
"$cli" ctl set video.decoders.h264 gpu
wait_for decoder videotoolbox
wait_for frame 65
echo "VideoToolbox to CPU and back preserved frame 65."
"$cli" ctl set audio.balance -15
wait_for audio.balance -15
"$cli" ctl set audio.bass_db 3
wait_for audio.bass_db 3
if [[ $(get audio) == true ]]; then
    wait_for audio-codec aac
    "$cli" ctl set audio.decoders.aac aac_fixed
    "$cli" ctl set audio.sample_rate 44100
    "$cli" ctl set audio.buffer_ms 120
    wait_for audio-decoder aac_fixed
    wait_for audio-rate 44100
    wait_for audio-backend 'Core Audio'
    wait_for frame 65
    echo "Core Audio switched AAC decoder, rate and buffer at frame 65."
else
    echo "No active Core Audio stream. Decoder and PCM tests run separately."
fi
before=$(get presented)
"$cli" ctl frame-step -1
wait_for frame 64
wait_for_draw "$before"
"$cli" ctl snapshot "$work/frame.png"
test "$(sips -g pixelWidth "$work/frame.png" | awk '/pixelWidth:/ {print $2}')" = 640
# Only the disposable runner requests a write to its own pasteboard.
if [[ ${VCAT_TEST_CLIPBOARD:-0} == 1 ]]; then
    "$cli" ctl copy-frame
    echo "The system pasteboard accepted a PNG from the player."
fi
"$cli" ctl plugin mark
"$cli" ctl frame-step 5
wait_for frame 69
"$cli" ctl plugin jump
wait_for frame 64
echo "Lua mark and jump restored the expected frame."
wait_for resume false
wait_for volume 30
"$cli" ctl plugins enable step
"$cli" ctl plugins set step frames 6
"$cli" ctl plugins set step backward true
"$cli" ctl plugin skip
wait_for frame 58
"$cli" ctl plugins reload
"$cli" ctl plugins disable step
wait_for plugins review
for page in playback video audio decoders mixer subtitle interface keys profiles plugins updates off; do
    "$cli" ctl settings "$page"
    sleep 0.2
    wait_for state paused
done
echo "Configured Lua commands and all settings pages verified."
open -a "$app" "$work/試験"
wait_for file "$media"
wait_for count 2
"$cli" ctl next
wait_for file "$second"
"$cli" ctl quit
echo "Launch Services, Japanese paths, folder playback and Metal frame changes verified."
