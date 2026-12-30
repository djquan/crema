# Edit a photo

Select a photo in the grid and press `Enter`. The filmstrip shows the other photos in the current view. Press `I` to switch between **Info** and **Edit**.

Crema saves edits in an [XMP sidecar](sidecars.md). You can leave the viewer without exporting. To share the result with an app that cannot read Crema's edit settings, export a copy.

Use `Cmd` on macOS and `Ctrl` on Linux. See [Keyboard shortcuts](shortcuts.md) for the full list of editing keys.

## Check an adjustment

- Hold `\` to see the photo before your edits, with the current lens correction. In Compare, both photos show their originals, even if you swap sides or move to another photo. Release the key to see the edits again.
- Press `J` to see clipping. Red marks a channel reaching white. Blue marks pixels where all three channels reach black. In Compare, both photos show the warnings. Press `J` again to hide them. The warnings never appear in an export.
- Use `Cmd+1` to inspect detail at 100% and `Cmd+0` to fit the photo.
- Press `Cmd+Z` to undo an edit on the current photo. Press `Shift+Cmd+Z` to redo it.

## Auto

Choose **Auto** or press `Cmd+U`. Crema replaces **Tone** and **Enhance** in one undo step. It uses the current crop and white balance and leaves the other sections alone. You can adjust the sliders afterward.

Auto runs locally. It compares the distribution of tones in the photo with targets fitted to 141 professionally edited examples. It cannot restore missing detail in clipped areas. Repeating Auto with the same inputs gives the same result.

Use **Auto WB** separately to correct a color cast. It estimates the light using edges in the photo. Check warm lighting such as a sunset before accepting the change.

## Crop and rotate

In the grid, select one or more photos and press `[` to rotate left or `]` to rotate right. You can also right-click the selection and choose **Rotate Left** or **Rotate Right**. Each crop turns with its photo. Press `Cmd+Z` to undo the batch. Crema skips photos whose saved edits it cannot read.

In the viewer, press `C`. Drag an edge or corner to resize the crop, or drag inside it to move it. Press `X` to swap the aspect ratio's orientation. Use `[` and `]` for quarter turns.

Press `Enter` or `C` to finish. Press `Esc` to cancel. Finish the crop before quitting so Crema can save it.

## Lens correction

If you plan to change **Lens Correction**, do it before placing a crop, spot, or mask. The correction can move details beneath them. Crema zooms in by up to about 2.5% to keep the corners filled.

Crema uses distortion, shading, and color fringing data in supported Sony ARWs and the WarpRectilinear opcode in supported DNGs. It skips Olympus ORFs and DNG warps with tangential terms. The switch is on by default for new photos. [Older edits](sidecars.md#lens-correction-and-the-version) can open with it off to preserve their appearance.

## Noise reduction

Switch on **Noise Reduction** and check the photo at 100%. The first pass measures noise and prepares a clean copy. It can take a few seconds on a large photo. Moving a slider then blends the two versions.

- **Grain** controls brightness variation. It starts at 50. Lower it to retain texture in skin and fur.
- **Color Speckle** controls colored dots. It starts at 100. Lower it if thin colored lines lose saturation.

Crema measures each photo separately, even when you paste the same settings across a selection.

## Spot removal

1. Press `S` or choose **Spots…**. Use `[` and `]` to make the circle slightly larger than the blemish.
2. Click the spot. Crema samples a nearby area and matches the color around the edge.
3. If the texture looks wrong, drag the dashed source circle to a better area. Drag the solid circle to move the repair.
4. Press `O` to check the result without the circles. Press `S`, `Enter`, or `Esc` to close the tool.

Each spot has its own undo step. You can use up to 200 spots per photo. Spots follow the image through cropping, rotation, and straightening. To pan while zoomed in, drag with the middle mouse button. This also works in **Masks**.

For sensor dust across a series, use **Paste Special** to include spots. Check that the photos have the same orientation. Crema picks a source separately for each photo. Large objects against a detailed background are hard to remove this way.

## Masks

Press `M` or choose **Masks…** to limit an adjustment to part of a photo. Add a mask and check the red overlay. Moving a slider hides the overlay. Press `O` to show it again.

| Mask | When to use it |
| --- | --- |
| Linear | Fade an adjustment between two lines, for example across a horizon. |
| Radial | Adjust an ellipse with a soft edge. Invert it to change the surrounding area. |
| Brush | Paint the area by hand. Use `[` and `]` for size and `X` to switch between painting and erasing. |
| Sky | Select a daytime sky that reaches the top of the image. No model download is needed. A bright wall can be mistaken for sky. For sunsets and night scenes, try a linear mask or brush. |
| Subject | Select a person, animal, or object that stands out. Enable **Select the subject for a mask** in **Settings** and download the separate 115 MB model. |

Subject selection runs locally on the whole image, even when cropped. It can take a few seconds and up to 2 GB of memory. If the subject is unclear, check for gaps or excess coverage and undo the selection if necessary.

Crema stores the sky and subject maps with the edits. Other computers can display and export them without downloading a model. To recalculate one after changing the photo, delete that mask and add it again.

Each photo can have up to 16 masks. Each mask has its own exposure, highlights, shadows, midtones, contrast, saturation, vibrancy, temperature, and tint. Masks follow the picture through crop, rotation, and straightening. Auto ignores them.

## Copy edits

Press `Shift+Cmd+C` to copy edits, then select the destination photos and press `Shift+Cmd+V`. Ordinary paste leaves crops, rotation, masks, spots, and lens correction alone. Use **Paste Special** to include them. Check their positions on each destination photo. Crema skips photos that already have the chosen settings.

If Crema cannot read the source edits, it names the photo and clears the edit clipboard. A failed copy cannot paste settings from a previous photo. You can still copy a verified unedited photo to clear settings on others.

In the grid, `Cmd+Z` takes back a batch paste, a rotation, a rating, a flag, or a keyword change. Press `Shift+Cmd+Z` or `Cmd+Y` to redo it. Both commands leave later edits to the same setting alone. Redo affects only the photos and keywords that Undo actually changed, even if a filter hid them. The grid shares this history with [Bursts](culling.md#use-it).

## Presets

1. Edit a photo. Press `Shift+Cmd+P` or choose **Presets…** beside **Auto**.
2. Choose **Save Current Edits…** and name the preset. Select the sections it should set.
3. Select the destination photos, open **Presets**, and choose the preset name.

Unselected sections stay unchanged. A white balance setting only applies to the same kind of source, such as RAW. Crema reports skipped photos. One undo reverses the batch.

To apply a preset only to exported copies, choose it in the **Export** sheet. The photos' own edits stay unchanged.

Crema keeps presets in [`config.toml`](../README.md#what-to-back-up). It preserves damaged or newer presets and reports them in the sheet, even when it cannot list them for use.
