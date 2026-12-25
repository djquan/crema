#!/bin/sh
# Copy private fixtures into the ignored test folders without writing through an existing name.
set -eu
umask 077

src="${CREMA_LIBRARY:-$HOME/Pictures/Photos}"
fixtures=$(CDPATH= cd "$(dirname "$0")/.." && pwd -P)/fixtures
work=
copied=0
trap 'if [ -n "$work" ]; then rm -rf "$work"; fi' EXIT

refuse() {
    echo "fetch-fixtures: unsafe destination: $1" >&2
    exit 1
}

if [ ! -d "$src" ]; then
    echo "fetch-fixtures: missing source folder: $src" >&2
    exit 1
fi

for dir in "$fixtures" "$fixtures/raw" "$fixtures/heic"; do
    if [ -L "$dir" ] || [ "$dir" -ef "$src" ]; then
        refuse "$dir"
    fi
done

copy_set() {
    dest=$1
    shift
    mkdir -p "$dest"
    work=$(mktemp -d "$dest/.fetch.XXXXXX")
    for name do
        if [ ! -f "$src/$name" ]; then
            echo "missing: $src/$name" >&2
            continue
        fi
        target=$dest/$name
        if [ -L "$target" ] || [ "$target" -ef "$src/$name" ] || { [ -e "$target" ] && [ ! -f "$target" ]; }; then
            refuse "$target"
        fi
        cp -p "$src/$name" "$work/$name"
        chmod 600 "$work/$name"
        mv -f "$work/$name" "$target"
        copied=1
    done
    rmdir "$work"
    work=
    ls -l "$dest"
}

copy_set "$fixtures/raw" DSC00294.ARW DSC00294.xmp IMG_4095.DNG IMG_4103.DNG \
    P8020007.ORF P8050110.ORF P8050110.JPG P8050110.xmp IMG_4002.JPG IMG_3324.HEIC

# The app tests take every file in raw, so keep rotated and unprofiled HEICs apart.
copy_set "$fixtures/heic" IMG_3139.HEIC IMG_1823.HEIC IMG_1851.HEIC

if [ "$copied" -eq 0 ]; then
    echo "fetch-fixtures: no matching files in $src" >&2
    exit 1
fi
