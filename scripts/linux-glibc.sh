#!/usr/bin/env bash
# Print the highest glibc version required by any of the given Linux executables.
set -euo pipefail
[ "$#" -gt 0 ] || { echo 'usage: linux-glibc.sh PROGRAM...' >&2; exit 1; }

# Optional symbols such as pidfd_spawnp can use a newer version than the loader needs.
requirements=()
for program in "$@"; do
    versions=$(LC_ALL=C readelf --wide --version-info -- "$program" |
        sed -nE '/Flags: WEAK/d; s/.*Name: GLIBC_([0-9]+(\.[0-9]+)+)[[:space:]].*/\1/p')
    [ -n "$versions" ] || { echo "cannot determine the glibc requirement of $program" >&2; exit 1; }
    requirements+=("$versions")
done
printf '%s\n' "${requirements[@]}" | LC_ALL=C sort -Vu | tail -n 1
