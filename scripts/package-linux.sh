#!/usr/bin/env bash
set -euo pipefail
umask 022
cd "$(dirname "$0")/.."

if [[ $(uname -sm) != "Linux x86_64" || $(dpkg --print-architecture) != amd64 ]]; then
    echo "Build Linux packages on an amd64 Debian or Ubuntu host." >&2
    exit 1
fi
source scripts/package-common.sh

name=energy-protocol-studio
deb=${name}_${FILE_VERSION}_amd64.deb
image=EnergyProtocolStudio-${FILE_VERSION}-x86_64.AppImage
work=$(mktemp -d "$PWD/dist/.linux.XXXXXX")
trap 'rm -rf "$work"' EXIT
root=$work/debian/$name
docs=$root/usr/share/doc/$name
icon=usr/share/icons/hicolor/512x512/apps/$name.png

desktop-file-validate "packaging/linux/$name.desktop"
install -Dm755 "$BINARY" "$root/usr/bin/$name"
install -Dm644 "packaging/linux/$name.desktop" "$root/usr/share/applications/$name.desktop"
install -Dm644 packaging/icon.png "$root/$icon"
mkdir -p "$docs"
cat packaging/NOTICE packaging/licenses/{EDL-1.0,Apache-2.0} LICENSE third_party/bacnet-stack/license/{MIT,GPL-2.0,GCC-exception-2.0} > "$docs/copyright"

# dpkg-shlibdeps reads ELF version requirements. The desktop libraries below
# are loaded at runtime by winit, wgpu and the file chooser.
mkdir "$root/DEBIAN"
touch "$work/debian/control"
deps=$(cd "$work" && dpkg-shlibdeps -O "debian/$name/usr/bin/$name")
cat > "$root/DEBIAN/control" <<CONTROL
Package: $name
Version: $VERSION
Architecture: amd64
Section: utils
Priority: optional
Maintainer: Lester Lo <21245380+lesterlo@users.noreply.github.com>
Homepage: https://github.com/lesterlo/Energy-Protocol-Studio
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: ${deps#shlibs:Depends=}, ca-certificates, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon-x11-0, libxkbcommon0, libwayland-client0, libwayland-egl1, libegl1, libvulkan1, libdbus-1-3
Recommends: xdg-desktop-portal, mesa-vulkan-drivers | vulkan-icd
Suggests: wireshark-common
Description: SNMP, MQTT, EtherNet/IP, BACnet, IEC 61850 and Modbus tester
 Read SNMPv2c and SNMPv3 agents, browse local MIBs and monitor values.
 Run an MQTT client and local broker, monitor topics and confirm publishes.
 Discover EtherNet/IP devices, read CIP attributes and monitor assemblies.
 Discover BACnet/IP and MS/TP devices, browse objects and monitor properties.
 Probe Modbus TCP and serial RTU devices, poll addresses and inspect frames.
 Writes and raw Modbus requests require desktop confirmation.
 Browse an IED, poll watch points and inspect local station files.
 Monitor GOOSE via dumpcap or use the in-memory simulator.
 MMS reporting requires desktop confirmation for reservation,
 enable and cleanup writes on one report control block.
 An optional MCP interface shares the IEC 61850 session.
CONTROL
dpkg-deb --build --root-owner-group "$root" "$work/$deb"

# Type 2 AppImages consist of a static runtime followed by a SquashFS image.
# Pin the official runtime and verify it before using or executing it.
curl -fsSL --proto '=https' --retry 3 -o "$work/runtime" \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
echo "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d  $work/runtime" | sha256sum -c -
appdir=$work/AppDir
mkdir "$appdir"
mv "$root/usr" "$appdir/"
install -m644 packaging/linux/AppImage-LICENSE "$appdir/usr/share/doc/$name/"
ln -s "usr/bin/$name" "$appdir/AppRun"
ln -s "usr/share/applications/$name.desktop" "$appdir/$name.desktop"
ln -s "$icon" "$appdir/$name.png"
ln -s "$icon" "$appdir/.DirIcon"
mksquashfs "$appdir" "$work/app.squashfs" -noappend -all-root -no-progress -quiet -comp zstd
cat "$work/runtime" "$work/app.squashfs" > "$work/$image"
chmod 755 "$work/$image"

# Check both launchers without a display, FUSE mount, or existing MCP endpoint.
check_launcher() {
    local status=0
    check_version "$@"
    XDG_CONFIG_HOME="$work/config" "$@" mcp </dev/null >"$work/stdout" 2>"$work/stderr" || status=$?
    if [[ $status != 1 || -s "$work/stdout" ]] || ! grep -qF 'Enable MCP in Energy Protocol Studio' "$work/stderr"; then
        echo "Unexpected relay result from $1 (exit $status)" >&2
        cat "$work/stderr" >&2
        exit 1
    fi
}
dpkg-deb --extract "$work/$deb" "$work/extracted"
check_launcher "$work/extracted/usr/bin/$name"
check_launcher "$work/$image" --appimage-extract-and-run
mv "$work/$deb" "$work/$image" dist/
printf 'Built dist/%s\n' "$deb" "$image"
