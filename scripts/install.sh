#!/bin/sh
# Ultimate Router CLI installer (macOS & Linux)
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/psb-001/ultimaterouter/main/scripts/install.sh | sh
#
# Environment variables:
#   UR_VERSION       Release tag to install (default: latest, e.g. v1.0.0)
#   UR_INSTALL_DIR   Destination directory (default: $HOME/.local/bin)
#   UR_REPO          GitHub repository slug (default: psb-001/ultimaterouter)
#   UR_SKIP_VERIFY   Set to 1 to skip SHA-256 checksum verification (not recommended)

set -eu

UR_REPO="${UR_REPO:-psb-001/ultimaterouter}"
UR_VERSION="${UR_VERSION:-latest}"
UR_INSTALL_DIR="${UR_INSTALL_DIR:-${HOME}/.local/bin}"
UR_SKIP_VERIFY="${UR_SKIP_VERIFY:-0}"

say() {
    printf '%s\n' "$*"
}

warn() {
    printf 'warning: %s\n' "$*" >&2
}

err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || err "required command not found: $1"
}

download() {
    _url="$1"
    _dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 --retry-delay 1 "$_url" -o "$_dest"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$_dest" "$_url"
    else
        err "either 'curl' or 'wget' is required to download release artifacts"
    fi
}

sha256_file() {
    _file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$_file" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$_file" | awk '{print $1}'
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$_file" | awk '{print $NF}'
    else
        err "no SHA-256 tool found (expected sha256sum, shasum, or openssl)"
    fi
}

detect_target() {
    _os="$(uname -s)"
    _arch="$(uname -m)"

    case "$_os" in
        Darwin)
            case "$_arch" in
                arm64 | aarch64) printf '%s' "aarch64-apple-darwin" ;;
                x86_64 | amd64)  printf '%s' "x86_64-apple-darwin" ;;
                *) err "unsupported macOS architecture: ${_arch}" ;;
            esac
            ;;
        Linux)
            case "$_arch" in
                x86_64 | amd64)  printf '%s' "x86_64-unknown-linux-gnu" ;;
                aarch64 | arm64) printf '%s' "aarch64-unknown-linux-gnu" ;;
                *) err "unsupported Linux architecture: ${_arch}" ;;
            esac
            ;;
        MINGW* | MSYS* | CYGWIN*)
            err "Windows detected — download ultimate-router-cli-x86_64-pc-windows-msvc.zip from https://github.com/${UR_REPO}/releases"
            ;;
        *)
            err "unsupported operating system: ${_os}"
            ;;
    esac
}

main() {
    need_cmd uname
    need_cmd tar
    need_cmd mktemp
    need_cmd awk
    need_cmd tr

    TARGET="$(detect_target)"
    ARCHIVE="ultimate-router-cli-${TARGET}.tar.gz"

    if [ "$UR_VERSION" = "latest" ]; then
        BASE_URL="https://github.com/${UR_REPO}/releases/latest/download"
        VERSION_LABEL="latest"
    else
        case "$UR_VERSION" in
            v*) TAG="$UR_VERSION" ;;
            *)  TAG="v${UR_VERSION}" ;;
        esac
        BASE_URL="https://github.com/${UR_REPO}/releases/download/${TAG}"
        VERSION_LABEL="$TAG"
    fi

    TMPDIR="$(mktemp -d)"
    trap 'rm -rf "$TMPDIR"' EXIT INT TERM

    ARCHIVE_PATH="${TMPDIR}/${ARCHIVE}"
    CHECKSUMS_PATH="${TMPDIR}/SHA256SUMS.txt"

    say "Installing Ultimate Router (${VERSION_LABEL}) for ${TARGET}..."
    say "  Downloading ${ARCHIVE}..."
    download "${BASE_URL}/${ARCHIVE}" "${ARCHIVE_PATH}" \
        || err "failed to download ${BASE_URL}/${ARCHIVE}"

    if [ "$UR_SKIP_VERIFY" != "1" ]; then
        say "  Verifying SHA-256 checksum..."
        download "${BASE_URL}/SHA256SUMS.txt" "${CHECKSUMS_PATH}" \
            || err "failed to download ${BASE_URL}/SHA256SUMS.txt"

        EXPECTED_SUM="$(awk -v name="$ARCHIVE" '
            {
                file = $2
                sub(/^\*/, "", file)
                sub(/^\.\//, "", file)
                if (file == name) {
                    print $1
                    exit
                }
            }
        ' "$CHECKSUMS_PATH" | tr '[:upper:]' '[:lower:]')"

        [ -n "$EXPECTED_SUM" ] || err "checksum entry for ${ARCHIVE} not found in SHA256SUMS.txt"

        ACTUAL_SUM="$(sha256_file "$ARCHIVE_PATH" | tr '[:upper:]' '[:lower:]')"
        if [ "$ACTUAL_SUM" != "$EXPECTED_SUM" ]; then
            err "SHA-256 mismatch for ${ARCHIVE}: expected ${EXPECTED_SUM}, got ${ACTUAL_SUM}"
        fi
        say "  Checksum verified (${ACTUAL_SUM})."
    else
        warn "skipping SHA-256 checksum verification because UR_SKIP_VERIFY=1"
    fi

    EXTRACT_DIR="${TMPDIR}/extract"
    mkdir -p "$EXTRACT_DIR"
    tar -xzf "$ARCHIVE_PATH" -C "$EXTRACT_DIR"

    [ -f "${EXTRACT_DIR}/ur" ] || err "archive did not contain 'ur' binary"
    [ -f "${EXTRACT_DIR}/ultimaterouter" ] || err "archive did not contain 'ultimaterouter' binary"

    mkdir -p "$UR_INSTALL_DIR"
    cp "${EXTRACT_DIR}/ur" "${UR_INSTALL_DIR}/ur"
    cp "${EXTRACT_DIR}/ultimaterouter" "${UR_INSTALL_DIR}/ultimaterouter"
    chmod 755 "${UR_INSTALL_DIR}/ur" "${UR_INSTALL_DIR}/ultimaterouter"

    say ""
    say "Installed Ultimate Router to ${UR_INSTALL_DIR}:"
    say "  - ${UR_INSTALL_DIR}/ur"
    say "  - ${UR_INSTALL_DIR}/ultimaterouter"

    case ":${PATH}:" in
        *":${UR_INSTALL_DIR}:"*)
            ;;
        *)
            say ""
            say "Add ${UR_INSTALL_DIR} to your PATH to run 'ur' from anywhere:"
            say "  export PATH=\"${UR_INSTALL_DIR}:\$PATH\""
            ;;
    esac

    say ""
    if "${UR_INSTALL_DIR}/ur" --version >/dev/null 2>&1; then
        say "Version: $("${UR_INSTALL_DIR}/ur" --version)"
    fi
    say "Get started: ur start"
}

main "$@"
