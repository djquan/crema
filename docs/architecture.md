# Crema architecture

Crema renders each view from the source photo and a set of edit parameters. The seven workspace crates separate image math, file formats, library state, and the two user interfaces.

```mermaid
flowchart TD
    app[crema-app<br/>iced GUI] --> library[crema-library<br/>scan, thumbnails, config, export]
    cli[crema-cli] --> library
    library --> vision[crema-vision<br/>recognition and subject masks]
    library --> io[crema-io<br/>decode, EXIF, XMP, encode]
    library --> pipeline[crema-pipeline<br/>image math]
    io --> core[crema-core<br/>shared types]
    pipeline --> core
```

The diagram shows the main dependencies. The app and CLI also use lower-level crates directly. Run `cargo tree --workspace --depth 1` to inspect the direct dependencies.

| Crate | Responsibility |
| --- | --- |
| [`crema-core`](../crates/crema-core/src/) | Shared types, edit history, queries, and burst grouping. It depends on no other Crema crate. |
| [`crema-pipeline`](../crates/crema-pipeline/src/) | Image math on decoded pixels, without file access. |
| [`crema-vision`](../crates/crema-vision/src/) | Recognition and subject masks on pixels, without filesystem or network access. |
| [`crema-io`](../crates/crema-io/src/) | Decoding, EXIF, XMP, file identity, and export encoding. |
| [`crema-library`](../crates/crema-library/src/) | Scans, configuration, caches, batch exports, journals, and models. [Model downloads](../crates/crema-library/src/models.rs) require an explicit user action. |
| [`crema-app`](../crates/crema-app/src/) | The Iced window, application state, and background workers. |
| [`crema-cli`](../crates/crema-cli/src/) | The `crema` commands, which share the app's image processing and sidecar code. |

## Why the app is a reducer

`App::update` takes a `Message` and returns a list of `Effect`s. It never touches disk or starts a thread. [`app/messages.rs`](../crates/crema-app/src/app/messages.rs) defines both types. The `Shell` in `shell.rs` runs those effects and turns their results back into messages. Keyboard shortcuts, buttons and menu items share [action handlers](../crates/crema-app/src/app/actions.rs).

[Reducer tests](../crates/crema-app/src/app/tests.rs) drive the application without a window and run effects on temporary copies. [Scripted window checks](testing.md#drive-the-app-from-a-script) also exercise rendering. Pointer dispatch needs [separate checks](testing.md#check-organization-and-native-dragging) because script steps can send messages directly.

## Folder scans and metadata refresh

[`app/sources.rs`](../crates/crema-app/src/app/sources.rs) opens and closes folders and albums. [`app/scanning.rs`](../crates/crema-app/src/app/scanning.rs) owns the scan generation, folder timer, and outstanding rereads. Closing a source advances its generation. The shell stops sending obsolete batches, and the reducer rejects any late replies from the previous generation.

The scanner sends each `Scanned` photo with the file and sidecar stamps sampled during the read. [`Library`](../crates/crema-app/src/library.rs) keeps those stamps with the photo and tracks two kinds of change.

| Event | What becomes stale |
| --- | --- |
| A new scan, move, or recheck for that photo | Older replacement results and metadata replies, including read failures |
| A local edit or completed metadata update | Older metadata replies. A pending file replacement check still counts. |

[`QueryIndex`](../crates/crema-core/src/query/index.rs) keeps the photos, their metadata, and a sorted list of positions together. Each photo and its metadata share a slot. Filtering records the visible position in that slot as it goes. Before a removal compacts the slots, the app keeps the current positions long enough to hand focus to the right photo. Typing in search reuses that order and the lowercase names of both files in a RAW and JPEG pair. A new scan batch adds keys for the arrivals. A change to one sort key moves just that row. Sorting by another field or changing a batch of ratings reuses the file names. Moving, replacing, or removing a photo invalidates the order. The grid checks smart album membership before applying its own filters, so narrowing a search leaves the album count intact.

Edit filters use the same module switches as the thumbnail pencil. The index reads those switches on demand and caches one answer per slot until the metadata changes. It keeps ratings, flags, and whether keywords exist in a separate list so repeated filters can skip the full metadata record. When the index compacts, it drops all those answers. The app checks edit locks separately on every query. A photo with protected edits can still match a rating or flag rule. While an edit changes membership, the viewer keeps its current photo until navigation. A grid paste refreshes the results once for the entire selection.

Focus checks first establish which roots are available. A separate five-second timer detects drives that return and retries waiting saves. After a scan, files modified within the last ten seconds get a follow-up check after two seconds. The timer carries photo IDs. When it fires, `begin_recheck` reads the current library state so an intervening focus check cannot cancel the follow-up.

[`Saves`](../crates/crema-app/src/app/saving.rs) reconciles scan results with writes that landed during the scan and changes still waiting to save. A refreshed flag can appear beside a pending rating. A keyword list being edited stays stable until the writer returns the merged keywords. The reducer handles replacements separately so an edit follows the file the user saw.

## How a picture becomes pixels

```mermaid
flowchart LR
    file[File] --> decode[decode_extent]
    decode --> linear[LinearImage<br/>linear Rec.709]
    linear --> edits[render with EditParams]
    edits --> look[Base look, RAW only]
    look --> out[sRGB output]
```

A RAW's own lens data is applied inside `decode`, not in the pipeline, which knows nothing of lenses. `crema-io/src/lens/` parses a Sony ARW's tables, and `opcode.rs` a DNG's WarpRectilinear opcode, into one profile: for red, green, and blue how far from the center a pixel's light landed, by radius, and a gain for the dark corners. One bicubic warp of the developed picture reads each channel where its own curve says, so a picture is resampled once. A zoom keeps every pixel's source inside the picture, so corners stay filled. A decoded region reads a margin of the sensor around it, so a part is the same pixels as in the whole. `decode_lens` takes the switch and `decode_extent` is the picture without it; the app, export, thumbnails of edited pictures, and `crema render` all pass the `lens` module's switch. Changing the switch decodes the picture again, and the viewer keeps showing the old one until the new one lands. If the file cannot be read then, the old picture stays, the panel says so, and the decode is tried again when the window is focused. A DNG's FixVignetteRadial is applied before the warp even when its opcode list has it after, which matters only to a strong warp. Holding Before shows the picture with the lens switch as it is.

Everything meets in linear Rec.709. A RAW arrives scene-referred, marked `Referred::Scene`, and a JPEG or HEIC arrives display-referred. The base look is applied once, at output, because RAW files need a contrast curve that an already finished JPEG must not get twice. `crema lookcheck` is the tool for tuning that curve: it compares each develop with the camera's own preview.

Noise is taken out of the decoded picture, before geometry and tone. That is slow, so it does not follow the sliders: `noise.rs` makes one copy of the picture without its noise, and a render blends the two by the sliders' shares, brightness and color apart. A blend is linear, so shrinking and cropping before or after it give the same pixels, and every zoom shows what an export holds. The strength of the noise is measured in the middle 4096 by 4096 pixels, which a picture held whole and one read by region both have. A shrunk picture, such as a thumbnail or the fit view of a panorama, is cleaned as it is, with the noise that shrinking left. The viewer holds the clean copy beside the pyramid, so a picture takes twice the memory while noise reduction is on.

Spots are taken out in the same place, after the noise. `spot.rs` covers a disc with the pixels of another one, and adds the difference between the two along the ring around the spot, spread smoothly over it. The usual way to spread it is to solve an equation over every pixel. On a disc the answer is a sum of a few waves around the ring, so it is fitted to the ring directly, costs little, and comes out the same at every zoom. `source_window` includes the sources of the spots a window touches, so a window still renders exactly what the whole picture does.

The sky of a mask is found once, when asked for, and stored in the sidecar as a map; a render only reads the map. `area.rs` floods down from the top of a small copy over smooth pixels that could be sky, learns the colors of what it reached and of what lies below, and floods again with those. The result is then fitted to the edges of a larger copy. It looks at the picture as the user turned and exposed it.

The subject of a mask comes from BiRefNet, in `crema-vision`'s `subject.rs`, and takes the same way from there: shown upright, fitted to the edges, stored as a map. The model is loaded for one picture and dropped after. Its file spells out deformable convolutions as hundreds of steps with values of up to 784 MB each, so running it as published takes 8 GB and nearly twice the time. `subject.rs` runs it in parts and works out the eight largest itself, which gives the same map to within rounding. An ignored test there compares the two.

## Why decoding is defended so heavily

[The decoder](../crates/crema-io/src/decode.rs) chooses the format and maps upright regions to stored pixels. [RAW development](../crates/crema-io/src/decode/raw/develop.rs) works on the sensor samples. [Embedded previews](../crates/crema-io/src/decode/preview.rs) can avoid a full RAW decode. [Encoded images](../crates/crema-io/src/decode/encoded.rs) share the [color conversions](../crates/crema-io/src/decode/colour.rs).

Three checks protect the app when it reads untrusted files.

- `contain` turns a panic inside a decoder into a `DecodeError` naming the file.
- [`tiff_damage`](../crates/crema-io/src/decode/checks.rs) and `heic::plan` read a file's structure before a decoder trusts it. DNG metadata and decoding use the same bounds for the sensor, active area and crop.
- [`GATE`](../crates/crema-io/src/decode/budget.rs) shares 2 GiB between decodes and export rendering and encoding. A job priced above the budget runs alone. A separate 256 MiB budget covers JPEG and HEIC input buffers and expanded PNG profiles while workers read headers and wait to decode. PNG transfers its metadata charge to the decode budget before releasing the header reservation. TIFF reserves space for its tables, profile, and pixels from the decode budget before opening the decoder. An input larger than this allowance reads alone. Workers reserve input space first. An export keeps its decoded image charged while it sizes the render, including noise reduction strips and halos. Only one export at a time can grow a reservation. Once the render finishes, it releases all but the encoder buffers and output pixels.

[RAW memory estimates](../crates/crema-io/src/decode/raw.rs) account for the image at the point where lens correction runs. A Bayer mosaic can still be at full or half resolution even when the final thumbnail is small. Linear RAWs can shrink earlier, including partial blocks at the edges.

The HEIC path shows why the third layer needs the second. A file's boxes can claim any size, so `sps.rs` reads the size from the HEVC parameter sets, which is what the decoder really allocates. An early version priced the claimed size, and a 146 KB file reached 8 GB.

## Why HEIC decoding is not one call

`heic_rs::decode` assumes BT.709 limited range for a file with no `nclx` box, and iPhone photos are BT.601 full range and say so only in the HEVC stream. So `heic.rs` calls the crate's lower-level steps with the right color. It also swaps `imir` mirror axes to match Apple and libheif, and leaves profiles to `icc.rs`, which JPEG, PNG, and TIFF share, because Crema's working space is Rec.709 and nearly all iPhone photos are Display P3. The `heic` crate was the other option. It is AGPL or commercial, which does not suit an MIT project.

## How work moves off the UI thread

Each kind of work has its own policy, because each has a different idea of what can be thrown away.

| Work | Policy | Where |
| --- | --- | --- |
| Viewer decode and render | Each session keeps its newest request. Two readers share preview and metadata requests so Compare can read both sides concurrently. Closing a mailbox lets active workers finish and discards queued work. The decoder holds the last picture. While idle, it prepares the next picture with that picture’s own lens setting if the requesting session is still open. Reuse requires a matching path, file stamp, and lens setting. The stamp includes device, inode, size, modification time, and status change time. Window renders use up to eight dedicated workers so thumbnail decodes cannot occupy them | `mailbox.rs`, `workers.rs`, `crema-pipeline/src/lib.rs` |
| Noise reduction | One picture at a time, once per decoded picture, when its edits first ask. The picture stays up with its noise meanwhile | `workers.rs`, `crema-pipeline/src/noise.rs` |
| Thumbnails | Each reply must match its ticket. The app batches thumbnail replacements after a paste, undo, or redo and skips photos the filter hides. New scan batches keep requests whose photo, edits and position are unchanged. Scrolling within the same visible rows leaves the queue alone. The app keeps up to 720 tiles or the current request set if larger. Only requested burst frames count toward completion on the Bursts page. The pool prioritizes visible cells and separates light and heavy jobs | `crema-app/src/app/thumbnails.rs`, `crema-library/src/pool.rs` |
| Folder scans | Opening a source starts a new generation. Only batches and timers for the current generation can update the grid | `shell.rs`, `app/scanning.rs` |
| Metadata refresh | Each photo tracks the latest file check separately from its metadata revision. A local edit invalidates older metadata without hiding a file replacement | `library.rs`, `app/scanning.rs`, `disk.rs` |
| Sidecar writes | Never dropped, batched by folder, retried on failure | `writer.rs` |
| Recovery journal | One thread appends what is unsaved and syncs it to disk, then notes what was saved | `journaler.rs`, `crema-library/src/journal.rs` |
| Settings and names | One writer that saves the newest queued snapshot, retains it for retry, and flushes it before normal exit | `latest_writer.rs` |
| Recognition | One thread owns what was seen. It looks at photos on a third of the cores, saves as it goes, and stops for a newer order | `recognizer.rs`, `crema-library/src/recognition.rs` |
| Album repair | One thread owns `album-keys.log`. It records what new members hold, then looks for the ones that are missing. A newer order cancels the look under way, but what the person decided is always written down | `relocator.rs`, `crema-library/src/relocate.rs`, `crema-library/src/keybook.rs` |
| Sky for a mask | The worker analyzes a reduced image. Closing the mask tool or leaving the picture invalidates the reply | `shell.rs`, `disk.rs`, `crema-pipeline/src/area.rs` |
| Subject for a mask | The mask worker loads the model for one photo and runs it on up to eight threads. Inference needs about 2 GB | `shell.rs`, `disk.rs`, `crema-vision/src/subject.rs`, `crema-pipeline/src/area.rs` |
| Auto adjustment | Background analysis uses bounded image statistics and trial renders. Results apply only to the matching viewer session and request | `shell.rs`, `disk.rs`, `crema-pipeline/src/auto.rs` |
| Export | The app and CLI hold the destination directory open and check its identity before staging and publishing. The CLI rechecks the source files and sidecar pairing after encoding. A batch creates a new folder only after a successful render. Up to three encoders stage files. Before publication Crema verifies the length and BLAKE3 digest of each staged file. Destinations are tried in item order without replacing existing files | `crema-library/src/export.rs`, `crema-io/src/export_temp.rs` |

[`viewer/viewport.rs`](../crates/crema-app/src/viewer/viewport.rs) calculates the visible region and selects the pyramid level for a frame. [`viewer/rendering.rs`](../crates/crema-app/src/viewer/rendering.rs) tracks each request until its frame reaches the screen or it fails. A late failure cannot replace a newer notice. A current failure leaves the previous frame visible and gives the script the filename and reason. A new request clears that failure. A detail that returns after zooming out causes no redraw.

During a drag, a large photo can still have far more pixels than the preview needs at the smallest regular level. The render worker caches a [smaller copy](../crates/crema-pipeline/src/pyramid.rs) on first use. It uses that copy only when the cropped and rotated image covers the entire draft at its requested resolution. Full renders, exports, white balance samples and spot selection use the same sources as before the drag.

[Crop sessions](../crates/crema-app/src/app/cropping.rs) keep temporary geometry outside edit history. A drag uses the coordinate mapping captured at press time. Moving the crop rectangle updates its overlay. Straightening requests draft renders while moving and a full render on release. Finishing a changed crop records one undo step. Canceling discards the session.

Pictures over 64 MP are held at one third size and read at full size by region when you zoom, which keeps a panorama from holding gigabytes of floats.

## Why sidecars instead of a database

Sidecars move with the photos and other tools can read them. Crema [checks ownership](../crates/crema-io/src/xmp/ownership.rs) before it [reads the properties](../crates/crema-io/src/xmp/parse.rs). The [patcher](../crates/crema-io/src/xmp/patch.rs) splices changes into the original XML to preserve fields it does not understand.

The [writer](../crates/crema-io/src/xmp/write.rs) groups resolved destinations by folder and takes one folder lock at a time. It rechecks the destination, photo and source document before publishing or acknowledging an unchanged sidecar. Each [temporary file](../crates/crema-io/src/xmp/atomic.rs) stays locked through verification and rename. If the batch stops early, cleanup removes only temporary files it still owns.

On Linux, batches of at least 16 jobs in one folder can sync up to four temporary files at a time. If the worker threads cannot start, the writer syncs each file as it writes, as it does for smaller batches and on macOS. It publishes only files that synced successfully, in job order, and syncs the directory after the renames.

Other editors may ignore the lock, so simultaneous saves to the same sidecar are unsupported. [Sidecars](sidecars.md) has the ownership and migration rules.

## Why unsaved changes are kept twice

`Saves` in `app/saving.rs` holds every change until its sidecar has it. It tracks failed saves separately so a successful reply can update the pending count without scanning the batch. The recovery journal in the data folder can restore changes it recorded before a crash or a quit while a drive was away. A power loss can still lose records that have yet to reach storage. The reducer never waits for the journal. Each `update` hands over what became unsaved and what was saved as one `Effect::Journal`, and a thread writes it down. The thread answers with how many of these it has written, which is how **Quit Anyway** knows when the window may close. A second thread syncs the file, because a sync can take seconds on a busy disk and notes must not wait for it. While nothing is unsaved the journal is empty.

The photo or its sidecar may have changed while Crema was closed. `App` keeps recovered changes separate in `app/recovering.rs` until `check_kept` verifies them. It lists each folder once and matches the requested paths against both files of each pair. It returns one answer per change in the original order, even for repeated paths.

```mermaid
flowchart LR
    found[Found in the journal] --> look{Photo on disk}
    look -->|same file, sidecar has the change| done[Forgotten]
    look -->|only values Crema knew| save[Saved like any change]
    look -->|changed since| ask[Offered]
    look -->|away, or edits locked| wait[Waits, looked at again]
    wait --> look
```

Every change is for the file that the window showed when it was made, identified by its device, inode, size, modification time and status change time (`FileStamp`). A rename can change the status time. For files up to 128 KiB, the scan records a content key that covers every byte. Recovery can use that key to confirm a rename when only the status time changed. For larger files, a changed status time requires confirmation before replay. The same identity check protects a pending change when the user rates a different photo at the same path. Older journal records with only a size and modification time need confirmation before recovery. A name is not enough: a memory card used again puts another photo under it. `Library::file` says which file is shown, and each layer below holds on to that. If a read finds another file at a path, `Identities::know` gives that path a new `AssetId`. So whatever still holds the old id, such as Undo, an open keyword sheet, a move to the Trash that waits, or a suggestion for a burst, is about a photo that is no longer there. `hand_over` puts the new photo where the old one was selected or open, and closes a dialog that asked about it. `disk::trash` compares the file once more, and leaves the photo if a RAW or JPEG that the window does not show joined it, as the sidecar may belong to that. `disk::check_pick` compares it before a suggested frame is picked and the others are rejected. `xmp::write_batch` compares it under the folder lock and refuses with `XmpError::Replaced` if another file is there. A change that waits is found, dropped or taken along on a move by its file, too.

So a change of this session can end up with the recovered ones, in one of two ways:

- By the time of the write, another file has the photo's name. This includes the same photo rewritten by another program, which Crema cannot tell from another photo. Returning to the window looks for such files, and so does Refresh. Photos written just before a scan are read again two seconds later, until they stay as they are, because they may still be in the middle of a copy.
- Its edits meet a sidecar that holds those of a newer Crema. The edits are set apart and the rest is saved.

A recovered change goes to its photo only once the window shows that file, so the changes of two photos never meet under one id. One that waits for a JPEG which is now half of a pair is always asked about, because only the main file of a photo is compared. The same goes for a JPEG that a RAW joins while a change to it waits.

Such a change moves from `Saves` to `Recovering` in the same step, whether the journal has it or not, so a rating decided a moment later still counts as the newer one. A quit waits for many things, and any message can bring the last of them, so `App::update` looks at it after every one. While the journal cannot be written, a quit asks first, because these changes are in memory only. A photo on its way to the Trash stays if a change to it turns out to be unsaved that way. One that goes takes what waits for it along, and leaves what waits for another photo of its name. Every unsaved change is one `Kept` record with a number and a history, which `App` owns; the journal has a copy under the same number.

For that check, each record holds the change, the values its properties had before, and the values Crema gave them on the way. A value from the way counts as Crema's own only while the sidecar is at most ten seconds newer than the record, as a write may still have been under way. It also holds the photo's `FileStamp`. Two uncompressed RAWs of one size, written in the same moment under the same name, are not told apart. Keywords are added and removed one by one, so they merge with whatever is there. A rating or flag decided anew for a photo drops the one that waits for it, also when the new one is the same. New edits make the ones that wait an offer. A sidecar that already holds the value settles the change only if the photo is still the same file, since another photo can be rated the same. Looks run a few folders at a time, and a folder that does not answer within five seconds gives up its place, so a dead share holds up nothing else.

A change can be older than the moment it is written: an earlier write failed, it came from the journal, or its photo moved. The sidecar may have been changed in between. `Unsaved::waited` holds that part, and also goes along when a newer change to the photo is written. So `Job::expects` has the writer look at the sidecar first, by the same rule as the next start and under the folder lock, where nobody can change it in between. If it holds something the change never saw, `XmpError::Outdated` refuses the write. The part that waited is set apart, and what was decided just now is written. When a write lands and a newer change is on its way, `Kept::saw` notes what the sidecar holds since then, so an own value never counts as somebody else's.

A note that fails is made up for: the journal keeps in memory what is live and writes all of it anew at the next try, every 30 seconds or with the next change. Until then the file must not say anything untrue, or the next start would put a value back over a newer one that was saved while the disk was full. So the journal overwrites records in place, which takes no room. A settled change is struck out. A changed one is replaced if the new record fits, and otherwise marked, so that the next start only offers it. A change that a new session took over keeps its old record until the new one is written. A copy-on-write file system may need some room even for that.

The file grows with every change and is written anew when it has doubled, and at least 4 MB. It is cut to nothing once nothing is unsaved. A file of more than 512 MB would not be read, so none is written: past that, Crema says that a crash could lose changes.

A journal that cannot be read in full, or holds something this version does not know, stays under another name, and the person is told where. What can be read of it counts. A lost record may have settled any change before it, so those are only offered. The exception is a last record that was cut short, as a crash leaves it: nothing had been called recorded that depends on it.

Crema reads a healthy journal in one buffered pass. After the first damaged record, it searches the remaining bytes for later edits. Overlapping record lengths can make the same bytes appear in many candidate records. If checking them would process more than eight times the size of the damaged tail, recovery stops there and treats the gap as a possible settlement. The backup still holds the entire journal.

## Why albums live in settings

Albums describe a collection across photos, so they live in `config.toml` rather than in each photo's sidecar. `crema-library/src/organization.rs` defines `ActiveSource`, stable `AlbumId`s, and the two `AlbumKind` variants. Manual membership is a set of canonical file paths. Smart albums store `SmartRules`, which reuse the core query predicates with all rules required to match.

`ActiveSource` selects all configured roots, one folder, or an album. Manual albums derive scan roots from their members' parent folders, so removing a configured root does not strand those albums. Smart albums scan the configured roots and apply their saved rules before the temporary grid filters. Missing members remain in the saved set and produce warnings rather than silent removal.

`app/organization.rs` owns source changes, album dialogs, membership changes, and drag state. Removal recovery records the affected album and exact removed paths, then merges those paths into its current membership. That record is session-only and separate from photo edit history.

`LatestWriter` keeps one waiting snapshot alongside the current save. A new snapshot replaces the waiting one immediately, so a slow disk cannot make the app hold a copy of every previous album or name list. It retains an unsaved snapshot for retry on flush and releases it once the save succeeds. `Config::save` uses an atomic file write, and the shell waits for the flush before normal exit. Failures return to the reducer as messages for a visible retry.

Crema creates `config.toml` and `people.toml` with owner-only access and preserves existing file permissions. Each file has a 128 MiB limit on both reads and writes. Unreadable settings get a separate backup on each recovery. An unreadable list of names stays in place.

Unknown settings and album fields survive a save. An unsupported or invalid organization section is retained as raw TOML and protected from album changes. This protection is separate from the XMP edit-version lock. The last active source also lives in the organization section, and an explicit launch folder overrides it.

The [native folder picker](../crates/crema-app/src/shell/picker.rs) runs as a shell effect. Linux uses the XDG desktop portal through `ashpd` and falls back to Zenity when the portal is unavailable. The picker decodes local file URIs as path bytes so non-UTF-8 names survive. macOS uses `rfd`. Crema supplies its own theme and does not start an Iced desktop theme watcher.

Presets are in `config.toml` too, in `crema-library/src/presets.rs`. Each entry keeps the text it was read from next to what this version makes of it, and a save writes the text back. A preset with a section, module, or setting that this version does not know is therefore never applied in part and never lost.

## Why albums find their photos again

Manual membership is a path, and a path stops meaning a photo when a folder is renamed outside Crema. Crema could have stored a content identity in `config.toml`, but `AlbumKind::Manual` denies unknown fields, so an older Crema would refuse the file. The identities live in their own file, `album-keys.log` in the data folder, and the albums stay paths.

Each record belongs to one photo of one album, because two albums can mean two photos by one path: the one that was there, and the one that took its name. It holds the state the file was seen in (length, modified time, change time and inode), the existing `PhotoKey` (length plus the first and last 64 KB), a hash of every byte, and the drive the file was on. `PhotoKey` alone is not enough. A retouched copy of an uncompressed file can keep its length and both ends, and two such files would then pass for one photo, so a repair needs the key and the hash of every byte to agree. What a full disk refuses stays in memory and is written first at the next look. An exit is told when that is still not on disk, and asks, as it does for settings. The file is the only memory of what an album held, so it is treated like the recovery journal and not like a cache: `log.rs` holds the format all of them share, and a file with anything unread in it stays under another name while what could be read goes on in a new one.

`relocate.rs` has no threads and no UI. `look` takes the albums, the configured roots and a cancel flag, and returns a `Report` of repairs and of what it left alone and why. It records first and searches second, so a search that is cut short every time does not keep a new member from being recorded. A member is missing only when its folder can be read and the file is not in it, or when its folder is gone while a readable configured root above it is there. An unreadable root, a missing root, and any drive other than the recorded one leave the member unjudged. `volume.rs` tells drives apart by the mount point together with the file system's UUID, the name of the share, or the time the drive's top folder was made. A drive with none of these is never taken for the recorded one. The search visits the configured folders and the folders of all members. It compares length first, reads the ends of same-length files, then every byte of those whose key matches. `readings.rs` remembers what was read in this session by the file's change time, which no tool can put back, and goes on in the middle of a file when a look was cut short. A record from an earlier session never proves a match: every candidate is read. A path found by the search is used only while the file there is in the state it was read in, because the other reads can take minutes. It stops early, and repairs nothing, at 50,000 folders, 500,000 files, 30,000 files read, or two minutes. Exactly one proven file that is not in the same album already repairs a path. A member whose content changed starts the same search for what it held: it counts as edited only when that is nowhere else. Otherwise the record is marked `Follow::Unsure`. The record still describes the photo the album meant, never the file that took its name, so a later decision about that member cannot mix the two. `Report::replaced` names such a member in every look until `Mark::Told` says that the person knows, because a look can be stopped after it wrote the record and before it was heard. Where a drive does not tell capitals apart, a photo is still there under the old spelling, so `Spellings` compares the path with what the folder lists and follows the new one.

A member is untouched when its whole state is as recorded. If only the size and modified time are, its two ends are read again. Two frames of a burst can share both and swap names, and the change time and inode show that. They also differ after a restore or a copy, and on file systems that make inodes up, so alone they only cause a read and never a verdict.

The reducer stays pure. `look_for_moves` returns `Effect::Relocate`, the relocator thread runs it, and `Message::Relocated` carries the report back. `apply_report` rewrites the albums, saves, and tells the person. The report comes with each photo as it was read at its new place, so no folder is scanned again.

A photo keeps its `AssetId` when it moves. The id comes from the path when a photo is first seen, and `identities.rs` remembers the ones that are elsewhere now. The selection, the open viewer, bursts, menus and unsaved changes all hold ids, so none of them has to be told of a move. A photo that takes the name of one that left, or that another file replaced, gets an id of its own. Changes that wait for the photo wait at the new path, in memory and in the journal. `Repair::was` says which file it was, so those of another photo of the old name stay there. The question about such a change moves along too. If the sidecar at the new place holds something the change never saw, such as a rating given there since, nothing says which is newer, and Crema asks. That works because `xmp::write` refuses a photo that is not there: a rating given between the move and the look stays unsaved, and no sidecar is left where the photo was. A pair keeps its id when its RAW is proven at the new place and each other file is proven there too, or is in no album and has a file of its format beside the RAW. When several photos became one file, the one that is open keeps its id, then the one that is selected, then the first by path, and the changes of all go to it.

`show_moved` carries a repair to everything in memory that holds a path: the recovery list, the person that is looked at, the sheet of a new album, and a drag. What is already in an album is the job of the key file. `Mark::Choose` carries the size and time the grid showed for each photo. If the file at that path is another one by now, or gone, `KeyBook::choose` takes over the record that any album has of the photo that was shown, and the look that follows finds it.

A report is about the albums as they were when it was asked for. Every order has a number, the reducer uses only the answer to the newest, and it asks for nothing while photos go to the Trash. `Mark::Decline` keeps a photo from being followed, before the first file goes to the Trash or when a repair is undone. `Mark::Choose` says that a person put the photo they saw there in an album, so that a record of an earlier photo of that name does not count. The thread never drops a mark, also while the key file cannot be opened, and an exit waits for all of them. The sidebar undo button is shared with member removal. Both records carry a serial number, and the newest one is undone.

A RAW and its JPEG are two files with two paths, and each is proven by its own content, so no code treats them as a pair. A pair that moved together is repaired together, and a pair where only one half is found repairs that half and names the other. A guess by file name is offered only as text in the member's warning.

## Why recognition keeps names apart from what it saw

Recognition and face crops read the primary file directly. For a RAW with a small embedded preview, both develop the RAW. This keeps every crop tied to the file that supplied the recognition key and avoids listing the folder for each face.

The People page shares two workers across all face requests. A separate worker handles model downloads in order. Both queues start on first use. When a new scan supplies fresh photo paths, the page keeps completed crops, retries missing ones and ignores replies from the previous paths. Regrouping names during that scan leaves the current requests alone.

What a model saw in a photo can be computed again. A name cannot. So `sightings.rs` keeps the first in append-only logs that may be deleted at any time, and `people.rs` keeps the second in a small TOML file that is written atomically and refused, not overwritten, when a newer Crema wrote it.

A name points at places in photos, not at a model's numbers. Switching models, or deleting the sightings, therefore loses no names: `Cast::of` matches the confirmed places with whatever the current model finds there. Photos are known by their content, so a rename or a move keeps their names too.

`Cast` is worked out from scratch each time, on the recognizer's thread. The reducer holds the latest one and never compares faces itself. While a name is being typed it holds back a new one, so that no card moves under the cursor.

## Why burst measurements and rankings are separate

Whether two frames belong to one burst, and which is sharpest, depends on the other frames. So `crema-library` keeps only what is true of one photo alone: when it was taken and by which camera, a small sketch of how it looks, and a 24 by 24 grid of how sharp each cell is. They are keyed by the photo's content like sightings are, and kept in their own append-only log under `cache/cull`, apart from the recognizer's logs because two writers must not share a file. A rename or a move keeps them, a changed file is measured again, and deleting them loses nothing.

`crema_core::cull` sorts the measured photos by capture time, groups them into bursts and ranks each burst without I/O. The culler thread in `crema-app` measures in chunks. At intervals and once at the end, it reports bursts from the photos validated in the current pass. It reads only newly completed sightings on each update unless the log was replaced or shortened. A pass belongs to the page that asked for it: leaving the page stops it, and `turn` numbers hide what an older pass still says. Faces come from the People & Pets sightings, read without opening them for writing, so culling never starts a recognition run and works with the models off.

The Bursts page is a route of its own over the same selection, flags, and Undo steps as the grid. Rating and flagging go through the same function the grid uses, which also says what each photo was before. The grid records each selection as one step alongside the latest paste. A suggested pick and the corresponding rejects also form one step. The grid can undo either kind of step, but the Bursts page only undoes steps made there. Undo checks each value against the one the step set, then updates the filtered grid once for the whole batch. Taking a suggestion asks the disk first, so the question has its place in that history from the key press on. Each request has a unique ticket. Undo retires the ticket, so accepting the same frame again always waits for a fresh disk check.

## Why album dragging tracks event positions

Iced 0.14 can deliver several pointer events with the final cursor position attached to every event. Hit-testing that final position can send a photo's initial press to the destination album instead.

The `AlbumPointer` wrapper in `widget.rs` keeps chronological mouse positions in widget tree state and supplies the event-time cursor before dispatching to children. In `App::view`, it wraps `PhotoPress`, which wraps `TextFocus`. This ordering keeps both photo selection and right-click targeting consistent within a batch. `PhotoPress` checks consecutive clicks against the photo ID so scrolling cannot turn two different selections into a double click.

The wrapper preserves unavailable and levitating cursor masks and scroll viewport clipping. Touch events clear mouse history and use their own positions. Window focus and pointer entry or exit reset history. Drawing and mouse interaction still use the current cursor. The wrapper reports movement to the app only while the left button is held. Reducer tests alone cannot verify this boundary, so widget event tests and native group-drag checks cover it separately.

## How the app gets its icon

The macOS bundle owns the Finder and Dock icon. `assets/crema.png` is the 1024-pixel master, `assets/crema.icns` contains the macOS sizes, and `assets/crema.prompt.txt` records the generation prompt.

On Linux the window itself carries `assets/crema-256.png`, which X11 desktops show. Wayland ignores window icons and looks up `photo.crema.app.desktop` by the window's application id instead, so the two names must match.

`scripts/bundle-macos.sh` packages an existing executable without building it. The script validates a Mach-O executable, writes `Info.plist`, and copies the icon into `Contents/Resources`. It stages the bundle beside the destination and reserves the destination with `mkdir` before moving the contents. Existing destinations, including broken symlinks, are refused. Bundles are unsigned local builds; the script does not install or notarize them.
