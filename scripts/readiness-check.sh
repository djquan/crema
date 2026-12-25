#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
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
check tests cargo test --workspace
check clippy cargo clippy --workspace --all-targets -- -D warnings
check dependencies cargo deny --locked check licenses advisories
check build cargo build --release --workspace
check sidecars scripts/sidecar-check.sh "$artifacts/sidecars"
check exports scripts/export-check.sh "$artifacts/exports"
check organization scripts/organization-check.sh target/release/crema-app
check auto python3 scripts/auto-check.py "$artifacts/auto"
echo "Readiness checks passed. Artifacts: $artifacts"
