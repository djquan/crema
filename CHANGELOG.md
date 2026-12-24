# Changes

What changed for the people who use Crema, newest first. A release takes its number from `version` in `Cargo.toml` and needs a section here.

## 0.1.0

The first release.

**Browse and organize**

- Folders are read in place, with nothing to import. It opens RAW files, JPEG, HEIC, PNG, and TIFF. A RAW and its JPEG show as one photo.
- Ratings, flags, and keywords, with search, filters, and albums that you fill or that follow rules. An album follows its photos when they are moved or renamed.
- The Bursts page groups shots of one moment and suggests the sharpest.
- Optional recognition of people and pets, on this computer only, once you download its models.

**Edit**

- Everything is kept in XMP sidecars. Originals are never written.
- Auto, crop, white balance, tone, enhance, detail, levels, curves, HSL, black and white, split toning, and vignette.
- Lens correction from what the camera wrote into a Sony RAW or a DNG.
- Noise reduction, apart for grain and color speckle, measured from the picture.
- Spot removal, with a source that Crema picks and you can move.
- Masks: linear, radial, brush, the sky, and the subject. The subject needs a model, which you download in Settings.
- Presets, for a selection of photos or for an export only.
- Undo for every step, compare two photos, and paste edits onto many.

**Keep**

- Unsaved changes come back after a crash or a power cut.
- Edits that a newer Crema wrote are shown but not changed.

**Know before you start**

- RAW files from Sony (ARW), Olympus (ORF), and Apple and Adobe (DNG) are tested. Those of other makers open if the decoder knows them, untested.
- `README.txt` in the Linux archive names the glibc it needs. On macOS, build from source.
- The README lists what it cannot do, under Limits.
