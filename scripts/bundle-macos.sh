#!/usr/bin/env bash
set -euo pipefail

fail() { echo "bundle-macos: $*" >&2; exit 1; }

[ "$#" -eq 2 ] || fail 'usage: scripts/bundle-macos.sh <crema-app binary> <new .app path>'
[ "$(uname -s)" = Darwin ] || fail 'this script requires macOS'

root=$(cd "$(dirname "$0")/.." && pwd)
[ -f "$1" ] && [ -x "$1" ] || fail "not an executable file: $1"
binary=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
case "$(file -b "$binary")" in
    Mach-O*executable*) ;;
    *) fail "not a macOS executable: $1" ;;
esac

case "$2" in
    *.app) ;;
    *) fail 'the destination must end in .app' ;;
esac
parent=$(cd "$(dirname "$2")" && pwd)
destination="$parent/$(basename "$2")"
[ ! -e "$destination" ] && [ ! -L "$destination" ] || fail "destination already exists: $destination"
icon="$root/assets/crema.icns"
[ -s "$icon" ] || fail "missing icon: $icon"
package_id=$(cargo pkgid --offline --manifest-path "$root/crates/crema-app/Cargo.toml")
version=${package_id##*#}
version=${version##*@}

work=$(mktemp -d "$parent/.crema-bundle.XXXXXX")
reserved=
trap 'if [ -n "$work" ]; then rm -rf "$work"; fi; if [ -n "$reserved" ]; then rm -rf "$reserved"; fi' EXIT
mkdir -p "$work/Contents/MacOS" "$work/Contents/Resources"
cp "$binary" "$work/Contents/MacOS/crema-app"
chmod 755 "$work/Contents/MacOS/crema-app"
cp "$icon" "$work/Contents/Resources/crema.icns"
cat > "$work/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>Crema</string>
    <key>CFBundleExecutable</key><string>crema-app</string>
    <key>CFBundleIconFile</key><string>crema.icns</string>
    <key>CFBundleIdentifier</key><string>photo.crema.app</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Crema</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint "$work/Contents/Info.plist" >/dev/null
mkdir "$destination" || fail "cannot create destination: $destination"
reserved=$destination
mv "$work/Contents" "$destination/Contents"
rmdir "$work"
work=
reserved=
echo "$destination"
