# Noise reduction, spot removal, presets, subject and sky, first release

Goal: clean up a noisy or blemished picture, keep a look and use it again, select the subject or the sky with one click, and hand out a build that installs.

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

- [ ] Save the edits of a picture under a name, choosing the sections. Apply to one picture or a selection, in one Undo step. Rename and delete.
- [ ] A preset file from a newer Crema, or a damaged one, is kept and named, never overwritten.
- [ ] Export can apply one without changing the sidecars.

Subject and sky

- [ ] A mask kind that holds a selection made by a model, stored so that it renders without the model.
- [ ] Everything but the model file works and is tested without a download. Which model, its size, and its license are written down for the owner to decide.

Release

- [ ] One script builds an archive for Linux that installs, starts, and uninstalls, checked in a real window from the archive.
- [ ] Version, change list, and third-party licenses are in it. Nothing is published.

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

## Parked for the user

Pushing. Publishing a release. Real high-ISO samples. A model for subject and sky.
