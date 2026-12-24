#!/bin/sh
# Installs Crema for you alone, or takes it away again. It never touches your photos, their
# sidecars, or Crema's settings.
#
# usage: ./install.sh [--force] [PREFIX]
#        PREFIX/lib/crema/install.sh --uninstall
#
# PREFIX is ~/.local unless you name another folder.
set -eu

say() { printf '%s\n' "$*"; }
fail() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
force=
uninstall=
prefix=
for arg in "$@"; do
    case $arg in
        --force) force=1 ;;
        --uninstall) uninstall=1 ;;
        -h|--help) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 0 ;;
        -*) fail "unknown option $arg" ;;
        *) [ -z "$prefix" ] || fail 'name one folder at most'; prefix=$arg ;;
    esac
done

# What an install puts under the prefix. The last one lets it be taken away later.
files='bin/crema-app
bin/crema
share/applications/photo.crema.app.desktop
share/icons/hicolor/256x256/apps/photo.crema.app.png
share/doc/crema/CHANGELOG.md
share/doc/crema/LICENSE
share/doc/crema/THIRD-PARTY-LICENSES.txt
lib/crema/install.sh'
# Names the prefix. It goes in before the rest and out after it, so that what a broken-off
# install left can be installed over and taken away.
record=lib/crema/prefix

refresh_menu() {
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$prefix/share/applications" 2>/dev/null || :
    fi
    if [ -f "$prefix/share/icons/hicolor/icon-theme.cache" ] &&
        command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q "$prefix/share/icons/hicolor" 2>/dev/null || :
    fi
}

# Whether an install to $prefix put the record there. A link can make one folder seen from two.
ours() { [ -f "$prefix/$record" ] && [ "$(cat -- "$prefix/$record")" = "$prefix" ]; }

if [ -z "$prefix" ]; then
    if [ -n "$uninstall" ] && [ -f "$here/prefix" ]; then
        prefix=$(cat -- "$here/prefix")
        [ "$prefix/$record" -ef "$here/prefix" ] ||
            fail "this was installed as $prefix/lib/crema and moved since. Install it here again first"
    else
        [ -n "${HOME:-}" ] || fail 'there is no HOME; name the folder'
        prefix=$HOME/.local
    fi
fi
[ -n "$uninstall" ] || mkdir -p -- "$prefix"
[ -d "$prefix" ] || fail "there is no folder $prefix"
prefix=$(CDPATH='' cd -- "$prefix" && pwd -P)

if [ -n "$uninstall" ]; then
    ours || fail "Crema is not installed in $prefix"
    say "$files" | while IFS= read -r file; do
        [ -d "$prefix/$file" ] || rm -f -- "$prefix/$file"
    done
    rm -f -- "$prefix/$record"
    rmdir -- "$prefix/lib/crema" "$prefix/share/doc/crema" 2>/dev/null || :
    refresh_menu
    say "Removed Crema from $prefix. Your photos, sidecars, and settings are as they were."
    exit 0
fi

[ -f "$here/crema-app" ] || fail 'run it from the folder the archive unpacked to'
# The menu entry names the program by its path, where these have a meaning of their own.
case $prefix in
    *[\"\`\$\\%]*|*"
"*) fail "a menu entry cannot name a program in $prefix" ;;
esac

# A program that cannot start here is better found out now than from the menu.
version=$("$here/crema-app" --version) ||
    fail 'this build does not run on this system. It needs the glibc named in README.txt or newer'

own=$force
if ours; then own=1; fi
say "$files" | while IFS= read -r file; do
    [ ! -d "$prefix/$file" ] || fail "$prefix/$file is a folder, where a file has to go"
    if [ -z "$own" ] && { [ -e "$prefix/$file" ] || [ -L "$prefix/$file" ]; }; then
        fail "$prefix/$file is there and was not put there by this script. --force replaces it"
    fi
done

# Beside its place first and then moved, so a running Crema keeps the program it started from.
beside=
put() {
    mkdir -p -- "$(dirname -- "$prefix/$3")"
    beside=$(mktemp "$prefix/$3.XXXXXX")
    cat -- "$2" > "$beside"
    chmod "$1" "$beside"
    mv -f -- "$beside" "$prefix/$3"
    beside=
}
entry=$(mktemp)
trap 'rm -f -- "$entry" ${beside:+"$beside"}' EXIT
trap 'exit 1' HUP INT TERM
say "$prefix" > "$entry"
put 644 "$entry" "$record"
sed "s|^Exec=.*|Exec=\"$(printf '%s' "$prefix" | sed 's/[&|]/\\&/g')/bin/crema-app\"|" \
    "$here/photo.crema.app.desktop" > "$entry"
put 755 "$here/crema-app" bin/crema-app
put 755 "$here/crema" bin/crema
put 644 "$entry" share/applications/photo.crema.app.desktop
put 644 "$here/photo.crema.app.png" share/icons/hicolor/256x256/apps/photo.crema.app.png
for file in CHANGELOG.md LICENSE THIRD-PARTY-LICENSES.txt; do
    put 644 "$here/$file" "share/doc/crema/$file"
done
put 755 "$here/install.sh" lib/crema/install.sh
refresh_menu

data=${XDG_DATA_HOME:-${HOME:-}/.local/share}:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}
# Whether the folder $1 is among those that $2 names, whichever way they are written.
among() (
    IFS=:
    set -f
    for folder in $2; do
        if [ "$folder" -ef "$1" ]; then exit 0; fi
    done
    exit 1
)
if among "$prefix/share" "$data"; then
    say "Installed $version in $prefix. Open Crema from the application menu."
else
    say "Installed $version in $prefix. No application menu looks there, so start $prefix/bin/crema-app."
fi
among "$prefix/bin" "${PATH:-}" ||
    say "To run crema and crema-app in a terminal, add $prefix/bin to your PATH."
say "To remove it: $prefix/lib/crema/install.sh --uninstall"
