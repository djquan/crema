#!/usr/bin/env bash
# Runs the workspace tests where the photo fixtures are absent, as on CI. The fixtures are
# private and stay out of git, so a test that stops at "missing fixture" is not a failure.
# Any other failure is, and so is a test binary that dies before it reports. MIN_PASSED catches
# a change that quietly stops the rest from running.
#
# usage: scripts/ci-test.sh
set -uo pipefail

MIN_PASSED=1800
if [[ -n ${CREMA_TEST_PHOTOS:-} ]]; then
    MIN_PASSED=2400
fi

unset CDPATH
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
source "$root/scripts/check-workdir.sh"
check_artifact_paths || exit 1
log=$(mktemp "${TMPDIR:-/tmp}/crema-ci-test.XXXXXX") || exit 1
trap 'rm -f "$log"' EXIT

# Colour codes would hide cargo's own lines from the patterns below.
CARGO_TERM_COLOR=never cargo test --workspace --no-fail-fast --locked 2>&1 | tee "$log"
result=("${PIPESTATUS[@]}")
status=${result[0]}
if [ "${result[1]}" -ne 0 ]; then
    echo "ci-test: could not record the complete test output" >&2
    exit 1
fi
# Cargo returns 101 for test failures. A partial log cannot explain another exit.
if [ "$status" -ne 0 ] && [ "$status" -ne 101 ]; then
    echo "ci-test: cargo exited unexpectedly with status $status" >&2
    exit 1
fi

LC_ALL=C awk -v status="$status" -v minimum="$MIN_PASSED" '
    BEGIN {
        staged = (ENVIRON["CREMA_TEST_PHOTOS"] != "")
        reference["lookcheck::tests::iphone_dngs_develop_close_to_apples_rendering"] = 1
        reference["a_heic_decodes_as_apple_shows_it"] = 1
        reference["a_turned_heic_is_the_same_picture_as_apples"] = 1
    }
    function fail(message) {
        print "ci-test: " message > "/dev/stderr"
        bad = 1
    }
    function finish_test() {
        if (name == "") return
        if (missing) {
            skipped++
            if (staged && !(name in reference)) fail("unexpected private fixture required by " name)
        } else fail("failed: " name)
        name = ""
    }
    function finish_binary() {
        if (binary != "") fail("no test result for " binary)
    }
    /^error(\[E[0-9]+\])?: could not compile/ { fail("the tests did not compile") }
    /process didn.t exit successfully: .*\(signal: / { fail($0) }
    /^ +(Running|Doc-tests) / {
        finish_binary()
        binary = $0
        sub(/^ +/, "", binary)
    }
    /^---- .* stdout ----$/ {
        finish_test()
        name = $2
        missing = 0
    }
    name != "" && /^missing fixture .*\/fixtures\/(raw|heic)\/.*: run scripts\/fetch-fixtures\.sh( |$)/ {
        missing = 1
    }
    /^failures:$/ { finish_test() }
    /^test result:/ {
        finish_test()
        passed += $4
        failed += $6
        binary = ""
    }
    END {
        finish_test()
        finish_binary()
        if (failed != skipped) fail(failed " failures, " (skipped + 0) " from missing fixtures")
        if (status != 0 && !failed) fail("cargo failed without a failing test")
        if (passed < minimum) fail("only " (passed + 0) " passed, expected at least " minimum)
        if (bad) exit 1
        print "ci-test: " passed " passed, " (skipped + 0) " skipped for missing private fixtures"
    }
' "$log"
