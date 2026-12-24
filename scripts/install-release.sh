#!/bin/sh
set -eu

VERSION=2.5.1
REPOSITORY=https://github.com/Karmanya03/RusmuX
OS=$(uname -s)
ARCH=$(uname -m)
case "$OS:$ARCH" in
    Linux:x86_64)
        if getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
            PLATFORM=linux-x86_64-gnu
        else
            PLATFORM=linux-x86_64-musl
        fi
        ;;
    Linux:aarch64|Linux:arm64) PLATFORM=linux-aarch64-gnu ;;
    Darwin:arm64|Darwin:aarch64) PLATFORM=macos-aarch64 ;;
    Darwin:x86_64) PLATFORM=macos-x86_64 ;;
    *) printf 'No RusmuX %s binary for %s/%s yet.\n' "$VERSION" "$OS" "$ARCH" >&2; exit 1 ;;
esac

command -v curl >/dev/null 2>&1 || { printf 'Install curl first.\n' >&2; exit 1; }
command -v tar >/dev/null 2>&1 || { printf 'Install tar first.\n' >&2; exit 1; }
if command -v sha256sum >/dev/null 2>&1; then
    checksum_tool=sha256sum
elif command -v shasum >/dev/null 2>&1; then
    checksum_tool=shasum
else
    printf 'Install sha256sum or shasum to verify the release download.\n' >&2
    exit 1
fi

asset="rusmux-$VERSION-$PLATFORM.tar.gz"
base="$REPOSITORY/releases/download/v$VERSION"
temp_dir=$(mktemp -d "${TMPDIR:-/tmp}/rusmux-install.XXXXXX")
trap 'rm -rf "$temp_dir"' EXIT HUP INT TERM
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL "$base/$asset" -o "$temp_dir/$asset"
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL "$base/$asset.sha256" -o "$temp_dir/$asset.sha256"
if [ "$checksum_tool" = sha256sum ]; then
    (cd "$temp_dir" && sha256sum -c "$asset.sha256")
else
    (cd "$temp_dir" && shasum -a 256 -c "$asset.sha256")
fi
tar -xzf "$temp_dir/$asset" -C "$temp_dir"
cd "$temp_dir/rusmux-$VERSION"
sh ./install-binary.sh "$@"
