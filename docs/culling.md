# Pick the best of a burst

Crema groups similar shots and suggests the sharpest frame when it can distinguish one. No rating or flag changes until you act. The ranking cannot tell whether someone's eyes are closed.

## Use it

1. In the grid, select two or more photos to review just those files. Otherwise Crema uses the current grid and includes photos that arrive while the scan runs.
2. Press `G` or click **Bursts**. The status bar tracks background measurement. Single photos stay out of this view.
3. Use the arrow keys to inspect a burst. Press `Enter` to open a frame, or `A` to accept a suggestion. Press `Esc` to return to the grid.

Crema caches measurements by file content. Renaming a photo keeps the result. Changing the photo file triggers a new measurement. The page requests thumbnails for the bursts on display, so unrelated grid thumbnails do not hold up the view.

Grid filters do not remove frames while you review them. If you reject a frame in a picks-only view, it keeps its tile and focus until you leave Bursts. Ratings, flags, and Trash apply to the focused frame.

## Read the labels

- **Suggested: sharpest face** or **Suggested: sharpest** names the frame Crema would pick, and what it judged by.
- **Soft: missed focus** marks a frame whose faces are clearly less sharp than those of the best frame of its own burst. Without faces it reads **Soft: less detail**, for a frame with clearly less detail than the best one and more of it nowhere.
- **Focus differs** marks frames where one is clearly sharper in one part of the picture and the other in another part. Focus moved between them, and sharpness cannot say which of them got your subject, so the burst suggests nothing and calls neither soft.
- **Too close to call** marks frames that cannot be told apart. When the sharpest frames tie, the burst suggests nothing.
- **Preview too small to judge**, **Nothing sharp enough to judge**, and **No face to judge here** say why a frame was left out.

If a pass stops early, Crema keeps the bursts it found and reports the problem. If regrouping removes the focused frame, use an arrow key or click another frame before marking it.

## Keyboard controls

Use `Ctrl` in place of `Cmd` on Linux.

| Key | Action |
| --- | --- |
| Left, Right | Previous, next frame, through each burst in turn |
| Up, Down | The same frame of the previous, next burst |
| `A` | Pick the suggested frame and reject the frames of its burst that nobody has marked. One undo takes it all back |
| `P`, `X`, `U`, `0` to `5` | Pick, reject, unflag, or rate the frame in focus |
| `Enter`, `Esc` | Open the frame, back to the grid |
| `Cmd+Z` | Undo the last flag or rating given on this page |
| `Shift+Cmd+Z` or `Cmd+Y` | Redo the last step you undid here |

The **Pick Suggested, Reject Unmarked** button on a card does the same as `A` for that burst. Picks and rejects are ordinary flags, written to the sidecar like the grid's.

`A` never overrides you. It leaves alone every frame that already has a flag or a rating, and every frame that could not be judged, and says how many it left. It changes nothing, and says why, when you rejected the suggested frame yourself, when that frame has left the library, when its photo is not on the disk, or when its sidecar cannot be written. It asks the disk first, which can take a moment on a slow card or a network share. `Cmd+Z` meanwhile takes the pick back, and a frame that joins the burst meanwhile is not rejected.

Undo and Redo leave later changes alone. For example, a rating you gave later in the viewer stays. Redo restores only what Undo changed. If you cancel a pick before the disk answers, press `A` again to ask for a fresh check. Making a new change in the grid or Bursts, including requesting a pick, clears Redo.

After you leave the page, use Undo and Redo in the grid to revisit the same steps, in order with grid ratings, flags, keywords, and pasted edits. A batch counts as one step, even if a filter hid the photos when you marked them. Crema remembers the latest paste and up to 1,000 marking steps covering 100,000 photos in this session. It always keeps the latest marking step whole.

A photo you move to the Trash leaves its burst, and a burst with one frame left leaves the page. When the frame that led is gone, the burst suggests nothing: Crema does not move the suggestion to the next best by itself. When photos arrive later, the burst is ranked again with the frames it has, and may then suggest another.

See [Testing culling](testing.md#check-a-change-to-culling) for the scripted review and timing checks.

## How bursts are found

A burst needs capture times, compatible frames, and a similar view. Crema checks the following conditions.

- Consecutive shots from the same camera must be at most two seconds apart and have the same dimensions. Camera identity uses make and model, so two bodies of the same model can share a burst.
- The brightness and color sketches of consecutive shots must correlate at 0.85 or higher.
- Each frame must still match the first view within one eighth of the picture. This splits most slow pans. A plain sky or level horizon can still look the same throughout a pan.

Photos without capture times cannot join a burst. Crema uses recorded fractions of a second and keeps grid order for ties. A burst holds up to 48 frames. Longer sequences split into groups. Each pass checks at most 10,000 photos and reports when the selection exceeds that limit.

## How frames are ranked

Sharpness is read from edges. For each edge, Crema takes the steepest change across it relative to its height. That ratio does not move when exposure or contrast changes, and grain is smoothed away and what is left of it is too low to count as an edge, so it does not read as detail. The picture is cut into 24 by 24 cells, and each cell keeps one edge value, the sharper end of its edges, so that a few strong edges decide and the many weak ones do not.

- **Faces.** When People & Pets is on and has found a face of at least 48 pixels in at least two frames, a frame's score is the sharpness of the cells its faces cover, so a sharp background cannot win over a soft face. This needs faces already found: Crema never starts recognition for this, and faces found after you open the page count the next time.
- **Sharpest regions.** Otherwise a frame's score is the mean of its 24 sharpest cells, and the page says so. Nothing needs to be turned on.

Crema takes the frame the camera saved as its preview, not the developed RAW, so a pass is fast. A RAW with no embedded preview is not measured, and counts among the photos that could not be.

Two frames within 0.15 octaves of sharpness of each other tie. A frame more than 0.4 octaves below the best is marked soft.

Without faces, the best frame is also compared with every other cell by cell. Focus has moved when each of the two frames is sharper than the other by 0.3 octaves or more over a patch of at least three touching cells. A cell where the other frame has no edges left counts toward a patch, but not alone. Blur and shake soften a frame everywhere, and noise and small movements of the camera change cells here and there, so they rarely make such a patch in both frames. When focus moved, the frames involved get no suggestion and are not called soft.

There is no absolute "blurry" mark, because what is sharp enough depends on the picture. A frame is soft only against its own burst.

## What was measured

The review harness (`cargo run --release -p crema-cli --example cull_review -- <photos>`) cuts 36 scenes of 1000 by 667 pixels out of the previews of four real photos, makes worse copies of known strength, and ranks each copy against the original. The figures below are from the settings in this release.

| Worse copy | Sharp original first | Too close to call | Focus differs | Worse copy first |
| --- | --- | --- | --- | --- |
| Focus blur under 1 px | 0% | 100% | 0% | 0% |
| Focus blur of 1 px | 97% | 3% | 0% | 0% |
| Focus blur of 1.5 to 3 px | 100% | 0% | 0% | 0% |
| Focus blur of 5 px | 94% | 6% | 0% | 0% |
| Camera shake of 3 px | 31% | 69% | 0% | 0% |
| Camera shake of 5 px | 67% | 33% | 0% | 0% |
| Camera shake of 9 px | 81% | 19% | 0% | 0% |
| Camera shake of 15 px | 89% | 11% | 0% | 0% |
| Noise of 2 to 8 levels | 0% | 100% | 0% | 0% |
| Noise of 16 levels | 3% | 92% | 3% | 3% |
| Noise of 32 levels | 0% | 83% | 0% | 17% |
| 0.5 EV either way, or 2 EV darker | 0% | 100% | 0% | 0% |
| 1 EV darker | 0% | 97% | 3% | 0% |
| 1 EV brighter | 0% | 92% | 3% | 6% |
| 2 EV brighter | 0% | 64% | 25% | 11% |

The harness also sets a frame with focus on a subject against one with focus behind it, with no faces known. The right answer is that focus differs, or a tie when the miss is small.

| Subject | Focus missed by | Focus differs | Too close to call | Focus behind it first |
| --- | --- | --- | --- | --- |
| Half the width | 1.5 to 3 px | 36 of 36 | 0 | 0 |
| A third of the width | 1.5 to 3 px | 34 of 36 | 0 | 2 |
| A sixth of the width | 1 px | 1 of 36 | 10 | 25 |
| A sixth of the width | 1.5 px | 30 of 36 | 0 | 6 |
| A sixth of the width | 2 px | 31 of 36 | 0 | 5 |
| A sixth of the width | 3 px | 29 of 36 | 0 | 7 |
| A tenth of the width | 1.5 px | 19 of 36 | 0 | 17 |
| A tenth of the width | 2 to 3 px | 26 to 28 of 36 | 0 | 8 to 10 |

Most of the wrong answers from 1.5 px on are scenes with nothing to see where the subject was put, such as sky: both of the 2 for a third of the width, and 5 of the 5 to 7 for a sixth. A subject that is small and missed by a pixel is still often lost to a sharp background.

- A sharp frame with noise of 8 to 32 levels beat a clean frame blurred by 1.5 to 3 px in every one of 36 scenes.
- Of 36 sets of five near-identical frames (a pixel or two apart, new noise, different JPEG quality, up to 0.1 EV), none got a suggestion and none had a frame marked soft.
- A soft face on a sharp background lost to a sharp face on a soft background in 36 of 36 scenes when judged by faces. Judged by the sharpest regions, the soft face won in none: the burst says that focus differs and suggests nothing, which is why faces come first when they are known.
- Of 36 bursts of 16 frames whose view drifted by up to a tenth of its width and height and back, 35 stayed whole.
- A slow pan of 41 to 48 frames, 10 to 20 pixels a frame, came out as bursts that cover 130 to 480 pixels of a view 800 to 1,000 pixels wide. At 40 pixels a frame a burst covered up to 960, along a level horizon.
- Two scenes from different photos looked at least 0.85 alike in a few percent of pairs, mostly plain sky. Those join a burst only when they are also within 2 seconds, from one camera, and the same size.

These are copies made from real pictures, not frames a photographer would call missed focus. They show how the ranking behaves, not how often it agrees with you.

## How fast it is

On a 24-core machine with three measuring threads, in a release build, 600 different 1200 by 800 JPEGs took 13.0 seconds, 46 photos a second, and the pass held 87 MB at its peak. One thread did 16 a second. Reading the same 600 again from what was kept took no measurable time. A 12-megapixel JPEG takes about 0.3 seconds on one thread, since it is decoded in full, and a RAW takes as long as its preview takes to read and decode. The pass uses a quarter of the cores, at most three, and runs apart from the window; how the window feels meanwhile was not timed.

## What the ranking cannot judge

- **Eyes.** Closed eyes are not judged. The face model finds five points on a face, too few to tell an open eye from a closed one, and Crema keeps no model for it.
- **Softness that shows only at 100%.** The preview is a few thousand pixels at most, and a frame a little soft at full size can look as sharp as its neighbours here. The shake and blur rows above show where the ranking starts to see a difference.
- **Which part you cared about.** Without faces, Crema cannot know the subject. It holds back when focus moved, but a subject with no detail of its own, such as a plain wall, or one smaller than three cells (an eighth of the picture's width by a twenty-fourth of its height), can be soft without a sign, and then the frame with the sharper background is suggested.
- **Shake in some directions.** Shake along an edge's own direction blurs nothing across it. Three pixels of shake is told from sharp in three cases of ten.
- **Exposure.** A much brighter frame, with highlights clipped, can have steeper edges and win or tie wrongly.
- **Subjects that moved.** Without faces, a subject that moved across a soft background can read as focus that moved, and then nothing is suggested.
- **Frames with no face.** When faces are used, a frame without one is not compared and says so.
- **Previews under 900 pixels on the long side.** They are grouped but not ranked, since a focus miss there is a few pixels.
- **Two bodies of one camera model**, as above.
- **A sharpened copy beside its original.** An export that keeps the capture time, the camera, and the size of its photo joins the photo's burst, and sharpening can make it the frame Crema suggests, or look like focus that moved. Keep exports in a folder of their own, or select the photos to look at.
- **Raw files without a preview**, as above.

When it cannot tell, Crema says so and leaves the choice to you.
