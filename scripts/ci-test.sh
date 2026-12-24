#!/usr/bin/env bash
# Runs the workspace tests where the photo fixtures are absent, as on CI. The fixtures are
# private and stay out of git, so a test that stops at "missing fixture" is not a failure.
# Any other failure is, and so is a test binary that dies before it reports. MIN_PASSED catches
# a change that quietly stops the rest from running.
#
# usage: scripts/ci-test.sh
set -uo pipefail

MIN_PASSED=700

log=$(mktemp "${TMPDIR:-/tmp}/crema-ci-test.XXXXXX")
trap 'rm -f "$log"' EXIT

# Colour codes would hide cargo's own lines from the patterns below.
CARGO_TERM_COLOR=never cargo test --workspace --no-fail-fast --locked 2>&1 | tee "$log"
status=${PIPESTATUS[0]}

if grep -q '^error\(\[E[0-9]*\]\)\?: could not compile' "$log"; then
    echo "ci-test: the tests did not compile" >&2
    exit 1
fi

real_failures=$(awk '
    /^---- .* stdout ----$/ {
        if (name != "" && !missing) print name
        name = $2; missing = 0; next
    }
    /^failures:$/ || /^test result:/ {
        if (name != "" && !missing) print name
        name = ""; missing = 0; next
    }
    name != "" && /missing fixture/ { missing = 1 }
' "$log" | sort -u)
killed=$(grep "process didn't exit successfully: .*(signal: " "$log")
unreported=$(awk '
    /^ +(Running|Doc-tests) / {
        if (name != "") print name
        name = $0; sub(/^ +/, "", name); next
    }
    /^test result:/ { name = "" }
    END { if (name != "") print name }
' "$log")
passed=$(awk '/^test result:/ { sum += $4 } END { print sum + 0 }' "$log")
failed=$(awk '/^test result:/ { sum += $6 } END { print sum + 0 }' "$log")
skipped=$(awk '/^---- .* stdout ----$/ { n++ } END { print n + 0 }' "$log")

echo "ci-test: $passed passed; $skipped stopped or failed; cargo exit $status"
if [ -n "$killed" ] || [ -n "$unreported" ]; then
    echo "ci-test: test binaries that died before reporting a result:" >&2
    printf '%s\n' "$killed" "$unreported" | grep . >&2
    exit 1
fi
if [ -n "$real_failures" ]; then
    echo "ci-test: real failures:" >&2
    echo "$real_failures" >&2
    exit 1
fi
if [ "$failed" -ne "$skipped" ]; then
    echo "ci-test: $failed failures but only $skipped reports to check for missing fixtures" >&2
    exit 1
fi
if [ "$status" -ne 0 ] && [ "$skipped" -eq 0 ]; then
    echo "ci-test: cargo failed, and no failing test explains it" >&2
    exit 1
fi
if [ "$passed" -lt "$MIN_PASSED" ]; then
    echo "ci-test: only $passed passed, expected at least $MIN_PASSED" >&2
    exit 1
fi
