#!/bin/sh
# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

# Fill in the SHA-256 placeholders of the Homebrew formula, the Scoop manifest and the winget
# installer manifest from the .sha256 files that the release workflow publishes.
#
#   packaging/src/update-checksums.sh 0.3.0
#
# It also sets the version in these files. Run it after the GitHub release exists. It edits the
# files in place; review the result with "git diff" before you publish anything.
# Written without being run; test it first.

set -eu

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <version>   (for example 0.3.0)" >&2
    exit 2
fi

VERSION="$1"
BASE="https://github.com/xepay-project/xepay/releases/download/v$VERSION"
HERE="$(cd "$(dirname "$0")" && pwd)"

fetch_sum() {
    # The .sha256 file contains "<hash>  <file name>"; keep only the hash.
    curl -fsSL "$BASE/$1.sha256" | awk '{print $1}'
}

LINUX_X64="$(fetch_sum xepay-linux-x64.tar.gz)"
LINUX_ARM64="$(fetch_sum xepay-linux-arm64.tar.gz)"
MACOS_X64="$(fetch_sum xepay-macos-x64.tar.gz)"
MACOS_ARM64="$(fetch_sum xepay-macos-arm64.tar.gz)"
WINDOWS_X64="$(fetch_sum xepay-windows-x64.zip)"

for value in "$LINUX_X64" "$LINUX_ARM64" "$MACOS_X64" "$MACOS_ARM64" "$WINDOWS_X64"; do
    case "$value" in
        *[!0-9a-f]*|'') echo "a checksum is missing or not a hex string; nothing was changed" >&2; exit 1 ;;
    esac
    if [ "${#value}" -ne 64 ]; then
        echo "a checksum does not have 64 characters; nothing was changed" >&2
        exit 1
    fi
done

sed -i.bak \
    -e "s/@SHA256_LINUX_X64@/$LINUX_X64/" \
    -e "s/@SHA256_LINUX_ARM64@/$LINUX_ARM64/" \
    -e "s/@SHA256_MACOS_X64@/$MACOS_X64/" \
    -e "s/@SHA256_MACOS_ARM64@/$MACOS_ARM64/" \
    -e "s/^  version \".*\"/  version \"$VERSION\"/" \
    "$HERE/homebrew/xepay.rb"

sed -i.bak \
    -e "s/@SHA256_WINDOWS_X64@/$WINDOWS_X64/" \
    -e "s#download/v[0-9.]*/#download/v$VERSION/#" \
    -e "s/\"version\": \".*\"/\"version\": \"$VERSION\"/" \
    "$HERE/scoop/xepay.json"

for f in "$HERE"/winget/*.yaml; do
    sed -i.bak \
        -e "s/@SHA256_WINDOWS_X64@/$WINDOWS_X64/" \
        -e "s#download/v[0-9.]*/#download/v$VERSION/#" \
        -e "s/^PackageVersion: .*/PackageVersion: $VERSION/" \
        "$f"
done

find "$HERE" -name '*.bak' -delete
echo "checksums and version updated to $VERSION"
