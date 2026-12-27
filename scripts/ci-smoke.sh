#!/usr/bin/env bash
# Drives the release CLI through public RAW samples and the synthetic HEICs. The samples come
# from raw.pixls.us and are checked by hash. They give CI real ARW, ORF, and DNG decoding
# without the private fixtures. --workspace also stages a full grid for ci-test.sh.
#
# usage: scripts/ci-smoke.sh [--workspace]
set -euo pipefail

if (( $# > 1 )) || [[ $# == 1 && $1 != --workspace ]]; then
    echo 'usage: scripts/ci-smoke.sh [--workspace]' >&2
    exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
samples="$root/.ci-samples"
work=$(mktemp -d "${TMPDIR:-/tmp}/crema-ci-smoke.XXXXXX")
download=
trap 'rm -rf "$work"; if [ -n "$download" ]; then rm -f "$download"; fi' EXIT
fail() { echo "ci-smoke: FAIL: $*" >&2; exit 1; }
sha() { shasum -a 256 "$1" | cut -d' ' -f1; }

cargo build --quiet --release --locked -p crema-cli --manifest-path "$root/Cargo.toml"
crema="$root/target/release/crema"

[ ! -L "$samples" ] || fail "the sample cache is a symlink"
mkdir -p "$samples" "$work/photos"
fetch() {
    local name=$1 url=$2 want=$3
    local sample="$samples/$name" copy="$work/photos/$name"
    if [ -L "$sample" ] || { [ -e "$sample" ] && [ ! -f "$sample" ]; }; then
        fail "$sample is not a regular file"
    fi
    if [ ! -f "$sample" ]; then
        download=$(mktemp "$samples/.download.XXXXXX")
        curl -fsSL --retry 3 -o "$download" "$url"
        [ "$(sha "$download")" = "$want" ] || fail "$name does not match its hash"
        mv -f "$download" "$sample"
        download=
    fi
    cp "$sample" "$copy"
    [ "$(sha "$copy")" = "$want" ] || fail "$name does not match its hash"
}
fetch sample.ARW 'https://raw.pixls.us/data/Sony/ILCE-7M3/_DSC0009.ARW' \
    250784580ea527442c09004417bb0eead484f2bf3ee8f9121a776ac65bb50d0f
fetch sample.ORF 'https://raw.pixls.us/data/Olympus/E-M10/P3180165.ORF' \
    d7f6ac99ee1f824e81ec0e71599f0f87f9b2e2675f7ddfdb21202281b8bdc5e0
fetch sample.DNG 'https://raw.pixls.us/data/Apple/iPhone%2012%20Pro/IMG_1361.DNG' \
    e91e77a4533ed7cce551d83330676ea5c47dd5e55fb38adda7819366afdbdfc2
cp "$root/fixtures/synthetic/sane.HEIC" "$work/photos/sample.HEIC"

for raw in sample.ARW sample.ORF sample.DNG sample.HEIC; do
    before=$(sha "$work/photos/$raw")
    for ext in jpg png tif; do
        "$crema" render "$work/photos/$raw" --out "$work/$raw.$ext" --long-edge 512 >/dev/null
        [ -s "$work/$raw.$ext" ] || fail "$raw wrote no $ext"
    done
    "$crema" rate "$work/photos/$raw" 3 >/dev/null
    "$crema" flag "$work/photos/$raw" picked >/dev/null
    [ "$(sha "$work/photos/$raw")" = "$before" ] || fail "$raw was changed"
done

for ext in jpg png tif; do
    cp "$work/sample.ARW.$ext" "$work/photos/again.$ext"
    "$crema" render "$work/photos/again.$ext" --out "$work/again-$ext.jpg" >/dev/null
    [ -s "$work/again-$ext.jpg" ] || fail "an exported $ext does not read back"
done

"$crema" scan "$work/photos" | tee "$work/scan"
grep -q 'library scan: 7 assets' "$work/scan" || fail "the scan did not find 7 assets"
"$crema" thumbs "$work/photos" --cache "$work/cache" | tee "$work/thumbs"
grep -q '^failures 0$' "$work/thumbs" || fail "a thumbnail failed"

for hostile in bomb_65280 budget_1900 t422 red_pq2020; do
    if "$crema" render "$root/fixtures/synthetic/$hostile.HEIC" --out "$work/no.jpg" 2>"$work/err"; then
        fail "$hostile was rendered"
    fi
    [ ! -e "$work/no.jpg" ] || fail "$hostile left a file"
done

if [[ ${1:-} == --workspace ]]; then
    # Keep the app's grid order and orientation cases without touching private fixtures.
    fetch large.ARW 'https://raw.pixls.us/data/Sony/ILCE-7RM4/DSC00397.ARW' \
        e6dafe42643f69ab9d1fd00414b7a1f5104df354bb589201600ac934b29b5e4a
    raw="$work/fixtures/raw"
    mkdir -p "$raw" "$work/fixtures/heic"
    cp "$work/photos/large.ARW" "$raw/DSC00294.ARW"
    cp "$work/photos/sample.ARW" "$work/fixtures/preview.ARW"
    exiftool -q -o "$raw/IMG_4095.DNG" -IFD0:Orientation#=1 -XMP-crs:Exposure2012=0 "$work/photos/sample.DNG"
    cp "$work/photos/sample.DNG" "$raw/IMG_4103.DNG"
    exiftool -q -o "$raw/P8020007.ORF" -IFD0:Orientation#=6 "$work/photos/sample.ORF"
    cp "$work/photos/sample.ORF" "$raw/P8050110.ORF"
    cp "$root/fixtures/synthetic/grid_256.HEIC" "$raw/IMG_3324.HEIC"
    exiftool -q -overwrite_original -EXIF:DateTimeOriginal='2025:07:26 19:36:22' \
        -EXIF:OffsetTimeOriginal=-04:00 -EXIF:Make=Apple -EXIF:Model='iPhone 15 Pro Max' \
        -EXIF:LensModel='iPhone 15 Pro Max back triple camera 2.22mm f/2.2' \
        -EXIF:ExposureTime=1/40 -EXIF:FNumber=2.2 -EXIF:ISO=1250 \
        -EXIF:FocalLength=2.22 -EXIF:ExposureCompensation=0 "$raw/IMG_3324.HEIC"
    # Each turn is recorded twice. The reader must apply it only once.
    grid="$root/fixtures/synthetic/grid_4032_rot3.HEIC"
    portrait="$work/fixtures/heic/IMG_3139.HEIC"
    inverted="$work/fixtures/heic/IMG_1823.HEIC"
    exiftool -q -o "$portrait" -EXIF:Orientation#=6 "$grid"
    exiftool -q -o "$inverted" -QuickTime:Rotation=180 -EXIF:Orientation#=3 "$grid"
    turns() { exiftool -n -p '$QuickTime:Rotation $EXIF:Orientation' "$1"; }
    [ "$(turns "$portrait")" = '3 6' ] || fail "wrong HEIC portrait rotation"
    [ "$(turns "$inverted")" = '2 3' ] || fail "wrong HEIC upside-down rotation"
    # Compare the ORF with the camera's rendering of the very same scene.
    exiftool -b -PreviewImage "$raw/P8050110.ORF" >"$raw/P8050110.JPG"
    exiftool -q -overwrite_original -TagsFromFile "$raw/P8050110.ORF" \
        -EXIF:DateTimeOriginal -EXIF:Make -EXIF:Model -EXIF:LensModel -EXIF:ExposureTime \
        -EXIF:FNumber -EXIF:ISO -EXIF:FocalLength -EXIF:ExposureCompensation "$raw/P8050110.JPG"
    # The sky test needs the iPhone scene. Keep its turn in the JPEG's EXIF.
    "$crema" render "$raw/IMG_4095.DNG" --out "$raw/IMG_4002.JPG"
    cat >"$work/seed.xmp" <<'XMP'
<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="-0.05"/>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
XMP
    exiftool -q -overwrite_original -EXIF:Orientation#=6 -EXIF:DateTimeOriginal='2026:08:30 13:37:17' \
        "-XMP<=$work/seed.xmp" "$raw/IMG_4002.JPG"
    cp "$root/fixtures/xmp/lightroom-attribute-form.xmp" "$raw/DSC00294.xmp"
    cp "$root/fixtures/xmp/lightroom-attribute-form.xmp" "$raw/P8050110.xmp"
    (cd "$root" && CREMA_TEST_PHOTOS="$raw" scripts/ci-test.sh)
    if [[ ${CREMA_TEST_DESKTOP:-0} == 1 ]]; then
        (
            cd "$root"
            cargo build --quiet --locked -p crema-app
            unset WAYLAND_DISPLAY WAYLAND_SOCKET
            export CREMA_TEST_PHOTOS="$raw" TMPDIR="$work" ICED_BACKEND=tiny-skia XDG_SESSION_TYPE=x11
            mkdir -m 700 "$work/runtime"
            export XDG_RUNTIME_DIR="$work/runtime"
            xvfb-run -a scripts/organization-check.sh target/debug/crema-app
            xvfb-run -a python3 -I scripts/window-check.py target/debug/crema-app
        )
    fi
fi

echo "ci-smoke: passed"
