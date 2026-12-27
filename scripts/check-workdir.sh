#!/usr/bin/env bash
# Reject nested output paths before creating a directory, including through an alias.
check_artifact_paths() {
    python3 -I - "$root/fixtures" "${CREMA_TEST_PHOTOS:-$root/fixtures/raw}" "${TMPDIR:-/tmp}" "$1" <<'PY'
from pathlib import Path
import sys

sources = [Path(p).resolve() for p in sys.argv[1:3]]
for path in filter(None, sys.argv[3:]):
    dest = Path(path).resolve()
    if any(dest.is_relative_to(source) for source in sources):
        sys.exit(f"Keep test output outside fixtures and test photos: {dest}")
PY
}

# CREMA_SCRIPT splits on whitespace. Keep its paths relative to a private directory
# so neither TMPDIR nor the screenshot destination can become script steps.
check_workspace() {
    local dest
    raw=$(cd -- "${CREMA_TEST_PHOTOS:-$root/fixtures/raw}" && pwd -P)
    check_artifact_paths "$2"
    TMPDIR=$(cd -- "${TMPDIR:-/tmp}" && pwd -P)
    work=$(mktemp -d "$TMPDIR/crema-$1-check.XXXXXX")
    trap 'rm -rf -- "$work"' EXIT
    photos="$work/photos"
    mkdir "$photos" "$work/config" "$work/cache"
    if [ -n "$2" ]; then
        mkdir -p -- "$2"
        dest=$(cd -- "$2" && pwd -P)
        ln -s "$dest" "$work/shots"
    else
        mkdir "$work/shots"
    fi
    cd -- "$work"
}
