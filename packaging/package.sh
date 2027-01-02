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
target_dir="${CARGO_TARGET_DIR:-$repo/target}"
musl_dir_x86_64="${TEATIME_MUSL_X86_64_DIR:-$target_dir/x86_64-unknown-linux-musl/release}"
musl_dir_aarch64="${TEATIME_MUSL_AARCH64_DIR:-$target_dir/aarch64-unknown-linux-musl/release}"
musl_bin_x86_64="${TEATIME_MUSL_X86_64:-$musl_dir_x86_64/teatime}"
musl_bin_aarch64="${TEATIME_MUSL_AARCH64:-$musl_dir_aarch64/teatime}"
require_all_musl="${TEATIME_REQUIRE_ALL_MUSL:-0}"

verify_static_musl_elf() {
    bin=$1
    arch=$2
    case "$arch" in
        x86_64) expected_machine='Advanced Micro Devices X86-64' ;;
        aarch64) expected_machine='AArch64' ;;
        *) printf 'Unsupported musl architecture: %s\n' "$arch" >&2; exit 1 ;;
    esac
    if [ ! -f "$bin" ] || [ -L "$bin" ]; then
        printf 'Missing or invalid musl binary: %s\n' "$bin" >&2
        exit 1
    fi
    header=$(LC_ALL=C readelf --wide -h "$bin")
    elf_machine=$(printf '%s\n' "$header" | awk -F: '/^[[:space:]]*Machine:/ { sub(/^[[:space:]]+/, "", $2); sub(/[[:space:]]+$/, "", $2); print $2 }')
    if [ "$elf_machine" != "$expected_machine" ]; then
        printf 'Unexpected ELF machine for %s: got %s, expected %s\n' "$bin" "$elf_machine" "$expected_machine" >&2
        exit 1
    fi
    segments=$(LC_ALL=C readelf --wide -l "$bin")
    if printf '%s\n' "$segments" | awk '$1 == "INTERP" { found = 1 } END { exit !found }'; then
        printf 'Musl binary %s must not have a PT_INTERP segment\n' "$bin" >&2
        exit 1
    fi
    dynamic=$(LC_ALL=C readelf --wide -d "$bin")
    if printf '%s\n' "$dynamic" | awk '$2 == "(NEEDED)" { found = 1 } END { exit !found }'; then
        printf 'Musl binary %s must not have NEEDED shared library entries\n' "$bin" >&2
        exit 1
    fi
}

stage_linux_musl_payloads() {
    prefix=$1
    for remote_arch in x86_64 aarch64; do
        case "$remote_arch" in
            x86_64) src="$musl_bin_x86_64" ;;
            aarch64) src="$musl_bin_aarch64" ;;
        esac
        if [ -e "$src" ] || [ -L "$src" ]; then
            verify_static_musl_elf "$src" "$remote_arch"
            if [ "$remote_arch" = "$machine" ]; then
                desktop_ver=$("$binaries/teatime" --version)
                musl_ver=$("$src" --version)
                if [ "$musl_ver" != "$desktop_ver" ]; then
                    printf 'Musl client version mismatch: musl=%s desktop=%s\n' "$musl_ver" "$desktop_ver" >&2
                    exit 1
                fi
            fi
            install -d "$prefix/libexec/teatime"
            install -m 755 "$src" "$prefix/libexec/teatime/teatime-linux-$remote_arch"
        elif [ "$require_all_musl" = 1 ]; then
            printf 'Missing required static musl binary for %s: %s\n' "$remote_arch" "$src" >&2
            exit 1
        fi
    done
}

package_linux_musl() {
    case "$machine" in
        x86_64)
            native_musl_dir="$musl_dir_x86_64"
            native_musl_client="$musl_bin_x86_64"
            ;;
        aarch64)
            native_musl_dir="$musl_dir_aarch64"
            native_musl_client="$musl_bin_aarch64"
            ;;
    esac
    native_musl_daemon="$native_musl_dir/teatimed"
    if [ ! -e "$native_musl_client" ] && [ ! -L "$native_musl_client" ] && [ "$require_all_musl" != 1 ]; then
        return 0
    fi
    if [ ! -e "$native_musl_daemon" ] && [ ! -L "$native_musl_daemon" ] && [ "$require_all_musl" != 1 ]; then
        return 0
    fi
    verify_static_musl_elf "$native_musl_client" "$machine"
    verify_static_musl_elf "$native_musl_daemon" "$machine"
    for prog in teatime teatimed; do
        case "$prog" in
            teatime) mbin="$native_musl_client" ;;
            teatimed) mbin="$native_musl_daemon" ;;
        esac
        desktop_ver=$("$binaries/$prog" --version)
        musl_ver=$("$mbin" --version)
        if [ "$musl_ver" != "$desktop_ver" ]; then
            printf 'Musl %s version mismatch: musl=%s desktop=%s\n' "$prog" "$musl_ver" "$desktop_ver" >&2
            exit 1
        fi
    done
    musl_name="teatime-$version-linux-$machine-musl"
    musl_root="$stage/$musl_name"
    install -d "$musl_root/bin" "$musl_root/share/doc/teatime"
    install -m 755 "$native_musl_client" "$musl_root/bin/teatime"
    install -m 755 "$native_musl_daemon" "$musl_root/bin/teatimed"
    install -m 644 "$repo/LICENSE" "$musl_root/share/doc/teatime/copyright"
    tar -C "$stage" -czf "$output/$musl_name.tar.gz" "$musl_name"
    (cd "$output" && sha256sum "$musl_name.tar.gz" > "$musl_name.tar.gz.sha256")
}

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
    if [ "$1" = linux ]; then
        stage_linux_musl_payloads "$stage/$name"
    fi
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
        package_linux_musl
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
