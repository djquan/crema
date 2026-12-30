#!/usr/bin/env bash
# Installs an archive from release-linux.sh into made-up homes, updates it, and removes it,
# checking that it runs, says what it is, and leaves alone what is not its own.
#
# usage: scripts/release-check.sh ARCHIVE.tar.gz
set -euo pipefail
unset CDPATH

fail() { echo "release-check: FAIL: $*" >&2; exit 1; }
[ "$#" -eq 1 ] || fail 'usage: scripts/release-check.sh ARCHIVE.tar.gz'
archive=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/scripts/check-workdir.sh"
check_artifact_paths
work=$(mktemp -d "${TMPDIR:-/tmp}/crema-release-check.XXXXXX")
trap 'rm -rf "$work"' EXIT

name=$(basename "$archive" .tar.gz)
[ -f "$archive" ] && [ -f "$archive.sha256" ] || fail 'missing archive or checksum'
mkdir "$work/input"
cp -- "$archive" "$work/input/$name.tar.gz"
(cd "$work/input" && sha256sum -- "$name.tar.gz") | cmp -s - "$archive.sha256" ||
    fail 'the checksum does not match'
mkdir "$work/unpacked"
tar -C "$work/unpacked" -xzf "$work/input/$name.tar.gz"
from=$work/unpacked/$name
[ -d "$from" ] && [ ! -L "$from" ] && [ "$(ls -A "$work/unpacked")" = "$name" ] ||
    fail 'the archive must hold just its folder'
for file in README.txt CHANGELOG.md LICENSE THIRD-PARTY-LICENSES.txt; do
    [ -s "$from/$file" ] || fail "$file is missing"
done
glibc=$("$root/scripts/linux-glibc.sh" "$from/crema-app" "$from/crema")
grep -qF "It needs glibc $glibc or newer" "$from/README.txt" ||
    fail "the archived programs need glibc $glibc but README.txt says otherwise"

# The titles as the texts themselves have them, not as others mention them.
for title in 'GNU LESSER GENERAL PUBLIC LICENSE' 'SIL OPEN FONT LICENSE' 'Mozilla Public License Version 2.0'; do
    grep -q "^ *$title" "$from/THIRD-PARTY-LICENSES.txt" || fail "the $title is missing"
done
# Notices that packages keep beside code and fonts they took over.
for notice in 'iced_core .*DRUID_LICENSE' 'Mathijs van de Nes' 'The Mozilla Foundation and Telefonica' 'Understanding Limited'; do
    grep -q "$notice" "$from/THIRD-PARTY-LICENSES.txt" || fail "the notice '$notice' is missing"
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
ln "$installed/bin/crema" "$work/running"
as_user "$from/install.sh" >/dev/null
[ "$(state "$home")" = "$once" ] || fail 'installing again changed something'
[ ! "$installed/bin/crema" -ef "$work/running" ] || fail 'an update writes into a program that may be running'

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

# A home of its own for each way things go wrong.
new_home() { home=$work/$1; mkdir -p "$home/.local/bin"; installed=$home/.local; }

new_home records
record=$installed/lib/crema/prefix
mkdir -p "$(dirname "$record")"
echo unrelated > "$record"
if as_user "$from/install.sh" >/dev/null 2>&1; then fail 'it overwrote an unrelated record'; fi
[ "$(cat "$record")" = unrelated ] || fail 'a refused install changed the record'
rm "$record"
echo mine > "$installed/bin/crema"
echo "$installed" > "$home/other"
ln -s "$home/other" "$record"
if as_user "$from/install.sh" >/dev/null 2>&1; then fail 'a linked record allowed an update'; fi
if as_user "$from/install.sh" --uninstall >/dev/null 2>&1; then fail 'a linked record allowed removal'; fi
[ -L "$record" ] && [ "$(cat "$installed/bin/crema")" = mine ] || fail 'a linked record changed files'
rm "$record"
ln "$home/other" "$record"
if as_user "$from/install.sh" --uninstall >/dev/null 2>&1; then fail 'a hard link allowed removal'; fi

new_home changed
as_user "$from/install.sh" >/dev/null
# Upgrade from the older single-line record.
printf '%s\n' "$installed" > "$installed/lib/crema/prefix"
as_user "$from/install.sh" >/dev/null
echo mine > "$installed/bin/crema"
held=$(state "$home")
if as_user "$from/install.sh" >/dev/null 2>&1; then fail 'it updated a replacement program'; fi
if as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null 2>&1; then
    fail 'it removed a replacement program'
fi
[ "$(state "$home")" = "$held" ] || fail 'it changed files before checking every program'
as_user "$from/install.sh" --force >/dev/null
as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null

new_home redirected
as_user "$from/install.sh" >/dev/null
mv "$installed/bin" "$home/original"
mkdir "$home/other"
echo mine > "$home/other/crema"
ln -s "$home/other" "$installed/bin"
if as_user "$from/install.sh" >/dev/null 2>&1; then fail 'it updated through a changed link'; fi
if as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null 2>&1; then
    fail 'it uninstalled through a changed link'
fi
[ "$(cat "$home/other/crema")" = mine ] || fail 'it touched a program in another folder'
rm "$installed/bin"
mv "$home/original" "$installed/bin"
as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null

new_home links
mkdir -p "$home/disk/lib" "$home/disk/bin"
ln -s "$home/disk/lib" "$installed/lib"
echo another > "$home/disk/bin/crema"
as_user "$from/install.sh" >/dev/null
as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null
[ "$(cat "$home/disk/bin/crema")" = another ] || fail 'removing it took a program beside the linked folder'
[ -z "$(find "$installed/" "$home/disk/lib" -type f ! -name mimeinfo.cache)" ] ||
    fail 'files are left where a folder is a link'

new_home partway
mkdir -p "$installed/share/applications"
chmod a-w "$installed/share/applications"
if as_user "$from/install.sh" >/dev/null 2>&1; then fail 'it installed into a folder it cannot write'; fi
chmod u+w "$installed/share/applications"
as_user "$from/install.sh" >/dev/null || fail 'an install that broke off cannot be repeated'
as_user "$installed/lib/crema/install.sh" --uninstall >/dev/null
chmod a-w "$installed/share/applications"
if as_user "$from/install.sh" >/dev/null 2>&1; then fail 'it installed into a folder it cannot write'; fi
chmod u+w "$installed/share/applications"
as_user "$from/install.sh" --uninstall >/dev/null || fail 'an install that broke off cannot be removed'
[ -z "$(find "$installed" -type f ! -name mimeinfo.cache)" ] || fail 'a broken-off install left files'

new_home others
echo precious > "$home/precious"
ln -s "$home/precious" "$installed/bin/crema.new"
as_user "$from/install.sh" >/dev/null
[ "$(cat "$home/precious")" = precious ] || fail 'it wrote through a link'
as_user "$from/install.sh" --uninstall >/dev/null
ln -s "$home/nowhere" "$installed/bin/crema"
if as_user "$from/install.sh" 2>/dev/null; then fail 'it replaced a link of another origin'; fi
rm "$installed/bin/crema"
mkdir "$installed/bin/crema"
if as_user "$from/install.sh" --force 2>/dev/null; then fail 'it took a folder for a program'; fi

new_home words
ln -s "$home" "$work/linked"
home=$work/linked
as_user PATH="/usr/bin:/bin:$home/.local/bin" "$from/install.sh" > "$work/said"
if grep -q 'your PATH' "$work/said"; then fail 'it names a PATH that is set'; fi
grep -q 'from the application menu' "$work/said" || fail 'it does not name the application menu'
cp -R "$home/.local" "$home/copy"
if as_user "$home/copy/lib/crema/install.sh" --uninstall 2>/dev/null; then
    fail 'the uninstaller of a copy removed the original'
fi
[ -x "$home/.local/bin/crema" ] || fail 'the uninstaller of a copy removed the original'

odd="$work/a folder & more|"
as_user "$from/install.sh" "$odd" > "$work/said"
if grep -q 'from the application menu' "$work/said"; then fail 'it names a menu that does not look there'; fi
grep -qxF "Exec=\"$odd/bin/crema-app\"" "$odd/share/applications/photo.crema.app.desktop" ||
    fail 'a folder with a space in its name breaks the menu entry'
as_user "$odd/lib/crema/install.sh" --uninstall >/dev/null
[ -z "$(find "$odd" -type f ! -name mimeinfo.cache)" ] || fail 'files are left in another folder'
if as_user "$from/install.sh" "$work/a\$b" 2>/dev/null; then fail 'it took a folder no menu entry can name'; fi

echo "release-check: $name installs, runs, updates, and goes away again"
