# Masks, smart culling, and lens correction

Goal: adjust part of a picture, find the best frame of a burst, and correct what the lens did, all on this machine.

## Done means

Masks

- [x] Linear, radial, and brush masks, each with its own exposure, tone, contrast, color, temperature, and tint.
- [x] A mask stays on the same part of the picture through crop, turn, and straighten.
- [x] A window of a render equals the same pixels of the whole render, and an export matches the screen.
- [x] A draft with three masks takes no more than twice the time of the same draft without them.
- [x] Undo, redo, copy, paste, and sidecars carry masks. A build without masks keeps them in the file.
- [x] Handles and brush work in a real window, shown by screenshots.

Smart culling

- [x] Bursts group by capture time and likeness, never by either alone.
- [x] A frame blurred from a sharp one ranks below it, measured on faces where faces are known.
- [x] Crema suggests. No flag or rating changes without a click or key.
- [x] Closed eyes are left out, and the docs say so: the face model finds too few points to tell, and another model is a download to ask for.

Lens correction

- [x] Distortion, dark corners, and color fringing corrected from data in Sony and DNG files. Olympus was planned and left out: its fixture has nothing to check a result against.
- [x] Checked against the camera's own corrected JPEG where a sample exists, error before and after.
- [x] Pictures edited before this feature look the same after it.
- [x] A file with no lens data is untouched and says so.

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

## Next: safety net

Asked for on 2026-12-22, to start once masks, lens correction, and culling are reviewed and merged.

- Recover unsaved edits after a crash.
- Repair albums when photos move.

Open details are decided without stopping, and each decision is a row in `masks-culling-lens.tsv` with the phase `safety`. Pushing, new dependencies, and downloads still need a yes.

Built. [Architecture](../docs/architecture.md) describes what it became. It differs from the design below in these points:

- Album photos match only when every byte does. `PhotoKey` finds candidates and proves nothing.
- A match by file name is shown as text, not offered.
- A photo keeps its id when an album follows it, so a change that waits for it goes along.
- A photo's size and time are recorded with a change, so another photo that takes its name does not get it.
- A damaged journal is still set aside, and what can be read of it is offered.

### Design, as it was before the work

Recovery journal:

- `Saves` already holds every change not yet seen on disk, and forgets it when its write lands. The journal mirrors that map in the data folder: a record when a change is made, and another when it lands. With nothing left unsaved it is cut back to empty.
- It is an append-only log with checksums, the one `sightings.rs` has, so recording a change costs one small write and a crash can tear only the last record. A thread of its own writes it.
- A record holds the photo, the change, and the value of each touched property before it. On the next start a photo's change is applied when each of those properties on disk is the old value or one that Crema itself was writing. Otherwise something else changed it since, and the change is offered, not applied. Keywords are added and removed one by one, so they always merge.
- The check runs right before the write, also for a photo whose drive comes back later. A recovered change therefore stays apart from ordinary unsaved ones until it has passed.
- A file that does not begin as this version's journal, or has a damaged part, is set aside under another name and never emptied: what it holds cannot be found again.
- "Quit Anyway" keeps the changes in the journal, and the dialog says that they are saved the next time their folder is there. Before, it had to lose them. Only a change the journal could not record is still lost, and the dialog says that instead.
- An open slider drag, crop session, or brush stroke is not in it. Only recorded changes are.
- A photo that is gone from its folder keeps its change waiting until the person discards it. Crema does not look for where it went.

Album repair:

- `PhotoKey` in `sightings.rs` already names a photo by content. A photo's key is recorded when it joins an album and, in the background, for members that are already there and present.
- Keys live in their own file in the data folder. `AlbumKind::Manual` denies unknown fields, so a new field in `config.toml` would lock albums in an older Crema.
- When members are missing, look in the configured folders for the same content. Compare size first, so only candidates are read. One match repairs the path in every album that holds it. Two matches, or none, change nothing and say so.
- A repair is announced and can be undone. A RAW and JPEG pair moves together when both match.
- A member that went missing before its key was recorded can only be matched by file name. That is a guess, so it is offered and never applied alone.

Done when (all four are met):

- The app is killed with SIGKILL right after an edit, and again with the photo folder away, and the edit is there on the next start in both.
- A journal that is cut short, corrupt, or from a newer Crema never blocks the start and never replaces a sidecar.
- A folder is renamed and photos are moved between folders, with Crema closed and open, and the albums hold the same photos afterward.
- A copy of a photo beside the original never causes a repair.
