#!/bin/sh
set -eu

set_default=0
for arg in "$@"; do
    case "$arg" in
        --set-default) set_default=1 ;;
        --no-default) set_default=0 ;;
        -h|--help)
            cat <<'HELP'
Usage: scripts/install.sh [--set-default]

Build Rusmux in release mode and install it for the current user.
By default, this does not change system-wide terminal settings. On
supported Linux distributions, --set-default registers the system-wide
x-terminal-emulator alternative and requires sudo.
HELP
            exit 0
            ;;
        *) printf 'Unknown option: %s\n' "$arg" >&2; exit 2 ;;
    esac
done

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd)
case "$(uname -s)" in
    Linux) kernel=Linux ;;
    Darwin) kernel=Darwin ;;
    *) printf 'Rusmux installer supports Linux and macOS; found %s.\n' "$(uname -s)" >&2; exit 1 ;;
esac

distro_id=unknown
distro_name=unknown
distro_like=
if [ "$kernel" = Linux ] && [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    distro_id=${ID:-unknown}
    distro_name=${PRETTY_NAME:-$distro_id}
    distro_like=${ID_LIKE:-}
fi
printf 'Detected kernel: %s\n' "$kernel"
if [ "$kernel" = Linux ]; then printf 'Detected Linux distribution: %s (%s)\n' "$distro_name" "$distro_id"; fi

if [ ! -f "$repo_root/Cargo.toml" ]; then
    printf 'Could not find Cargo.toml at %s\n' "$repo_root" >&2
    exit 1
fi
if ! command -v cargo >/dev/null 2>&1; then
    printf 'Rust and Cargo are required. Install Rust, then rerun this script.\n' >&2
    exit 1
fi

cargo build --manifest-path "$repo_root/Cargo.toml" --release --locked
release_bin="$repo_root/target/release/rusmux"
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$repo_root/Cargo.toml" | head -n 1)
if [ ! -x "$release_bin" ]; then
    printf 'Release binary was not created at %s\n' "$release_bin" >&2
    exit 1
fi

install_root="$HOME/.local"
bin_dir="$install_root/bin"
bin_path="$bin_dir/rusmux"
mkdir -p "$bin_dir"
install -m 755 "$release_bin" "$bin_path"
printf 'Installed command: %s\n' "$bin_path"

shell_name=${SHELL##*/}
case "$shell_name" in
    fish)
        profile="$HOME/.config/fish/config.fish"
        mkdir -p "$(dirname "$profile")"
        path_line='fish_add_path --path "$HOME/.local/bin"'
        ;;
    zsh) profile="$HOME/.zprofile"; path_line='export PATH="$HOME/.local/bin:$PATH"' ;;
    bash)
        if [ -f "$HOME/.bash_profile" ]; then profile="$HOME/.bash_profile"; else profile="$HOME/.profile"; fi
        path_line='export PATH="$HOME/.local/bin:$PATH"'
        ;;
    *) profile="$HOME/.profile"; path_line='export PATH="$HOME/.local/bin:$PATH"' ;;
esac
mkdir -p "$(dirname "$profile")"
touch "$profile"
if ! grep -Fqx "$path_line" "$profile"; then
    {
        printf '\n# Added by Rusmux installer\n'
        printf '%s\n' "$path_line"
    } >> "$profile"
    printf 'Added ~/.local/bin to %s\n' "$profile"
else
    printf 'PATH startup entry already exists in %s\n' "$profile"
fi

if [ "$kernel" = Linux ]; then
    applications="$HOME/.local/share/applications"
    icon_dir="$HOME/.local/share/icons/hicolor/256x256/apps"
    mkdir -p "$applications"
    mkdir -p "$icon_dir"
    install -m 644 "$repo_root/assets/icons/rusmux-256.png" "$icon_dir/rusmux.png"
    cat > "$applications/rusmux.desktop" <<DESKTOP
[Desktop Entry]
Version=1.0
Type=Application
Name=Rusmux
Comment=Rust terminal emulator
Exec="$bin_path"
TryExec="$bin_path"
Terminal=false
Categories=System;TerminalEmulator;
StartupNotify=true
Icon=rusmux
DESKTOP
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$applications" >/dev/null 2>&1 || true
    fi
    printf 'Installed desktop launcher: %s/rusmux.desktop\n' "$applications"
elif [ "$kernel" = Darwin ]; then
    app="$HOME/Applications/Rusmux.app"
    iconset="$app/Contents/Resources/Rusmux.iconset"
    mkdir -p "$HOME/Applications" "$app/Contents/MacOS" "$app/Contents/Resources" "$iconset"
    install -m 755 "$release_bin" "$app/Contents/MacOS/rusmux"
    install -m 644 "$repo_root/assets/icons/rusmux-16.png" "$iconset/icon_16x16.png"
    install -m 644 "$repo_root/assets/icons/rusmux-32.png" "$iconset/icon_16x16@2x.png"
    install -m 644 "$repo_root/assets/icons/rusmux-32.png" "$iconset/icon_32x32.png"
    install -m 644 "$repo_root/assets/icons/rusmux-64.png" "$iconset/icon_32x32@2x.png"
    install -m 644 "$repo_root/assets/icons/rusmux-128.png" "$iconset/icon_128x128.png"
    install -m 644 "$repo_root/assets/icons/rusmux-256.png" "$iconset/icon_128x128@2x.png"
    install -m 644 "$repo_root/assets/icons/rusmux-256.png" "$iconset/icon_256x256.png"
    install -m 644 "$repo_root/assets/icons/rusmux-512.png" "$iconset/icon_256x256@2x.png"
    install -m 644 "$repo_root/assets/icons/rusmux-512.png" "$iconset/icon_512x512.png"
    install -m 644 "$repo_root/assets/icons/rusmux-1024.png" "$iconset/icon_512x512@2x.png"
    iconutil --convert icns "$iconset" --output "$app/Contents/Resources/Rusmux.icns"
    rm -rf "$iconset"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>rusmux</string>
    <key>CFBundleIdentifier</key><string>dev.rusmux.terminal</string>
    <key>CFBundleName</key><string>Rusmux</string>
    <key>CFBundleIconFile</key><string>Rusmux</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
</dict>
</plist>
PLIST
    printf 'Installed app bundle: %s\n' "$app"
fi

if [ "$set_default" -eq 1 ]; then
    if [ "$kernel" != Linux ]; then
        printf 'No supported system-wide default-terminal switch is available for macOS; Rusmux is installed and can be chosen in apps that expose a terminal preference.\n'
    else
        case " $distro_id $distro_like " in
            *debian*|*ubuntu*|*linuxmint*|*pop*|*elementary*) alternatives_tool=update-alternatives ;;
            *fedora*|*rhel*|*centos*|*rocky*|*almalinux*) alternatives_tool=alternatives ;;
            *) alternatives_tool= ;;
        esac
        if [ -n "$alternatives_tool" ] && command -v "$alternatives_tool" >/dev/null 2>&1; then
            system_bin=/usr/local/bin/rusmux
            sudo install -m 755 "$release_bin" "$system_bin"
            if [ "$alternatives_tool" = update-alternatives ]; then
                sudo update-alternatives --install /usr/bin/x-terminal-emulator x-terminal-emulator "$system_bin" 50
                sudo update-alternatives --set x-terminal-emulator "$system_bin"
            else
                sudo alternatives --install /usr/bin/x-terminal-emulator x-terminal-emulator "$system_bin" 50
                sudo alternatives --set x-terminal-emulator "$system_bin"
            fi
            printf 'Set x-terminal-emulator to %s\n' "$system_bin"
        else
            printf 'Rusmux is installed, but this distro has no supported alternatives setup in the installer. Choose Rusmux in your desktop environment terminal settings.\n'
        fi
    fi
fi

printf '\nRusmux installation complete. Start a new shell to pick up PATH changes, then run: rusmux\n'
