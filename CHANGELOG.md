# Changes

## 0.1.0 (unreleased)

Crema opens folders directly on Linux and macOS. It keeps edits in XMP sidecars and exports finished copies as JPEG, PNG, or 16-bit TIFF.

### Browse and organize

- Browse RAW, JPEG, HEIC, PNG, and TIFF files. Switch between a paired RAW and JPEG in the viewer. A JPEG with its own sidecar remains independent.
- Rate, flag, search, filter, and add hierarchical keywords. Collect photos in manual albums or save rules in smart albums.
- Combine ratings and flags in the grid. Match an exact star count or a minimum in the grid and smart albums.
- Sort by file size and see the primary file’s size on each thumbnail.
- Sort photos by rating, filter for unflagged photos, and invert a selection within the current results.
- Hold `Shift` when rating or flagging in the grid or viewer to advance one photo. Holding down a marking key never marks subsequent photos.
- Keep photos with unreadable sidecars out of rating, flag, and keyword results until their metadata can be verified.
- Filter the grid and smart albums by file type, including RAW + JPEG pairs.
- Find edited or unedited photos in the grid and smart albums. Keep the current photo open as you edit it, even when it leaves the results.
- Search long keyword lists and apply several keyword filters together.
- Rotate selected photos together with `[` and `]`. Skip unreadable sidecars when rotating or pasting edits.
- Undo and redo a batch of ratings, flags, rotations, keywords, or pasted edits in the grid, even after a filter hides the photos. Use the same shortcuts for ratings and flags in Bursts.
- Keep frame numbers visible in shortened photo names. In a narrow Compare window, the toolbar shows the numbers that distinguish two frames from the same sequence.
- Rapid clicks on different photos no longer count as a double-click.
- In Compare, press `Shift+S` to swap sides and `J` to show clipping on both photos. Hold `\` to see both originals. Moving to a new photo keeps the pinned image in place without rendering it again.
- Review bursts and pick a sharp frame from Crema’s suggestions.
- Optionally download models for local people and pet recognition.
- Page through scan warnings without loading the full list into the window.

### Export

- Keep private reference notes and credits inside editing histories out of exported copies. Ratings and keywords inside those records stay untouched.
- Keep the first filename, validation messages, and export buttons in view while scrolling through settings in a small window.
- Keep dropdown labels inside the visible part of a scrolling dialog.
- Include the source folder in export names with `{folder}` and pad batch numbers with `{n:04}`. Retried files keep their original numbers.
- Shorten long folder and photo names to keep sequence numbers, dates, and ratings in export filenames.
- Include the camera’s local time in filenames with `{time}`. Line breaks and text direction controls in source names become underscores in exported copies.
- Stop publishing photos if the export folder changes during a batch. Check the destination before decoding the first photo.
- Review and retry only failed photos, keeping their original file numbers.
- Page through export failures and open the finished files in Finder or Files.
- Choose the destination in a native folder window and check the first output path before starting.
- Choose JPEG quality from 1 to 100 with `crema render --quality`. The default stays at 90.
- Look up one photo faster when a folder contains many names with accented letters or other non-ASCII characters.
- Stop a command-line render if the source, its sidecar pairing, or the destination folder changes. Rendering with `--ignore-edits` and stripped metadata skips the folder scan.
- Pass `--metadata keep` or `--metadata no-gps` to `crema render` to include source metadata. The CLI strips it by default.
- Omit GPS tags from JPEG, PNG, and TIFF copies while retaining ratings, keywords, and camera details. Crema remembers this choice for the next export.

### Edit

- Show Adobe RGB colors in photos marked through EXIF alone, from thumbnails to exports.
- Start with Auto or adjust white balance, tone, color, detail, levels, curves, HSL, black and white, split toning, and vignette.
- Crop, straighten, and rotate. Apply lens corrections recorded in supported Sony ARW and DNG files.
- Adjust grain and color speckle separately. Remove spots with an automatic or manually selected source.
- Apply linear, radial, brush, sky, or subject masks. Subject selection requires a model download.
- Undo edits, paste settings across a selection, or save presets for editing and export.
- Prevent a copy from an unreadable or newer sidecar from clearing edits on other photos. Such a photo cannot supply a new preset.
- Skip matching photos when applying edits or presets. Pasting settings that match the visible preview leaves slider drags and Compare previews alone.

### Refresh and recover

- Keep an undone edit from being automatically reapplied after a crash if the recovery file could not grow.
- Switching folders discards late scan results. Crema checks recent files again while copies finish and refreshes changed photos and sidecars when the window regains focus.
- Keep large batches responsive as sidecars finish saving. Retry only the photos that failed. On Linux, large batches sync up to four sidecars at once per folder.
- Pending edits stay visible while unrelated metadata refreshes. A late save reply cannot replace a newer pending change.
- Crema protects edits written by newer versions. It checks journaled changes against the current photo before retrying a save after a crash.
- Manual albums can follow a moved file when exactly one copy matches its recorded content.

### Before you start

Back up your originals, sidecars, settings, and recovery data. Camera tests cover specific Sony ARW, Olympus ORF, and Apple DNG samples. Other cameras depend on decoder support.

The Linux archive lists its minimum glibc version in `README.txt`. Build the macOS application from source. See the [README](https://github.com/djquan/crema/blob/main/README.md#limits) for format and recovery limits.
