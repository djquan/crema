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
unset CDPATH
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/scripts/check-workdir.sh"
check_artifact_paths
work=$(mktemp -d "${TMPDIR:-/tmp}/crema-ci-smoke.XXXXXX")
trap 'rm -rf "$work"' EXIT
fail() { echo "ci-smoke: FAIL: $*" >&2; exit 1; }
sha() { shasum -a 256 "$1" | cut -d' ' -f1; }

# Even a check that fails to find its first photo must leave the folder untouched.
mkdir "$work/empty photos"
ln -s "$work/empty photos" "$work/alias"
for check in organization-check.sh window-check.py auto-check.py; do
    case $check in
        *.py) runner=(python3 -I) ;;
        *.sh) runner=(bash) ;;
    esac
    if CREMA_TEST_PHOTOS="$work/empty photos" TMPDIR="$work/alias" \
        "${runner[@]}" "$root/scripts/$check" >"$work/path-check" 2>&1; then
        fail "$check accepted a temporary directory inside the photo folder"
    fi
    grep -qF "outside fixtures and test photos: $work/empty photos" "$work/path-check" ||
        fail "$check did not refuse the photo folder by name"
    [ -z "$(ls -A "$work/empty photos")" ] || fail "$check wrote to the photo folder"
done
if CREMA_TEST_PHOTOS="$work/empty photos" check_artifact_paths "$work/alias/new/../../out" \
    >"$work/path-check" 2>&1; then
    fail "a screenshot path could create intermediate folders inside the photo folder"
fi
grep -qF "outside fixtures and test photos: $work/empty photos/new" "$work/path-check" ||
    fail "the intermediate folder was not refused by name"

mkdir "$work/rotated photos"
ln -s "$work/rotated photos" "$work/heic"
if CREMA_TEST_PHOTOS="$work/alias" check_artifact_paths "$work/rotated photos/shots" \
    >"$work/path-check" 2>&1; then
    fail "a screenshot path could write beside the staged HEIC samples"
fi
grep -qF "outside fixtures and test photos: $work/rotated photos/shots" "$work/path-check" ||
    fail "the staged HEIC folder was not refused by name"
CREMA_TEST_PHOTOS="$work/empty photos" TMPDIR="$work" check_artifact_paths

cargo build --quiet --release --locked -p crema-cli --manifest-path "$root/Cargo.toml"
crema="$root/target/release/crema"

bash "$root/scripts/stage-photos.sh" "$work" "${1:-}"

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
    raw="$work/fixtures/raw"
    if CREMA_TEST_PHOTOS="$raw" TMPDIR="$work/fixtures" check_artifact_paths \
        >"$work/path-check" 2>&1; then
        fail "temporary files could land beside the staged Sony preview"
    fi
    grep -qF "outside fixtures and test photos: $work/fixtures" "$work/path-check" ||
        fail "the preview folder was not refused by name"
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
