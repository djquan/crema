# Production readiness review, November 11, 2026

The reviewed build is intended for a backed-up local library. The original build
had reproducible paths to overwritten originals and lost edit metadata. Those
paths have fixes and regression coverage. The final integrated gate passed.
Start with a local pilot whose originals, sidecars, and configuration are backed
up. This pass does not establish every supported camera or filesystem.

## Critical failures addressed

| Failure | Resulting behavior | Owning code |
| --- | --- | --- |
| CLI render could replace the input or another original | Occupied output paths are refused. Publication never renames over a reservation | [Export I/O](../crates/crema-io/src/export.rs) |
| Predictable temporary symlinks could redirect writes into a photo | Sidecar and export temporaries use exclusive creation and retry collisions | [XMP writer](../crates/crema-io/src/xmp/mod.rs), [batch export](../crates/crema-library/src/export.rs) |
| A cache symlink could redirect thumbnail replacement into an original RAW | Generic atomic replacement replaces the supplied directory entry. Intentional sidecar links are resolved only by the sidecar writer | [Atomic writer](../crates/crema-io/src/xmp/mod.rs), [real-file regression](../crates/crema-library/tests/thumbs.rs) |
| Failed Trash operations discarded unsaved edits | The app saves selected changes first, waits for acknowledgements, then moves the files. Failed saves retain changes and cancel the move | [Trash state](../crates/crema-app/src/app/trashing.rs) |
| A Trash worker panic could strand the move dialog | A typed failed result clears the operation, preserves quit protection, and rescans for partial moves | [Shell](../crates/crema-app/src/shell.rs) |
| Delayed sidecar reads could restore stale edits after a newer save | Per-asset revisions reject stale reads and stale read failures, without assuming timestamps increase | [App reducer](../crates/crema-app/src/app.rs), [library state](../crates/crema-app/src/library.rs) |
| Newer write results could arrive before older results | A folder stays owned through acknowledgement delivery | [Sidecar writer](../crates/crema-app/src/writer.rs) |
| A stale app instance could erase albums through an unrelated settings save | One configuration lease is acquired before loading and retained by the writer until it finishes | [Configuration](../crates/crema-library/src/config.rs), [settings writer](../crates/crema-app/src/latest_writer.rs) |
| A configuration symlink could make corrupt-config recovery displace an original photo | A linked target must parse as a Crema configuration before loading or recovery can touch it | [Configuration lease](../crates/crema-library/src/config.rs), [real-file regression](../crates/crema-library/tests/config_lease.rs) |
| Adding or removing sibling images could hide edits or apply them to another image | Existing file-specific sidecars remain authoritative. Edited JPEGs stay independent. Unassigned Crema stem metadata is refused | [Asset grouping](../crates/crema-core/src/asset.rs), [sidecar ownership](sidecars.md) |
| Duplicate or structured version properties could bypass newer-edit protection | Every version property participates in the lock, and metadata-only changes preserve unknown version bytes | [XMP parser and patcher](../crates/crema-io/src/xmp/mod.rs) |
| Truncated JPEGs could become plausible cached thumbnails | Encoded previews refuse incomplete JPEGs, use decoder allocation limits, and share containment and memory admission with other decodes | [Decoder](../crates/crema-io/src/decode.rs), [thumbnails](../crates/crema-library/src/thumbs.rs) |
| Sidecar writes hid directory-sync failures or raced on filesystems without locks | Sync failures are returned to the retry path. Unsupported locking refuses the write | [XMP writer](../crates/crema-io/src/xmp/mod.rs) |

## Persistent-format decisions

Keep sidecars and the pure reducer. They preserve access to edits without a
catalog and make real-file save, recovery, and navigation tests practical. Keep
the non-dropping writer. A save acknowledgement must mean the ordered disk
operation completed, rather than merely entering a queue.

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

Keep one writer for the current configuration store rather than inventing
conflict merges for album creation and deletion. The lease belongs to the writer
thread, so pending settings cannot outlive its protection. A database migration
is not needed to fix concurrent-instance loss.

Use hard-link publication for complete exports when available. On filesystems
without hard links, including exFAT, write through an exclusively created open
file handle. A crash can leave a partial new export there, but publication never
replaces an existing photo. Refusing an occupied CLI path preserves the exact
requested filename instead of silently choosing a suffix.

## Limits before broad adoption

- Unsaved changes are kept in a recovery journal on this computer, not beside the
  photos. A crash loses only what was not recorded yet: a slider, crop, or brush
  stroke still in progress. If the journal cannot be written, Crema says so, keeps
  trying, and until then has the newest changes only in memory. A change whose photo
  was replaced by another file, or whose edits a newer Crema locked out, is offered
  or waits instead of being saved.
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
- JPEG, PNG, and TIFF decoding applies matrix-and-curve ICC profiles. Files with
  other profiles, or marked Adobe RGB only in EXIF, are read as sRGB without a
  warning. Check such files before relying on their output.
- Two sidecars whose names differ only by case or Unicode normalization are
  refused until one is left.
- Rating-only legacy sidecars without Crema markers are indistinguishable from
  external Lightroom metadata. Source ownership cannot be inferred retroactively.
  Inspect those associations before combining same-stem images.
- Directory locks coordinate Crema writers. Other editors need not honor them.
  Simultaneous saves by another application to the same sidecar remain unsupported.
- The decode budget is admission control, not a hard process memory limit.
  Retained images, rendering, and export buffers need further large-library
  stress work.
- Power-loss recovery, actual full-disk interruption, network filesystems, and
  Linux runtime behavior were not established by this macOS pass.

These limits do not justify replacing the persistence design during this pass.
Color management needs a separate reference-pixel check before
wide-gamut JPEG or TIFF editing is trusted.

## Verification and audit

[scripts/readiness-check.sh](../scripts/readiness-check.sh) reruns formatting,
the full workspace suite, strict clippy, the dependency gate, a release build,
and real-window sidecar, export, album, and Auto checks. It preserves per-step
logs in a new artifact directory. It needs the tools listed in
[Testing](testing.md), `cargo-deny`, and access to macOS display and disk services.

The decision trail is [.audit/production-readiness.tsv](../.audit/production-readiness.tsv).
The plan is [.audit/production-readiness-plan.md](../.audit/production-readiness-plan.md).
Individual failures were reproduced on generated files or real fixture copies,
never original library files. Tests add no mocks. No project dependency was added.
The original library and installed application were left untouched.

The dependency review found a new maintenance advisory for `pin-utils` through
Iced's WebAssembly backend. It is absent from the native macOS graph. The exact
exception is documented in `deny.toml`; vulnerability checks remain enabled.
[RustSec classifies the advisory as unmaintained, with no patched version](https://rustsec.org/advisories/RUSTSEC-2026-0441.html).

The final run passed 1,135 tests with zero failures. Four existing tests remained
ignored, comprising two release timing runs and two whole-library comparison runs.
Formatting, strict clippy, licenses and advisories, the release build, and all
four real-window scripts passed. The public RAW CLI smoke check also passed.
The declared Rust 1.89 toolchain check was not rerun locally.

Final text logs are retained locally in `.audit/evidence/` and are not tracked.
Run `scripts/readiness-check.sh` to regenerate the verification logs. The local
`complete-run.log` names every gate, and `tests.log` records the test results.
GUI screenshots and Auto artifacts are in `/tmp/crema-readiness-complete/`.
The verified local bundle is `target/Crema-readiness.app`. Its executable matches
the release binary by SHA-256. It does not replace an installed application.

GPT-6 Sol independently reviewed the source changes and the audit trail. All
accepted critical findings have fixes and regressions. The reviewer found no
remaining critical defect in the final diff. The adoption limits above remain.
