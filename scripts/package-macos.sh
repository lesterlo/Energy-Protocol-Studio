#!/usr/bin/env bash
set -euo pipefail
umask 022
cd "$(dirname "$0")/.."

if [[ $(uname -s) != Darwin ]]; then
    echo "Run macOS packaging on a Mac with Xcode Command Line Tools." >&2
    exit 1
fi
arch=$(uname -m)
export MACOSX_DEPLOYMENT_TARGET=12.0
source scripts/package-common.sh
if [[ $(lipo -archs "$BINARY") != "$arch" ]]; then
    echo "Expected a native $arch executable" >&2
    exit 1
fi
if ! otool -L "$BINARY" | grep -E '^[[:space:]]+/usr/lib/libpcap(\.[A-Z]|(\.[0-9]+)+)?\.dylib[[:space:]]' >/dev/null; then
    echo "Expected the $arch executable to link to Apple's system libpcap" >&2
    exit 1
fi

name="Energy Protocol Studio"
image="EnergyProtocolStudio-$FILE_VERSION-$arch.dmg"
work=$(mktemp -d "$PWD/dist/.macos.XXXXXX")
mountpoint="$work/mounted"
mounted=false
cleanup() {
    if [[ $mounted == true ]]; then
        hdiutil detach "$mountpoint" || return 1
    fi
    rm -rf "$work"
}
trap cleanup EXIT

app="$work/volume/$name.app"
resources="$app/Contents/Resources"
mkdir -p "$app/Contents/MacOS" "$resources"
install -m 755 "$BINARY" "$app/Contents/MacOS/energy-protocol-studio"
cp LICENSE packaging/NOTICE packaging/licenses/{EDL-1.0,Apache-2.0} "$resources/"
cp third_party/bacnet-stack/license/{MIT,GPL-2.0,GCC-exception-2.0} "$resources/"
# Apple version fields take only the numeric part of a Cargo version.
sed -e "s/@VERSION@/${VERSION%%[-+]*}/g" -e "s/@MINIMUM_OS@/$MACOSX_DEPLOYMENT_TARGET/g" \
    packaging/macos/Info.plist.in > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

iconset="$work/EnergyProtocolStudio.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    base="$iconset/icon_${size}x${size}"
    sips -z "$size" "$size" packaging/icon.png --out "$base.png" >/dev/null
    sips -z "$((size * 2))" "$((size * 2))" packaging/icon.png --out "$base@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$resources/EnergyProtocolStudio.icns"
codesign --force --sign - "$app"

ln -s /Applications "$work/volume/Applications"
hdiutil create -volname "$name" -fs HFS+ -format UDZO -srcfolder "$work/volume" "$work/$image"
hdiutil verify "$work/$image"
hdiutil attach -readonly -nobrowse -mountpoint "$mountpoint" "$work/$image"
mounted=true
[[ $(readlink "$mountpoint/Applications") == /Applications ]]
codesign --verify --strict --verbose "$mountpoint/$name.app"

# With no desktop endpoint in this temporary home, MCP must report that it is off.
relay="$mountpoint/$name.app/Contents/MacOS/energy-protocol-studio"
check_version "$relay"
status=0
HOME="$work" "$relay" mcp </dev/null >"$work/stdout" 2>"$work/stderr" || status=$?
[[ $status == 1 && ! -s "$work/stdout" ]]
grep -qF 'Enable MCP in Energy Protocol Studio' "$work/stderr"
hdiutil detach "$mountpoint"
mounted=false

rm -rf "dist/$name.app"
mv "$app" dist/
mv "$work/$image" dist/
echo "Created dist/$name.app and dist/$image"
