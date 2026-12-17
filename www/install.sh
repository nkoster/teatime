#!/bin/sh
# Teatime installer for Linux (x86_64 and aarch64)
# Usage:
#   curl -fsSL https://teatime.w3b.net/install.sh | sh
#   curl -fsSL https://teatime.w3b.net/install.sh | sh -s -- --version v0.1.3
set -eu

REPO="${TEATIME_REPO:-nkoster/teatime}"
VERSION="${TEATIME_VERSION:-latest}"
FALLBACK_VERSION="v0.1.3"
PREFIX="${TEATIME_PREFIX:-$HOME/.local}"
INSTALL_DESKTOP=1
DRY_RUN=0

usage() {
    cat <<'EOF'
Teatime installer

Usage:
  install.sh [OPTIONS]

Options:
  --version TAG   Install a specific release tag (e.g. v0.1.3). Default: latest
  --prefix DIR    Install prefix (binaries go in DIR/bin). Default: ~/.local
  --no-desktop    Skip installing the Linux desktop entry and icon
  --dry-run       Print planned actions without downloading or modifying files
  -h, --help      Show this help message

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
        die "Prebuilt curl tarballs currently target Linux. On $OS, build from source: https://github.com/$REPO#run-locally"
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
        ""|*[!0-9A-Za-z._-]*)
            return 1
            ;;
    esac
    return 0
}

download_file() {
    url="$1"
    dest="$2"
    if [ "$DOWNLOADER" = "curl" ]; then
        curl -fsSL --retry 3 --retry-delay 1 -o "$dest" "$url"
    else
        if wget -qO "$dest" "$url"; then
            return 0
        fi
        rm -f "$dest"
        return 1
    fi
}

fetch_text() {
    url="$1"
    if [ "$DOWNLOADER" = "curl" ]; then
        curl -fsSL -H "Accept: application/vnd.github+json" "$url"
    else
        wget -qO- --header="Accept: application/vnd.github+json" "$url"
    fi
}

resolve_newest_tag() {
    api_url="https://api.github.com/repos/${REPO}/releases?per_page=1"
    tag="$(fetch_text "$api_url" 2>/dev/null \
        | tr ',' '\n' \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
        | head -n 1 || true)"
    if [ -n "$tag" ] && validate_version "${tag#v}"; then
        printf '%s\n' "$tag"
        return 0
    fi
    return 1
}

if [ "$VERSION" = "latest" ]; then
    ARCHIVE="teatime-linux-${ARCH}.tar.gz"
    URL="https://github.com/${REPO}/releases/latest/download/${ARCHIVE}"
else
    CLEAN_VER="${VERSION#v}"
    validate_version "$CLEAN_VER" || die "Invalid version string: $VERSION"
    TAG="v${CLEAN_VER}"
    ARCHIVE="teatime-${CLEAN_VER}-linux-${ARCH}.tar.gz"
    URL="https://github.com/${REPO}/releases/download/${TAG}/${ARCHIVE}"
fi

BIN_DIR="${PREFIX}/bin"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"

printf '\n  \033[1mTeatime installer\033[0m  (linux/%s)\n\n' "$ARCH"
log "Source:  $URL"
if [ "$VERSION" = "latest" ]; then
    log "Fallback: newest published release / pre-release from ${REPO} (default ${FALLBACK_VERSION})"
fi
log "Prefix:  $PREFIX"

if [ "$DRY_RUN" -eq 1 ]; then
    log "Dry run complete (no files downloaded or written)."
    exit 0
fi

command -v tar >/dev/null 2>&1 || die "Required command not found: tar"

DOWNLOADER=""
if command -v curl >/dev/null 2>&1; then
    DOWNLOADER="curl"
elif command -v wget >/dev/null 2>&1; then
    DOWNLOADER="wget"
else
    die "Either curl or wget is required to download Teatime"
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT HUP TERM

ARCHIVE_PATH="${TMP_DIR}/${ARCHIVE}"
log "Downloading ${ARCHIVE}..."
if [ "$VERSION" = "latest" ]; then
    if ! download_file "$URL" "$ARCHIVE_PATH" 2>/dev/null; then
        log "No stable latest archive found; checking newest published release..."
        RESOLVED_TAG="$(resolve_newest_tag || true)"
        if [ -z "$RESOLVED_TAG" ]; then
            RESOLVED_TAG="$FALLBACK_VERSION"
        fi
        CLEAN_VER="${RESOLVED_TAG#v}"
        ARCHIVE="teatime-${CLEAN_VER}-linux-${ARCH}.tar.gz"
        URL="https://github.com/${REPO}/releases/download/${RESOLVED_TAG}/${ARCHIVE}"
        ARCHIVE_PATH="${TMP_DIR}/${ARCHIVE}"
        log "Downloading ${ARCHIVE} (${RESOLVED_TAG})..."
        download_file "$URL" "$ARCHIVE_PATH" \
            || die "Download failed. Check https://github.com/${REPO}/releases for available release assets."
    fi
else
    download_file "$URL" "$ARCHIVE_PATH" \
        || die "Download failed. Check https://github.com/${REPO}/releases for available release assets."
fi

EXTRACT_DIR="${TMP_DIR}/extract"
mkdir -p "$EXTRACT_DIR"
tar -xzf "$ARCHIVE_PATH" -C "$EXTRACT_DIR"

PKG_ROOT=""
for candidate in "$EXTRACT_DIR"/teatime-*; do
    if [ -d "$candidate" ] && [ -f "$candidate/bin/teatime" ]; then
        PKG_ROOT="$candidate"
        break
    fi
done
if [ -z "$PKG_ROOT" ] && [ -f "$EXTRACT_DIR/bin/teatime" ]; then
    PKG_ROOT="$EXTRACT_DIR"
fi
[ -n "$PKG_ROOT" ] || die "Unexpected archive layout: bin/teatime not found"

mkdir -p "$BIN_DIR"

# Install atomically via temp copy + mv so replacing a running binary never hits ETXTBSY
install_bin() {
    src="$1"
    name="$2"
    [ -f "$src" ] || die "Missing binary in release archive: $name"
    tmp_target="${BIN_DIR}/.${name}.new.$$"
    cp "$src" "$tmp_target"
    chmod 755 "$tmp_target"
    mv -f "$tmp_target" "${BIN_DIR}/${name}"
}

install_bin "${PKG_ROOT}/bin/teatime" "teatime"
install_bin "${PKG_ROOT}/bin/teatimed" "teatimed"
log "Installed teatime and teatimed to ${BIN_DIR}"

if [ "$INSTALL_DESKTOP" -eq 1 ]; then
    DESKTOP_SRC="${PKG_ROOT}/share/applications/io.teatime.Terminal.desktop"
    ICON_SRC="${PKG_ROOT}/share/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
    if [ -f "$DESKTOP_SRC" ] && [ -f "$ICON_SRC" ]; then
        mkdir -p "${DATA_DIR}/applications" "${DATA_DIR}/icons/hicolor/128x128/apps"
        cp "$DESKTOP_SRC" "${DATA_DIR}/applications/io.teatime.Terminal.desktop"
        cp "$ICON_SRC" "${DATA_DIR}/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
        chmod 644 "${DATA_DIR}/applications/io.teatime.Terminal.desktop" \
            "${DATA_DIR}/icons/hicolor/128x128/apps/io.teatime.Terminal.png"
        log "Installed desktop launcher and icon to ${DATA_DIR}"
    fi
fi

if INSTALLED_VER="$("${BIN_DIR}/teatime" --version 2>/dev/null)"; then
    log "Verified: ${INSTALLED_VER}"
else
    warn "Installed to ${BIN_DIR}, but could not run '${BIN_DIR}/teatime --version' (check required glibc / display libraries)."
fi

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
