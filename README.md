# Crema

Crema is a RAW photo browser and non-destructive editor for Linux and macOS, written in pure Rust. Open a folder, pick your best frames, and edit them without importing anything. Crema saves ratings, flags, keywords, and edits in XMP sidecars beside your photos. Your original image files stay unchanged.

![Crema's editor showing morning light on Grand Teton, the RGB histogram, Tone sliders, and a filmstrip of nine photos](docs/screenshots/editor.png)

[Build and run](#build-and-run) · [Keyboard shortcuts](docs/shortcuts.md) · [Editing guide](docs/editing.md) · [Command line](#command-line) · [Limits](#limits)

## Build and run

Use Rust 1.94 or newer. Run these commands from the repository root.

```bash
cargo build --release --locked --workspace
./target/release/crema-app "$HOME/Pictures"
```

Start with a backed-up folder. Crema is in development. CI runs on Linux and macOS. Back up your sidecars and [local settings](#what-to-back-up) along with your photos. If you use an earlier build, check [sidecar compatibility](docs/sidecars.md#lens-correction-and-the-version) before editing the same library.

You can pass several folders. Run `crema-app` without arguments to reopen the last folder or album. In an empty window, choose **Add Folder…**.

<details>
<summary>Install on Linux or build a macOS app bundle</summary>

### Linux

The archive script requires a clean checkout. It builds both programs and includes the minimum glibc version in `README.txt`. To share an archive with people on older Linux distributions, follow the [portable build checks](docs/testing.md#check-the-linux-archive).

```bash
scripts/release-linux.sh
name="crema-0.1.0-linux-$(uname -m)"
tar -xzf "target/dist/$name.tar.gz" -C target/dist
"target/dist/$name/install.sh"
```

The installer adds Crema to your application menu. It installs under `~/.local` by default. Pass a directory to `install.sh` to change the destination. If an installed file has changed, move it aside before updating. Use `--force` only if you intend to replace conflicting files.

Run `~/.local/lib/crema/install.sh --uninstall` to remove the default installation. Your photos, sidecars, and settings stay in place.

### macOS

After the release build, choose a new, writable destination for the unsigned local bundle.

```bash
scripts/bundle-macos.sh target/release/crema-app target/Crema.app
open target/Crema.app
```

The script refuses an existing destination. You can also bundle `target/debug/crema-app` for development.

</details>

## Browse and organize

Choose **+ Add** beside **My Folders** to include another folder. **All Photos** combines your folders. Use **Refresh** to find new files. When you return to the window, Crema checks known photos for changed sidecars and file replacements.

![A grid of nine mountain and lake photos with star ratings, two picks, a National Parks album, and a Favorites smart album](docs/screenshots/grid.png)

- Select photos and press `1` through `5` to rate them. Press `0` to clear the rating. Use `P` to pick, `X` to reject, and `U` to clear a flag. With one photo selected in the grid or viewer, hold `Shift` while rating or flagging to advance. For example, `Shift+4` gives four stars and moves to the next photo. In the grid, press `Cmd+Z` to undo a batch and `Shift+Cmd+Z` to redo it.
- Select one or more photos and press `[` to turn them left or `]` to turn them right. Each crop turns with its photo.
- Search filenames, filter by file type, rating, flag, edit status, or keyword, and sort by name, capture date, modification date, rating, or file size. Choose **File Size** to see sizes on the thumbnails. For a RAW and JPEG pair, Crema uses the RAW size. Combine the rating and flag menus to find, for example, **Only 4 stars** and **Flagged**. Choose **Unflagged** to see photos you haven’t picked or rejected. Press `Cmd+I` to invert the selection within the current results. Use **Keywords…** to find photos that match all the checked keywords. Press `Shift+Cmd+K` to edit hierarchical keywords. On Linux, use `Ctrl` in place of `Cmd`.
- Press `G` to [review bursts](docs/culling.md). Crema suggests a sharp frame when it can distinguish one. You decide which flags to apply.
- Drag a selection onto a [manual album](docs/organization.md#add-photos-to-a-manual-album), or use **+ Smart** to collect photos by file type, rating, flag, edit status, filename prefix, and keywords. Combine **Flagged** and **Unedited** to [find picks that still need editing](docs/organization.md#find-photos-that-still-need-editing).
- Turn on [people and pet recognition](docs/recognition.md) in **Settings** if you want it. The optional models run locally.

## Compare and edit

Select two photos and press `K`. The left photo stays pinned while you browse on the right. Press `Shift+S` to swap them, `S` to synchronize zoom and pan, or `J` to check clipping on both photos. Hold `\` to see both originals.

Press `Tab` to switch focus. Ratings, flags, keywords, and Trash apply to the focused side.

![Compare view with Grand Teton and Many Glacier side by side, synchronized panning enabled, and the right photo in focus](docs/screenshots/compare.png)

Press `Esc` to return to the grid. Select a photo and press `Enter` to edit it. Try **Auto**, press `C` to crop, or use `M` to adjust part of the photo. Hold `\` to see the original. Use **White Balance**, **Tone**, **Enhance**, **Detail**, **Levels**, **Curves**, **HSL**, **Black & White**, **Split Toning**, and **Vignette** to refine the result. The [editing guide](docs/editing.md) covers noise reduction, spots, masks, presets, and copying edits.

Choose **Export…** to write JPEG, PNG, or 16-bit TIFF in sRGB. Use **Choose…** beside **Folder** or type a destination. Check the full path under **First file** before exporting. The preview and buttons stay at the top while you scroll through the settings. You can resize the result, add a border, set copyright and DPI, choose which metadata to keep, and apply a preset to the export alone.

In **File name**, combine tokens to name the finished copies. Crema adds the extension.

| Pattern | Example | How it works |
| --- | --- | --- |
| `{name}` | `IMG_4002.jpg` | Use the original file stem. |
| `{folder}-{n:04}` | `Coast-0007.jpg` | Use the immediate source folder and at least four digits. Choose a minimum from `{n:01}` to `{n:09}`. |
| `{n}-{rating}stars` | `07-5stars.jpg` | Pad the number to fit the batch and include the star rating. |
| `{date}_{time}_{name}` | `2026-01-01_00-05-07_IMG_4002.jpg` | Use the camera’s local date and time. Missing values give `undated` and `unknown-time`. |

Crema replaces path separators, colons, line breaks, and direction controls with underscores in output names. For photos directly under the filesystem root, `{folder}` gives `root`.

When a name is too long, Crema shortens the folder and photo names to make room for other tokens, such as the batch number. Keep the fixed text short and check **First file**. If a file already exists, Crema adds `-1`, `-2`, and so on.

After a batch, choose **Show in Finder** on macOS or **Show in Files** on Linux to find the exported copies. Use **Previous** and **Next** to page through long lists of export failures or scan warnings.

If some files failed, choose **Review Failed**. Crema reopens the export settings for just those photos, with their original `{n}` numbers. Check the destination and select **Export** to try again. Crema uses current edits and skips photos that changed on disk. If an earlier write left a partial file, the next copy gets a new name.

Choose **Omit GPS** in the export sheet to remove GPS tags while keeping the camera, date, ratings, keywords, and descriptions. Text and filenames can still reveal a location. Choose **Strip All** to leave out source metadata. Crema still writes the DPI and any copyright you enter.

When keeping metadata, Crema checks the current sidecar before rendering each photo. If it can no longer read the sidecar or its edits, the report names that photo and the batch continues. Repair the sidecar before retrying the failed photos.

## Supported files

| Type | What opens |
| --- | --- |
| RAW | Sony ARW, Olympus ORF, Apple and Adobe DNG, and [other recognized RAW extensions](crates/crema-core/src/asset.rs) when the decoder supports the camera |
| JPEG, PNG, TIFF | `.jpg`, `.jpeg`, `.png`, `.tif`, `.tiff` |
| HEIC and HEIF | `.heic`, `.heif`, `.hif` with a supported monochrome or 4:2:0 HEVC still image |

A RAW and JPEG with the same stem normally appear together as **R+J**. Press `R` in the viewer to switch between them. A JPEG with its own `NAME.EXT.xmp` remains separate. See [sidecar ownership](docs/sidecars.md#file-names) before moving or renaming files.

## What to back up

Keep the original images and their [XMP sidecars](docs/sidecars.md) together. Albums and presets live in `config.toml`. The data directory holds `album-keys.log` for moved photos, `recovery.log` for pending changes, and `people.toml` for names.

| Directory | macOS | Linux default | Override |
| --- | --- | --- | --- |
| Settings | `~/Library/Application Support/crema/` | `~/.config/crema/` | `CREMA_CONFIG_DIR` |
| Data | `~/Library/Application Support/crema/` | `~/.local/share/crema/` | `CREMA_DATA_DIR` |
| Cache | `~/Library/Caches/crema/` | `~/.cache/crema/` | `CREMA_CACHE_DIR` |

Linux respects `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, and `XDG_CACHE_HOME`. Only one instance can use a settings file at a time. Crema can rebuild `thumbs/` and `cull/` in the cache. It trims the disk thumbnail cache to 4 GiB once per run.

## Command line

The release build also produces `target/release/crema`. The CLI shares the app's decoder and image pipeline. Use a new output path for each render. The CLI refuses to overwrite an existing file. It checks the photo, any sidecars in use, and the destination folder again before publishing. If one changed, review the change and run the command again.

```bash
./target/release/crema scan "$HOME/Pictures"
./target/release/crema render "$HOME/Pictures/IMG_0001.DNG" --out preview.jpg --long-edge 1600 --quality 85
```

```text
crema scan <dir>
crema render <file> --out <x.jpg|x.png|x.tif> [--long-edge N] [--quality N] [--dpi N]
             [--copyright TEXT] [--border PERCENT [--border-color #rrggbb]]
             [--metadata strip|no-gps|keep] [--ignore-edits]
crema rate <file> <0-5>
crema flag <file> <picked|rejected|none>
crema thumbs <dir> [--cache <dir>]
crema lookcheck <dir> [--limit N] [--cache <dir>] [--look none|ev,contrast,skew,white]
crema --version
```

For JPEG output, `--quality` accepts a whole number from 1 to 100. The default is 90. Lower values typically produce smaller files. PNG and TIFF do not accept this option.

By default, `render` strips source metadata. Use `--metadata keep` to include camera details, capture time, GPS, ratings, keywords, and credits. Use `--metadata no-gps` to omit GPS tags while keeping the other fields. Descriptions, keywords, and filenames can still reveal a location. An explicit `--copyright` replaces the original rights and also works with `--metadata strip`.

`rate` and `flag` write sidecars. `render` stops if it cannot apply the saved edits. Use `--ignore-edits` to render without them. If you also request metadata, Crema still needs to read the XMP packet. Quote hex colors such as `'#ffffff'` in the shell. `lookcheck` compares the default RAW rendering with the camera's embedded preview.

## Limits

- **Color.** Output is sRGB. Crema applies matrix-and-curve ICC profiles to JPEG, PNG, and TIFF. If there is no ICC profile, Crema also recognizes Adobe RGB in EXIF. It assumes sRGB for unsupported profiles or ambiguous tags.
- **HEIC.** Crema ignores HDR gain maps and alpha. It rejects 4:2:2 and 4:4:4, PQ or HLG HDR, AV1 or JPEG inside HEIF, and image sequences.
- **RAW.** Apple's tone mapping can make an iPhone ProRAW preview differ from Crema's rendering. [Lens correction](docs/editing.md#lens-correction) depends on the camera data in each file.
- **Large exports.** Reduce the long edge or border if the estimated output buffers exceed 2 GiB. JPEG also limits each side to 65,535 pixels.
- **Moved photos.** Albums use absolute paths. [Automatic repair](docs/organization.md#albums-follow-photos-that-move) needs a unique content match and cannot follow online-only files or files over 2 GiB.
- **Saving.** Avoid simultaneous writes to the same sidecar from different apps. [Recovery](docs/sidecars.md#recover-changes-after-a-crash) depends on the local journal. An unfinished slider drag, crop, or brush stroke can be lost.

See the [production readiness review](docs/production-readiness.md) for the remaining verification limits.

## Develop

Read [Working on Crema](AGENTS.md) and the [architecture guide](docs/architecture.md). To run the workspace tests without a private photo library, install the [test tools](docs/testing.md) and run the same script as CI.

```bash
scripts/ci-smoke.sh --workspace
```

The script verifies public RAW samples, stages copies and generated fixtures, and reports tests that need specific private captures. [Testing](docs/testing.md) also covers the complete camera suite, window checks, and packaging. See [Changes](CHANGELOG.md) for the release notes.

## License

Crema's source is under the [MIT License](LICENSE). Dependencies retain their own licenses, including LGPL-2.1 for `rawler`. HEVC decoding may also be subject to third-party patents depending on your jurisdiction.

See the [screenshot credits](docs/screenshots/README.md) for the National Park Service photographs.
