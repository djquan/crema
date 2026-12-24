#!/usr/bin/env bash
# Installs an archive from release-linux.sh into made-up homes, updates it, and removes it,
# checking that it runs, says what it is, and leaves alone what is not its own.
#
# usage: scripts/release-check.sh ARCHIVE.tar.gz
set -euo pipefail

fail() { echo "release-check: FAIL: $*" >&2; exit 1; }
[ "$#" -eq 1 ] || fail 'usage: scripts/release-check.sh ARCHIVE.tar.gz'
archive=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
work=$(mktemp -d "${TMPDIR:-/tmp}/crema-release-check.XXXXXX")
trap 'rm -rf "$work"' EXIT

(cd "$(dirname "$archive")" && sha256sum --quiet -c "$(basename "$archive").sha256") ||
    fail 'the checksum does not match'
tar -C "$work" -xzf "$archive"
name=$(basename "$archive" .tar.gz)
from=$work/$name
[ "$(ls "$work")" = "$name" ] || fail 'the archive holds more than its folder'
for file in README.txt CHANGELOG.md LICENSE THIRD-PARTY-LICENSES.txt; do
    [ -s "$from/$file" ] || fail "$file is missing"
done
# The titles as the texts themselves have them, not as others mention them.
for title in 'GNU LESSER GENERAL PUBLIC LICENSE' 'SIL OPEN FONT LICENSE' 'Mozilla Public License Version 2.0'; do
    grep -q "^ *$title" "$from/THIRD-PARTY-LICENSES.txt" || fail "the $title is missing"
done

# Every file and folder under $1 with what is in it.
state() { (cd "$1" && find . -type d -print -o -type f -exec sha256sum {} + | sort); }
# Runs "$@" as someone whose home is $home.
as_user() { env -i PATH=/usr/bin:/bin HOME="$home" "$@"; }

home=$work/home
mkdir -p "$home/.local/share/crema" "$home/.config/crema" "$home/.local/bin" \
    "$home/.local/share/applications" "$home/.local/share/icons/hicolor/256x256/apps" \
    "$home/.local/share/doc" "$home/.local/lib"
echo 'names = 1' > "$home/.local/share/crema/people.toml"
echo 'setting = 1' > "$home/.config/crema/config.toml"
echo 'other' > "$home/.local/bin/other"
before=$(state "$home")

installed=$home/.local
as_user "$from/install.sh" > "$work/said"
for program in crema-app crema; do
    said=$(as_user "$installed/bin/$program" --version) || fail "$program does not run"
    [ "$name" = "crema-${said#* }-linux-$(uname -m)" ] ||
        fail "$program calls itself '$said'"
done
entry=$installed/share/applications/photo.crema.app.desktop
grep -qxF "Exec=\"$installed/bin/crema-app\"" "$entry" || fail 'the menu entry names another program'
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$entry" || fail 'the menu entry is not valid'
fi
grep -qF "$installed/bin to your PATH" "$work/said" || fail 'it does not mention the PATH'

once=$(state "$home")
as_user "$from/install.sh" >/dev/null
[ "$(state "$home")" = "$once" ] || fail 'installing again changed something'

as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null
[ "$(state "$home" | grep -v mimeinfo.cache)" = "$before" ] || fail 'removing it left or took something else'
if as_user "$from/install.sh" --uninstall "$installed" 2>/dev/null; then
    fail 'it removed what is not installed'
fi

echo mine > "$installed/bin/crema"
held=$(state "$home")
if as_user "$from/install.sh" 2>/dev/null; then fail 'it replaced a program of another origin'; fi
[ "$(state "$home")" = "$held" ] || fail 'a refused install changed something'
as_user "$from/install.sh" --force >/dev/null
as_user "$installed/bin/crema" --version >/dev/null || fail '--force does not replace'

odd="$work/a folder & more|"
as_user "$from/install.sh" "$odd" >/dev/null
grep -qxF "Exec=\"$odd/bin/crema-app\"" "$odd/share/applications/photo.crema.app.desktop" ||
    fail 'a folder with a space in its name breaks the menu entry'
as_user "$odd/lib/crema/install.sh" --uninstall >/dev/null
[ -z "$(find "$odd" -type f ! -name mimeinfo.cache)" ] || fail 'files are left in another folder'
if as_user "$from/install.sh" "$work/a\$b" 2>/dev/null; then fail 'it took a folder no menu entry can name'; fi

echo "release-check: $name installs, runs, updates, and goes away again"
