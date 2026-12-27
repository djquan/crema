#!/usr/bin/env bash
set -euo pipefail

unset CDPATH
cd "$(dirname "$0")/.."
root=$PWD
source scripts/check-workdir.sh
check_artifact_paths "${1:-}"
if [ "$#" -gt 0 ]; then
    artifacts=$1
    mkdir -m 700 -- "$artifacts"
else
    artifacts=$(mktemp -d "${TMPDIR:-/tmp}/crema-readiness.XXXXXX")
fi
artifacts=$(cd "$artifacts" && pwd)
echo "Readiness artifacts: $artifacts"

check() {
    local name=$1
    shift
    echo "Running $name"
    if "$@" >"$artifacts/$name.log" 2>&1; then
        echo "Passed $name"
    else
        echo "Failed $name. Read $artifacts/$name.log" >&2
        return 1
    fi
}

check format cargo fmt --all --check
if [[ -z ${CREMA_TEST_PHOTOS:-} && ! -d fixtures/raw ]]; then
    staged=$(mktemp -d "${TMPDIR:-/tmp}/crema-readiness-photos.XXXXXX")
    trap 'rm -rf -- "$staged"' EXIT
    check cli cargo build --locked --release -p crema-cli
    check photos bash scripts/stage-photos.sh "$staged" --workspace
    export CREMA_TEST_PHOTOS="$staged/fixtures/raw"
fi
if [[ -n ${CREMA_TEST_PHOTOS:-} ]]; then
    CREMA_TEST_PHOTOS=$(cd -- "$CREMA_TEST_PHOTOS" && pwd -P)
    check tests scripts/ci-test.sh
    grep '^ci-test:' "$artifacts/tests.log"
else
    unset CREMA_TEST_PHOTOS
    check tests cargo test --workspace --locked
fi
check clippy cargo clippy --workspace --all-targets --locked -- -D warnings
check dependencies cargo deny --locked check licenses advisories
check build cargo build --locked --release --workspace
check sidecars scripts/sidecar-check.sh "$artifacts/sidecars"
check exports scripts/export-check.sh "$artifacts/exports"
check organization scripts/organization-check.sh target/release/crema-app
check window python3 -I scripts/window-check.py target/release/crema-app
check auto python3 -I scripts/auto-check.py "$artifacts/auto"
echo "Readiness checks passed. Artifacts: $artifacts"
