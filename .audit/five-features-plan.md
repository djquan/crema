# Noise reduction, spot removal, presets, subject and sky, first release

This historical plan covers noise reduction, spot removal, presets, automatic masks, and Linux packaging. See the [decision log](five-features.tsv), [editing guide](../docs/editing.md), and [current build instructions](../README.md#build-and-run). Packaging a local build does not publish a release.

## Done means

Noise reduction

- [x] Separate strengths for grain and for color speckle, off by default, so pictures edited before look the same.
- [x] The noise is measured from the picture. No camera table, no download, no new dependency.
- [x] On clean photos with sensor noise added for ISO 3200 to 25600, the result is closer to the clean photo than the noisy one at every ISO, in brightness and in color, and closer than a plain blur of the best radius.
- [x] A clean photo at full strength loses next to nothing.
- [x] A slider step costs no more than a draft render does now plus a blend. The cleaning itself runs once, off the UI thread.
- [x] Fit view, 100%, a window of a render, and an export agree.

Spot removal

- [x] A click removes a spot from a source chosen by Crema. The source and the size can be changed by hand.
- [x] A spot stays on its place through crop, turn, and straighten, and no seam shows on a smooth sky.
- [x] Undo, redo, sidecars, and Paste Special carry spots. Plain Paste leaves them out.

Presets

- [x] Save the edits of a picture under a name, choosing the sections. Apply to one picture or a selection, in one Undo step. Rename and delete.
- [x] A preset file from a newer Crema, or a damaged one, is kept and named, never overwritten.
- [x] Export can apply one without changing the sidecars.

Subject and sky

- [x] A mask kind that holds a found part of the picture, stored so that it renders without what found it.
- [x] Sky, with no model: found from color, smoothness, and place, and fitted to the edges in the picture.
- [x] Subject, with BiRefNet_lite. The owner approved its download on 2026-12-24. It has a switch of its own in Settings, apart from recognition, and its map is stored like that of a sky.

Release

- [x] One script builds an archive for Linux that installs, starts, and uninstalls, checked in a real window from the archive.
- [x] Version, change list, and third-party licenses are in it. Nothing is published.

All: suite, clippy, and fmt clean with no new failures; docs updated; independent review; nothing pushed.

## Rigor

High for what is stored in sidecars and preset files, since it cannot be taken back. High for render parity. Noise reduction is judged by numbers against a known clean picture and by eye. Ordinary for panels and wording.

## Shape

Noise reduction and spot removal are about the picture as the sensor saw it, not about the output. They form one step on the decoded picture, before geometry, tone, and masks.

Cleaning is the slow part and does not depend on the sliders, so it is done once per picture. The two strengths blend the original with the cleaned one, brightness and color apart. Blending is linear, so shrinking, turning, and cropping before or after gives the same pixels, and every zoom agrees with the export. The other shape considered was a filter in the output like Detail. It lost because its result would change with the zoom, and every slider step would pay for it.

## Order

1. Noise reduction, on a prototype first. It brings the source step.
2. Spot removal, in the same step.
3. Presets.
4. Subject and sky, up to the model file.
5. Release, last, so that it holds the rest.

## Outside the original pass

Publishing a release and evaluating additional high-ISO camera samples were separate tasks.

## A model for the subject

Finding a subject by color and place alone fails on ordinary photos, so it needs a model. The code that runs one depends on the names, sizes, and operators in the file, so it was written once the file was chosen and here.

| Model | File | Size | License | Notes |
| --- | --- | --- | --- | --- |
| BiRefNet_lite | `model_fp16.onnx` from `onnx-community/BiRefNet_lite-ONNX` | 115 MB, or 224 MB in full precision | MIT | First choice. Takes 1024 by 1024. Newest and best at fine edges. Chosen. `rten` runs it as published, in 8 GB and 5.6 s; `subject.rs` takes 2 GB and 3.1 s |
| IS-Net general use | `isnet-general-use.onnx`, a conversion of the authors' weights | about 179 MB | Code Apache-2.0; no separate statement for the weights | Second choice, of plain convolutions that `rten` should run |
| U2-Net small | `u2netp.onnx` | about 5 MB | Apache-2.0 | Takes 320 by 320, so its edges are rough. For a small download only |

BiRefNet_lite and IS-Net were trained on DIS5K, whose terms of use are a document of their own that was not read here.
