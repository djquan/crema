# Crema

Crema is a RAW photo browser and non-destructive editor written in pure Rust. It works on your folders as they are. There is no catalog and no import step, and it never changes an original file. Ratings, flags, keywords, and edits go into XMP sidecars beside your photos, where other tools can read them.

The workflow follows Nitro, the Mac photo editor from Gentlemen Coders: cull in a grid, open a picture, edit with sliders, compare two pictures, and export.

**Status:** Crema is young and has only been built and run on macOS. Linux is the intended target but has never been compiled. All testing so far is automated, and no release exists yet.

## What it does

- **Browse.** Scans folder roots and shows a thumbnail grid. Sort by name, capture date, or modified date. Filter by rating, flag, keyword, and file name.
- **Cull.** Rate 0 to 5 stars, flag, reject, and move to Trash. Every action applies to the whole selection.
- **Edit.** One-click Auto adjusts tone, contrast, and vibrancy. Crop and rotate, white balance, tone, enhance, detail, levels, curves, HSL, black and white, split toning, and vignette remain available. Undo works per picture, and you can copy and paste edits across a selection.
- **Compare.** Shows two pictures side by side with synchronized zoom and pan.
- **Keyword.** Hierarchical keywords, written the way Lightroom reads them.
- **Export.** JPEG, PNG, or 16-bit TIFF in sRGB, with resizing, a border, a copyright, a DPI tag, kept or stripped metadata, and file name patterns.

## Supported files

| Kind | Extensions | Notes |
| --- | --- | --- |
| RAW | `arw`, `dng`, `orf`, and the other formats `rawler` reads | The full list is `EXTENSIONS` in `crates/crema-core/src/asset.rs`. |
| Encoded | `jpg`, `jpeg`, `png`, `tif`, `tiff` | Treated as sRGB. Embedded profiles are ignored. |
| HEIC | `heic`, `heif`, `hif` | 4:2:0 and monochrome HEVC stills. See the limits below. |

A RAW and a JPEG with the same name form one asset. Press `R` in the viewer to switch sides.

## Build and run

You need a Rust toolchain, version 1.89 or newer. There are no C dependencies.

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

Each folder you name on the command line becomes a root. Inside the app, click **+ Add** beside **My Folders** to choose a folder in the native file manager. Use **…** beside a folder to change **Show Subfolders** or remove it from My Folders. **All Photos** shows every configured folder. **Refresh** rescans the current source.

Click **+ Album** under **Albums** to create an empty album. Select photos and drag them onto a manual album in the sidebar. For the searchable picker, right-click a photo and choose **Add to Album…**, or press **Cmd+Option+A** in the grid. Search by album name. Press Enter when one album matches, or click a result. Manual albums can hold photos from several folders.

**Remove from Album** changes membership without touching files. The sidebar's **Undo Remove from Album** restores the last removal during the current session, even after changing sources. This recovery is cleared when you quit. Photo edit undo remains separate.

**+ Smart** creates an album with saved rules for rating, flag, filename prefix, and keywords. A photo must match every rule. Smart albums cannot accept dragged photos. Grid filters remain temporary and do not change saved rules. Use **…** beside an album to rename it, edit its rules, or delete its definition. Editing an existing album keeps your browsing context. Changes to the active smart album's rules update its visible photos.

Album definitions and membership stay in the local config file and survive restarts. Membership uses file paths, so external moves and renames need manual repair. Missing folders and members are named in scan warnings and retained. A manual album still works after its folder is removed from My Folders. Smart albums cover the currently configured folders. Removing a folder or deleting an album never deletes photos or sidecars.

Crema keeps its files here, using your platform's standard directories:

| File | macOS location |
| --- | --- |
| Settings | `~/Library/Application Support/crema/config.toml` |
| Thumbnail cache | `~/Library/Caches/crema/thumbs/` |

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
| Anywhere | `Shift+Cmd+R` | Paste the most recent edit |
| Anywhere | `Shift+Cmd+K` | Edit keywords on the selection |
| Grid | Arrows, `Shift`+arrows | Move, extend the selection |
| Grid | `Enter` | Open in the viewer |
| Grid | `Cmd+F` | Search file names |
| Grid | `Cmd+Option+A` | Add the selection to an album |
| Grid | `O`, `Shift+O` | Next sort, reverse sort |
| Viewer | `Enter`, `Esc` | Back to the grid |
| Viewer | `C` | Crop tool |
| Viewer | `[`, `]` | Rotate a quarter turn |
| Viewer | `\` | Show the original while held |
| Viewer | `J` | Show clipping |
| Viewer | `Cmd+U` | Auto adjust tone and color |
| Viewer | `Cmd+Z`, `Shift+Cmd+Z` | Undo, redo |
| Viewer | `Cmd+0`, `Cmd+1`, `Cmd+2` | Fit, 100%, 200% |
| Compare | `Tab`, `S` | Switch side, toggle synchronized pan |

Click **Auto** above the edit sections for a starting edit of the current photo. Auto replaces the Tone and Enhance settings and leaves their sliders editable. It uses the current crop and white balance, preserving all other edits. Use **Auto WB** separately to change white balance. Undo reverses Auto in one step. Applying Auto again with the same crop, white balance, and other edits gives the same result.

Auto runs locally. It uses bounded image statistics and trial renders, with conservative treatment of bright and dark scenes. It does not detect faces or subjects, and it cannot reconstruct detail missing from a clipped original.

## Command line

The `crema` binary shares the app's decoder and pipeline.

```text
crema scan <dir>
crema render <file> --out <x.jpg|x.png|x.tif> [--long-edge N] [--dpi N]
             [--copyright TEXT] [--border PERCENT [--border-color #rrggbb]]
crema rate <file> <0-5>
crema flag <file> <picked|rejected|none>
crema thumbs <dir> [--cache <dir>]
crema lookcheck <dir> [--limit N] [--cache <dir>] [--look none|ev,contrast,skew,white]
```

`crema render` writes the same pixels as the app's export of the same sidecar, and a script checks that byte for byte. `crema lookcheck` measures the default RAW look against each file's embedded preview.

## Limits

- **HEIC.** Crema shows the standard picture and ignores HDR gain maps and alpha. It refuses 4:2:2 and 4:4:4 pictures (many Canon `.hif` files), PQ and HLG HDR, AV1 or JPEG inside HEIF, and image sequences, and it says which one applies.
- **iPhone ProRAW.** Apple tone-maps each frame, so Crema's develop can differ from Apple's preview.
- **Color.** Output is sRGB only. A P3 export is not available.
- **Not built.** Masks, spot removal, presets, LUTs, lens correction, a native menu bar, and compare beyond two pictures.

## Documentation

- [Architecture](docs/architecture.md) explains how the crates fit together and why.
- [Sidecars](docs/sidecars.md) is the on-disk format reference.
- [Testing](docs/testing.md) covers the test suite and the scripts that drive the real app.
- [AGENTS.md](AGENTS.md) holds the rules for anyone changing the code, human or not.

## License

Crema's source is under the [MIT License](LICENSE).

Its dependencies keep their own licenses. `rawler` is LGPL-2.1, which sets conditions on binaries that include it. Decoding HEVC may also be covered by third-party patents, depending on where you are.
