#!/bin/sh
# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

# Build a .deb package from a release archive of the project.
#
#   packaging/src/deb/build-deb.sh <version> <amd64|arm64> <path-to-xepay-linux-*.tar.gz> [output-dir]
#
# Example:
#   packaging/src/deb/build-deb.sh 0.3.0 amd64 xepay-linux-x64.tar.gz dist/
#
# It only repackages the binaries that the release workflow built; it does not compile anything.
# The package creates a "xepay" system user and a data directory /var/lib/xepay, installs the
# systemd unit but does NOT start or enable it, and never deletes the data directory (it holds
# wallet.dat), not even on purge.
# Written without being run; test it on a throw-away machine first.

set -eu

if [ "$#" -lt 3 ]; then
    echo "usage: $0 <version> <amd64|arm64> <release-archive.tar.gz> [output-dir]" >&2
    exit 2
fi

VERSION="$1"
ARCH="$2"
ARCHIVE="$3"
OUT="${4:-.}"

case "$ARCH" in
    amd64|arm64) ;;
    *) echo "architecture must be amd64 or arm64" >&2; exit 2 ;;
esac

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
PKG="$WORK/xepay_${VERSION}_${ARCH}"

mkdir -p "$PKG/DEBIAN" "$PKG/usr/bin" "$PKG/lib/systemd/system" "$PKG/usr/share/doc/xepay" \
    "$PKG/usr/share/man/man1" "$PKG/usr/share/man/man5" \
    "$PKG/usr/share/bash-completion/completions" "$PKG/usr/share/zsh/vendor-completions" \
    "$PKG/usr/share/fish/vendor_completions.d"

# Binaries from the release archive.
tar -xzf "$ARCHIVE" -C "$WORK"
for bin in xepay xepayd xepay-miner xepay-genesis; do
    install -m 0755 "$WORK/$bin" "$PKG/usr/bin/$bin"
done

# systemd unit: the packaged binaries live in /usr/bin.
sed 's#/usr/local/bin/#/usr/bin/#' "$ROOT/contrib/systemd/xepayd.service" > "$PKG/lib/systemd/system/xepayd.service"
chmod 0644 "$PKG/lib/systemd/system/xepayd.service"

install -m 0644 "$ROOT/contrib/xepay.conf.example" "$PKG/usr/share/doc/xepay/xepay.conf.example"
install -m 0644 "$ROOT/LICENSE" "$PKG/usr/share/doc/xepay/copyright"

# Manual pages (compressed, as Debian policy asks) and shell completions.
for page in xepay.1 xepayd.1 xepay-miner.1 xepay-genesis.1; do
    gzip -9n -c "$ROOT/man/src/$page" > "$PKG/usr/share/man/man1/$page.gz"
    chmod 0644 "$PKG/usr/share/man/man1/$page.gz"
done
gzip -9n -c "$ROOT/man/src/xepay.conf.5" > "$PKG/usr/share/man/man5/xepay.conf.5.gz"
chmod 0644 "$PKG/usr/share/man/man5/xepay.conf.5.gz"
for name in xepay xepayd; do
    install -m 0644 "$ROOT/contrib/completions/bash/$name" "$PKG/usr/share/bash-completion/completions/$name"
    install -m 0644 "$ROOT/contrib/completions/zsh/_$name" "$PKG/usr/share/zsh/vendor-completions/_$name"
    install -m 0644 "$ROOT/contrib/completions/fish/$name.fish" "$PKG/usr/share/fish/vendor_completions.d/$name.fish"
done

sed -e "s/@VERSION@/$VERSION/" -e "s/@ARCH@/$ARCH/" "$HERE/control.in" > "$PKG/DEBIAN/control"
install -m 0755 "$HERE/postinst" "$PKG/DEBIAN/postinst"
install -m 0755 "$HERE/prerm" "$PKG/DEBIAN/prerm"

mkdir -p "$OUT"
dpkg-deb --root-owner-group --build "$PKG" "$OUT/xepay_${VERSION}_${ARCH}.deb"
echo "built $OUT/xepay_${VERSION}_${ARCH}.deb"
