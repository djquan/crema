# Masks, smart culling, and lens correction

Goal: adjust part of a picture, find the best frame of a burst, and correct what the lens did, all on this machine.

## Done means

Masks

- [ ] Linear, radial, and brush masks, each with its own exposure, tone, contrast, color, temperature, and tint.
- [ ] A mask stays on the same part of the picture through crop, turn, and straighten.
- [ ] A window of a render equals the same pixels of the whole render, and an export matches the screen.
- [ ] A draft with three masks takes no more than twice the time of the same draft without them.
- [ ] Undo, redo, copy, paste, and sidecars carry masks. A build without masks keeps them in the file.
- [ ] Handles and brush work in a real window, shown by screenshots.

Smart culling

- [ ] Bursts group by capture time and likeness, never by either alone.
- [ ] A frame blurred from a sharp one ranks below it, measured on faces where faces are known.
- [ ] Crema suggests. No flag or rating changes without a click or key.
- [ ] Closed eyes are judged only if a check on real pictures shows it can be done. Otherwise it is left out and said so.

Lens correction

- [ ] Distortion, dark corners, and color fringing corrected from data in Sony, Olympus, and DNG files.
- [ ] Checked against the camera's own corrected JPEG where a sample exists, error before and after.
- [ ] Pictures edited before this feature look the same after it.
- [ ] A file with no lens data is untouched and says so.

All three: suite, clippy, and fmt clean with no new failures; no new dependency; no download; docs updated; independent review; nothing pushed.

## Rigor

High for the sidecar format, which cannot be taken back once pictures hold it. High for render parity. Ordinary for panels and wording.

## Shape

Masks are one more module of `EditParams`, a list whose entries hold a shape and the existing tone, enhance, and white balance parameters. The other shape considered was a top-level list beside the modules. It lost because every place that walks the modules (sidecar merge, paste, reset, panel) would need a second path.

The pipeline compiles each mask to a second kernel and blends it in by weight. The map from an output pixel to the upright source picture is affine, so weights need no planes of their own and any window can be computed alone. Unknown modules already survive a rewrite by an older build, so masks need no new format version.

Lens correction happens at decode, beside the shading corrections already there. The pipeline does not change. The other shape considered was a warp in the pipeline. It lost because correction is on by default and would cost every slider step a warp.

Culling is a pure ranking over measurements, with the measuring in a background pass and the choice left to the user.

## Order

1. Masks: core and pipeline, then the panel and handles, then the brush.
2. Lens correction and culling in clones of their own, at the same time. They share no files with masks except the panel list, the app's message routing, and the README.
3. Merge one at a time, suite after each.
4. Independent review, fixes, window checks, docs.

## Parked for the user

Pushing. A model for "select subject". A model for closed eyes. A lens database for files that carry no lens data.
