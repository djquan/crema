#!/bin/sh
# Copies one small real file per format from the photo library into fixtures/raw/.
# The files are too large for git, so fixtures/raw/ is gitignored and rebuilt by this script.
set -eu

src="${CREMA_LIBRARY:-$HOME/Pictures/Photos}"
dest="$(dirname "$0")/../fixtures/raw"
mkdir -p "$dest"

for name in DSC00294.ARW DSC00294.xmp IMG_4095.DNG IMG_4103.DNG P8020007.ORF P8050110.ORF P8050110.JPG P8050110.xmp IMG_4002.JPG IMG_3324.HEIC; do
  if [ -f "$src/$name" ]; then
    cp -p "$src/$name" "$dest/$name"
  else
    echo "missing: $src/$name" >&2
  fi
done
chmod u+w "$dest"/*
ls -l "$dest"

# Turned and unprofiled HEICs, apart because the app's tests take every file in fixtures/raw/.
heic="$(dirname "$0")/../fixtures/heic"
mkdir -p "$heic"
for name in IMG_3139.HEIC IMG_1823.HEIC IMG_1851.HEIC; do
  if [ -f "$src/$name" ]; then
    cp -p "$src/$name" "$heic/$name"
  else
    echo "missing: $src/$name" >&2
  fi
done
chmod u+w "$heic"/*
ls -l "$heic"
