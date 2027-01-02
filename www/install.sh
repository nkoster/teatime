#!/bin/sh
# Teatime installer for Linux (x86_64 and aarch64)
# Usage:
#   curl -fsSL https://teatime.w3b.net/install.sh | sh
#   curl -fsSL https://teatime.w3b.net/install.sh | sh -s -- --version TAG
set -eu

REPO="${TEATIME_REPO:-nkoster/teatime}"
VERSION="${TEATIME_VERSION:-latest}"
PREFIX="${TEATIME_PREFIX:-$HOME/.local}"
INSTALL_DESKTOP=1
HEADLESS=0
DRY_RUN=0

usage() {
    cat <<'EOF'
Teatime installer

Usage:
  install.sh [OPTIONS]

Options:
  --version TAG   Select a tag, including a pre-release (default: latest stable)
  --prefix DIR    Install prefix (binaries go in DIR/bin). Default: ~/.local
  --headless      Install the static headless musl archive (no desktop files)
  --no-desktop    Skip installing the Linux desktop entry and icon
  --dry-run       Print URLs and prefix without downloading or modifying files
  -h, --help      Show this help message

The archive needs a matching .sha256 file and both programs must support
--version. Use direct downloads for legacy releases through v0.1.5.
Download or verification errors stop installation without switching channels.
On replacement errors the installer attempts to restore previous files.
Replacing files leaves a running daemon and its sessions in place.

Environment variables:
  TEATIME_VERSION Same as --version
  TEATIME_PREFIX  Same as --prefix
  TEATIME_REPO    GitHub repository slug (default: nkoster/teatime)
EOF
}

log() {
    printf '  \033[32m>\033[0m %s\n' "$1"
}

warn() {
    printf '  \033[33m!\033[0m %s\n' "$1" >&2
}

die() {
    printf '  \033[31mx\033[0m %s\n' "$1" >&2
    exit 1
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || die "--version requires an argument"
            VERSION="$2"
            shift 2
            ;;
        --version=*)
            VERSION="${1#--version=}"
            shift
            ;;
        --prefix)
            [ "$#" -ge 2 ] || die "--prefix requires an argument"
            PREFIX="$2"
            shift 2
            ;;
        --prefix=*)
            PREFIX="${1#--prefix=}"
            shift
            ;;
        --headless)
            HEADLESS=1
            INSTALL_DESKTOP=0
            shift
            ;;
        --no-desktop)
            INSTALL_DESKTOP=0
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "Unknown option: $1 (try --help)"
            ;;
    esac
done

OS="$(uname -s)"
case "$OS" in
    Linux) ;;
    Darwin|FreeBSD)
        die "This installer targets Linux. Builds on $OS are unverified. See https://github.com/$REPO/blob/master/docs/packaging.md#support-matrix"
        ;;
    *)
        die "Unsupported operating system: $OS"
        ;;
esac

RAW_ARCH="$(uname -m)"
case "$RAW_ARCH" in
    x86_64|amd64) ARCH="x86_64" ;;
    aarch64|arm64) ARCH="aarch64" ;;
    *)
        die "Unsupported architecture: $RAW_ARCH (supported: x86_64, aarch64)"
        ;;
esac

validate_version() {
    case "$1" in
        ""|*[!0-9A-Za-z.-]*) return 1 ;;
    esac
    printf '%s\n' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'
}

download_file() {
    if [ "$DOWNLOADER" = "curl" ]; then
        curl -fsSL --retry 3 --retry-delay 1 -o "$2" "$1"
    else
        wget -qO "$2" "$1"
    fi
}

ARCHIVE_SUFFIX=""
if [ "$HEADLESS" -eq 1 ]; then
    ARCHIVE_SUFFIX="-musl"
fi

if [ "$VERSION" = "latest" ]; then
    ARCHIVE="teatime-linux-${ARCH}${ARCHIVE_SUFFIX}.tar.gz"
    URL="https://github.com/${REPO}/releases/latest/download/${ARCHIVE}"
else
    CLEAN_VER="${VERSION#v}"
    validate_version "$CLEAN_VER" || die "Invalid version string: $VERSION"
    ARCHIVE="teatime-${CLEAN_VER}-linux-${ARCH}${ARCHIVE_SUFFIX}.tar.gz"
    URL="https://github.com/${REPO}/releases/download/v${CLEAN_VER}/${ARCHIVE}"
fi

[ -n "$PREFIX" ] || die "Empty install prefix"
BIN_DIR="${PREFIX}/bin"
LIBEXEC_DIR="${PREFIX}/libexec/teatime"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
DESKTOP="$DATA_DIR/applications/io.teatime.Terminal.desktop"
ICON="$DATA_DIR/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
EXTRA_ICON_RELS="16x16/apps/io.teatime.Terminal.png 22x22/apps/io.teatime.Terminal.png 24x24/apps/io.teatime.Terminal.png 32x32/apps/io.teatime.Terminal.png 48x48/apps/io.teatime.Terminal.png 64x64/apps/io.teatime.Terminal.png 256x256/apps/io.teatime.Terminal.png 512x512/apps/io.teatime.Terminal.png scalable/apps/io.teatime.Terminal.svg"

printf '\n  \033[1mTeatime installer\033[0m  (linux/%s)\n\n' "$ARCH"
log "Source:  $URL"
log "SHA-256: $URL.sha256"
log "Prefix:  $PREFIX"

if [ "$DRY_RUN" -eq 1 ]; then
    log "Dry run complete (no files downloaded or written)."
    exit 0
fi

for tool in tar sha256sum flock; do
    command -v "$tool" >/dev/null 2>&1 || die "Required command not found: $tool"
done
if command -v curl >/dev/null 2>&1; then
    DOWNLOADER="curl"
elif command -v wget >/dev/null 2>&1; then
    DOWNLOADER="wget"
else
    die "Either curl or wget is required to download Teatime"
fi

# Each new file and backup lives on the destination filesystem. Hard links
# preserve the old inode even when the executable is running or is a symlink.
prepare() {
    src=$1
    dest=$2
    stage=$3
    mode=$4
    [ -f "$src" ] && [ ! -L "$src" ] || die "Missing or invalid package file: $src"
    if [ -L "$dest" ] || [ -f "$dest" ]; then
        ln -P -- "$dest" "$stage/old"
    elif [ -e "$dest" ]; then
        die "Cannot replace non-file: $dest"
    fi
    cp -- "$src" "$stage/new"
    chmod "$mode" "$stage/new"
}

finish_file() {
    stage=$1
    dest=$2
    [ -n "$stage" ] || return 0
    # A missing staged file during commit means rename succeeded, even if a
    # signal arrived before the shell could record that success.
    if [ "$COMMITTING" = 1 ] && [ ! -e "$stage/new" ]; then
        if [ -e "$stage/old" ] || [ -L "$stage/old" ]; then
            if ! mv -fT -- "$stage/old" "$dest"; then
                warn "Restore $dest manually from $stage/old"
                return 1
            fi
        else
            rm -f -- "$dest" || return 1
        fi
    fi
    rm -rf -- "$stage"
}

cleanup() {
    status=$?
    trap - EXIT
    trap '' INT HUP TERM PIPE
    if [ -n "${TMP_DIR:-}" ]; then
        idx=0
        for rel in $EXTRA_ICON_RELS; do
            idx=$((idx + 1))
            if [ -f "$TMP_DIR/extra-stage.$idx" ]; then
                IFS= read -r stage_dir < "$TMP_DIR/extra-stage.$idx" || stage_dir=
                finish_file "$stage_dir" "$DATA_DIR/icons/hicolor/$rel" || status=1
            fi
        done
    fi
    finish_file "$ICON_STAGE" "$ICON" || status=1
    finish_file "$DESKTOP_STAGE" "$DESKTOP" || status=1
    finish_file "$REMOTE_AARCH64_STAGE" "$LIBEXEC_DIR/teatime-linux-aarch64" || status=1
    finish_file "$REMOTE_X86_64_STAGE" "$LIBEXEC_DIR/teatime-linux-x86_64" || status=1
    finish_file "$DAEMON_STAGE" "$BIN_DIR/teatimed" || status=1
    finish_file "$CLIENT_STAGE" "$BIN_DIR/teatime" || status=1
    rm -rf -- "$TMP_DIR"
    exit "$status"
}

COMMITTING=0
CLIENT_STAGE=
DAEMON_STAGE=
REMOTE_X86_64_STAGE=
REMOTE_AARCH64_STAGE=
DESKTOP_STAGE=
ICON_STAGE=
TMP_DIR="$(mktemp -d)"
trap cleanup EXIT
trap 'exit 1' INT HUP TERM PIPE

log "Downloading $ARCHIVE..."
download_file "$URL" "$TMP_DIR/archive" \
    || die "Download failed. Check the release assets or select a tag with --version."
download_file "$URL.sha256" "$TMP_DIR/checksum" \
    || die "Missing SHA-256 file. For older packages, use the direct downloads."

# The latest alias preserves the versioned filename in the checksum. Never
# pass a downloaded filename to sha256sum --check or use it as a path.
read -r expected filename < "$TMP_DIR/checksum" || die "Invalid SHA-256 file"
actual=$(sha256sum < "$TMP_DIR/archive")
[ "${actual%% *}" = "$expected" ] || die "Archive checksum mismatch"
release=${filename#teatime-}
release=${release%-linux-"$ARCH""$ARCHIVE_SUFFIX".tar.gz}
validate_version "$release" && [ "$filename" = "teatime-$release-linux-$ARCH$ARCHIVE_SUFFIX.tar.gz" ] \
    || die "Invalid release filename or architecture"
if [ "$VERSION" = latest ]; then
    case "$release" in
        *-*) die "Pre-releases require an explicit --version tag" ;;
    esac
elif [ "$release" != "$CLEAN_VER" ]; then
    die "Expected v$CLEAN_VER, received v$release"
fi

EXTRACT_DIR="$TMP_DIR/extract"
mkdir "$EXTRACT_DIR"
tar -xzf "$TMP_DIR/archive" -C "$EXTRACT_DIR"
PKG_ROOT="$EXTRACT_DIR/${filename%.tar.gz}"
[ -d "$PKG_ROOT" ] && [ ! -L "$PKG_ROOT" ] && [ ! -L "$PKG_ROOT/bin" ] \
    || die "Unexpected archive layout"

mkdir -p -- "$BIN_DIR"
# Serialize cooperating installers through cleanup, including rollback.
exec 9< "$BIN_DIR"
flock -n 9 || die "Cannot lock $BIN_DIR for installation"
CLIENT_STAGE=$(mktemp -d "$BIN_DIR/.teatime.XXXXXXXX")
DAEMON_STAGE=$(mktemp -d "$BIN_DIR/.teatimed.XXXXXXXX")
prepare "$PKG_ROOT/bin/teatime" "$BIN_DIR/teatime" "$CLIENT_STAGE" 755
prepare "$PKG_ROOT/bin/teatimed" "$BIN_DIR/teatimed" "$DAEMON_STAGE" 755

client=$("$CLIENT_STAGE/new" --version </dev/null) || die "Cannot run staged teatime"
daemon=$("$DAEMON_STAGE/new" --version </dev/null) || die "Cannot run staged teatimed"
wire=${client##* }
case "$wire" in
    ""|*[!0-9]*) die "Invalid client protocol version" ;;
esac
[ "$client" = "teatime $release protocol $wire" ] && \
    [ "$daemon" = "teatimed $release protocol $wire" ] \
    || die "Client and daemon must match v$release and use the same protocol"

if [ "$HEADLESS" -eq 0 ]; then
    [ ! -L "$PKG_ROOT/libexec" ] && [ ! -L "$PKG_ROOT/libexec/teatime" ] \
        || die "Unexpected archive layout"
    for remote_arch in x86_64 aarch64; do
        src="$PKG_ROOT/libexec/teatime/teatime-linux-$remote_arch"
        if [ -e "$src" ] || [ -L "$src" ]; then
            mkdir -p -- "$LIBEXEC_DIR"
            stage_dir=$(mktemp -d "$LIBEXEC_DIR/.teatime.XXXXXXXX")
            case "$remote_arch" in
                x86_64) REMOTE_X86_64_STAGE="$stage_dir" ;;
                aarch64) REMOTE_AARCH64_STAGE="$stage_dir" ;;
            esac
            prepare "$src" "$LIBEXEC_DIR/teatime-linux-$remote_arch" "$stage_dir" 755
            if [ "$remote_arch" = "$ARCH" ]; then
                remote_client=$("$stage_dir/new" --version </dev/null) \
                    || die "Cannot run staged remote payload for $remote_arch"
                [ "$remote_client" = "teatime $release protocol $wire" ] \
                    || die "Bundled remote payload for $remote_arch must match v$release (protocol $wire)"
            fi
        fi
    done
fi

if [ "$INSTALL_DESKTOP" -eq 1 ]; then
    mkdir -p -- "${DESKTOP%/*}" "${ICON%/*}"
    DESKTOP_STAGE=$(mktemp -d "${DESKTOP%/*}/.teatime.XXXXXXXX")
    ICON_STAGE=$(mktemp -d "${ICON%/*}/.teatime.XXXXXXXX")
    prepare "$PKG_ROOT/share/applications/${DESKTOP##*/}" "$DESKTOP" "$DESKTOP_STAGE" 644
    prepare "$PKG_ROOT/share/icons/hicolor/128x128/apps/${ICON##*/}" "$ICON" "$ICON_STAGE" 644
    idx=0
    for rel in $EXTRA_ICON_RELS; do
        idx=$((idx + 1))
        src="$PKG_ROOT/share/icons/hicolor/$rel"
        [ -f "$src" ] || continue
        dest="$DATA_DIR/icons/hicolor/$rel"
        mkdir -p -- "${dest%/*}"
        stage_dir=$(mktemp -d "${dest%/*}/.teatime.XXXXXXXX")
        printf '%s\n' "$stage_dir" > "$TMP_DIR/extra-stage.$idx"
        prepare "$src" "$dest" "$stage_dir" 644
    done
fi

# Parse the whole replacement sequence before starting it when piped to sh.
{
    COMMITTING=1
    mv -fT -- "$CLIENT_STAGE/new" "$BIN_DIR/teatime"
    mv -fT -- "$DAEMON_STAGE/new" "$BIN_DIR/teatimed"
    if [ -n "$REMOTE_X86_64_STAGE" ]; then
        mv -fT -- "$REMOTE_X86_64_STAGE/new" "$LIBEXEC_DIR/teatime-linux-x86_64"
    fi
    if [ -n "$REMOTE_AARCH64_STAGE" ]; then
        mv -fT -- "$REMOTE_AARCH64_STAGE/new" "$LIBEXEC_DIR/teatime-linux-aarch64"
    fi
    if [ "$INSTALL_DESKTOP" -eq 1 ]; then
        mv -fT -- "$DESKTOP_STAGE/new" "$DESKTOP"
        mv -fT -- "$ICON_STAGE/new" "$ICON"
        idx=0
        for rel in $EXTRA_ICON_RELS; do
            idx=$((idx + 1))
            [ -f "$TMP_DIR/extra-stage.$idx" ] || continue
            IFS= read -r stage_dir < "$TMP_DIR/extra-stage.$idx"
            mv -fT -- "$stage_dir/new" "$DATA_DIR/icons/hicolor/$rel"
        done
    fi
    COMMITTING=0
}
log "Installed teatime and teatimed v$release (protocol $wire) to $BIN_DIR"

case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *)
        printf '\n'
        warn "${BIN_DIR} is not currently in your PATH."
        printf '    Add this to your shell profile (~/.bashrc or ~/.zshrc):\n'
        printf '      export PATH="%s:$PATH"\n' "$BIN_DIR"
        ;;
esac

printf '\n  \033[1;32mReady!\033[0m Run \033[1mteatime\033[0m to open the app, or \033[1mteatime new dev\033[0m for a persistent session.\n\n'
