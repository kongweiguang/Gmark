#!/usr/bin/env bash
# @author kongweiguang
# Verify AppImage extraction and the Debian install/reinstall/uninstall lifecycle.

set -euo pipefail

if [[ $# -ne 3 ]]; then
    echo "Usage: $0 <installer.AppImage> <installer.deb> <expected-version>" >&2
    exit 2
fi
APPIMAGE="$1"
DEB="$2"
EXPECTED="$3"
[[ -f "$APPIMAGE" && -f "$DEB" ]] || { echo "Linux installers are missing" >&2; exit 1; }

TEMPORARY="$(cd "$(mktemp -d)" && pwd -P)"
cleanup() {
    if dpkg-query -W -f='${Status}' gmark 2>/dev/null | grep -q 'install ok installed'; then
        sudo dpkg --purge gmark >/dev/null 2>&1 || true
    fi
    rm -rf "$TEMPORARY"
}
trap cleanup EXIT

cp "$APPIMAGE" "$TEMPORARY/gmark.AppImage"
chmod +x "$TEMPORARY/gmark.AppImage"
(cd "$TEMPORARY" && ./gmark.AppImage --appimage-extract >/dev/null)
APPIMAGE_BIN="$TEMPORARY/squashfs-root/usr/bin/gmark"
APPIMAGE_LIB="$TEMPORARY/squashfs-root/usr/bin/lib"
[[ -x "$APPIMAGE_BIN" ]] || {
    echo "AppImage binary usr/bin/gmark is missing" >&2
    exit 1
}
readelf -d "$APPIMAGE_BIN" | grep -E 'RUNPATH|RPATH' | grep -q '\$ORIGIN/lib' || {
    echo "AppImage binary is missing \$ORIGIN/lib RUNPATH" >&2
    readelf -d "$APPIMAGE_BIN" >&2
    exit 1
}
for soname in libxkbcommon-x11.so.0 libxkbcommon.so.0 libxcb-xkb.so.1; do
    [[ -f "$APPIMAGE_LIB/$soname" ]] || {
        echo "AppImage is missing bundled runtime library $soname" >&2
        exit 1
    }
    ldd "$APPIMAGE_BIN" | grep -F "$soname => $APPIMAGE_LIB/$soname" >/dev/null || {
        echo "AppImage binary did not resolve $soname from bundled $APPIMAGE_LIB" >&2
        ldd "$APPIMAGE_BIN" >&2
        exit 1
    }
done
while IFS= read -r needed; do
    case "$needed" in
        ld-linux-x86-64.so.2|libc.so.6|libm.so.6|libgcc_s.so.1|libpthread.so.0|libdl.so.2|librt.so.1|libxcb.so.1) ;;
        *)
            [[ -f "$APPIMAGE_LIB/$needed" ]] || {
                echo "AppImage binary links non-baseline shared library not bundled in usr/bin/lib: $needed" >&2
                exit 1
            }
            ;;
    esac
done < <(readelf -d "$APPIMAGE_BIN" | sed -n 's/.*(NEEDED).*Shared library: \[\(.*\)\]/\1/p')
version="$($TEMPORARY/squashfs-root/AppRun --version)"
find "$TEMPORARY/squashfs-root" -type f -name sq.version -print -quit | grep -q . || {
    echo "AppImage Velopack manifest is missing" >&2
    exit 1
}
[[ "$version" =~ (^|[[:space:]])$EXPECTED([[:space:]]|$) ]] || {
    echo "AppImage version mismatch: $version" >&2
    exit 1
}

deb_depends="$(dpkg-deb -f "$DEB" Depends)"
for dep in libxcb1 libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1 libvulkan1; do
    [[ "$deb_depends" == *"$dep"* ]] || {
        echo "Debian package Depends is missing $dep: $deb_depends" >&2
        exit 1
    }
done

sudo dpkg -i "$DEB"
version="$(/usr/bin/gmark --version)"
[[ "$version" =~ (^|[[:space:]])$EXPECTED([[:space:]]|$) ]] || {
    echo "Debian package version mismatch: $version" >&2
    exit 1
}
# Reinstall exercises the same path used by package-manager upgrades.
sudo dpkg -i "$DEB"
sudo dpkg --purge gmark
[[ ! -e /usr/bin/gmark ]] || { echo "Debian uninstall left /usr/bin/gmark" >&2; exit 1; }
echo "Linux AppImage and Debian install lifecycle smoke passed"
