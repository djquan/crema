# Production readiness review

Use a backed-up local library first. Keep your photos, XMP sidecars, and [local settings and data](../README.md#what-to-back-up) together in your backup plan. Test a restore before relying on the recovery journal.

The original review on November 11, 2026 found paths that could overwrite originals or lose metadata. The table records the fixes and later regression coverage. The [verification section](#verification-and-audit) separates that historical run from current checks.

## Critical failures addressed

| Failure | Resulting behavior | Owning code |
| --- | --- | --- |
| CLI render could replace the input or another original | Occupied output paths are refused. Publication never renames over a reservation | [Export I/O](../crates/crema-io/src/export.rs) |
| A command-line render could use superseded inputs or land in a replacement folder | Before publishing, the CLI rechecks file stamps, photo grouping if the directory changed, and the selected output directory | [Render inputs](../crates/crema-cli/src/render/source.rs), [export target](../crates/crema-io/src/export.rs) |
| A temporary export could change between encoding and publication | Crema checks the file length and digest before trying output names. It refuses changed data | [Staged exports](../crates/crema-io/src/export_temp.rs) |
| Predictable temporary symlinks could redirect writes into a photo | Sidecar and export temporaries use exclusive creation and retry collisions | [XMP writer](../crates/crema-io/src/xmp/mod.rs), [batch export](../crates/crema-library/src/export.rs) |
| A cache symlink could redirect thumbnail replacement into an original RAW | Generic atomic replacement replaces the supplied directory entry. Intentional sidecar links are resolved only by the sidecar writer | [Atomic writer](../crates/crema-io/src/xmp/mod.rs), [real-file regression](../crates/crema-library/tests/thumbs.rs) |
| Failed Trash operations discarded unsaved edits | The app saves selected changes first, waits for acknowledgements, then moves the files. Failed saves retain changes and cancel the move | [Trash state](../crates/crema-app/src/app/trashing.rs) |
| A Trash worker panic could strand the move dialog | A typed failed result clears the operation, preserves quit protection, and rescans for partial moves | [Shell](../crates/crema-app/src/shell.rs) |
| Delayed sidecar reads could restore stale edits after a newer save | Per-asset revisions reject stale reads and stale read failures, without assuming timestamps increase | [Refresh handling](../crates/crema-app/src/app/scanning.rs), [library state](../crates/crema-app/src/library.rs) |
| A focus check could supersede the follow-up read of a file still copying | The delayed check reads current file stamps when its timer fires | [Replacement tests](../crates/crema-app/src/app/tests/replacing.rs) |
| A late write reply could undo a refreshed flag during a pending rating change | The writer's final result supplies the merged fields. Earlier replies cannot overwrite the pending change | [Saving tests](../crates/crema-app/src/app/tests/saving.rs) |
| Newer write results could arrive before older results | A folder stays owned through acknowledgement delivery | [Sidecar writer](../crates/crema-app/src/writer.rs) |
| A stale app instance could erase albums through an unrelated settings save | One configuration lease is acquired before loading and retained by the writer until it finishes | [Configuration](../crates/crema-library/src/config.rs), [settings writer](../crates/crema-app/src/latest_writer.rs) |
| A configuration symlink could make corrupt-config recovery displace an original photo | A linked target must parse as a Crema configuration before loading or recovery can touch it | [Configuration lease](../crates/crema-library/src/config.rs), [real-file regression](../crates/crema-library/tests/config_lease.rs) |
| Adding or removing sibling images could hide edits or apply them to another image | Existing file-specific sidecars remain authoritative. Edited JPEGs stay independent. Unassigned Crema stem metadata is refused | [Asset grouping](../crates/crema-core/src/asset.rs), [sidecar ownership](sidecars.md) |
| Duplicate or structured version properties could bypass newer-edit protection | Every version property participates in the lock, and metadata-only changes preserve unknown version bytes | [XMP parser and patcher](../crates/crema-io/src/xmp/mod.rs) |
| Truncated JPEGs could become plausible cached thumbnails | Encoded previews refuse incomplete JPEGs, use decoder allocation limits, and share containment and memory admission with other decodes | [Encoded images](../crates/crema-io/src/decode/encoded.rs), [thumbnails](../crates/crema-library/src/thumbs.rs) |
| Sidecar writes hid directory-sync failures or raced on filesystems without locks | Sync failures are returned to the retry path. Unsupported locking refuses the write | [XMP writer](../crates/crema-io/src/xmp/mod.rs) |

## Persistent-format decisions

The reducer queues changes without blocking the window. The writer acknowledges a save only after completing the ordered disk operation. The recovery journal tracks changes that still need that acknowledgement.

Source ownership starts at format version 2. Edit writes use version 3. Every changed Crema write records the
normalized primary filename. A stem sidecar can no longer migrate silently from
a JPEG to a RAW, or from a removed RAW to its sibling. Earlier builds see the
new version as read-only for edits.

A complete filename sidecar is an explicit assignment by the operator. It takes
precedence over the historical source marker, which allows recovery after an
external rename without editing XML. A changed write then binds the new name.
The exact migration and rename steps are in [Sidecars](sidecars.md).

```mermaid
flowchart TD
    read[Read metadata] --> canonical{NAME.EXT.xmp exists?}
    canonical -->|Yes| explicit[Use explicitly assigned owner]
    canonical -->|No| stem{Shared stem metadata}
    stem --> owned{Crema properties present?}
    owned -->|Yes| match{Source matches primary?}
    match -->|Yes| use[Use metadata]
    match -->|No or absent| refuse[Refuse and preserve bytes]
    owned -->|No| convention[Use existing RAW and Lightroom convention]
    explicit --> write[Next changed write binds source at version 2 or later]
    use --> write
```

The settings writer holds the configuration lease until the last save finishes. A second instance cannot load a stale copy and later erase an album through an unrelated settings change.

Crema publishes complete exports using hard links when available. On filesystems
without hard links, including exFAT, it streams the output to a new file opened
with exclusive creation. Crema checks the copy against the encoded bytes and
verifies that the destination still names the file it wrote. A failed copy or
crash can leave a partial file. Crema never replaces an existing photo.
Refusing an occupied CLI path preserves the exact
requested filename instead of silently choosing a suffix.

## Limits before broad adoption

- The [recovery journal](sidecars.md#recover-changes-after-a-crash) can only restore changes recorded on disk. An unfinished edit, an unsynced record during power loss, or a failed journal write can leave changes unrecoverable. Crema reports journal failures and retries them.
- Albums live in the local configuration file, separately from sidecars. Back up
  that configuration, and `album-keys.log` in the data folder, with the library. Membership
  uses absolute paths. Crema repairs them after a move or rename outside Crema
  only when the content of exactly one file proves which photo it is, and it
  checks at start, Refresh, window focus, opening a source, and joining an album.
  It cannot follow a photo that was never recorded, one kept online only, one over
  2 GiB, one whose copies are ambiguous, or one on a drive that nothing tells from
  another, such as a FAT card on macOS. It does not look for a photo on a drive that
  is mounted under a new name, or bring a sidecar that was left behind. A guess by
  file name is offered as text only. An undone repair is not made again, also after a
  restart, until the photo is back where the album has it.
- JPEG, PNG, and TIFF decoding applies matrix-and-curve ICC profiles. When a profile is absent,
  Crema recognizes Adobe RGB from the EXIF color space value 2 or the combination of
  Uncalibrated and the R03 interoperability index. Unsupported ICC profiles and
  ambiguous EXIF tags still fall back to sRGB without a warning.
- Two sidecars whose names differ only by case or Unicode normalization are
  refused until one is left.
- Rating-only legacy sidecars without Crema markers are indistinguishable from
  external Lightroom metadata. Source ownership cannot be inferred retroactively.
  Inspect those associations before combining same-stem images.
- Directory locks coordinate Crema writers. Other editors need not honor them.
  Simultaneous saves by another application to the same sidecar remain unsupported.
- The decode budget controls how much work starts at once. It does not cap total process memory. Retained previews, model inference, and multiple open views can raise memory use.
- Full-disk tests require specific Linux permissions. Scripted Linux window checks do not cover every desktop, compositor, or native file picker. Network filesystems and sudden power loss still need separate verification.

## Verification and audit

| Scope | Evidence and limits |
| --- | --- |
| Current CI | [Workflow](../.github/workflows/ci.yml) runs formatting, strict Clippy, dependency checks, the Rust 1.94 minimum version check, and public-fixture tests on Linux and macOS. The macOS job also builds a bundle and checks its executable version. |
| Camera coverage | [Public and private fixtures](testing.md#get-the-fixtures) exercise different cases. A passing public run can still skip tests that require a specific camera capture. Check the skip count in the log. |
| Desktop behavior | [Window scripts](testing.md#run-the-end-to-end-scripts) check actual rendering and writes. Run the [native drag test](testing.md#check-organization-and-native-dragging) separately after pointer changes. |
| Local readiness | [`scripts/readiness-check.sh`](../scripts/readiness-check.sh) runs the workspace suite, formatting, strict Clippy, license and advisory checks, a release build, and the sidecar, export, organization, window and Auto scripts. It uses public samples when the private grid folder is absent. It needs the test tools, `cargo-deny` and a display. It prints the log directory and reports skipped camera tests. |
| Packaging | Check the [macOS bundle](testing.md#check-the-macos-bundle) and [Linux archive](testing.md#check-the-linux-archive) separately. A local build does not establish signing, notarization, or compatibility with older glibc versions. |

The [audit plan](../.audit/production-readiness-plan.md) and [decision log](../.audit/production-readiness.tsv) describe the original review. That run passed 1,135 tests with four ignored. Its four window scripts used photo copies on macOS. Those counts describe the reviewed revision only. Use [Testing](testing.md) to reproduce the current checks and [`deny.toml`](../deny.toml) to review the current advisory exceptions.
