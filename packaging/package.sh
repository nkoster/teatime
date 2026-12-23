#!/bin/sh
set -eu

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
binaries=${1:-"$repo/target/release"}
output=${2:-"$repo/target/packages"}
mkdir -p "$output"
output=$(CDPATH='' cd -- "$output" && pwd)
version=$("$binaries/teatime" --version | awk '$1 == "teatime" {print $2}')
case "$version" in
    ""|*[!0-9.]*) printf 'Invalid release version: %s\n' "$version" >&2; exit 1 ;;
esac
machine=$(uname -m)
case "$machine" in
    amd64) machine=x86_64 ;;
    arm64) machine=aarch64 ;;
esac
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
desktop="$repo/packaging/linux"

stage_unix() {
    prefix=$1
    install -d "$prefix/bin" "$prefix/share/applications" \
        "$prefix/share/icons/hicolor/128x128/apps" \
        "$prefix/share/icons/hicolor/scalable/apps" \
        "$prefix/share/doc/teatime"
    install -m 755 "$binaries/teatime" "$binaries/teatimed" "$prefix/bin"
    install -m 644 "$desktop/io.teatime.Terminal.desktop" "$prefix/share/applications"
    install -m 644 "$desktop/io.teatime.Terminal.png" "$prefix/share/icons/hicolor/128x128/apps"
    install -m 644 "$desktop/io.teatime.Terminal.svg" "$prefix/share/icons/hicolor/scalable/apps"
    for size in 16 22 24 32 48 64 256 512; do
        install -d "$prefix/share/icons/hicolor/${size}x${size}/apps"
        install -m 644 "$desktop/icons/${size}x${size}/io.teatime.Terminal.png" \
            "$prefix/share/icons/hicolor/${size}x${size}/apps"
    done
    install -m 644 "$repo/LICENSE" "$prefix/share/doc/teatime/copyright"
}

package_unix() {
    name="teatime-$version-$1-$machine"
    stage_unix "$stage/$name"
    tar -C "$stage" -czf "$output/$name.tar.gz" "$name"
}

case "$(uname -s)" in
    Linux)
        case "$machine" in
            x86_64) deb_arch=amd64 ;;
            aarch64) deb_arch=arm64 ;;
            *) printf 'Unsupported package architecture: %s\n' "$machine" >&2; exit 1 ;;
        esac
        # Version needs include weak references, which may only produce a loader warning.
        version_needs=$(LC_ALL=C readelf --wide --version-info "$binaries/teatime" "$binaries/teatimed")
        glibc_min=$(printf '%s\n' "$version_needs" | sed -n \
            -e 's/.*Name: GLIBC_\([0-9][0-9.]*\) .*/\1/p' \
            -e '/Name: GLIBC_ABI_DT_RELR /s/.*/2.36/p' | sort -V | tail -n 1)
        if [ -z "$glibc_min" ]; then
            printf 'Could not determine glibc requirements for the Linux binaries\n' >&2
            exit 1
        fi
        if dpkg --compare-versions "$glibc_min" lt 2.35; then
            glibc_min=2.35
        fi
        package_unix linux
        (cd "$output" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
        root="$stage/deb"
        install -d "$root/DEBIAN"
        mv "$stage/$name" "$root/usr"
        cat > "$root/DEBIAN/control" <<CONTROL
Package: teatime
Version: $version
Section: utils
Priority: optional
Architecture: $deb_arch
Maintainer: Teatime contributors <nkoster@users.noreply.github.com>
Depends: libc6 (>= $glibc_min), libgcc-s1, libegl1, libgl1, libfontconfig1, libfreetype6, libharfbuzz0b, libwayland-client0, libx11-6, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libxrandr2
Recommends: openssh-client
Homepage: https://github.com/nkoster/teatime
Description: Native terminal emulator and persistent session multiplexer
 Teatime runs shells in a headless daemon and attaches local or SSH clients
 to named sessions with terminal history and split panes.
CONTROL
        dpkg-deb --root-owner-group --build "$root" "$output/teatime_${version}_${deb_arch}.deb"
        ;;
    Darwin)
        app="$stage/Teatime.app"
        install -d "$app/Contents/MacOS" "$app/Contents/Resources" "$stage/Teatime.iconset"
        install -m 755 "$binaries/teatime" "$binaries/teatimed" "$app/Contents/MacOS"
        install -m 644 "$repo/LICENSE" "$app/Contents/Resources/LICENSE"
        sed "s/@VERSION@/$version/g" "$repo/packaging/macos/Info.plist" > "$app/Contents/Info.plist"
        install -m 644 "$desktop/icons/16x16/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_16x16.png"
        install -m 644 "$desktop/icons/32x32/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_16x16@2x.png"
        install -m 644 "$desktop/icons/32x32/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_32x32.png"
        install -m 644 "$desktop/icons/64x64/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_32x32@2x.png"
        install -m 644 "$desktop/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_128x128.png"
        install -m 644 "$desktop/icons/256x256/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_128x128@2x.png"
        install -m 644 "$desktop/icons/256x256/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_256x256.png"
        install -m 644 "$desktop/icons/512x512/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_256x256@2x.png"
        install -m 644 "$desktop/icons/512x512/io.teatime.Terminal.png" "$stage/Teatime.iconset/icon_512x512.png"
        sips -z 1024 1024 "$desktop/icons/512x512/io.teatime.Terminal.png" \
            --out "$stage/Teatime.iconset/icon_512x512@2x.png" >/dev/null
        iconutil -c icns -o "$app/Contents/Resources/Teatime.icns" "$stage/Teatime.iconset"
        plutil -lint "$app/Contents/Info.plist"
        codesign --force --sign - "$app/Contents/MacOS/teatimed"
        codesign --force --sign - "$app"
        codesign --verify --deep --strict "$app"
        ditto -c -k --keepParent "$app" "$output/teatime-$version-macos-$machine.zip"
        ;;
    FreeBSD)
        package_unix freebsd
        sh "$repo/packaging/freebsd/port.sh" "$version" "$output"
        ;;
    *)
        printf 'Unsupported packaging OS: %s\n' "$(uname -s)" >&2
        exit 1
        ;;
esac
