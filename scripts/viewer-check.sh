#!/usr/bin/env bash
# Milestone 6's check, driven through the real app on a copy of the 61 MP fixture ARW:
# slider drags in the viewer must show at least 30 frames a second, and an exposure edit
# must change the asset's grid thumbnail. Then the crop tool and compare: dragging a crop
# handle or the crop itself, straightening by drag, and panning compare's synchronized
# sides over two 61 MP pictures must each hold 60 frames a second.
#
# usage: scripts/viewer-check.sh [screenshot-dir]
set -euo pipefail

unset CDPATH
root=$(cd "$(dirname "$0")/.." && pwd)

source "$root/scripts/check-workdir.sh"
check_workspace viewer "${1:-}"
cargo build --quiet --release -p crema-app --manifest-path "$root/Cargo.toml"
app="$root/target/release/crema-app"

cd -- "$work"

# App Nap throttles a long unattended run. Leave any existing preference alone.
if [[ $(uname -s) == Darwin ]] && ! defaults read crema-app NSAppSleepDisabled >/dev/null 2>&1; then
    defaults write crema-app NSAppSleepDisabled -bool YES
    trap 'defaults delete crema-app NSAppSleepDisabled 2>/dev/null || true; rm -rf -- "$work"' EXIT
fi
cp "$raw/DSC00294.ARW" "$raw/DSC00294.xmp" "$photos/"
original=$(shasum -a 256 "$photos/DSC00294.ARW")

fail() { echo "viewer-check: FAIL: $*" >&2; exit 1; }

require_rate() {
    [[ $1 =~ ^[0-9]+([.][0-9]+)?$ ]] || fail "missing frame rate: $3"
    LC_ALL=C awk -v rate="$1" -v limit="$2" 'BEGIN { exit !(rate >= limit) }' ||
        fail "under $2 fps: $3"
}

require_change() {
    if cmp -s "$1" "$2"; then
        fail "$3"
    elif [[ $? != 1 ]]; then
        fail "could not compare $1 and $2"
    fi
}

CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="shots/viewer-check.png" CREMA_SCRIPT="
        wait-scan key:Home wait-thumbs thumb:shots/viewer-check-thumb-before.png
        open wait-render
        drag:tone.exposure=0..2/120
        drag:wb.temperature=4000..9000/120
        drag:detail.clarity=0..0.8/120
        zoom:100 wait-render drag:tone.exposure=2..0/120
        zoom:fit wait-render edit:tone.exposure=0 wait-render
        key:Escape wait-writes wait-thumbs thumb:edited.png
        open wait-render edit:tone.exposure=1.5 wait-render
        key:Escape wait-writes wait-thumbs thumb:shots/viewer-check-thumb-after.png" \
    "$app" "$photos" 2>&1 | tee "$work/log"

drags=$(grep -c '^crema: drag ' "$work/log" || true)
[ "$drags" -eq 4 ] || fail "expected 4 drag reports, got $drags"
grep -E '^crema: drag ' "$work/log" | while read -r line; do
    fps=$(echo "$line" | sed -E 's/.*\(([0-9.]+) fps\).*/\1/')
    require_rate "$fps" 30 "$line"
done
echo "drags: every one held 30 fps or more"

mean() { grep -F "thumb $1:" "$work/log" | sed -nE 's/.*mean ([0-9]+([.][0-9]+)?).*/\1/p'; }
before=$(mean "shots/viewer-check-thumb-before.png") edited=$(mean "edited.png")
brighter=$(mean "shots/viewer-check-thumb-after.png")
[ -n "$before" ] && [ -n "$edited" ] && [ -n "$brighter" ] || fail "no thumbnail readings"
require_change shots/viewer-check-thumb-before.png edited.png "editing did not change the thumbnail"
require_change edited.png shots/viewer-check-thumb-after.png "+1.5 EV did not change the thumbnail"
LC_ALL=C awk -v a="$brighter" -v b="$edited" 'BEGIN { exit !(a > b + 10) }' ||
    fail "the +1.5 EV thumbnail is not brighter: mean $edited -> $brighter"
echo "thumbnail: mean $before unedited, $edited edited at 0 EV, $brighter at +1.5 EV"

pair="$work/pair"
mkdir -p "$pair"
cp "$raw/DSC00294.ARW" "$pair/DSC00294.ARW"
cp "$raw/DSC00294.ARW" "$pair/DSC00295.ARW"
originals=$(shasum -a 256 "$pair/DSC00294.ARW" "$pair/DSC00295.ARW")
CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="shots/viewer-check-compare.png" CREMA_SCRIPT="
        wait-scan key:Home wait-thumbs open wait-render key:c wait-render
        crop:3:2 crop-drag:br=-1800:-1200/120 crop-drag:move=600:300/120
        crop-drag:tl=400:300/120 crop-drag:rotate=5/120 wait-render
        shot:shots/viewer-check-crop.png key:Enter wait-render key:Escape
        key:Home key:shift+Right key:k wait-render zoom:100 toggle:sync wait-render
        shot:start.png pan:right=-400:-250/120 shot:panned.png pan:left=300:200/120" \
    "$app" "$pair" 2>&1 | tee "$work/log2"

moves=$(grep -cE '^crema: (crop-drag|pan) ' "$work/log2" || true)
[ "$moves" -eq 6 ] || fail "expected 6 crop and pan reports, got $moves"
grep -E '^crema: (crop-drag|pan) ' "$work/log2" | while read -r line; do
    ui=$(echo "$line" | sed -E 's/.*ms \(([0-9.]+) fps\), frame.*/\1/')
    require_rate "$ui" 60 "$line"
    case "$line" in
    *Turn*|*pan*)
        shown=$(echo "$line" | sed -E 's/.*while moving \(([0-9.]+) fps a side\).*/\1/')
        # 118 of the 120 moves can land: a 60 Hz display reads 59.0 here at its best.
        require_rate "$shown" 59 "$line"
        ;;
    esac
done
require_change start.png panned.png "panning right did not change the view"
require_change panned.png shots/viewer-check-compare.png "panning left did not change the view"
echo "crop and compare: every drag held 60 fps"

grep -q 'crema:Edits' "$photos/DSC00294.xmp" || fail "the edit was not saved to the sidecar"
[ "$(shasum -a 256 "$photos/DSC00294.ARW")" = "$original" ] || fail "the ARW changed"
[ "$(shasum -a 256 "$pair/DSC00294.ARW" "$pair/DSC00295.ARW")" = "$originals" ] ||
    fail "a compare ARW changed"
echo "viewer-check: OK"
