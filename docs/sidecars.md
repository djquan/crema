# Sidecars

Crema stores a picture's ratings, flags, keywords, and edits in an XMP file beside it. Folder roots, album definitions, and manual album memberships live separately in `config.toml`. See [Organize your photos](organization.md) for backup locations and membership limits.

## File names

| Asset | Sidecar |
| --- | --- |
| A single RAW without a file-specific sidecar | `STEM.xmp` |
| A RAW and JPEG pair without file-specific sidecars | `STEM.xmp` |
| An existing file-specific sidecar | `NAME.EXT.xmp`, even when siblings disappear |
| Any other file | `NAME.EXT.xmp` |

A non-RAW file reads an older `STEM.xmp` when no other asset could own it, and writes `NAME.EXT.xmp` from then on. The old file is never deleted. Names compare case-insensitively after NFC normalization. A sidecar found under another spelling is read and written there.

A JPEG with its own `NAME.EXT.xmp` stays a separate asset when a matching RAW appears.
Its edit parameters belong to the JPEG and never transfer to the RAW.

If several images could own an old `STEM.xmp`, Crema reports ambiguous ownership and
refuses to create replacement metadata for an image without a file-specific sidecar.
The old sidecar stays untouched. To assign it, rename it to its owner's `NAME.EXT.xmp`.
An existing file-specific sidecar takes precedence over the ambiguous stem sidecar.
A symbolic link can point to a private copy elsewhere. Crema refuses a link to another
photo's full-name or stem sidecar, or a document that names a different owner.
If a link changes destination during a save, Crema refuses the pending write.
Check the link before retrying. A chain that cannot be resolved stays intact.

## Properties

| Property | Meaning |
| --- | --- |
| `xmp:Rating` | Stars, 0 to 5 |
| `crema:Flag` | Pick or reject state |
| `crema:Edits` | `EditParams` as TOML |
| `crema:Version` | The edit format version, currently 3 |
| `crema:SourceFile` | The primary file's normalized name, prefixed with `name:`. Non-UTF-8 names and names with control characters use `bytes:` followed by hex bytes |
| `dc:subject` | Keyword leaf names |
| `lr:hierarchicalSubject` | Full keyword paths, with levels joined by `\|` |

The `crema` namespace is `https://crema.photo/ns/1.0/`.

## Masks

The `masks` module of `crema:Edits` lists each mask with its shape and the adjustments that differ from neutral. Positions are fractions of the upright picture's width and height, before crop, turn, and straighten, from its top-left corner. Lengths, such as a brush's radius, are fractions of its long side. The upright picture is the one the lens correction has already straightened, so switching the correction changes what lies under a mask: the picture keeps its size, and content moves along the radius from the center, by up to 0.7% of the width at the middle of the sides and 1% of the height at the middle of the top and bottom of the Sony A7 III fixture. Paste leaves each picture's switch alone for that reason; Paste Special can carry it.

```toml
[masks]
enabled = true

[[masks.params.list]]

[masks.params.list.shape.linear]
full = [0.5, 0.1]
none = [0.5, 0.45]

[masks.params.list.tone]
exposure_ev = -0.7
```

The mask of a sky or a subject holds a map of it, so showing it needs nothing that found it. `of` is `"sky"` or `"subject"`:

```toml
[masks.params.list.shape.area]
of = "sky"
width = 1024
height = 768
data = "/4CAMAAB..."
```

The map covers the whole upright picture and says for each place, 0 to 255, how much it belongs. Its rows run from the top. A 0 or a 255 is followed by how many more of the same come, seven bits to a byte with the lowest first and the top bit set on all but the last; any other value stands for itself. `data` is that in Base64 without padding, usually 10 to 50 KB. A map that is longer than 2048 on a side, or whose data does not fill it exactly, does nothing.

A Crema from before masks shows the picture without them and keeps them when it saves. A kind of mask this Crema does not know locks the picture's edits instead of dropping the mask.

## Noise reduction

The `noise` module holds two shares from 0 to 1 of the noise found in the picture, `grain` and `color`. They default to 0.5 and 1, and the module is off until it is switched on. What counts as noise is measured when the picture is rendered and is not stored. A Crema from before noise reduction shows the picture with its noise and keeps the module when it saves.

## Spots

The `spots` module lists what spot removal covers, in order, because each spot sees what those before it left. `at` is the middle of the covered disc and `from` the middle of the disc its texture comes from, both as fractions of the upright picture, as for masks. `radius` is a fraction of the long side, from 0.0005 to 0.1.

A spot without `from` leaves the choice to Crema, which makes it from the pixels when it shows or exports the picture, and writes it down with the next edit. Paste Special pastes spots this way.

```toml
[spots]
enabled = true

[[spots.params.list]]
at = [0.42, 0.31]
from = [0.45, 0.29]
radius = 0.008
```

A spot outside these limits is kept and does nothing, and so is any past the first 200. A Crema from before spot removal shows the picture with its spots and keeps the module when it saves.

## Write behavior

Crema reads and patches the photo’s own properties. It leaves ratings and keywords inside attached reference packets alone. An export takes titles, descriptions, creators, and rights only from the photo’s top-level descriptions.

When another editor splits keywords between several lists of the same kind, Crema writes the combined keywords once. Unrecognized entries stay in their original lists. New lists use the namespace bindings of their own description. Crema refuses a single keyword property with two list containers because they may use different namespaces.

Crema refuses documents containing several roots or descriptions of different photos. When a sidecar contains more than one `crema:Edits` property, Crema leaves them all untouched. You can still rate or flag the photo.

Other editors can attach extra fields to a rating or flag, or put a language or catalog reference on an individual keyword. Crema refuses to replace a property if doing so would erase those fields. You can still change unrelated properties. Crema also preserves unfamiliar keyword lists and refuses changes to them.

The writer reads the current document under a folder lock and patches the properties that changed. It preserves unknown properties and refuses XMP documents over 64 MiB. Crema instances share the lock. Other editors may ignore it, so finish saving in one application before using another.

- A pending rating or flag takes precedence for that field. A keyword change adds and removes individual paths in the current document.
- When the window regains focus, Crema checks the sidecars of known photos. Unrelated fields can refresh while a write is pending. A keyword list being edited stays visible until the merged keywords come back from the writer.
- A late scan or write reply cannot clear a newer edit lock or override a pending rating. A new file at the same path does not inherit an unsaved change intended for the old one.
- `crema:Edits` written by a newer Crema is locked. Crema shows why and refuses to overwrite it.
- A read-only sidecar is refused, not replaced.
- Crema writes a temporary file and renames it over the sidecar. A lock or sync failure is a save failure. Check the status bar before disconnecting a drive.
- A corrupt `crema:Edits` value is kept, not discarded.
- A changed sidecar records its primary file in `crema:SourceFile`. Another source cannot inherit its stem sidecar after a sibling disappears. A full filename sidecar explicitly assigns ownership.
- A stem sidecar containing Crema edits, flags, or a version without a source owner is refused. External Lightroom metadata without Crema properties keeps the normal RAW sidecar convention.
- Legacy rating-only or keyword-only sidecars without Crema markers are indistinguishable from external Lightroom metadata. Their original owner cannot be recovered automatically.

### Sidecar size and complexity

Small XML tags can use more memory than their file size suggests. In addition to the 64 MiB file limit, Crema checks the following before applying changes. When a limit is exceeded, the original document stays on disk.

| Per document unless specified | Maximum |
| --- | ---: |
| Nested elements | 256 |
| Bytes in an element or attribute name | 256 |
| Attributes on one element | 4,096 |
| Namespace declarations in scope at once | 512 |
| Rating, flag, keyword, owner, version, and edit properties combined | 4,096 |
| RDF list items | 524,288 |
| Items in keyword lists | 131,072 |
| Keyword levels across flat and hierarchical lists | 262,144 |

## Assign edits from an older Crema

Version 1 stem sidecars do not identify whether their edits and culling metadata belong to a RAW or a JPEG.
Crema refuses to guess. To retain those edits, close Crema and assign the sidecar explicitly.

1. Back up the sidecar.
2. Identify the original image the edits were made for.
3. Rename `STEM.xmp` to that image's complete filename plus `.xmp`. For example, assign edits made for `A.ORF` to `A.ORF.xmp`.
4. Reopen the folder. The next changed write records the owner. Writing edits sets version 3. A metadata-only write keeps the existing version or raises it to 2 if needed.

A stem sidecar whose source name does not match the image is refused. A full filename sidecar is an explicit ownership assignment.

If you rename `A.ORF` and `A.xmp` to `B.ORF` and `B.xmp`, the recorded source still names `A.ORF`.
To confirm the renamed image owns those edits, rename `B.xmp` to `B.ORF.xmp` and reopen the folder.
The next changed write records `B.ORF` as the source.

Do not assign a JPEG's edits to a RAW sidecar. Their parameters describe different decoded pixels.
Crema builds from before the lens correction treat version 3 edits as read-only.

## Lens correction and the version

The `lens` module of `crema:Edits` holds one switch, `enabled`, for the whole lens correction (distortion, dark corners, and color fringing, from the data the camera wrote into the RAW). New photos start with correction enabled. An edit that turns it off stores `[lens]` with `enabled = false`.

Edits saved before the correction existed were made without it, and Crema keeps those pictures looking as they did. So a sidecar with `crema:Edits` and no `lens` entry reads with the correction off when its `crema:Version` is 2 or lower or missing, and on when it is 3. An empty `crema:Edits`, one with every section off, and a sidecar with no edits at all are an unedited picture, which has the correction on.

`crema:Version` rises to 3 only when Crema writes `crema:Edits`, and the lens switch is written out with it. A flag, rating, keyword, or source write leaves the version where it was, with 2 as the least, so that a flag set on an old edit cannot make its lens read as on. The next write of that picture's edits stores the lens as the picture had it, so rewriting an old edit keeps the lens off until the user turns it on.

## Recover changes after a crash

Crema queues a sidecar write when you finish an edit. It also records pending changes in `recovery.log` in the [data directory](../README.md#what-to-back-up). This local journal can restore changes after a crash, even if the photo drive was disconnected.

At startup, Crema checks each journal entry against the photo and its sidecar.

| The photo now | What Crema does |
|---|---|
| The sidecar already contains the change | Clears the journal entry without rewriting the sidecar |
| Same file with no conflicting changes | Retries the save and reports recovery after the write succeeds |
| Changed since, in Crema or elsewhere, or replaced by another file | Leaves it alone and asks. **Use** puts the recovered change in place, **Discard** drops it |
| Missing photo, offline drive, or unreadable sidecar | Waits, and looks again when you open a folder or return to the window |

Crema says that a change is recovered only once the sidecar has it. Click the message on the status bar to see what waits or needs a choice.

The same question can come up while Crema is open. A change is for the photo you saw when you made it. If another file has its name before the change is saved, Crema does not give it the change. It asks. That can happen with a memory card used again, a drive that was away, a photo that another program wrote anew, or one that you rated while it was still being copied. The photo there now is a new one to Crema, so Undo does not reach back past that point, and a move to the Trash leaves it where it is.

A rating or flag you set after the crash is the last word on that photo, and the older one is dropped. One that waits for another photo of the same name stays. Edits you made after the crash also stay, but the older edits are offered, because you may not have seen them. Keywords merge, as they do in any save: Crema adds the ones you had added and removes the ones you had removed, also when another app added one again in the meantime.

If a RAW now has the name of a JPEG you had changed, a rating, flag, or keywords are offered. If the change has edits too, all of it waits, because edits of the one do not fit the other.

**Quit Anyway** works the same way: what could not be saved is kept for the next start, and Crema closes when that is written down. If it cannot be, because the disk with the data folder is full, for example, the dialog comes back and says that quitting loses the changes.

While the record cannot be written, Crema says so, keeps trying, and catches up by itself when it can. Until then, the message about unsaved changes says that a crash would lose them.

A slider, crop, or brush stroke still in progress is not kept.

If part of the file cannot be read, Crema recovers what it can, keeps the file as `recovery-unread-1.log`, and tells you where it is. The same happens when an older Crema finds changes a newer one left.
