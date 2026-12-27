# Working on Crema

Crema is a pure-Rust RAW browser and non-destructive editor. [README.md](README.md) says what it does. [docs/architecture.md](docs/architecture.md) says how it is built.

## Commands

Run these from the repository root.

| Task | Command |
| --- | --- |
| Run the CI suite with public and generated photos | `scripts/ci-smoke.sh --workspace` |
| Copy the exact camera fixtures, if available | `scripts/fetch-fixtures.sh` |
| Build | `cargo build --workspace` |
| Test everything | `cargo test --workspace` |
| Test one crate | `cargo test -p crema-io` |
| Lint as CI does | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| Format | `cargo fmt --all` |
| Check the release CLI alone | `scripts/ci-smoke.sh` |
| Run the app | `cargo run --release -p crema-app -- <folder>` |
| Run the CLI | `cargo run --release -p crema-cli -- scan <folder>` |
| Check organization in a real window, after building | `scripts/organization-check.sh target/debug/crema-app` |
| Package an existing macOS build | `scripts/bundle-macos.sh target/release/crema-app target/Crema.app` |
| Build the Linux archive, then check that it installs and goes away again | `scripts/release-linux.sh`, `scripts/release-check.sh target/dist/crema-VERSION-linux-x86_64.tar.gz` |

If you do not have the original captures, run `scripts/ci-smoke.sh --workspace`. It stages verified public samples and generated photos, then invokes `scripts/ci-test.sh`. Only tests that require missing private fixtures count as skips. Report them separately. See [Testing](docs/testing.md) for tools and fixture setup.

## Rules that protect photos

- **Never write to an original or its folder from a test.** Tests and scripts work on copies in a temp folder. Use real copies, because a symlink lets a write reach the original.
- **Sidecars are the only files Crema writes beside photos.** Patch them through `crema_io::xmp`. That code keeps every field it does not understand. Never rewrite a sidecar from scratch.
- **Refuse rather than guess.** A file that cannot be read says why, by name. Do not show a picture with a hole in it, and do not overwrite edits written by a newer Crema.
- **Every file is untrusted.** Check sizes against what the data really holds, not what a header claims. Run decoders inside `contain` in `crates/crema-io/src/decode.rs`, and hold a [`GATE` permit](crates/crema-io/src/decode/budget.rs) priced for the real peak.

## Rules for code

- **No C dependencies.** The whole tree stays pure Rust. `unsafe` is forbidden by the workspace lints.
- **Ask before adding a dependency.** Pick the most used, best maintained option, and check its license. Crema is MIT, so copyleft crates are a decision for the owner. `heic-rs` is pinned with `=` because it is young and parses untrusted input. Moving the pin needs a re-run of the HEIC checks in [docs/testing.md](docs/testing.md).
- **Respect the crate direction.** `crema-core` depends on no other crema crate. `crema-pipeline` is pure math and does no I/O, and `crema-vision` runs models on pixels and does none either. File formats belong in `crema-io`, and folders, caches, and batches in `crema-library`. `App::update` reaches disk only through `Effect`s, which the `Shell` runs.
- **Keep `App::update` pure.** It takes a `Message` and returns `Vec<Effect>`, so tests can drive the whole app without a window.
- **Fix the cause.** A workaround that hides a symptom is not a fix. Delete dead code in the same change, and leave no comment saying where code moved.
- **Comment only what the code cannot say.** Most functions need one line of `///` or nothing. Write comments as plain statements of why.
- **Match the punctuation.** Use no em dashes in code, comments, or docs.

## Rules for tests

- **No mocks.** Use real files, a real writer, and real decoders. If a test seems to need a mock, ask first.
- **Name the behavior.** Test names are sentences, such as `a_heic_cut_short_is_refused_by_name`.
- **Test what a user would notice.** Assert pixels, bytes on disk, and messages, and include what must not happen. Reference values for HEIC come from Apple's decoder, not from Crema's own output.
- **Run what you touched.** Run the whole suite before a commit.
- **Keep private photos out of git.** `fixtures/raw/` and `fixtures/heic/` are ignored. Anything committed under `fixtures/synthetic/` must be generated, never a real photo.

## Commits

- Commit directly to `main` in this repository, and never push unless told to.
- Keep each commit independent. Each one must compile and pass the tests and clippy.
- Write a short imperative subject that says what changed for the user, and explain why in the body. Do not add attribution lines.
- Run `git status` before `git add`, and stage named paths. Do not use `git add -A` from the root.

## Where things are

| To change | Look in |
| --- | --- |
| Keys and the help overlay | `crates/crema-app/src/keymap.rs` |
| App behavior and state | `crates/crema-app/src/app.rs`, `app/messages.rs`, `app/actions.rs` |
| Folder scans and metadata refresh | `crates/crema-library/src/scan.rs`, `crates/crema-app/src/app/scanning.rs`, `library.rs`, `disk.rs` |
| Pending edits and recovery | `crates/crema-app/src/app/saving.rs`, `app/recovering.rs`, `writer.rs`, `crates/crema-library/src/journal.rs` |
| Crop and preview rendering | `crates/crema-app/src/app/cropping.rs`, `app/viewing.rs`, `viewer/viewport.rs`, `viewer/rendering.rs`, `workers.rs` |
| Screens | `crates/crema-app/src/view.rs`, `view/*.rs` |
| Background work | `crates/crema-app/src/workers.rs`, `mailbox.rs`, `writer.rs` |
| Folders, albums, and saved rules | `crates/crema-library/src/organization.rs`, `crates/crema-app/src/app/organization.rs`, `crates/crema-app/src/view/organization.rs` |
| Settings and ordered saves | `crates/crema-library/src/config.rs`, `crates/crema-app/src/latest_writer.rs` |
| Pointer dispatch and album drag hit-testing | `crates/crema-app/src/widget.rs`, root wrappers in `view.rs` |
| Scripted app steps | `crates/crema-app/src/script.rs`, usage in `main.rs` |
| Edit parameters | `crates/crema-core/src/edit.rs` |
| File naming and pairing | `crates/crema-core/src/asset.rs` |
| Image math | `crates/crema-pipeline/src/` |
| Recognition | `crates/crema-vision/src/`, `crates/crema-library/src/models.rs`, `sightings.rs`, `people.rs`, `recognition.rs`, `crates/crema-app/src/recognizer.rs`, `app/recognition.rs`, `view/people.rs`, `view/settings.rs` |
| Decoding | `crates/crema-io/src/decode.rs`, `decode/`, `heic.rs`, `sps.rs` |
| Sidecars | `crates/crema-io/src/xmp/` |
| Export encoding | `crates/crema-io/src/export.rs`, `crates/crema-library/src/export.rs` |
| Thumbnails | `crates/crema-app/src/app/thumbnails.rs`, `crates/crema-library/src/thumbs.rs`, `pool.rs` |
| README screenshots | [Sources and capture steps](docs/screenshots/README.md) |
| macOS app bundle and icon | `scripts/bundle-macos.sh`, `assets/crema.png`, `assets/crema.icns` |
| Linux archive and installer | `scripts/release-linux.sh`, `assets/linux/install.sh`, `CHANGELOG.md` |
| Licenses that go with the binaries | `scripts/third-party-licenses.py`, `assets/licenses/` |

## Mistakes to avoid

- **HEIC orientation.** The decoder applies the container's rotation, so a HEIC's `ExifSummary.orientation` is always `Normal`. Applying EXIF again turns the picture twice.
- **Double base look.** A RAW is scene-referred and gets its base look once, at output. Check `Referred` before adding anything tone-related.
- **Files in `fixtures/raw/`.** The app's tests take every file in that folder, so a new file changes grid order and breaks them. New HEIC samples belong in `fixtures/heic/`.
- **Large pictures next to timed tests.** Tests in one binary share the decode `GATE`. Keep big decodes out of `crates/crema-io/tests/decode.rs`, which times how fast a damaged RAW is refused.
- **Album state is not XMP.** Membership and rules belong in config. Organization-only operations must leave photo bytes and sidecars unchanged. See [docs/organization.md](docs/organization.md).
- **Batched pointer events.** Keep the album pointer wrapper outside the context and text-focus wrappers. Iced's final batch cursor is not necessarily the source press position. Run the widget regressions and the native group-drag check in [docs/testing.md](docs/testing.md).
