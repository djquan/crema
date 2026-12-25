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

# A linked folder can point somewhere else by the next update.
locations() {
    for file in $files; do
        realpath -m -- "$prefix/${file%/*}" || return 1
    done
}

single_record() {
    [ ! -L "$1" ] && [ -f "$1" ] && [ "$(stat -c %h -- "$1")" = 1 ] &&
        [ "$(stat -c %s -- "$1")" -le 16384 ]
}

# Only inspect names from the fixed file list, never paths read from a record.
fingerprint() {
    digest=$(sha256sum < "$2") || return 1
    printf '%s %s\n' "$1" "${digest%% *}"
}

if [ -z "$prefix" ]; then
    if [ -n "$uninstall" ] && { [ -e "$here/prefix" ] || [ ! -f "$here/crema-app" ]; }; then
        single_record "$here/prefix" || fail "cannot identify the installation in $here"
        IFS= read -r prefix < "$here/prefix" || fail "cannot read $here/prefix"
        [ "$prefix/$record" -ef "$here/prefix" ] ||
            fail "this was installed as $prefix/lib/crema and moved since. Install it here again first"
    else
        [ -n "${HOME:-}" ] || fail 'there is no HOME; name the folder'
        prefix=$HOME/.local
    fi
fi
[ -n "$uninstall" ] || mkdir -p -- "$prefix"
[ -d "$prefix" ] || fail "there is no folder $prefix"
physical=$(CDPATH='' cd -- "$prefix" && pwd -P)
[ "$prefix" -ef "$physical" ] || fail "cannot resolve $prefix"
prefix=$physical
layout=$(locations) || fail "cannot resolve the installation folders in $prefix"
header=$(say "$prefix"; say "$layout" | sha256sum)
receipt=$prefix/$record
[ ! -d "$receipt" ] || fail "$receipt is a folder"
owned=
if single_record "$receipt"; then
    if [ "$(head -n 2 -- "$receipt")" = "$header" ]; then
        owned=checked
    elif say "$prefix" | cmp -s - "$receipt"; then
        # Older releases recorded only the prefix. They cannot vouch for redirected folders.
        for file in $files; do
            parent=$prefix/${file%/*}
            [ "$(realpath -m -- "$parent")" = "$parent" ] || fail "cannot verify $parent"
        done
        owned=legacy
    fi
fi
if [ -n "$uninstall" ]; then
    [ -n "$owned" ] || fail "cannot verify the installation in $prefix"
elif [ -z "$force$owned" ] && { [ -e "$receipt" ] || [ -L "$receipt" ]; }; then
    fail "$receipt is not the record of this installation"
fi

# Check every destination before replacing or removing the first one.
check_destinations() {
    for file in $files; do
        path=$prefix/$file
        [ -e "$path" ] || [ -L "$path" ] || continue
        [ ! -d "$path" ] || fail "$path is a folder, where a file has to go"
        if [ -n "$force" ] && [ -z "$uninstall" ]; then continue; fi
        [ -n "$owned" ] || fail "$path was not put there by this script. --force replaces it"
        [ -f "$path" ] && [ ! -L "$path" ] || fail "$path is no longer a regular file"
        line=$(fingerprint "$file" "$path") || fail "cannot check $path"
        if [ "$owned" = checked ] && ! grep -Fqx -- "$line" "$receipt"; then
            fail "$path changed since installation. Move it aside first"
        fi
        say "$line"
    done
}
previous=$(check_destinations)

if [ -n "$uninstall" ]; then
    for file in $files; do
        rm -f -- "$prefix/$file"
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

for file in $files; do
    source=$here/${file##*/}
    [ -f "$source" ] && [ ! -L "$source" ] || fail "missing or linked package file $source"
done

# A program that cannot start here is better found out now than from the menu.
version=$("$here/crema-app" --version) ||
    fail 'this build does not run on this system. It needs the glibc named in README.txt or newer'

# Beside its place first and then moved, so a running Crema keeps the program it started from.
beside=
put() {
    mkdir -p -- "$(dirname -- "$prefix/$3")"
    beside=$(mktemp "$prefix/$3.XXXXXX")
    cat -- "$2" > "$beside"
    if [ "$3" != "$record" ]; then
        line=$(fingerprint "$3" "$beside") || fail "cannot verify $3"
        grep -Fqx -- "$line" "$work/current" || fail "$3 changed during installation"
    fi
    chmod "$1" "$beside"
    mv -fT -- "$beside" "$prefix/$3"
    beside=
}
work=$(mktemp -d)
trap 'rm -rf -- "$work"; if [ -n "$beside" ]; then rm -f -- "$beside"; fi' EXIT
trap 'exit 1' HUP INT TERM
entry=$work/photo.crema.app.desktop
sed "s|^Exec=.*|Exec=\"$(printf '%s' "$prefix" | sed 's/[&|]/\\&/g')/bin/crema-app\"|" \
    "$here/photo.crema.app.desktop" > "$entry"
source_of() {
    case $1 in
        share/applications/*) say "$entry" ;;
        *) say "$here/${1##*/}" ;;
    esac
}

# Until the last rename, an interrupted upgrade can hold either version of each file.
say "$header" > "$work/current"
for file in $files; do
    fingerprint "$file" "$(source_of "$file")" >> "$work/current"
done
cp "$work/current" "$work/pending"
[ -z "$previous" ] || say "$previous" >> "$work/pending"
put 644 "$work/pending" "$record"
for file in $files; do
    case $file in
        bin/*|lib/crema/install.sh) mode=755 ;;
        *) mode=644 ;;
    esac
    put "$mode" "$(source_of "$file")" "$file"
done
put 644 "$work/current" "$record"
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
