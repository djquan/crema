#!/usr/bin/env bash
# Builds the Linux archive: both programs, an installer, the change list, and the licenses.
# It publishes nothing.
#
# usage: scripts/release-linux.sh [OUT_DIR]   (target/dist by default)
set -euo pipefail

fail() { echo "release-linux: $*" >&2; exit 1; }
[ "$(uname -s)" = Linux ] || fail 'this script requires Linux'

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
out=${1:-target/dist}
mkdir -p "$out"
out=$(cd "$out" && pwd)

[ -z "$(git status --porcelain)" ] || fail 'there are uncommitted changes, so the archive would match no commit'
version=$(cargo pkgid --offline --manifest-path crates/crema-app/Cargo.toml)
version=${version##*[#@]}
grep -q "^## $version" CHANGELOG.md || fail "CHANGELOG.md has no section for $version"

cargo build --release --locked -p crema-app -p crema-cli
built=$(cargo metadata --offline --format-version 1 --no-deps |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/release
glibc=$(for program in crema-app crema; do objdump -T "$built/$program"; done |
    grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
[ -n "$glibc" ] || fail 'cannot tell which glibc the programs need'

name=crema-$version-linux-$(uname -m)
work=$(mktemp -d "$out/.release.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/$name"
install -m 755 "$built/crema-app" "$built/crema" assets/linux/install.sh "$work/$name"
install -m 644 CHANGELOG.md LICENSE assets/photo.crema.app.desktop "$work/$name"
install -m 644 assets/crema-256.png "$work/$name/photo.crema.app.png"
scripts/third-party-licenses.py "$(uname -m)-unknown-linux-gnu" > "$work/$name/THIRD-PARTY-LICENSES.txt"
cat > "$work/$name/README.txt" <<EOF
Crema $version for Linux on $(uname -m), built from commit $(git rev-parse HEAD).

It needs glibc ${glibc#GLIBC_} or newer; "ldd --version" shows yours.

Install it for yourself:         ./install.sh
Install it somewhere else:       ./install.sh FOLDER
Remove it:                       ~/.local/lib/crema/install.sh --uninstall
Try it without installing it:    ./crema-app ~/Pictures

Installing a newer version over an older one keeps your settings. Removing Crema leaves your
photos, their sidecars, and its settings alone. The settings are in ~/.config/crema,
thumbnails in ~/.cache/crema, and names and models in ~/.local/share/crema.
EOF

archive=$out/$name.tar.gz
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$(git log -1 --format=%ct)" \
    -C "$work" -cf - "$name" | gzip -9n > "$work/archive"
mv "$work/archive" "$archive"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
echo "$archive"
