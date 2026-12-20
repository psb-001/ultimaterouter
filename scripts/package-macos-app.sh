#!/usr/bin/env bash
# Build the native macOS application bundle ("Ultimate Router.app") for ur-desktop.
#
# Usage:
#   ./scripts/package-macos-app.sh [OPTIONS]
#
# Options:
#   --binary <path>      Path to compiled ur-desktop binary
#   --output-dir <dir>   Output directory (default: dist)
#   --version <ver>      Bundle version string (default: read from Cargo.toml)
#   --icon <path>        Source PNG for AppIcon.icns (default: docs/assets/logo-mark.png)
#   --bundle-id <id>     CFBundleIdentifier (default: com.ultimaterouter.desktop)
#   --archive <name>     Also create a .tar.gz archive in --output-dir
#   -h, --help           Show this help message

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

APP_NAME="Ultimate Router"
EXECUTABLE_NAME="ur-desktop"
BUNDLE_ID="com.ultimaterouter.desktop"
OUTPUT_DIR="${REPO_ROOT}/dist"
ICON_SOURCE="${REPO_ROOT}/docs/assets/logo-mark.png"
BINARY_PATH=""
VERSION=""
ARCHIVE_NAME=""

usage() {
    sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --binary)
            BINARY_PATH="$2"
            shift 2
            ;;
        --output-dir)
            OUTPUT_DIR="$2"
            shift 2
            ;;
        --version)
            VERSION="${2#v}"
            shift 2
            ;;
        --icon)
            ICON_SOURCE="$2"
            shift 2
            ;;
        --bundle-id)
            BUNDLE_ID="$2"
            shift 2
            ;;
        --archive)
            ARCHIVE_NAME="$2"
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

if [ -z "$BINARY_PATH" ]; then
    if [ -f "${REPO_ROOT}/target/aarch64-apple-darwin/release/${EXECUTABLE_NAME}" ]; then
        BINARY_PATH="${REPO_ROOT}/target/aarch64-apple-darwin/release/${EXECUTABLE_NAME}"
    else
        BINARY_PATH="${REPO_ROOT}/target/release/${EXECUTABLE_NAME}"
    fi
fi

if [ ! -f "$BINARY_PATH" ]; then
    echo "error: ur-desktop binary not found at: ${BINARY_PATH}" >&2
    echo "hint: build it first with: cargo build --release -p ur-desktop" >&2
    exit 1
fi

if [ -z "$VERSION" ]; then
    VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p;}' "${REPO_ROOT}/Cargo.toml" | head -n 1)"
    VERSION="${VERSION:-1.0.0}"
fi

APP_DIR="${OUTPUT_DIR}/${APP_NAME}.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"

rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

cp "$BINARY_PATH" "${MACOS_DIR}/${EXECUTABLE_NAME}"
chmod 755 "${MACOS_DIR}/${EXECUTABLE_NAME}"

printf 'APPL????' > "${CONTENTS_DIR}/PkgInfo"

ICON_PLIST_ENTRY=""
TMP_ICON_DIR=""
cleanup() {
    if [ -n "$TMP_ICON_DIR" ] && [ -d "$TMP_ICON_DIR" ]; then
        rm -rf "$TMP_ICON_DIR"
    fi
}
trap cleanup EXIT

if [ -f "$ICON_SOURCE" ]; then
    if command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
        echo "Generating AppIcon.icns from ${ICON_SOURCE}..."
        TMP_ICON_DIR="$(mktemp -d)"
        ICONSET_DIR="${TMP_ICON_DIR}/AppIcon.iconset"
        mkdir -p "$ICONSET_DIR"

        for spec in \
            "16:icon_16x16.png" \
            "32:icon_16x16@2x.png" \
            "32:icon_32x32.png" \
            "64:icon_32x32@2x.png" \
            "128:icon_128x128.png" \
            "256:icon_128x128@2x.png" \
            "256:icon_256x256.png" \
            "512:icon_256x256@2x.png" \
            "512:icon_512x512.png" \
            "1024:icon_512x512@2x.png"
        do
            size="${spec%%:*}"
            filename="${spec#*:}"
            sips -s format png -z "$size" "$size" "$ICON_SOURCE" --out "${ICONSET_DIR}/${filename}" >/dev/null
        done

        iconutil -c icns "$ICONSET_DIR" -o "${RESOURCES_DIR}/AppIcon.icns"
        ICON_PLIST_ENTRY=$'    <key>CFBundleIconFile</key>\n    <string>AppIcon</string>'
    else
        echo "warning: sips/iconutil unavailable; skipping AppIcon.icns generation" >&2
    fi
else
    echo "note: icon source not found at ${ICON_SOURCE}; packaging without custom AppIcon.icns"
fi

cat > "${CONTENTS_DIR}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleExecutable</key>
    <string>${EXECUTABLE_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
${ICON_PLIST_ENTRY}
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.developer-tools</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright © Ultimate Router Contributors. MIT License.</string>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
EOF

# Remove any blank lines introduced when ICON_PLIST_ENTRY is empty, and validate plist on macOS
if command -v plutil >/dev/null 2>&1; then
    plutil -lint "${CONTENTS_DIR}/Info.plist" >/dev/null
fi

if command -v codesign >/dev/null 2>&1; then
    echo "Ad-hoc signing ${APP_DIR}..."
    codesign --force --deep --sign - "$APP_DIR"
    codesign --verify --deep --strict "$APP_DIR"
else
    echo "warning: codesign unavailable; skipping ad-hoc signature" >&2
fi

echo "Created macOS app bundle: ${APP_DIR} (v${VERSION})"

if [ -n "$ARCHIVE_NAME" ]; then
    ARCHIVE_PATH="${OUTPUT_DIR}/${ARCHIVE_NAME}"
    COPYFILE_DISABLE=1 tar -C "$OUTPUT_DIR" -czf "$ARCHIVE_PATH" "${APP_NAME}.app"
    echo "Created release archive: ${ARCHIVE_PATH}"
fi
