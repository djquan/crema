# Testing Crema

Run commands from the repository root with Rust 1.94 or newer. Tests use real decoders and writers on temporary copies. Never point a write test at an original photo or use symlinks in place of copies.

Install `exiftool` and `xmllint` for metadata and XML checks. On Ubuntu, run `sudo apt-get install libimage-exiftool-perl libxml2-utils`. On macOS, run `brew install exiftool` and use the system `xmllint`.

## Run without a private library

```bash
scripts/ci-smoke.sh --workspace
```

This is the CI test command on Linux and macOS. On the first run it downloads four public RAW files into `.ci-samples/`. It checks their SHA-256 hashes on every run, tests the release CLI, and stages copies for the workspace suite. The final `ci-test:` line separates passes from missing private captures. Look for `ci-smoke: passed` and a successful exit status.

For a faster CLI-only check, omit `--workspace`. Running `scripts/ci-test.sh` alone does not stage public photos.

The tests in `crates/crema-library/tests/journal_full_disk.rs` mount small disks of their
own and need Linux with `unshare` and unprivileged user namespaces. Elsewhere they pass
without testing anything. Run them with `--nocapture` to see whether they were skipped.

## Get the fixtures

For all camera reference tests, use the exact private captures named in [the fetch script](../scripts/fetch-fixtures.sh). Keep the grid folder unchanged. Extra files change the sort order used in UI tests.

| Folder | In git | Contents |
| --- | --- | --- |
| `fixtures/raw/` | No | Camera files and sidecars in the app's expected grid order |
| `fixtures/heic/` | No | Rotated and unprofiled HEICs |
| `fixtures/xmp/` | Yes | A real Lightroom sidecar |
| `fixtures/synthetic/` | Yes | Small generated HEICs, including hostile ones |

To fill the two ignored folders, run the fetch script:

```bash
scripts/fetch-fixtures.sh
```

The script copies named files from `~/Pictures/Photos`, or from the folder in `CREMA_LIBRARY`. The camera tests depend on those exact files, including GPS coordinates, maker notes, embedded packets and Apple's reference pixels.

## Run the tests

With the exact camera fixtures in place, run the full suite and the same lint checks as CI.

```bash
cargo test --locked --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The optional tests measure rendering, Auto and scrolling, compare partial and whole-file reads, and check subject masks against the full model. List them with `rg -n '#\[ignore' crates`. They are separate from missing camera references.

### Compare metadata and preview reads

After the public fixture workflow, use its four verified RAWs for a read-only comparison.

```bash
CREMA_LIBRARY="$PWD/.ci-samples" cargo test --locked --release -p crema-io --lib -- --ignored --nocapture
```

For a larger comparison, point `CREMA_LIBRARY` at a folder of photo copies. The tests read its top level. The metadata check needs at least one readable photo and counts files rejected by both readers separately. The preview check needs at least one RAW with a preview in the first 4 MiB, such as the public Sony sample.

### Check folder refresh and pending edits

These focused tests generate their own photos. They cover overlapping replacements, a delayed copy check, and a write reply arriving after another editor changed a flag.

```bash
cargo test --locked -p crema-app --lib -- overlapping_replacements_show_the_last_file a_file_finished_after_a_focus_check a_late_write_reply a_pending_rating_keeps_its_value
```

Run the full [public fixture workflow](#run-without-a-private-library) as well. It exercises keyword editing, recovery, relocation, and the real writer together.

### Exercise recovery over a longer session

The recovery test runs 600 deterministic scenarios of 50 actions by default. It combines edits, undo, file replacements, folder disconnections, interrupted saves and restarts. To run 300,000 actions against generated photos, use the following command.

```bash
for batch in {0..9}; do
    CREMA_RECOVERY_BATCH="$batch" cargo test --locked -p crema-app --lib -- no_order_of_events_gives_a_photo || break
done
```

Each batch uses 600 different seeds. The default is batch zero. To replay just the reported failure, use its round number. A single round takes precedence over the batch selection.

```bash
CREMA_RECOVERY_ROUND=197738 cargo test --locked -p crema-app --lib -- no_order_of_events_gives_a_photo
```

### Measure search while typing

```sh
cargo test --locked --release -p crema-app --lib -- --ignored --nocapture searching_a_large_grid_keeps_results_in_order
```

This test generates 10,000 JPEGs in a temporary folder, then measures 240 search updates.
Each update must return the expected photos in order, including an empty result and clearing the search.
Compare median and 95th percentile times across runs on the same machine. The timer covers the app update,
including thumbnail requests. It excludes setup, drawing and decoding.

### Measure scrolling with thumbnails in memory

```sh
cargo test --locked --release -p crema-app --lib -- --ignored --nocapture scrolling_back_and_forth_keeps_the_warm_grid_ready
```

This test generates 5,000 JPEGs in a temporary folder and decodes the thumbnails for the first 125 rows and their neighbors. It then measures 50,000 scroll updates at each of two step sizes. Every update must keep visible thumbnails ready. The worker priority must change exactly when the visible range changes. Compare the number of initial requests, priority changes and elapsed microseconds across repeated runs on the same machine. The timer excludes setup, window drawing and image decoding.

### Check batches with few open files

Build the two test binaries before lowering the open file limit.

```bash
cargo test --locked -p crema-io --test sidecar_handles --no-run
cargo test --locked -p crema-library --test export_handles --no-run
```

Run each executable Cargo prints in a subshell with `ulimit -n 64`. The sidecar test
reads back 96 ratings in one folder, then repeats with four concurrent folders.
A child process checks a single batch with a 24-file limit so the final photo
checks still have a free file handle. On Linux it repeats the four-folder run
under the same limit.
The export test pauses the first callback while the encoders work and checks that
all 128 outputs arrive. Both tests generate their own photos.

## What CI runs

GitHub Actions runs `.github/workflows/ci.yml` on pushes to main, on pull requests, and by hand, unless a commit uses GitHub's skip-CI instruction.

| Job | Checks |
| --- | --- |
| `lint` | `cargo fmt --all --check` and workspace Clippy with all targets and warnings as errors |
| `test` | `scripts/ci-smoke.sh --workspace` on Linux and macOS, plus Linux window checks and a macOS bundle and executable version check |
| `msrv` | `cargo check --workspace --all-targets --locked` on Rust 1.94 |
| `linux-archive` | Build both release executables on Ubuntu 24.04, test installation, updates and removal, and check that required glibc versions stay at or below 2.35 |
| `dependencies` | `cargo deny` for licenses, advisories, banned crates, and sources |

[`deny.toml`](../deny.toml) documents each exception for transitive dependencies, including the reason for the `lru` exception in the text renderer. Recheck the dependency paths and remove exceptions when upgrades make them unnecessary.

The release CLI renders, rates, flags and scans public photos, makes thumbnails and rejects malformed HEICs. With `--workspace`, `scripts/ci-smoke.sh` then passes a temporary folder to `scripts/ci-test.sh` through `CREMA_TEST_PHOTOS`.

If the staging script changes, Actions can reuse the most recent photo cache from an earlier run. The staging script downloads missing samples and verifies every copy against its pinned SHA-256 before using it. A checksum mismatch fails the run. Give a replacement sample a new cache filename when changing its expected contents.

- The grid keeps the same file names and order as the private library. It includes a 61 MP Sony RAW, copies of the Olympus and iPhone samples, a JPEG extracted from the Olympus preview, a rendered iPhone JPEG, and the Lightroom sidecar. The 24 MP Sony capture stays outside the grid for comparisons against its camera preview.
- ExifTool sets metadata on temporary copies. The Olympus JPEG inherits the camera's exposure and lens data. The portrait JPEG has EXIF rotation and embedded XMP. Two 4032 × 3024 HEICs record the same turn in the container and EXIF, one portrait and one upside down. The script checks both rotation tags before testing.
- A generated linear DNG has a known center brightness and twice the gain at all four corners. The public iPhone 12 Pro DNG contains a separate profile gain table. The original iPhone captures exercise their camera-supplied lens shading opcodes.

In [the test helpers](../tests/photos.rs), `sample` accepts a staged file and `camera` always requires the original capture. Without a staging folder both read the private fixtures. A missing staged input fails the run. With staged photos, only three comparisons can skip for missing originals. They check iPhone DNG rendering against Apple previews, upright HEIC colors against Apple reference pixels, and the pixels of an upside-down HEIC. Any new reliance on a private capture fails the staged run. Other failures, interrupted runs and incomplete logs also fail the check. The minimum pass count is 2,400 with staged photos and 1,800 for the standalone checker.

The Linux job starts the debug app on a virtual display with the software renderer. It runs the organization and window checks on copies of the staged photos. To repeat that job locally, use Python 3.11 or newer and install the virtual display and X11 keyboard runtime. On Ubuntu, run `sudo apt-get install xvfb xauth libxkbcommon-x11-0`.

```bash
CREMA_TEST_DESKTOP=1 scripts/ci-smoke.sh --workspace
```

The macOS job validates the bundle and runs its executable with `--version`. Measure frame rates separately on a release build with `scripts/viewer-check.sh`.

## Lens correction tests

`crates/crema-io/tests/lens.rs` builds DNGs with a WarpRectilinear opcode and checks the whole decode: a grid warped by a known lens comes back straight within half a pixel, a region is the same pixels as in the whole picture, a reduced decode is the full one shrunk, a warp no camera could write leaves the picture as it was, and switching the lens off gives the pixels of a file without the opcode. The Sony checks use `fixtures/raw/DSC00294.ARW` or the public ILCE-7RM4. Both carry all three tables. ExifTool supplies the reference values for the public sample. The sidecar rules (version 3, edits saved before the lens existed read with it off, a flag leaves the version alone) are in `crates/crema-io/tests/xmp.rs`, and the viewer's re-decode on a switch, undo, or reset is in `crates/crema-app/src/app/tests/lensing.rs`.

No fixture carries a distortion opcode or an Olympus correction that can be checked against a camera JPEG, so those paths are tested on built files only. The units and signs of the Sony tables were fitted to the ARW fixture: dark corners against the camera's own preview, color fringing against the red and blue shift at the corners of the full-size picture, and distortion against a straight roof edge.

## Run the end-to-end scripts

On a machine with a display, Python 3.11 or newer, the metadata tools and `cargo-deny`, run the release checks together.

```bash
scripts/readiness-check.sh
```

This runs the workspace tests, formatting, Clippy, dependency checks, a release build and five window checks. It prints a directory for logs and screenshots. When `fixtures/raw/` is absent, it stages the same verified public and generated photos as CI and reports any skipped camera tests. An existing private fixture folder still requires the full set. To check frame rates, run the viewer script separately.

The individual window scripts use copies from `fixtures/raw/` or the staged folder in `CREMA_TEST_PHOTOS`. They check `TMPDIR` (default `/tmp`) and any output directory before creating files. Both must stay outside `fixtures/`, the staged RAW folder and its sibling `heic/` folder, including when a symlink points into one of them. When the staging directory also holds `preview.ARW`, the check protects that whole directory.

The sidecar, viewer, export and Auto checks build the release app. The organization and window checks use an existing app binary. The window check also needs the release CLI.

| Script | Checks |
| --- | --- |
| `scripts/sidecar-check.sh` | Culling and keywords change only their own sidecar fields, and exiftool's changes read back |
| `scripts/viewer-check.sh` | Slider drags reach 30 fps, crop and compare drags reach 60 UI fps, and rotation and panning show at least 59 rendered frames per second per side during movement. The rate for a pair measures its slower pane. Editing must change the thumbnail, each pan must change the view and all three RAW copies must keep their original hashes. |
| `scripts/release-check.sh ARCHIVE` | An archive from `release-linux.sh` installs, runs, updates, and goes away again, and leaves files of others alone |
| `scripts/export-check.sh` | App exports match `crema render` byte for byte at default and custom JPEG quality, with metadata kept, stripped, or saved without GPS. A capture near midnight checks the source folder, padded number, and local camera time in the filename. ExifTool verifies that Omit GPS removes coordinates and keeps the rating across JPEG, PNG, and TIFF |
| `python3 scripts/auto-check.py` | Auto changes real RAW and JPEG pixels and thumbnails; undo, redo, reopen, stable repeat, preserved XMP, and exports match the CLI |
| `python3 -I scripts/window-check.py [binary]` | Scroll to the end of 50 photos, cancel a crop, pan in compare, edit and undo, check thumbnail brightness and verify the files on disk |
| `scripts/organization-check.sh [binary]` | Cross-folder albums, smart membership after rating changes, removal recovery, rename and restart persistence, unchanged photo bytes, and no sidecars from organization-only actions |

`sidecar-check.sh` and `export-check.sh` need `exiftool`. Frame rates in `viewer-check.sh` depend on the machine and sit close to the 60 Hz limit.

To repeat the viewer check with the public 61 MP sample after `scripts/ci-smoke.sh --workspace`, run this from the repository root on a machine with a display.

```bash
(
    set -eu
    raw=$(mktemp -d)
    trap 'rm -rf "$raw"' EXIT
    cp .ci-samples/large.ARW "$raw/DSC00294.ARW"
    cp fixtures/xmp/lightroom-attribute-form.xmp "$raw/DSC00294.xmp"
    CREMA_TEST_PHOTOS="$raw" scripts/viewer-check.sh
)
```

`auto-check.py` keeps its logs and screenshots in a new temporary folder and prints the path. You can pass a new artifact directory as its only argument. It refuses an existing directory or a destination under `fixtures/` or the staged photo folder.

For visual evaluation on additional photos, the `auto_review` example writes before and Auto PNGs, a contact sheet with before on the left, and timing and adjustment values in `report.tsv`. The output directory must be new and outside the source photo folders. Review at most 64 photos per invocation.

```bash
cargo run --release -p crema-cli --example auto_review -- /tmp/auto-review /path/to/photo.ORF /path/to/photo.JPG
```

The Auto tests assert rendered pixels, bounds, crop and white balance context, repeat stability, and preservation of high-key and low-key scenes. The targets in `auto.rs` come from the [MIT-Adobe FiveK](https://data.csail.mit.edu/graphics/fivek/) photos and its expert C, whose license allows research use only, so neither the photos nor pictures made from them belong in this repository. A passing pixel test does not establish aesthetic quality. Inspect the contact sheet across varied subjects and lighting when tuning Auto.

## Check organization and native dragging

Build `crema-app` before running `scripts/organization-check.sh`. The script defaults to `target/debug/crema-app`, needs Python 3.11 or newer for `tomllib`, and copies `IMG_4002.JPG` from `CREMA_TEST_PHOTOS` or `fixtures/raw/` into a temporary library. It prints the directory containing its logs, screenshots, and config. Its scripted album operations exercise the reducer and persistence, not native pointer dragging or the folder picker.

To check the native picker, use a temporary library and a second folder named `a folder + #5 % west` containing a photo copy. Click **+ Add** and press Escape. Repeat with **Cancel**. Each time, confirm that no error appears, the sidebar stays unchanged and **+ Add** works again. Choose the second folder, restart Crema and verify its exact name and photo. On Linux, repeat on a desktop with Zenity and no portal. Neither check should change the photo or create a sidecar.

On X11 with the GTK desktop portal, check both **+ Add** and **Choose…** on the export sheet. Run `xprop WM_TRANSIENT_FOR` and click the picker. Its parent should match the Crema window ID from `xwininfo`. Cancel and reopen each dialog to check the second request as well. Zenity and Wayland can open the picker independently.

The organization tests are in `crates/crema-library/tests/organization.rs`, `crates/crema-library/tests/config.rs`, `crates/crema-app/src/app/tests/organization.rs`, and `crates/crema-app/src/latest_writer.rs`. They cover saved definitions, protected unknown formats, missing members, source changes, picker behavior, and write failures. `crates/crema-app/src/widget.rs` also tests real Iced widget dispatch, including batched pointer events, scroll clipping, cursor masks, and touch after mouse motion.

When changing drag handling or upgrading Iced, also check the native app on disposable photo copies with isolated config and cache directories:

1. Add folders through **+ Add**, create a manual album, and select at least two photos.
2. Drag a selected photo onto the album. Open the album and confirm that the entire selection arrived.
3. Repeat the drop and confirm that membership has no duplicates.
4. Drag over the scrolling sidebar and cancel a drag with Escape. Confirm that an album click without a drag still opens it.
5. Remove members, refresh, and use **Undo Remove from Album**. Confirm that the members return.
6. Quit normally and relaunch with the same temporary config. Confirm the active source and membership survive.
7. Compare photo hashes and sidecar bytes with their pre-check values. Album operations must not change either.

Do not substitute reducer messages for this native check. Iced batches can supply the destination cursor even for the source press, which is why event-time hit-testing needs separate verification. macOS group dragging and restart persistence have been checked natively. The scripted Linux checks do not exercise native pointer dragging.

## Check the Linux archive

On Linux, start from a clean checkout with Python 3 and GNU `readelf` from binutils. The archive script uses the workspace version and machine architecture. For version 0.1.0, run the following commands.

```bash
scripts/release-linux.sh
scripts/release-check.sh "target/dist/crema-0.1.0-linux-$(uname -m).tar.gz"
```

Keep the `.sha256` file beside the archive. The checker stages its own installation, tests updates and removal, and checks that unrelated files survive. The checker also compares the minimum glibc version in `README.txt` with both archived executables.

For a portable x86-64 build, use a clean Ubuntu 22.04 or 24.04 environment. CI builds on Ubuntu 24.04 and checks the highest required glibc symbol version against 2.35. A newer build machine can raise that requirement. To check a local build, run `scripts/linux-glibc.sh target/release/crema-app target/release/crema`.

The check excludes optional symbols. For example, an executable linked on Ubuntu 24.04 can use optional process functions from glibc 2.39. On 2.35 the loader may warn about a missing weak version and continue with the fallback. Build on 22.04 to avoid that warning. Test the actual archive on the oldest desktop you intend to support. Graphics libraries loaded at runtime can have their own requirements.

## Check the macOS bundle

After building an executable on macOS, package it into a new writable destination:

```bash
scripts/bundle-macos.sh target/release/crema-app /tmp/Crema-check.app
plutil -lint /tmp/Crema-check.app/Contents/Info.plist
```

Choose a different destination if that app already exists. Open the bundle and inspect its Finder and Dock icon at small and large sizes. Check that rerunning the packaging command refuses the existing destination and leaves its contents unchanged. Broken symlinks and invalid or non-Mach-O inputs must also be refused.

For an icon change, unpack `assets/crema.icns` with `iconutil -c iconset -o <new-directory>.iconset assets/crema.icns`. Check the ten standard entries, including their pixel dimensions, against `assets/crema.png`. The bundle should contain the same `.icns` bytes and an `Info.plist` whose `CFBundleIconFile` names `crema.icns`. This verifies local packaging, not signing or notarization.

## Drive the app from a script

`CREMA_SCRIPT` drives the window. `CREMA_SCREENSHOT` saves the final PNG and exits. After the public fixture workflow, try this example with a display and a debug build.

```bash
cargo build --locked -p crema-app
work=$(mktemp -d)
mkdir "$work/photos"
cp .ci-samples/sample.ARW "$work/photos/"
CREMA_CONFIG_DIR="$work/config" CREMA_CACHE_DIR="$work/cache" CREMA_DATA_DIR="$work/data" \
    CREMA_WINDOW=1280x860 CREMA_SCREENSHOT="$work/grid.png" \
    CREMA_SCRIPT="wait-scan wait-thumbs" \
    ./target/debug/crema-app "$work/photos"
printf 'Screenshot: %s/grid.png\n' "$work"
```

For the repository's images, use the [README screenshot sources and capture steps](screenshots/README.md). Check photo hashes before and after capture.

Use a separate output folder for screenshots, thumbnails and dumps. Run `wait-scan` before replacing a previous image so Crema can check whether it belongs to the library. A refused capture stops the script and returns a failure status.

Run `crema-app --help` for the general steps. See [the parser](../crates/crema-app/src/script.rs) for the complete syntax. In organization arguments, underscores become spaces, and names select the first exact matching album.

### Folders and albums

| Steps | Purpose |
| --- | --- |
| `all-photos`, `folder-open:N`, `refresh` | Choose a source or rescan; folder indices are zero-based |
| `album-new:NAME`, `album-from-selection:NAME`, `smart-new:NAME` | Open a creation sheet |
| `album-name:NAME`, `album-save` | Set the sheet name and save |
| `album-open:NAME`, `album-add:NAME`, `album-edit:NAME` | Open, add the selection, or edit an album |
| `album-delete:NAME` | Open the delete confirmation |
| `album-remove`, `album-undo-remove` | Remove selected members or restore the last removal |
| `filter-rating:RULE`, `smart-rating:RULE` | Use `any`, `unrated`, a minimum from `0` to `5`, or a specific rating such as `exact-4`. |
| `filter-flag:FLAG`, `smart-flag:FLAG` | Set the grid filter or smart album rule to `any`, `picked`, `rejected`, or `none`. |
| `filter-edits:STATE`, `smart-edits:STATE` | Set edit status in the grid or a smart album. Use `any`, `edited`, or `unedited`. |
| `filter-type:TYPE`, `smart-type:TYPE` | Filter the grid or set a smart album rule. Use `any`, `raw`, `raw-jpeg`, `jpeg`, `heic`, `png`, or `tiff`. |
| `smart-prefix:TEXT`, `smart-keyword:PATH` | Set the filename prefix or add a keyword rule |
| `organization-dump:PATH` | Write the active source, roots, album definitions, and scan warnings |

### Recognition and people

| Steps | Purpose |
| --- | --- |
| `settings`, `recognize:people=small\|large\|off`, `recognize:pets=on\|off`, `recognize:subjects=on\|off` | Open Settings, or turn recognition or the Subject mask on or off |
| `recognize:download`, `recognize:delete` | Download the models from the network, or delete them and what was seen |
| `people`, `people-open:NAME`, `people-show:NAME` | Open the page, open someone, or show their photos |
| `people-name:N=NAME`, `people-type:N=NAME` | Name the Nth stranger from zero, or only type the name |
| `people-confirm:NAME`, `people-rename:NAME` | Confirm every match, or rename whoever is open |
| `people-dump:PATH` | Write everyone named, the strangers, and the animals, with counts |

### Masks, spots, and presets

| Steps | Purpose |
| --- | --- |
| `mask:open`, `mask:close`, `mask:add=linear\|radial\|brush\|subject\|sky` | Open or close the mask tool, or add a mask. `wait-render` waits for the subject and the sky too |
| `mask:select=N`, `mask:toggle=N`, `mask:invert=N`, `mask:remove=N` | Act on the Nth mask from zero |
| `mask:show=on\|off` | Show where the selected mask applies |
| `mask-drag:X:Y=X:Y/FRAMES` | Drag from one fraction of the picture on screen to another: a handle, or a brush stroke |
| `spot:open`, `spot:close`, `spot:size=PERCENT`, `spot:circles=on\|off`, `spot:remove=N` | Open or close spot removal, set the size in percent of the long side, show the circles, or remove the Nth spot from zero |
| `spot-drag:X:Y=X:Y/FRAMES` | Press and drag as `mask-drag` does: on a circle to move it, elsewhere to add a spot |
| `preset:new`, `preset:name=NAME`, `preset:confirm`, `preset:apply=NAME`, `preset:rename=NAME`, `preset:delete=NAME` | Use the Presets sheet, which `key:shift+cmd+P` opens. Underscores stand for spaces |
| `export:preset=NAME`, `export:preset=none` | Choose the preset for an export |
| `edit:masks.N.exposure=VALUE` | Set a slider of the Nth mask |

Script steps send the picture's messages themselves, so they cannot tell whether a mouse reaches it. The tests in `app/tests/screen.rs` press and move a mouse over the laid-out window. Add one there for any tool that takes the mouse on the picture.

Follow recognition with `wait-recognize`, and use `wait-faces` before a screenshot of the page. Follow source changes with `wait-scan`, metadata writes with `wait-writes`, and screenshot preparation with `wait-thumbs`.

## Check a change to recognition

The tests run without the models, on made-up networks and recorded sightings, so they do not show whether a face is recognized. After changing `crema-vision`, a model, or a threshold in `crema-library/src/recognition.rs`, also run the app on a folder with several photos each of a few people, using the steps above, and look at the groups. The figures in [Find people and pets](recognition.md) must be measured again when a model or a threshold changes.

## Check a change to the Subject mask

The tests run without the model. After changing `crates/crema-vision/src/subject.rs`, the model, or the version of `rten`, compare the answer with that of the model as published, which needs 8 GB of memory:

```sh
CREMA_SUBJECT_MODEL="/path/to/birefnet-lite-fp16.onnx" cargo test --release -p crema-vision subject -- --ignored
```

Then add a Subject mask to a few photos of people, animals, and things in the app, and look at the edges at 1:1.

## Check a change to culling

The tests build their own bursts: scenes drawn from a seed, blurred by known amounts, with capture times written into real JPEGs. They show that the grouping and the ranking behave, not that they are right about your photos. After changing `crates/crema-pipeline/src/focus.rs` or a threshold in `crates/crema-core/src/cull.rs`, run `cargo run --release -p crema-cli --example cull_review -- <photos>` on a few RAW or JPEG photos. It cuts scenes out of their previews, makes worse copies of known strength, and prints how often the sharp original comes first, how often the answer is too close to call, and how often a worse copy wins. It also ranks focus on a subject against focus behind it, ranks brackets, and cuts a slow pan into bursts. The figures in [Pick the best of a burst](culling.md) must be measured again when they change.

Follow the Bursts page in a script with `key:g`, `wait-bursts`, and `bursts-dump:/tmp/bursts.txt`, which lists each burst, its suggestion, the mark of each frame, and each frame's flag. `wait-bursts` ends when the page has measured everything it was given.

Tests in `app/tests/screen.rs` click the page's tiles and buttons in the laid-out window, because scripts send messages directly and cannot tell whether a mouse reaches them.

## Check a change to HEIC decoding

After changing `heic.rs`, `sps.rs`, or the `heic-rs` pin, compare a representative library against Apple's decoder on macOS. Use a new directory for each pair of outputs. Set `input` to the path of a test copy.

```bash
input="/path/to/copy.HEIC"
work=$(mktemp -d)
./target/release/crema render "$input" --out "$work/crema.png" --ignore-edits
sips -s format png -m "/System/Library/ColorSync/Profiles/sRGB Profile.icc" "$input" --out "$work/apple.png"
```

Match the orientation before comparing the two PNGs. `sips` can keep the stored pixel orientation. The original comparison measured a median peak signal-to-noise ratio near 48 dB. Use Apple's output as the reference.
