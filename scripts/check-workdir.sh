#!/usr/bin/env bash
# Reject nested output paths before creating a directory, including through an alias.
check_artifact_paths() {
    TMPDIR=$(cd -P -- "${TMPDIR:-/tmp}" && pwd -P) || return 1
    export TMPDIR
    python3 -I "$root/scripts/check-workdir.py" "$@"
}

# CREMA_SCRIPT splits on whitespace. Keep its paths relative to a private directory
# so neither TMPDIR nor the screenshot destination can become script steps.
check_workspace() {
    local dest
    raw=$(cd -P -- "${CREMA_TEST_PHOTOS:-$root/fixtures/raw}" && pwd -P)
    check_artifact_paths "$2" || return 1
    work=$(mktemp -d "$TMPDIR/crema-$1-check.XXXXXX")
    trap 'rm -rf -- "$work"' EXIT
    photos="$work/photos"
    mkdir "$photos" "$work/config" "$work/cache"
    if [ -n "$2" ]; then
        mkdir -p -- "$2"
        dest=$(cd -P -- "$2" && pwd -P)
        ln -s "$dest" "$work/shots"
    else
        mkdir "$work/shots"
    fi
}
