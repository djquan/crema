# Testing Crema

Crema has no mocks. Tests use real files, real decoders, and real writes in temp folders.

## Get the fixtures

Most tests need real photos, which are too large and too private for git.

| Folder | In git | Contents |
| --- | --- | --- |
| `fixtures/raw/` | No | One small real file per format |
| `fixtures/heic/` | No | Rotated and unprofiled HEICs |
| `fixtures/xmp/` | Yes | A real Lightroom sidecar |
| `fixtures/synthetic/` | Yes | Small generated HEICs, including hostile ones |

To fill the two ignored folders, run the fetch script:

```bash
scripts/fetch-fixtures.sh
```

The script copies named files from `~/Pictures/Photos`, or from the folder in `CREMA_LIBRARY`. The names belong to the owner's library, so on another machine, edit the list in the script or supply files of the same names. The tests assert values from those exact files.

## Run the tests

```bash
cargo test --workspace
```

Three tests are ignored by default. `time_full_and_proxy_renders` is a timing run, and the other two compare partial and whole-file reads across a library.

## Run the end-to-end scripts

These scripts build the release app, drive the real window on copies of the fixtures, and fail on a bad result. They need a display.

| Script | Checks |
| --- | --- |
| `scripts/sidecar-check.sh` | Culling and keywords change only their own sidecar fields, and exiftool's changes read back |
| `scripts/viewer-check.sh` | Slider drags hold 30 fps, crop and compare hold 60 renders a second, and edits reach the thumbnail |
| `scripts/export-check.sh` | App exports match `crema render` byte for byte, and exiftool reads the metadata |

`sidecar-check.sh` and `export-check.sh` need `exiftool`. Frame rates in `viewer-check.sh` depend on the machine and sit close to the 60 Hz limit.

## Drive the app from a script

`CREMA_SCRIPT` plays a list of steps in the real window, and `CREMA_SCREENSHOT` saves a PNG and exits. Point the config and cache elsewhere so a run leaves your settings alone:

```bash
CREMA_CONFIG_DIR=/tmp/c CREMA_CACHE_DIR=/tmp/k CREMA_WINDOW=1280x860 \
    CREMA_SCREENSHOT=/tmp/grid.png CREMA_SCRIPT="wait-scan wait-thumbs" \
    ./target/release/crema-app <folder>
```

Run `crema-app --help` for the list of steps.

## Check a change to HEIC decoding

Unit tests cover the fixtures only. After changing `heic.rs`, `sps.rs`, or the `heic-rs` pin, also compare a library against Apple's decoder on macOS:

1. Render each file with `crema render <file> --out <x.png>`.
2. Convert the same file with `sips -s format png -m "/System/Library/ColorSync/Profiles/sRGB Profile.icc"`.
3. Compare the two PNGs.

Expect a median near 48 dB. `sips` keeps pixels as stored, so turn its output to match before comparing rotated files.
