#!/usr/bin/env bash
# Build a compressed drag-to-Applications macOS .dmg installer for Ultimate Router.
#
# Usage:
#   ./scripts/package-macos-dmg.sh [OPTIONS]
#
# Options:
#   --app <path>          Path to "Ultimate Router.app" bundle
#                         (default: dist/Ultimate Router.app)
#   --output <path>       Output .dmg file path
#                         (default: dist/UltimateRouter-<version>-aarch64-apple-darwin.dmg)
#   --volume-name <name>  Mounted DMG volume name
#                         (default: "Ultimate Router <version>")
#   -h, --help            Show this help message

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

APP_PATH=""
OUTPUT=""
VOL_NAME=""

usage() {
    sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

require_value() {
    if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        echo "error: option '$1' requires a value" >&2
        usage >&2
        exit 1
    fi
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --app)
            require_value "$@"
            APP_PATH="$2"
            shift 2
            ;;
        --output)
            require_value "$@"
            OUTPUT="$2"
            shift 2
            ;;
        --volume-name)
            require_value "$@"
            VOL_NAME="$2"
            shift 2
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if ! command -v hdiutil >/dev/null 2>&1; then
    echo "error: hdiutil not found (this script must be run on macOS)" >&2
    exit 1
fi

if [ -z "$APP_PATH" ]; then
    APP_PATH="${REPO_ROOT}/dist/Ultimate Router.app"
fi

# Strip any trailing slash so basename resolves the .app bundle name cleanly.
APP_PATH="${APP_PATH%/}"

if [ ! -d "$APP_PATH" ]; then
    echo "error: macOS app bundle not found at: ${APP_PATH}" >&2
    echo "hint: build it first with: ./scripts/package-macos-app.sh" >&2
    exit 1
fi

APP_BASENAME="$(basename "$APP_PATH")"
if [[ "$APP_BASENAME" != *.app ]]; then
    echo "error: --app must point to a .app bundle directory (got: ${APP_PATH})" >&2
    exit 1
fi

if [ ! -f "${APP_PATH}/Contents/Info.plist" ]; then
    echo "error: invalid .app bundle (missing Contents/Info.plist): ${APP_PATH}" >&2
    exit 1
fi

detect_version() {
    local ver=""
    if command -v /usr/libexec/PlistBuddy >/dev/null 2>&1; then
        ver="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "${APP_PATH}/Contents/Info.plist" 2>/dev/null || true)"
    fi
    if [ -z "$ver" ] && [ -f "${REPO_ROOT}/Cargo.toml" ]; then
        ver="$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p;}' "${REPO_ROOT}/Cargo.toml" | head -n 1)"
    fi
    printf '%s' "${ver:-1.0.1}"
}

VERSION="$(detect_version)"

if [ -z "$VOL_NAME" ]; then
    VOL_NAME="Ultimate Router ${VERSION}"
fi

if [ -z "$OUTPUT" ]; then
    OUTPUT="${REPO_ROOT}/dist/UltimateRouter-${VERSION}-aarch64-apple-darwin.dmg"
fi

case "$OUTPUT" in
    *.dmg) ;;
    *)
        echo "error: --output path must end with .dmg (got: ${OUTPUT})" >&2
        exit 1
        ;;
esac

OUTPUT_DIR="$(dirname "$OUTPUT")"
mkdir -p "$OUTPUT_DIR"
OUTPUT_ABS="$(cd "$OUTPUT_DIR" && pwd)/$(basename "$OUTPUT")"

STAGE=""
cleanup() {
    if [ -n "$STAGE" ] && [ -d "$STAGE" ]; then
        rm -rf "$STAGE"
    fi
}
trap cleanup EXIT

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/ur-dmg-stage.XXXXXX")"
chmod 755 "$STAGE"

echo "Staging '${APP_BASENAME}' for DMG volume '${VOL_NAME}'..."
if command -v ditto >/dev/null 2>&1; then
    ditto "$APP_PATH" "${STAGE}/${APP_BASENAME}"
else
    cp -R "$APP_PATH" "${STAGE}/${APP_BASENAME}"
fi

ln -s /Applications "${STAGE}/Applications"

echo "Creating compressed UDZO disk image: ${OUTPUT_ABS}"
hdiutil create \
    -volname "$VOL_NAME" \
    -srcfolder "$STAGE" \
    -ov \
    -format UDZO \
    "$OUTPUT_ABS"

echo "Verifying disk image integrity..."
hdiutil verify "$OUTPUT_ABS"

DMG_HUMAN_SIZE="$(du -h "$OUTPUT_ABS" | awk '{print $1}')"
DMG_BYTES="$(stat -f%z "$OUTPUT_ABS" 2>/dev/null || wc -c < "$OUTPUT_ABS" | tr -d '[:space:]')"

echo ""
echo "Created and verified macOS DMG installer:"
echo "  Path:   ${OUTPUT_ABS}"
echo "  Volume: ${VOL_NAME}"
echo "  Size:   ${DMG_HUMAN_SIZE} (${DMG_BYTES} bytes)"
if command -v shasum >/dev/null 2>&1; then
    DMG_SHA256="$(shasum -a 256 "$OUTPUT_ABS" | awk '{print $1}')"
    echo "  SHA256: ${DMG_SHA256}"
fi
