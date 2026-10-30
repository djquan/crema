#!/usr/bin/env bash
# Milestone 7's check, driven through the real app on a copy of the 61 MP fixture ARW: edit
# it, export it full size from the export sheet, and confirm the JPEG is byte-identical to
# what `crema render` writes from the same sidecar. A second export keeps metadata, which
# exiftool must read back, and a third lands beside the first without replacing it.
#
# usage: scripts/export-check.sh [screenshot-dir]
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
command -v exiftool >/dev/null || { echo "export-check: needs exiftool" >&2; exit 2; }
cargo build --quiet --release -p crema-app -p crema-cli --manifest-path "$root/Cargo.toml"
app="$root/target/release/crema-app"
cli="$root/target/release/crema"

work=$(mktemp -d "${TMPDIR:-/tmp}/crema-export-check.XXXXXX")
trap 'rm -rf "$work"' EXIT
shots=${1:-$work}
photos="$work/photos" out="$work/out"
mkdir -p "$photos" "$work/config" "$work/cache" "$shots"
cp "$root/fixtures/raw/DSC00294.ARW" "$root/fixtures/raw/DSC00294.xmp" "$photos/"
original=$(shasum -a 256 "$photos/DSC00294.ARW")

fail() { echo "export-check: FAIL: $*" >&2; exit 1; }

CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="$shots/export-check.png" CREMA_SCRIPT="
        wait-scan key:Home key:4 open wait-render
        edit:tone.exposure=0.7 edit:wb.temperature=6200 edit:enhance.contrast=0.25
        edit:detail.clarity=0.3 edit:crop.straighten=3 edit:vignette.amount=-0.4
        wait-render wait-writes
        export:open export:folder=$out export:format=jpeg export:quality=90
        export:size=none export:metadata=strip export:name={name} export:after=none
        shot:$shots/export-sheet.png
        export:start wait-export shot:$shots/export-finished.png key:Escape
        export:open export:metadata=keep export:name={name}-{rating}stars
        export:start wait-export key:Escape
        export:open export:metadata=strip export:name={name} export:start wait-export
        key:Escape key:shift+? shot:$shots/help-overlay.png key:Escape" \
    "$app" "$photos" 2>&1 | tee "$work/log"

grep -q 'crema:Edits' "$photos/DSC00294.xmp" || fail "the edits were not saved to the sidecar"
[ "$(grep -c '^crema: export: 1 written, 0 failed$' "$work/log")" -eq 3 ] ||
    fail "expected three single-file exports"
for name in DSC00294.jpg DSC00294-4stars.jpg DSC00294-1.jpg; do
    [ -f "$out/$name" ] || fail "$name was not written"
done

"$cli" render "$photos/DSC00294.ARW" --out "$work/cli.jpg"
cmp "$out/DSC00294.jpg" "$work/cli.jpg" ||
    fail "the app's export differs from crema render's"
cmp "$out/DSC00294.jpg" "$out/DSC00294-1.jpg" ||
    fail "exporting again wrote different bytes"
echo "export: the app's JPEG is byte-identical to crema render's ($(wc -c <"$work/cli.jpg" | tr -d ' ') bytes)"

dims=$(exiftool -s3 -ImageSize "$out/DSC00294.jpg")
echo "export: $dims, full size with the straighten crop"
tags=$(exiftool -s -Make -Model -LensModel -DateTimeOriginal -Rating -Orientation "$out/DSC00294-4stars.jpg")
echo "$tags"
echo "$tags" | grep -qE '^Rating +: 4$' || fail "the kept export lost its rating"
echo "$tags" | grep -qiE '^Make +: sony$' || fail "the kept export lost its camera"
echo "$tags" | grep -qE '^DateTimeOriginal' || fail "the kept export lost its capture time"
[ -z "$(exiftool -s3 -Make -Rating "$out/DSC00294.jpg")" ] || fail "the stripped export has metadata"

[ "$(shasum -a 256 "$photos/DSC00294.ARW")" = "$original" ] || fail "the ARW changed"
echo "export-check: OK"
