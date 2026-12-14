#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    printf 'Usage: scripts/package-binary.sh <Rust target triple>\n' >&2
    exit 2
fi
target=$1
case "$target" in
    x86_64-unknown-linux-gnu) platform=linux-x86_64-gnu ;;
    x86_64-unknown-linux-musl) platform=linux-x86_64-musl ;;
    aarch64-unknown-linux-gnu) platform=linux-aarch64-gnu ;;
    aarch64-apple-darwin) platform=macos-aarch64 ;;
    x86_64-apple-darwin) platform=macos-x86_64 ;;
    *) printf 'Unsupported release target: %s\n' "$target" >&2; exit 2 ;;
esac

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd)
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$repo_root/Cargo.toml" | head -n 1)
binary="$repo_root/target/$target/release/rusmux"
if [ ! -x "$binary" ]; then
    printf 'Expected release binary not found: %s\n' "$binary" >&2
    exit 1
fi

archive_name="rusmux-$version-$platform.tar.gz"
package_root="$repo_root/dist/package"
package_dir="$package_root/rusmux-$version"
mkdir -p "$package_dir/assets/icons"
install -m 755 "$binary" "$package_dir/rusmux"
install -m 644 "$repo_root/scripts/install-binary.sh" "$package_dir/install-binary.sh"
printf '%s\n' "$version" > "$package_dir/VERSION"
for size in 16 32 64 128 256 512 1024; do
    install -m 644 "$repo_root/assets/icons/rusmux-$size.png" "$package_dir/assets/icons/rusmux-$size.png"
done

mkdir -p "$repo_root/dist/release"
tar -czf "$repo_root/dist/release/$archive_name" -C "$package_root" "rusmux-$version"
if command -v sha256sum >/dev/null 2>&1; then
    (cd "$repo_root/dist/release" && sha256sum "$archive_name" > "$archive_name.sha256")
else
    (cd "$repo_root/dist/release" && shasum -a 256 "$archive_name" > "$archive_name.sha256")
fi
printf 'Packaged %s\n' "$archive_name"
