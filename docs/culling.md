# Pick the best of a burst

After a shoot, the Bursts page shows each run of shots as one group, suggests the sharpest frame, and marks the frames that missed focus. Crema only suggests. It flags, rates, moves, and hides nothing until you ask, and it says "too close to call" instead of guessing.

## Use it

Press `G` in the grid, or click **Bursts**. The page covers the photos the grid shows, or only the selected photos when you have selected two or more. It measures them in the background and fills in as it goes. The status bar shows how far it is, and you can keep working. Measuring a photo happens once: the numbers are kept by the photo's content, so closing the page, quitting, or renaming a file costs nothing, and a photo you edit on disk is measured again.

The photos stay on the page until you leave it, whatever the grid's quick filter says: a frame you reject while the grid shows picks only keeps its tile and the keyboard. Every key, and Trash in the status bar, acts on the frame in focus, and does nothing while the page has no burst.

Each burst is a card of tiles larger than the grid's. Under a tile:

- **Suggested: sharpest face** or **Suggested: sharpest** names the frame Crema would pick, and what it judged by.
- **Soft: missed focus** marks a frame that is clearly less sharp than the best frame of its own burst.
- **Too close to call** marks frames that cannot be told apart. When the sharpest frames tie, the burst suggests nothing.
- **Preview too small to judge**, **Nothing sharp enough to judge**, and **No face to judge here** say why a frame was left out.

Photos shot alone do not show. A page with no bursts says whether it is still measuring, or how many photos could not be measured.

| Key | Action |
| --- | --- |
| Left, Right | Previous, next frame, through each burst in turn |
| Up, Down | The same frame of the previous, next burst |
| `A` | Pick the suggested frame and reject the rest of its burst. One undo takes it all back |
| `P`, `X`, `U`, `0` to `5` | Pick, reject, unflag, or rate the frame in focus |
| `Enter`, `Esc` | Open the frame, back to the grid |
| `Cmd+Z` | Undo the last pick or reject made on this page |

The **Pick Suggested, Reject the Rest** button on a card does the same as `A` for that burst. Picks and rejects are ordinary flags, written to the sidecar like the grid's.

Scripts can drive it with `key:g`, `wait-bursts`, and `bursts-dump:PATH`.

## How bursts are found

A photo joins a burst when it follows the previous frame of the same camera by 2 seconds or less, has the same size, and looks alike: a sketch of its brightness and color has to correlate at 0.85 or more with the previous frame and with the first frame of the burst. The first frame is there for a slow pan, where each view is like the one before it and the last shares nothing with the first; a pan is cut into several bursts. Time and likeness are both needed. Time alone would join two scenes shot a second apart, and likeness alone would join the same scene hours apart. The capture time includes the thousandths of a second the camera records, so frames of a fast burst keep their order. Frames with the same time keep the order of the grid. A photo with no capture time is never in a burst. A burst holds at most 48 frames, and a longer run is cut into several. A pass looks at no more than 10,000 photos, and says so when a folder has more.

The camera is told by its make and model, so two bodies of one model look like one camera.

## How frames are ranked

Sharpness is read from edges. For each edge, Crema takes the steepest change across it relative to its height. That ratio does not move when exposure or contrast changes, and grain is smoothed away and what is left of it is too low to count as an edge, so it does not read as detail. The picture is cut into 24 by 24 cells, and each cell keeps one edge value, the sharper end of its edges, so that a few strong edges decide and the many weak ones do not.

- **Faces.** When People & Pets is on and has found a face of at least 48 pixels in at least two frames, a frame's score is the sharpness of the cells its faces cover, so a sharp background cannot win over a soft face. This needs faces already found: Crema never starts recognition for this, and faces found after you open the page count the next time.
- **Sharpest regions.** Otherwise a frame's score is the mean of its 24 sharpest cells, and the page says so. Nothing needs to be turned on.

Crema takes the frame the camera saved as its preview, not the developed RAW, so a pass is fast. A RAW with no embedded preview is not measured, and counts among the photos that could not be.

Two frames within 0.15 octaves of sharpness of each other tie. A frame more than 0.4 octaves below the best is marked soft. There is no absolute "blurry" mark, because what is sharp enough depends on the picture. A frame is soft only against its own burst.

## What was measured

The review harness (`cargo run --release -p crema-cli --example cull_review -- <photos>`) cuts 36 scenes of 1000 by 667 pixels out of the previews of four real photos, makes worse copies of known strength, and ranks each copy against the original. The figures below are from the settings in this release.

| Worse copy | Sharp original first | Too close to call | Worse copy first |
| --- | --- | --- | --- |
| Focus blur of 1 px | 97% | 3% | 0% |
| Focus blur of 1.5 to 3 px | 100% | 0% | 0% |
| Focus blur of 5 px | 94% | 6% | 0% |
| Focus blur under 1 px | 0% | 100% | 0% |
| Camera shake of 3 px | 39% | 61% | 0% |
| Camera shake of 9 px | 78% | 22% | 0% |
| Camera shake of 15 px | 83% | 17% | 0% |
| Noise of 2 to 8 levels | 0% | 100% | 0% |
| Noise of 16 levels | 3% | 97% | 0% |
| Noise of 32 levels | 0% | 83% | 17% |
| 1 EV darker, or 0.5 EV either way | 0% | 100% | 0% |
| 1 EV brighter | 0% | 94% | 6% |
| 2 EV brighter | 0% | 75% | 25% |

- A sharp frame with noise of 8 to 32 levels beat a clean frame blurred by 1.5 to 3 px in every one of 36 scenes.
- Of 36 sets of five near-identical frames (a pixel or two apart, new noise, different JPEG quality, up to 0.1 EV), none got a suggestion and none had a frame marked soft.
- A soft face on a sharp background lost to a sharp face on a soft background in 36 of 36 scenes when judged by faces. Judged by the sharpest regions, the soft face won in 30 of 36, which is why faces come first when they are known.
- Two scenes from different photos looked at least 0.85 alike in a few percent of pairs, mostly plain sky. Those join a burst only when they are also within 2 seconds, from one camera, and the same size.

These are copies made from real pictures, not frames a photographer would call missed focus. They show how the ranking behaves, not how often it agrees with you.

## How fast it is

On a 24-core machine with three measuring threads, in a release build, 600 different 1200 by 800 JPEGs took 13.0 seconds, 46 photos a second, and the pass held 87 MB at its peak. One thread did 16 a second. Reading the same 600 again from what was kept took no measurable time. A 12-megapixel JPEG takes about 0.3 seconds on one thread, since it is decoded in full, and a RAW takes as long as its preview takes to read and decode. The pass uses a quarter of the cores, at most three, and runs apart from the window; how the window feels meanwhile was not timed.

## What the ranking cannot judge

- **Eyes.** Closed eyes are not judged. The face model finds five points on a face, too few to tell an open eye from a closed one, and Crema keeps no model for it.
- **Softness that shows only at 100%.** The preview is a few thousand pixels at most, and a frame a little soft at full size can look as sharp as its neighbours here. The shake and blur rows above show where the ranking starts to see a difference.
- **Which part you cared about.** Without faces, the sharpest region of the picture counts, which can be a branch in front of a soft subject, or a busy background.
- **Shake in some directions.** Shake along an edge's own direction blurs nothing across it. Three pixels of shake is told from sharp in two cases of five.
- **Exposure.** A much brighter frame, with highlights clipped, can have steeper edges and win or tie wrongly.
- **Subjects that moved.** A frame sharp for its own subject but different from the others is judged with them.
- **Frames with no face.** When faces are used, a frame without one is not compared and says so.
- **Previews under 900 pixels on the long side.** They are grouped but not ranked, since a focus miss there is a few pixels.
- **Two bodies of one camera model**, as above.
- **Raw files without a preview**, as above.

When it cannot tell, Crema says so and leaves the choice to you.
