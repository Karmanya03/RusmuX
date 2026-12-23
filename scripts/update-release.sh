#!/bin/sh
set -eu

VERSION=
SET_DEFAULT=0
REPOSITORY=Karmanya03/RusmuX

usage() {
    cat <<'HELP'
Usage: sh update-release.sh [--version X.Y.Z] [--set-default]

Download the latest (or specified) RusmuX release for Linux/macOS, verify its
SHA-256 checksum, and overwrite the current user installation in place.

  --version X.Y.Z   Update to a specific release instead of the latest
  --set-default     Also refresh the system x-terminal-emulator copy (uses sudo)
  -h, --help        Show this help

Preferences, workspace, and local history in the user config directory are
left untouched.
HELP
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || { printf 'Missing value for --version\n' >&2; exit 2; }
            VERSION=$2
            shift 2
            ;;
        --version=*)
            VERSION=${1#--version=}
            shift
            ;;
        --set-default)
            SET_DEFAULT=1
            shift
            ;;
        --no-default)
            SET_DEFAULT=0
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'Unknown option: %s\n' "$1" >&2
            exit 2
            ;;
    esac
done

[ -n "${HOME:-}" ] || { printf 'HOME is not set.\n' >&2; exit 1; }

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

existing=
if [ -x "$HOME/.local/bin/rusmux" ]; then
    existing="$HOME/.local/bin/rusmux"
elif [ -x "$HOME/Applications/Rusmux.app/Contents/MacOS/rusmux" ]; then
    existing="$HOME/Applications/Rusmux.app/Contents/MacOS/rusmux"
fi
active_command=$(command -v rusmux 2>/dev/null || true)
system_copy=
if [ -x /usr/local/bin/rusmux ]; then
    system_copy=/usr/local/bin/rusmux
fi

old_version=
if [ -n "$existing" ]; then
    old_version=$("$existing" --version 2>/dev/null | sed -n 's/.* \([0-9][0-9A-Za-z.-]*\)$/\1/p' | head -n 1 || true)
    case "$old_version" in
        ''|*[!0-9A-Za-z.-]*) old_version=unknown ;;
    esac
fi

if [ -z "$VERSION" ]; then
    release_json=$(curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL \
        -H 'Accept: application/vnd.github+json' \
        -H 'User-Agent: RusmuX-updater' \
        "https://api.github.com/repos/$REPOSITORY/releases/latest") || {
        printf 'Could not check the latest release. Pass --version X.Y.Z to update offline-known versions.\n' >&2
        exit 1
    }
    VERSION=$(printf '%s\n' "$release_json" |
        sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\{0,1\}\([^"]*\)".*/\1/p' |
        head -n 1)
fi
VERSION=${VERSION#v}
if ! printf '%s\n' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
    printf 'Invalid release version: %s\n' "${VERSION:-<empty>}" >&2
    exit 1
fi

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

if [ -n "$existing" ]; then
    printf 'Updating RusmuX %s -> %s (overwriting %s)\n' "$old_version" "$VERSION" "$existing"
else
    printf 'RusmuX is not installed yet; installing %s for the current user.\n' "$VERSION"
fi

asset="rusmux-$VERSION-$PLATFORM.tar.gz"
base="https://github.com/$REPOSITORY/releases/download/v$VERSION"
temp_dir=$(mktemp -d "${TMPDIR:-/tmp}/rusmux-update.XXXXXX")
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
chmod +x ./rusmux
if [ "$SET_DEFAULT" -eq 1 ]; then
    sh ./install-binary.sh --set-default
else
    sh ./install-binary.sh
fi
installed_version=$("$HOME/.local/bin/rusmux" --version 2>/dev/null | sed -n 's/.* \([0-9][0-9A-Za-z.-]*\)$/\1/p' | head -n 1 || true)
if [ -n "$installed_version" ]; then
    printf 'RusmuX %s is ready. Restart any open RusmuX windows to use the new version.\n' "$installed_version"
else
    printf 'RusmuX %s is ready. Restart any open RusmuX windows to use the new version.\n' "$VERSION"
fi
if [ "$SET_DEFAULT" -eq 0 ]; then
    if [ -n "$system_copy" ]; then
        printf 'Note: a system copy exists at %s and was not updated; rerun with --set-default to refresh it.\n' "$system_copy" >&2
    fi
    if [ -n "$active_command" ] && [ "$active_command" != "$HOME/.local/bin/rusmux" ] && [ "$active_command" != "$HOME/Applications/Rusmux.app/Contents/MacOS/rusmux" ]; then
        printf 'Note: rusmux currently resolves to %s; update that copy or adjust PATH so the new binary is used.\n' "$active_command" >&2
    fi
fi
