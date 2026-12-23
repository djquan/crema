#!/usr/bin/env bash
# Milestone 6's check, driven through the real app on a copy of the 61 MP fixture ARW:
# slider drags in the viewer must show at least 30 frames a second, and an exposure edit
# must change the asset's grid thumbnail. Then the crop tool and compare: dragging a crop
# handle or the crop itself, straightening by drag, and panning compare's synchronized
# sides over two 61 MP pictures must each hold 60 frames a second.
#
# usage: scripts/viewer-check.sh [screenshot-dir]
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)

# An app nobody touches for about 25 s gets App Nap, which drops it to 60 fps and below.
if command -v defaults >/dev/null; then
    defaults write crema-app NSAppSleepDisabled -bool YES
fi
cargo build --quiet --release -p crema-app --manifest-path "$root/Cargo.toml"
app="$root/target/release/crema-app"

work=$(mktemp -d "${TMPDIR:-/tmp}/crema-viewer-check.XXXXXX")
trap 'rm -rf "$work"; defaults delete crema-app NSAppSleepDisabled 2>/dev/null || true' EXIT
shots=${1:-$work}
photos="$work/photos"
mkdir -p "$photos" "$work/config" "$work/cache" "$shots"
cp "$root/fixtures/raw/DSC00294.ARW" "$root/fixtures/raw/DSC00294.xmp" "$photos/"
original=$(shasum -a 256 "$photos/DSC00294.ARW")

fail() { echo "viewer-check: FAIL: $*" >&2; exit 1; }

CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="$shots/viewer-check.png" CREMA_SCRIPT="
        wait-scan key:Home wait-thumbs thumb:$work/before.png
        open wait-render
        drag:tone.exposure=0..2/120
        drag:wb.temperature=4000..9000/120
        drag:detail.clarity=0..0.8/120
        zoom:100 wait-render drag:tone.exposure=2..0/120
        zoom:fit wait-render edit:tone.exposure=0 wait-render
        key:Escape wait-writes wait-thumbs thumb:$work/edited.png
        open wait-render edit:tone.exposure=1.5 wait-render
        key:Escape wait-writes wait-thumbs thumb:$work/brighter.png" \
    "$app" "$photos" 2>&1 | tee "$work/log"

drags=$(grep -c '^crema: drag ' "$work/log" || true)
[ "$drags" -eq 4 ] || fail "expected 4 drag reports, got $drags"
grep -E '^crema: drag ' "$work/log" | while read -r line; do
    fps=$(echo "$line" | sed -E 's/.*\(([0-9.]+) fps\).*/\1/')
    awk -v f="$fps" 'BEGIN { exit !(f >= 30) }' || fail "under 30 fps: $line"
done
echo "drags: every one held 30 fps or more"

mean() { grep -F "thumb $1:" "$work/log" | sed -E 's/.*mean ([0-9.]+).*/\1/'; }
before=$(mean "$work/before.png") edited=$(mean "$work/edited.png")
brighter=$(mean "$work/brighter.png")
[ -n "$before" ] && [ -n "$edited" ] && [ -n "$brighter" ] || fail "no thumbnail readings"
cmp -s "$work/before.png" "$work/edited.png" && fail "editing did not change the thumbnail"
cmp -s "$work/edited.png" "$work/brighter.png" && fail "+1.5 EV did not change the thumbnail"
awk -v a="$brighter" -v b="$edited" 'BEGIN { exit !(a > b + 10) }' ||
    fail "the +1.5 EV thumbnail is not brighter: mean $edited -> $brighter"
cp "$work/before.png" "$shots/viewer-check-thumb-before.png"
cp "$work/brighter.png" "$shots/viewer-check-thumb-after.png"
echo "thumbnail: mean $before unedited, $edited edited at 0 EV, $brighter at +1.5 EV"

pair="$work/pair"
mkdir -p "$pair"
cp "$root/fixtures/raw/DSC00294.ARW" "$pair/DSC00294.ARW"
cp "$root/fixtures/raw/DSC00294.ARW" "$pair/DSC00295.ARW"
CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="$shots/viewer-check-compare.png" CREMA_SCRIPT="
        wait-scan key:Home wait-thumbs open wait-render key:c wait-render
        crop:3:2 crop-drag:br=-1800:-1200/120 crop-drag:move=600:300/120
        crop-drag:tl=400:300/120 crop-drag:rotate=5/120 wait-render
        shot:$shots/viewer-check-crop.png key:Enter wait-render key:Escape
        key:Home key:shift+Right key:k wait-render zoom:100 toggle:sync wait-render
        pan:right=-400:-250/120 pan:left=300:200/120" \
    "$app" "$pair" 2>&1 | tee "$work/log2"

moves=$(grep -cE '^crema: (crop-drag|pan) ' "$work/log2" || true)
[ "$moves" -eq 6 ] || fail "expected 6 crop and pan reports, got $moves"
grep -E '^crema: (crop-drag|pan) ' "$work/log2" | while read -r line; do
    ui=$(echo "$line" | sed -E 's/.*ms \(([0-9.]+) fps\), frame.*/\1/')
    awk -v f="$ui" 'BEGIN { exit !(f >= 60) }' || fail "under 60 fps on screen: $line"
    case "$line" in
    *Turn*|*pan*)
        shown=$(echo "$line" | sed -E 's/.*while moving \(([0-9.]+) fps a side\).*/\1/')
        # 118 of the 120 moves can land: a 60 Hz display reads 59.0 here at its best.
        awk -v f="$shown" 'BEGIN { exit !(f >= 59) }' || fail "under 59 renders a second: $line"
        ;;
    esac
done
echo "crop and compare: every drag held 60 fps"

grep -q 'crema:Edits' "$photos/DSC00294.xmp" || fail "the edit was not saved to the sidecar"
[ "$(shasum -a 256 "$photos/DSC00294.ARW")" = "$original" ] || fail "the ARW changed"
echo "viewer-check: OK"
