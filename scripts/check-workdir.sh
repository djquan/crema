#!/usr/bin/env bash
# CREMA_SCRIPT splits on whitespace. Keep its paths relative to a private directory
# so neither TMPDIR nor the screenshot destination can become script steps.
check_workspace() {
    local dest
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
