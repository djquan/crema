#!/usr/bin/env bash
# Milestone 7's check, driven through the real app on a copy of the 61 MP fixture ARW: edit
# it, export it full size from the export sheet, and confirm the JPEG is byte-identical to
# what `crema render` writes from the same sidecar. A second export keeps metadata, which
# exiftool must read back, and a third lands beside the first without replacing it. Then a
# PNG, a TIFF, and a JPEG with a border, a resolution, and a copyright each match
# `crema render` given the same flags, and exiftool reads the resolution and copyright back,
# as it does the copyright of a last export that keeps metadata.
#
# usage: scripts/export-check.sh [screenshot-dir]
set -euo pipefail

unset CDPATH
root=$(cd "$(dirname "$0")/.." && pwd)
command -v exiftool >/dev/null || { echo "export-check: needs exiftool" >&2; exit 2; }
source "$root/scripts/check-workdir.sh"
check_workspace export "${1:-}"
cargo build --quiet --release -p crema-app -p crema-cli --manifest-path "$root/Cargo.toml"
app="$root/target/release/crema-app"
cli="$root/target/release/crema"

cd -- "$work"
out="$work/out"
cp "$raw/DSC00294.ARW" "$raw/DSC00294.xmp" "$photos/"
original=$(shasum -a 256 "$photos/DSC00294.ARW")

fail() { echo "export-check: FAIL: $*" >&2; exit 1; }
copyright="©2026-Crema-Check"
exif_copyright="(C)2026-Crema-Check"

# Keep the display connection when ~/out resolves inside the test directory.
XAUTHORITY="${XAUTHORITY:-${HOME:-}/.Xauthority}" HOME="$work" \
    CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="shots/export-check.png" CREMA_SCRIPT="
        wait-scan key:Home key:4 open wait-render
        edit:tone.exposure=0.7 edit:wb.temperature=6200 edit:enhance.contrast=0.25
        edit:detail.clarity=0.3 edit:crop.straighten=3 edit:vignette.amount=-0.4
        wait-render wait-writes
        export:open export:folder=~/out export:format=jpeg export:quality=90
        export:size=none export:metadata=strip export:name={name} export:after=none
        shot:shots/export-sheet.png
        export:start wait-export shot:shots/export-finished.png key:Escape
        export:open export:metadata=keep export:name={name}-{rating}stars
        export:start wait-export key:Escape
        export:open export:metadata=strip export:name={name} export:start wait-export
        key:Escape
        export:open export:format=png export:size=1600 export:border=2.5
        export:border-color=#336699 export:dpi=150 export:copyright=$copyright
        export:name={name}-framed shot:shots/export-sheet-framed.png
        export:start wait-export key:Escape
        export:open export:format=tiff export:size=1200 export:border=10
        export:border-color=white export:dpi=240 export:start wait-export key:Escape
        export:open export:format=jpeg export:quality=78 export:size=2048 export:border=0.5
        export:border-color=black export:dpi=72 export:start wait-export key:Escape
        export:open export:metadata=keep export:border=none export:size=1024
        export:name={name}-kept export:start wait-export
        key:Escape key:shift+? shot:shots/help-overlay.png key:Escape" \
    "$app" "$photos" 2>&1 | tee "$work/log"

grep -q 'crema:Edits' "$photos/DSC00294.xmp" || fail "the edits were not saved to the sidecar"
[ "$(grep -c '^crema: export: 1 written, 0 failed$' "$work/log")" -eq 7 ] ||
    fail "expected seven single-file exports"
for name in DSC00294.jpg DSC00294-4stars.jpg DSC00294-1.jpg DSC00294-framed.png \
    DSC00294-framed.tif DSC00294-framed.jpg DSC00294-kept.jpg; do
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

# ext, long edge, border percent, border color, dpi, the framed long edge, the native
# resolution tags and what they read
framed() {
    local ext=$1 edge=$2 border=$3 color=$4 dpi=$5 long=$6 native=$7 expected=$8
    shift 8
    local app="$out/DSC00294-framed.$ext"
    "$cli" render "$photos/DSC00294.ARW" --out "$work/cli-framed.$ext" --long-edge "$edge" \
        --border "$border" --border-color "$color" --dpi "$dpi" --copyright "$copyright" "$@" >/dev/null
    cmp "$app" "$work/cli-framed.$ext" ||
        fail "the app's framed $ext differs from crema render's"
    local w h
    w=$(exiftool -s3 -ImageWidth "$app") h=$(exiftool -s3 -ImageHeight "$app")
    [ "$(( w > h ? w : h ))" -eq "$long" ] ||
        fail "the framed $ext is ${w}x$h, not $long on the long edge"
    local tags
    tags=$(exiftool -s3 -n -f -EXIF:XResolution -EXIF:YResolution -EXIF:ResolutionUnit \
        -EXIF:Copyright -XMP-dc:Rights -XMP-xmpRights:Marked -EXIF:Make "$app" | tr '\n' '|')
    [ "$tags" = "$dpi|$dpi|2|$exif_copyright|$copyright|True|-|" ] ||
        fail "the framed $ext reads $tags"
    # shellcheck disable=SC2086
    [ "$(exiftool -s3 -n $native "$app" | tr '\n' ' ')" = "$expected" ] ||
        fail "the framed $ext's own resolution reads $(exiftool -s3 -n $native "$app")"
    echo "export: $ext ${w}x$h at $dpi dpi, $border% $color border, \"$copyright\", byte-identical to crema render"
    exiftool -s -G1 -n -XResolution -YResolution -ResolutionUnit $native -Copyright -Rights -Marked "$app"
}
framed png 1600 2.5 '#336699' 150 1680 '-PixelsPerUnitX -PixelsPerUnitY -PixelUnits' '5906 5906 1 '
framed tif 1200 10 '#ffffff' 240 1440 '-IFD0:XResolution -IFD0:ResolutionUnit' '240 2 '
framed jpg 2048 0.5 '#000000' 72 2068 '-JFIF:XResolution -JFIF:YResolution -JFIF:ResolutionUnit' '72 72 1 ' --quality 78

"$cli" render "$photos/DSC00294.ARW" --out "$work/cli-kept.jpg" --long-edge 1024 \
    --quality 78 --metadata keep --dpi 72 --copyright "$copyright" >/dev/null
cmp "$out/DSC00294-kept.jpg" "$work/cli-kept.jpg" || fail "the kept RAW exports differ"
kept=$(exiftool -s3 -n -f -Make -Rating -EXIF:Copyright -Rights -XResolution "$out/DSC00294-kept.jpg" |
    tr '\n' '|')
echo "export: kept with a copyright: $kept"
case $kept in
    [Ss][Oo][Nn][Yy]"|4|$exif_copyright|$copyright|72|") ;;
    *) fail "the kept export with a copyright reads $kept" ;;
esac

[ "$(shasum -a 256 "$photos/DSC00294.ARW")" = "$original" ] || fail "the ARW changed"
# Add a known position to a disposable JPEG so this check also works with cameras without GPS.
mkdir "$work/location"
located="$work/location/marked.jpg"
exiftool -q -GPSLatitude=48.2 -GPSLatitudeRef=N -GPSLongitude=7.5 -GPSLongitudeRef=E \
    -GPSAltitude=135 -EXIF:DateTimeOriginal="2026:01:01 00:05:07" -EXIF:OffsetTimeOriginal=+09:00 \
    -o "$located" "$out/DSC00294-kept.jpg"
start=$(shasum -a 256 "$located")
# The reference photo's private fields must stay in the sidecar, even when we keep metadata.
cat >"$located.xmp" <<'XML'
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:d="http://purl.org/dc/elements/1.1/" xmlns:h="urn:history"
        xmlns:p="http://ns.adobe.com/xap/1.0/">
  <r:Description r:about="">
   <h:reference><r:RDF><r:Description p:Rating="1" d:title="Private" d:rights="Reference only">
    <d:description>Private notes</d:description>
    <d:creator><r:Seq><r:li>Reference artist</r:li></r:Seq></d:creator>
   </r:Description></r:RDF></h:reference>
   <d:title><r:Alt><r:li xml:lang="x-default">Photo title</r:li></r:Alt></d:title>
   <d:creator><r:Seq><r:li>Photographer</r:li></r:Seq></d:creator>
  </r:Description>
 </r:RDF>
</x:xmpmeta>
XML
XAUTHORITY="${XAUTHORITY:-${HOME:-}/.Xauthority}" HOME="$work" \
    CREMA_CONFIG_DIR="$work/privacy" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT="shots/omit-gps-finished.png" CREMA_SCRIPT="
        wait-scan key:Home key:5 wait-writes
        export:open export:folder=~/out export:format=jpeg export:size=640
        export:metadata=keep export:name={folder}-{n:04}-{date}_{time} shot:shots/export-pattern.png
        export:start wait-export key:Escape
        export:open export:metadata=no-gps export:name=unlocated shot:shots/omit-gps.png
        export:start wait-export key:Escape
        export:open export:format=png export:start wait-export key:Escape
        export:open export:format=tiff export:start wait-export" \
    "$app" "$work/location" 2>&1 | tee "$work/locations.log"
[ "$(grep -c '^crema: export: 1 written, 0 failed$' "$work/locations.log")" -eq 4 ] ||
    fail "expected four location checks"
control="$out/location-0001-2026-01-01_00-05-07.jpg"
[ -f "$control" ] || fail "the name lost the folder, number, camera date, or local time"
[ -n "$(exiftool -s3 -GPSLatitude "$control")" ] || fail "the control lost its GPS"
"$cli" render "$located" --out "$work/located.jpg" --long-edge 640 --metadata keep >/dev/null
cmp "$control" "$work/located.jpg" || fail "the kept JPEG exports differ"
for ext in jpg png tif; do
    file="$out/unlocated.$ext"
    "$cli" render "$located" --out "$work/unlocated.$ext" --long-edge 640 --metadata no-gps >/dev/null
    cmp "$file" "$work/unlocated.$ext" || fail "the $ext exports without GPS differ"
    [ "$(exiftool -s3 -a -GPS:all '-XMP:GPS*' -XMP-xmp:Rating "$file")" = 5 ] ||
        fail "Omit GPS left coordinates or lost the rating in $ext"
done
for file in "$control" "$out"/unlocated.{jpg,png,tif}; do
    fields=$(exiftool -a -s3 -XMP-dc:Title -XMP-dc:Creator -XMP-dc:Description -XMP-dc:Rights "$file" | tr '\n' '|')
    [ "$fields" = "Photo title|Photographer|" ] || fail "unexpected credits in $file: $fields"
done
grep -q 'p:Rating="1" d:title="Private"' "$located.xmp" || fail "the reference rating changed"
[ "$(shasum -a 256 "$located")" = "$start" ] || fail "the source JPEG changed"

echo "export-check: OK"
