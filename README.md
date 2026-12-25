# Crema

Crema is a RAW photo browser and non-destructive editor written in pure Rust. It works on your folders as they are. There is no catalog and no import step, and it never changes an original file. Ratings, flags, keywords, and edits go into XMP sidecars beside your photos, where other tools can read them.

The workflow follows Nitro, the Mac photo editor from Gentlemen Coders: cull in a grid, open a picture, edit with sliders, compare two pictures, and export.

**Status:** Crema is young, and no release exists yet. CI builds and tests it on Linux and macOS. Native app workflows have also been checked on macOS, including adding selected photos to albums by drag and drop. Linux desktop behavior still needs hands-on verification.

Use Crema on a library whose originals, sidecars, and settings are backed up. Crema writes edits in sidecar format version 3. Earlier builds may treat those edits as read-only. Metadata-only changes preserve the existing version, with a minimum of 2. [Production readiness](docs/production-readiness.md) lists the known limits, and [Sidecars](docs/sidecars.md) covers migrating existing sidecars.

## What it does

- **Browse.** Scans folder roots and shows a thumbnail grid. Sort by name, capture date, or modified date. Filter by rating, flag, and keyword, or search for any part of a file name.
- **Organize.** Add folders through the native folder picker. Collect photos across folders in manual albums, or create smart albums with saved rules. Albums survive restarts without copying photos.
- **Cull.** Rate 0 to 5 stars, flag, reject, and move to Trash. Every action applies to the whole selection. In compare, ratings, flags, keywords, copying edits, and Trash apply to the focused side.
- **Find the best of a burst.** The Bursts page shows photos shot in a run as one group each, suggests the sharpest frame, and marks the soft ones. Crema only suggests; you pick. See [Pick the best of a burst](docs/culling.md).
- **Edit.** One-click Auto adjusts tone, contrast, and vibrancy. Crop and rotate, white balance, tone, enhance, [noise reduction](#noise-reduction), detail, levels, curves, HSL, black and white, split toning, and vignette remain available. [Spot removal](#spot-removal) takes out dust and blemishes, and [masks](#masks) adjust one part of a picture. Undo works per picture, and you can copy and paste edits across a selection, or save them as a [preset](#presets). Undo in the grid takes back the last paste.
- **Compare.** Shows two pictures side by side with synchronized zoom and pan.
- **Find people and pets.** Optional, and off by default. Models you choose to download run on your computer and group photos by who is in them. Photos never leave it. See [Find people and pets](docs/recognition.md).
- **Keyword.** Hierarchical keywords, written the way Lightroom reads them.
- **Export.** JPEG, PNG, or 16-bit TIFF in sRGB, with resizing, a border, a copyright, a DPI tag, kept or stripped metadata, and file name patterns.

## Supported files

| Kind | Extensions | Notes |
| --- | --- | --- |
| RAW | `arw`, `dng`, `orf`, and the other formats `rawler` reads | The full list is `EXTENSIONS` in `crates/crema-core/src/asset.rs`. |
| Encoded | `jpg`, `jpeg`, `png`, `tif`, `tiff` | Embedded matrix-and-curve ICC profiles are applied. Anything else is read as sRGB. |
| HEIC | `heic`, `heif`, `hif` | 4:2:0 and monochrome HEVC stills. See the limits below. |

A RAW and a JPEG with the same name form one asset unless the JPEG already has its own file-specific sidecar. Edited JPEGs stay independent. The grid marks pairs with `R+J`; standalone RAW files have no format badge. Press `R` in the viewer to switch sides of a pair.

## Build and run

You need a Rust toolchain, version 1.94 or newer. There are no C dependencies.

```bash
cargo build --release
```

```bash
./target/release/crema-app ~/Pictures
```

On macOS, create a local app bundle with Crema's Dock and Finder icon after building:

```bash
scripts/bundle-macos.sh target/release/crema-app target/Crema.app
```

Choose a destination you can write to. The script refuses an existing app. You can use `target/debug/crema-app` for a development build. The bundle is unsigned and intended for local use.

On Linux, build an archive, unpack it, and install Crema for yourself, with an entry in the application menu:

```bash
scripts/release-linux.sh
tar -xzf target/dist/crema-0.1.0-linux-x86_64.tar.gz -C target/dist
target/dist/crema-0.1.0-linux-x86_64/install.sh
```

It installs to `~/.local`, or to the folder you name after `install.sh`. `~/.local/lib/crema/install.sh --uninstall` removes it and leaves your photos, sidecars, and settings alone. If an installed file has changed, move it aside before updating or removing Crema. Use `install.sh --force` only if you intend to replace conflicting files.

The archive runs on systems with the glibc of the one it was built on, or a newer one. The script builds only from a clean checkout, so commit first.

You can also launch without a folder to restore the last source. Each folder you name on the command line becomes a root. Inside the app, click **Add Folder…** in the empty window, or **+ Add** beside **My Folders**, to choose a folder in the native file manager. **All Photos** shows every configured folder, and **Refresh** rescans the current source.

Click **+ Album** under **Albums** to create an album. Return to a folder or **All Photos**, then select photos and drag them onto the album. Right-click a photo and choose **Add to Album…**, or press **Cmd+Option+A** in the grid, to open a searchable picker. **+ Smart** creates an album with saved rating, flag, filename prefix, and keyword rules. See [Organize your photos](docs/organization.md) for folder settings, removal recovery, and limits.

Crema keeps its files here, using your platform's standard directories:

| File | macOS | Linux |
| --- | --- | --- |
| Settings, albums, and presets | `~/Library/Application Support/crema/config.toml` | `$XDG_CONFIG_HOME/crema/config.toml`, usually `~/.config/crema/` |
| Thumbnail cache | `~/Library/Caches/crema/thumbs/` | `$XDG_CACHE_HOME/crema/thumbs/`, usually `~/.cache/crema/` |
| Names of people and pets, and recognition models | `~/Library/Application Support/crema/` | `$XDG_DATA_HOME/crema/`, usually `~/.local/share/crema/` |
| What the Bursts page measured of each photo | `~/Library/Caches/crema/cull/` | `$XDG_CACHE_HOME/crema/cull/`, usually `~/.cache/crema/cull/` |

Crema trims the thumbnail cache to 4 GiB once a run, dropping the thumbnails used longest ago.

Set `CREMA_CONFIG_DIR`, `CREMA_CACHE_DIR`, or `CREMA_DATA_DIR` to use other folders. Albums live only in the settings file, not in sidecars, so back it up with your photos. Only one Crema window can use a settings file at a time. A second one refuses to start and says so. Run `crema-app --help` for the full list of environment variables, including the ones the test scripts use.

## Keys

Press `?` in the app for the full list. `Cmd` means Ctrl outside macOS.

| Where | Key | Action |
| --- | --- | --- |
| Anywhere | `0` to `5` | Rate |
| Anywhere | `P`, `X`, `U` | Flag, reject, unflag |
| Anywhere | `F` | Next Quick Filter |
| Anywhere | `K` | Compare two selected pictures |
| Anywhere | `Cmd+E` | Export the selection |
| Anywhere | `Backspace` | Move to Trash |
| Anywhere | `Shift+Cmd+C`, `Shift+Cmd+V` | Copy edits, paste edits |
| Anywhere | `Alt+Shift+Cmd+V` | Paste Special |
| Anywhere | `Shift+Cmd+P` | Presets |
| Anywhere | `Shift+Cmd+R` | Paste the most recent edit |
| Anywhere | `Shift+Cmd+K` | Edit keywords on the selection |
| Anywhere | `Alt+Cmd+C`, `Alt+Cmd+V` | Copy keywords, paste keywords |
| Anywhere | `Alt+Cmd+S` | Show or hide the sidebar |
| Anywhere | `Cmd+Q` | Quit |
| Grid | Arrows, `Shift`+arrows | Move, extend the selection |
| Grid | `Enter` | Open in the viewer |
| Grid | `Cmd+A`, `Shift+Cmd+A` | Select all, deselect all |
| Grid | `Cmd+F` | Search file names |
| Grid | `Cmd+L` | Clear the filter |
| Grid | `Cmd+Z` | Undo the last paste of edits |
| Grid | `Cmd+=`, `Cmd+-` | Larger, smaller thumbnails |
| Grid | `Cmd+Option+A` | Add the selection to an album |
| Grid | `O`, `Shift+O` | Next sort, reverse sort |
| Grid | `G` | Show the bursts among the photos shown, or among the selected photos |
| Bursts | Left, Right | Previous, next frame |
| Bursts | Up, Down | Same frame of the previous, next burst |
| Bursts | `A` | Pick the suggested frame and reject the unmarked frames of its burst |
| Bursts | `0` to `5`, `P`, `X`, `U` | Rate, pick, reject, unflag the frame in focus |
| Bursts | `Enter`, `Esc` | Open the frame, back to the grid |
| Bursts | `Cmd+Z` | Undo the last flag or rating given here. In the grid, `Cmd+Z` goes on with these |
| Viewer | `Enter`, `Esc` | Back to the grid |
| Viewer | `C` | Crop tool. `Enter` or `C` finishes, `Esc` cancels, `X` swaps orientation |
| Viewer | `[`, `]` | Rotate a quarter turn |
| Viewer | `S` | Spot removal |
| Spot removal | `[`, `]` | Smaller, larger spot |
| Spot removal | `O` | Show the circles |
| Spot removal | `Delete` | Delete the selected spot |
| Spot removal | `Esc`, `Enter`, or `S` | Close spot removal |
| Viewer | `M` | Masks |
| Masks | `[`, `]` | Smaller, larger brush |
| Masks | `X`, or hold `Option` or `Alt` | Switch between painting and erasing |
| Masks | `O` | Show where the mask applies |
| Masks | `Delete` | Delete the selected mask |
| Masks | `Esc`, `Enter`, or `M` | Close the masks |
| Viewer | `\` | Show the original while held |
| Viewer | `J` | Show clipping |
| Viewer | `I` | Switch between the Info and Edit panels |
| Viewer | `Cmd+K` | Add a keyword |
| Viewer | `R` | Switch between the RAW and JPEG of a pair |
| Viewer | `Cmd+U` | Auto adjust tone and color |
| Viewer | `Cmd+Z`, `Shift+Cmd+Z` or `Cmd+Y` | Undo, redo |
| Viewer | `Cmd+0`, `Cmd+1`, `Cmd+2` | Fit, 100%, 200% |
| Compare | `Tab`, `S` | Switch side, toggle synchronized pan |
| Compare | `Esc` | Leave compare |

## Auto

Click **Auto** above the edit sections for a starting edit of the current photo. Auto replaces the Tone and Enhance settings and leaves their sliders editable. It uses the current crop and white balance, preserving all other edits. Use **Auto WB** separately to take out a color cast. It judges the light by the edges in the photo, so a large lawn or sky does not mislead it, but it cannot tell a sunset from a cast. Undo reverses Auto in one step. Applying Auto again with the same crop, white balance, and other edits gives the same result.

Auto runs locally. It looks at how the photo's tones are spread, works out where a professional retoucher would put them, and tries slider settings until the result comes close. The targets were fitted to 141 photos and a professional's edit of each. Night scenes stay dark, snow stays bright, and a photo that already looks finished changes little. It does not detect faces or subjects, and it cannot reconstruct detail missing from a clipped original.

## Noise reduction

Switch on **Noise Reduction** for a photo taken in little light. It starts with all of the color speckle and half of the grain taken out:

- **Grain** is the uneven brightness. At 100 the picture is as smooth as Crema can make it. Some grain left in keeps skin and fur looking real.
- **Color Speckle** is the red, green, and blue dots. They are seldom worth keeping. Thin, strongly colored lines lose some color at 100.

Crema measures how strong the noise is in the photo itself, so the same setting does little to a clean photo and much to a noisy one. That makes it safe to paste onto a whole shoot. The first time takes a few seconds for a large photo, while the noise is found; the sliders are immediate after that.

## Spot removal

Press `S`, or click **Spots…** in the Spot Removal section, then click dust, a blemish, or anything small. Crema covers it with a place nearby that continues what is around the spot, and matches the color to the edge, so no seam shows on skin or sky. Choose a size a little larger than the thing.

Drag a circle to move a spot. To move the picture instead while you are zoomed in, drag with the middle mouse button, which works in the mask tools too. When Crema chose a poor source, drag the dashed circle to a better one. Each spot is one step to undo. Spots stay on their place when you crop, turn, or straighten.

A picture holds up to 200 spots. **Paste** leaves them out; Paste Special can include them, for dust on the sensor that sits in the same place in every photo. Each photo then covers them from places of its own. This works between photos taken with the camera held the same way, because the spots of an upright photo lie elsewhere on one taken sideways. Spot removal copies from the same picture and invents nothing, so it does not suit a large object in front of a detailed background.

## Masks

A mask limits an adjustment to part of the picture. Press `M`, or click **Masks…** in the Masks section, and add one:

- **Linear** fades from full to nothing between two lines, for skies and foregrounds.
- **Radial** covers an ellipse with a soft edge, for a face or a pool of light. Invert it to change everything around it.
- **Brush** covers what you paint.
- **Subject** covers what the picture is of: a person, an animal, or a thing that stands out, down to hair and fur. It needs a model of 115 MB: turn on **Select the subject for a mask** in **Settings** and click **Download**. The model runs on your computer, which takes a few seconds and up to 2 GB of memory for each picture. It looks at the whole picture, also when you cropped it. A picture without a clear subject can give a patchy mask, one that covers everything, or none; press Undo when it is no use.
- **Sky** covers the sky, down to the edges of what stands in front of it. Crema works it out on this machine with no model to download. It finds a daytime sky, blue or overcast, that reaches the top of the picture as you turned and exposed it. For a sunset or a night, use a linear mask or a brush. A plain bright wall there can pass for one; press Undo when it does. Invert the mask to change everything but the sky.

A mask of the subject or the sky is stored with the edits, so exports and other computers need no model to show it. It is not looked for again when you change the picture; delete the mask and add another for that.

Each mask has its own exposure, highlights, shadows, midtones, contrast, saturation, vibrancy, temperature, and tint. The covered part shows in red until you move a slider, and whenever **Show where it applies** is on. A mask stays on its part of the picture when you crop, turn, or straighten afterward.

A picture holds up to 16 masks. Auto ignores them. **Paste** leaves them out, because they belong to what is in each picture; Paste Special can include them. It leaves the lens correction out too, because switching it moves what lies under a crop or a mask.

## Presets

A preset is a look saved under a name. Edit a photo, press `Shift+Cmd+P` or click **Presets…** beside Auto, and choose **Save Current Edits…**. Tick the sections the preset should set. It leaves the others as they are in each photo.

To use one, select photos, open Presets, and click its name. One Undo takes it off all of them. White Balance means something else in a RAW than in a JPEG, so a preset puts it only on the kind of file it came from and says when it left photos alone.

The Export sheet can put a preset over the photos it writes. Their own edits do not change.

Presets are in `config.toml`. One that is damaged or that a newer Crema wrote is not listed, but the Presets sheet says it is there and Crema keeps it.

## Command line

The `crema` binary shares the app's decoder and pipeline.

```text
crema scan <dir>
crema render <file> --out <x.jpg|x.png|x.tif> [--long-edge N] [--dpi N]
             [--copyright TEXT] [--border PERCENT [--border-color #rrggbb]]
             [--ignore-edits]
crema rate <file> <0-5>
crema flag <file> <picked|rejected|none>
crema thumbs <dir> [--cache <dir>]
crema lookcheck <dir> [--limit N] [--cache <dir>] [--look none|ev,contrast,skew,white]
```

`crema render` writes the same pixels as the app's export of the same sidecar, and a script checks that byte for byte. It fails when a sidecar's edits cannot be applied; `--ignore-edits` renders without them. `crema lookcheck` measures the default RAW look against each file's embedded preview.

## Develop

[AGENTS.md](AGENTS.md) has the commands and the rules for changing the code. The short version:

```bash
scripts/fetch-fixtures.sh   # once; copies the test photos, which are not in git
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all
```

Most tests need the photos in `fixtures/raw/` and `fixtures/heic/`. The fetch script copies them by name from the owner's library, so on another machine edit its list or supply files with the same names. The tests also need `exiftool` and `xmllint`. [Testing](docs/testing.md) explains what CI runs, the scripts that drive the real window, and `scripts/readiness-check.sh`, the full gate before a release.

The workspace has seven crates:

| Crate | Holds |
| --- | --- |
| `crema-core` | Assets, ratings, flags, keywords, edits, and queries, with no other crema dependency |
| `crema-pipeline` | The image math, with no I/O |
| `crema-io` | Decoders, sidecars, metadata, and export encoding |
| `crema-vision` | Face and animal recognition, and cutting out a subject, without files or network |
| `crema-library` | Folder scans, thumbnails, organization, settings, batch export, and models |
| `crema-app` | The Iced desktop app |
| `crema-cli` | The `crema` command |

## Limits

- **HEIC.** Crema shows the standard picture and ignores HDR gain maps and alpha. It refuses 4:2:2 and 4:4:4 pictures (many Canon `.hif` files), PQ and HLG HDR, AV1 or JPEG inside HEIF, and image sequences, and it says which one applies.
- **iPhone ProRAW.** Apple tone-maps each frame, so Crema's develop can differ from Apple's preview.
- **Large exports.** Crema checks the final dimensions including the border. If the estimated output buffers need more than 2 GiB, reduce the long edge or border. JPEG also limits each side to 65,535 pixels.
- **Color.** Output is sRGB only. A P3 export is not available. A JPEG, PNG, or TIFF whose profile is not a matrix and curves is read as sRGB, so its colors can be wrong. So is an Adobe RGB file marked only in EXIF.
- **Albums.** Membership is stored by absolute path. Crema [follows photos that move](docs/organization.md#albums-follow-photos-that-move) when the content proves which photo it is. It cannot follow a photo that another program rewrote on the way, one that is only kept online, or one over 2 GiB.
- **Crashes.** Changes that could not be saved yet, such as to an unavailable drive, are kept and [recovered at the next start](docs/sidecars.md#recover-changes-after-a-crash). A slider, crop, or brush stroke still in progress is lost.
- **Lens correction.** Crema reads the correction data a camera wrote into the file: Sony ARW distortion, dark corner, and color fringing tables, and the WarpRectilinear opcode of a DNG. Olympus ORF is left out, and so is a DNG whose warp has tangential terms. It is on for every picture and switches off per picture in the Lens Correction section. The picture is zoomed in by up to about 2.5% so no corner is left empty, which moves content under masks (see [sidecars](docs/sidecars.md)).
- **Not built.** LUTs, a native menu bar, and compare beyond two pictures.

## Documentation

- [Architecture](docs/architecture.md) explains how the crates fit together and why.
- [Organize your photos](docs/organization.md) covers folders, manual albums, smart albums, and backups.
- [Pick the best of a burst](docs/culling.md) explains how bursts are found and ranked, and what the ranking cannot judge.
- [Sidecars](docs/sidecars.md) is the on-disk format reference.
- [Testing](docs/testing.md) covers the test suite and the scripts that drive the real app.
- [Production readiness](docs/production-readiness.md) records the safety fixes, sidecar migration, and remaining adoption limits.
- [AGENTS.md](AGENTS.md) holds the rules for anyone changing the code, human or not.

## License

Crema's source is under the [MIT License](LICENSE).

Its dependencies keep their own licenses. `rawler` is LGPL-2.1, which sets conditions on binaries that include it. Decoding HEVC may also be covered by third-party patents, depending on where you are.
