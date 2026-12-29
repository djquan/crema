#!/usr/bin/env bash
# Drive the sidecar check through the real app on copies of the test photos:
# rate, flag, and reject three files, confirm their sidecars differ from the originals only
# in xmp:Rating and crema: properties, then rewrite one with exiftool and confirm the app
# reads its flag and new rating, both on window focus and on a fresh scan. Last, add keywords
# through the app, confirm the sidecars differ only in dc:subject, lr:hierarchicalSubject,
# and their namespace declarations, and that exiftool reads back the same keywords.
#
# usage: scripts/sidecar-check.sh [screenshot-dir]
set -euo pipefail

unset CDPATH
root=$(cd "$(dirname "$0")/.." && pwd)
command -v exiftool >/dev/null || { echo "sidecar-check: needs exiftool" >&2; exit 2; }
source "$root/scripts/check-workdir.sh"
check_workspace sidecar "${1:-}"
cargo build --quiet --release -p crema-app --manifest-path "$root/Cargo.toml"
app="$root/target/release/crema-app"

cd -- "$work"
mkdir "$work/before"
cp "$raw"/{DSC00294.ARW,DSC00294.xmp,IMG_3324.HEIC,IMG_4002.JPG,IMG_4095.DNG,IMG_4103.DNG} \
    "$raw"/{P8020007.ORF,P8050110.ORF,P8050110.JPG,P8050110.xmp} "$photos/"
cp "$photos/DSC00294.xmp" "$photos/P8050110.xmp" "$work/before/"
exiftool -b -XMP "$photos/IMG_4002.JPG" >"$work/before/IMG_4002.JPG.xmp"
originals() (
    cd "$photos"
    for file in ./*; do
        case "$file" in *.[xX][mM][pP]) continue ;; esac
        shasum -a 256 "$file"
    done
)
originals >"$work/originals.sha"

crema() {
    CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
        CREMA_SCREENSHOT="$1" CREMA_SCRIPT="$2" "$app" "$photos"
}

fail() { echo "sidecar-check: FAIL: $*" >&2; exit 1; }

expect_line() {
    grep -qxF "$2" "$1" || { cat "$1" >&2; fail "$1 lacks '$2'"; }
}

# Grid order: DSC00294.ARW, IMG_3324.HEIC, IMG_4002.JPG, IMG_4095.DNG, IMG_4103.DNG,
# P8020007.ORF, P8050110.ORF (+JPG).
crema "shots/sidecar-check-culled.png" \
    "wait-scan key:Home key:3 key:End key:p click:2 key:x wait-writes wait-thumbs dump:culled.txt"
expect_line "$work/culled.txt" "DSC00294.ARW 3 None"
expect_line "$work/culled.txt" "P8050110.ORF 0 Picked"
expect_line "$work/culled.txt" "IMG_4002.JPG 0 Rejected"

strip() { perl -0pe 's/\s+(?:xmlns:crema|crema:\w+|xmp:Rating)="[^"]*"//g' "$1"; }
for sidecar in DSC00294.xmp P8050110.xmp IMG_4002.JPG.xmp; do
    before="$work/before/$sidecar" after="$photos/$sidecar"
    [ -f "$after" ] || fail "$sidecar was not written"
    cmp -s "$before" "$after" && fail "$sidecar did not change"
    echo "--- $sidecar"
    diff <(tr " " "\n" <"$before") <(tr " " "\n" <"$after") | grep -E "^[<>] *[^ ]" || true
    diff <(strip "$before") <(strip "$after") >/dev/null ||
        fail "$sidecar changed beyond xmp:Rating and crema: properties"
done
originals | cmp -s - "$work/originals.sha" || fail "an original file changed"
echo "sidecars: only xmp:Rating and crema: properties changed; originals untouched"

# Another tool rewrites P8050110.xmp while the app runs; focus makes the app look again.
crema "shots/sidecar-check-reread.png" \
    "wait-scan dump:opened.txt wait:8000 focus wait:1500 dump:refocused.txt" &
pid=$!
for _ in $(seq 100); do [ -s "$work/opened.txt" ] && break; sleep 0.1; done
[ -s "$work/opened.txt" ] || fail "the app never finished scanning"
expect_line "$work/opened.txt" "P8050110.ORF 0 Picked"
exiftool -q -overwrite_original -XMP-xmp:Rating=2 "$photos/P8050110.xmp"
grep -q 'crema:Flag' "$photos/P8050110.xmp" || fail "exiftool dropped crema:Flag"
wait "$pid"
expect_line "$work/refocused.txt" "P8050110.ORF 2 Picked"
expect_line "$work/refocused.txt" "DSC00294.ARW 3 None"

crema "shots/sidecar-check-rescan.png" "wait-scan dump:rescanned.txt"
expect_line "$work/rescanned.txt" "P8050110.ORF 2 Picked"
expect_line "$work/rescanned.txt" "IMG_4002.JPG 0 Rejected"
echo "exiftool rewrite: the app reads rating 2 and the flag, on focus and on a fresh scan"

# Keywords: DSC00294 and IMG_3324 get Animals > Dog and Sunset, the P8050110 pair Places > Italy.
cp "$photos/DSC00294.xmp" "$photos/P8050110.xmp" "$work/before/"
crema "shots/sidecar-check-keywords.png" \
    "wait-scan click:0 key:shift+Right keyword:Animals_>_Dog keyword:Sunset click:6 keyword:Places|Italy wait-writes open:0 wait-render panel:keywords"
crema "shots/sidecar-check-keywords-rescan.png" "wait-scan dump:keyworded.txt"
expect_line "$work/keyworded.txt" "DSC00294.ARW 3 None Animals|Dog,Sunset"
expect_line "$work/keyworded.txt" "IMG_3324.HEIC 0 None Animals|Dog,Sunset"
expect_line "$work/keyworded.txt" "P8050110.ORF 2 Picked Places|Italy"

unbag() {
    perl -0pe 's/\n\s*<(dc:subject|lr:hierarchicalSubject)>.*?<\/\1>//gs; s/\s+xmlns:(?:lr|dc)="[^"]*"//g' "$1"
}
for sidecar in DSC00294.xmp P8050110.xmp; do
    before="$work/before/$sidecar" after="$photos/$sidecar"
    cmp -s "$before" "$after" && fail "$sidecar did not change"
    echo "--- $sidecar"
    diff "$before" "$after" | grep -E "^[<>]" || true
    diff <(unbag "$before") <(unbag "$after") >/dev/null ||
        fail "$sidecar changed beyond dc:subject, lr:hierarchicalSubject, and their namespaces"
    xmllint --noout "$after" || fail "$sidecar is not well-formed"
done
originals | cmp -s - "$work/originals.sha" || fail "an original file changed"

readback() { exiftool -s3 -f -sep "##" -XMP-dc:Subject -XMP-lr:HierarchicalSubject "$photos/$1" | paste -sd ' ' -; }
expect_readback() {
    got=$(readback "$1")
    [ "$got" = "$2" ] || fail "exiftool reads $1 as '$got', not '$2'"
    echo "exiftool $1: $got"
}
expect_readback DSC00294.xmp "Animals##Dog##Sunset Animals|Dog##Sunset"
expect_readback IMG_3324.HEIC.xmp "Animals##Dog##Sunset Animals|Dog##Sunset"
expect_readback P8050110.xmp "Places##Italy Places|Italy"
echo "keywords: only the keyword bags and their namespaces changed; exiftool reads them back"
echo "sidecar-check: OK"
