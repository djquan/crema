# Sidecars

Crema stores a picture's ratings, flags, keywords, and edits in an XMP file beside it. Folder roots, album definitions, and manual album memberships live separately in `config.toml`. See [Organize your photos](organization.md) for backup locations and membership limits.

## File names

| Asset | Sidecar |
| --- | --- |
| A single RAW | `STEM.xmp` |
| A RAW and JPEG pair | `STEM.xmp` |
| Any other file | `NAME.EXT.xmp` |

A non-RAW file reads an older `STEM.xmp` when no other asset could own it, and writes `NAME.EXT.xmp` from then on. The old file is never deleted. Names compare case-insensitively after NFC normalization.

## Properties

| Property | Meaning |
| --- | --- |
| `xmp:Rating` | Stars, 0 to 5 |
| `crema:Flag` | Pick or reject state |
| `crema:Edits` | `EditParams` as TOML |
| `crema:Version` | The edit format version |
| `dc:subject` | Keyword leaf names |
| `lr:hierarchicalSubject` | Full keyword paths, with levels joined by `\|` |

The `crema` namespace is `https://crema.photo/ns/1.0/`.

## Write behavior

- A write changes only the properties above. Every other byte of the document stays as it was.
- Ratings, flags, and keywords merge three ways: what Crema last read, what it wants, and what is on disk now.
- `crema:Edits` written by a newer Crema is locked. Crema shows why and refuses to overwrite it.
- A read-only sidecar is refused, not replaced.
- Writes go to a temp file and rename over the sidecar, under a per-folder lock.
- A corrupt `crema:Edits` value is kept, not discarded.
