# Testing Crema

Crema has no mocks. Tests use real files, real decoders, and real writes in temp folders.

The tests also need `exiftool` for metadata interoperability and `xmllint` for XML
well-formedness. On macOS, run `brew install exiftool`; `xmllint` ships with the OS.
On Ubuntu, run `sudo apt-get install libimage-exiftool-perl libxml2-utils`.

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

## What CI runs

GitHub Actions runs `.github/workflows/ci.yml` on every push and pull request.

| Job | Checks |
| --- | --- |
| `lint` | `cargo fmt --check`, and clippy with warnings as errors |
| `test` | `scripts/ci-test.sh` and `scripts/ci-smoke.sh`, on Linux and macOS |
| `msrv` | `cargo check` on Rust 1.89 |
| `dependencies` | `cargo deny` for licenses and security advisories |

`deny.toml` lists five maintenance advisory exceptions for transitive dependencies
of Iced and image that their current releases still require. Each exception names
its dependency path. Vulnerability checks remain enabled; remove the exceptions
when upstream releases stop using those crates.

The photo fixtures stay off GitHub because they are personal and many carry GPS positions. `scripts/ci-test.sh` therefore treats a test that stops at "missing fixture" as skipped, and fails on anything else or if fewer than 590 tests pass. About 360 tests need the photos, so run `cargo test --workspace` locally before you trust a change to decoding or the app.

`scripts/ci-smoke.sh` covers part of that gap. It downloads three public RAW samples from raw.pixls.us, checks their hashes, and drives `crema` through render, rate, flag, scan, and thumbnails. It also confirms that hostile HEICs are refused. The app window and the frame-rate scripts do not run on CI.

## Run the end-to-end scripts

These scripts build the release app, drive the real window on copies of the fixtures, and fail on a bad result. They need a display.

| Script | Checks |
| --- | --- |
| `scripts/sidecar-check.sh` | Culling and keywords change only their own sidecar fields, and exiftool's changes read back |
| `scripts/viewer-check.sh` | Slider drags hold 30 fps, crop and compare hold 60 renders a second, and edits reach the thumbnail |
| `scripts/export-check.sh` | App exports match `crema render` byte for byte, and exiftool reads the metadata |
| `python3 scripts/auto-check.py` | Auto changes real RAW and JPEG pixels and thumbnails; undo, redo, reopen, stable repeat, preserved XMP, and exports match the CLI |

`sidecar-check.sh` and `export-check.sh` need `exiftool`. Frame rates in `viewer-check.sh` depend on the machine and sit close to the 60 Hz limit.

`auto-check.py` keeps its logs and screenshots in a new temporary folder and prints the path. You can pass a new artifact directory as its only argument. It refuses an existing directory or a destination under `fixtures/`.

For visual evaluation on additional photos, the `auto_review` example writes before and Auto PNGs, a contact sheet with before on the left, and timing and adjustment values in `report.tsv`. The output directory must be new and outside the source photo folders. Review at most 64 photos per invocation.

```bash
cargo run --release -p crema-cli --example auto_review -- /tmp/auto-review /path/to/photo.ORF /path/to/photo.JPG
```

The Auto tests assert rendered pixels, bounds, crop and white balance context, repeat stability, and preservation of high-key and low-key scenes. A passing pixel test does not establish aesthetic quality. Inspect the contact sheet across varied subjects and lighting when tuning Auto.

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
