#!/usr/bin/env bash
# @author kongweiguang

set -euo pipefail

# Rationale: derive the Rust target triple from host OS and architecture by default, reducing boilerplate parameters for local development and CI invocations.
detect_target() {
    local os arch
    os="$(uname -s)"
    arch="$(uname -m)"
    case "${os}:${arch}" in
        Darwin:arm64 | Darwin:aarch64)
            printf '%s\n' 'aarch64-apple-darwin'
            ;;
        Darwin:x86_64 | Darwin:amd64)
            printf '%s\n' 'x86_64-apple-darwin'
            ;;
        Linux:x86_64 | Linux:amd64)
            printf '%s\n' 'x86_64-unknown-linux-gnu'
            ;;
        Linux:aarch64 | Linux:arm64)
            printf '%s\n' 'aarch64-unknown-linux-gnu'
            ;;
        *)
            echo "Unsupported host platform for automatic PDFium target detection: ${os} ${arch}" >&2
            exit 1
            ;;
    esac
}

# Rationale: the pinned version default keeps builds reproducible while accepting PDFIUM_VERSION or an explicit argument override, validated as a plain version number.
resolve_version() {
    local raw="${1:-${PDFIUM_VERSION:-7881}}"
    raw="${raw#chromium/}"
    if [[ ! "$raw" =~ ^[0-9]+$ ]]; then
        echo "Invalid PDFium version '${raw}'. Expected a Chromium build number such as '7881'." >&2
        exit 1
    fi
    printf '%s\n' "$raw"
}

# Rationale: explicitly map the target triple to pdfium-binaries archive and dynamic library paths, avoiding wrong binaries in cross-platform packaging.
resolve_target_spec() {
    local target="$1"
    case "$target" in
        aarch64-apple-darwin)
            ASSET_NAME='pdfium-mac-arm64.tgz'
            ARCHIVE_LIB_PATH='lib/libpdfium.dylib'
            OUTPUT_LIB_NAME='libpdfium.dylib'
            ;;
        x86_64-apple-darwin)
            ASSET_NAME='pdfium-mac-x64.tgz'
            ARCHIVE_LIB_PATH='lib/libpdfium.dylib'
            OUTPUT_LIB_NAME='libpdfium.dylib'
            ;;
        x86_64-unknown-linux-gnu)
            ASSET_NAME='pdfium-linux-x64.tgz'
            ARCHIVE_LIB_PATH='lib/libpdfium.so'
            OUTPUT_LIB_NAME='libpdfium.so'
            ;;
        aarch64-unknown-linux-gnu)
            ASSET_NAME='pdfium-linux-arm64.tgz'
            ARCHIVE_LIB_PATH='lib/libpdfium.so'
            OUTPUT_LIB_NAME='libpdfium.so'
            ;;
        *)
            echo "Unsupported PDFium target '${target}'." >&2
            echo "Supported targets: aarch64-apple-darwin, x86_64-apple-darwin, x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu" >&2
            exit 1
            ;;
    esac
}

# Rationale: prefer curl and fall back to wget when missing, staying compatible with minimal Linux container environments.
download_file() {
    local url="$1"
    local output="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 --output "$output" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$output" "$url"
    else
        echo "Either curl or wget is required to download PDFium binaries." >&2
        exit 1
    fi
}

TARGET=''
EXPLICIT_VERSION=''
FORCE=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --target | -t)
            [[ $# -ge 2 ]] || { echo "Missing value for $1" >&2; exit 2; }
            TARGET="$2"
            shift 2
            ;;
        --version | -v)
            [[ $# -ge 2 ]] || { echo "Missing value for $1" >&2; exit 2; }
            EXPLICIT_VERSION="$2"
            shift 2
            ;;
        --force | -f)
            FORCE=1
            shift
            ;;
        -h | --help)
            echo "Usage: $0 [--target <triple>] [--version <chromium-build>] [--force]"
            exit 0
            ;;
        -*)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
        *)
            if [[ -z "$TARGET" ]]; then
                TARGET="$1"
                shift
            else
                echo "Unexpected argument: $1" >&2
                exit 2
            fi
            ;;
    esac
done

if [[ -z "$TARGET" ]]; then
    TARGET="$(detect_target)"
fi

VERSION="$(resolve_version "$EXPLICIT_VERSION")"
resolve_target_spec "$TARGET"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST_DIR="$ROOT/vendor/pdfium/$TARGET"
DEST_LIB="$DEST_DIR/$OUTPUT_LIB_NAME"
DEST_LICENSE="$DEST_DIR/LICENSE.pdfium"

if [[ "$FORCE" -eq 0 && -s "$DEST_LIB" && -s "$DEST_LICENSE" ]]; then
    echo "PDFium already present at $DEST_DIR (skipping download; pass --force to refresh)."
    exit 0
fi

command -v tar >/dev/null 2>&1 || {
    echo "tar is required to extract PDFium archives." >&2
    exit 1
}

TEMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/gmark-pdfium.XXXXXX")"
cleanup() {
    rm -rf "$TEMP_DIR"
}
trap cleanup EXIT

ARCHIVE_PATH="$TEMP_DIR/$ASSET_NAME"
EXTRACT_DIR="$TEMP_DIR/extract"
mkdir -p "$EXTRACT_DIR"

DOWNLOAD_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F${VERSION}/${ASSET_NAME}"
echo "Downloading PDFium chromium/${VERSION} for ${TARGET} from ${DOWNLOAD_URL} ..."
download_file "$DOWNLOAD_URL" "$ARCHIVE_PATH"

tar -xzf "$ARCHIVE_PATH" -C "$EXTRACT_DIR"

EXTRACTED_LIB="$EXTRACT_DIR/$ARCHIVE_LIB_PATH"
EXTRACTED_LICENSE="$EXTRACT_DIR/LICENSE"
[[ -f "$EXTRACTED_LIB" ]] || {
    echo "Expected library missing from archive: $ARCHIVE_LIB_PATH" >&2
    exit 1
}
[[ -f "$EXTRACTED_LICENSE" ]] || {
    echo "Expected LICENSE file missing from archive." >&2
    exit 1
}

mkdir -p "$DEST_DIR"
cp "$EXTRACTED_LIB" "$DEST_LIB"
cp "$EXTRACTED_LICENSE" "$DEST_LICENSE"

echo "Installed PDFium chromium/${VERSION} to ${DEST_DIR} (${OUTPUT_LIB_NAME}, LICENSE.pdfium)."
