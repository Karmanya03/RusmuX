#!/bin/sh
set -eu

set_default=0
for arg in "$@"; do
    case "$arg" in
        --set-default) set_default=1 ;;
        --no-default) set_default=0 ;;
        -h|--help) printf 'Usage: sh install-binary.sh [--set-default]\n'; exit 0 ;;
        *) printf 'Unknown option: %s\n' "$arg" >&2; exit 2 ;;
    esac
done

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
kernel=$(uname -s)
version=$(cat "$root/VERSION")
binary="$root/rusmux"
if [ ! -x "$binary" ]; then
    printf 'RusmuX binary missing or not executable in %s\n' "$root" >&2
    exit 1
fi
if [ ! -f "$root/assets/icons/rusmux-256.png" ]; then
    printf 'Icon assets are missing from the RusmuX release archive.\n' >&2
    exit 1
fi

bin_dir="$HOME/.local/bin"
mkdir -p "$bin_dir"
install -m 755 "$binary" "$bin_dir/rusmux"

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
    printf '\n# Added by RusmuX binary installer\n%s\n' "$path_line" >> "$profile"
fi

case "$kernel" in
    Linux)
        applications="$HOME/.local/share/applications"
        icon_dir="$HOME/.local/share/icons/hicolor/256x256/apps"
        mkdir -p "$applications" "$icon_dir"
        install -m 644 "$root/assets/icons/rusmux-256.png" "$icon_dir/rusmux.png"
        cat > "$applications/rusmux.desktop" <<DESKTOP
[Desktop Entry]
Version=1.0
Type=Application
Name=RusmuX
Comment=Rust terminal emulator
Exec="$bin_dir/rusmux"
TryExec="$bin_dir/rusmux"
Terminal=false
Categories=System;TerminalEmulator;
StartupNotify=true
Icon=rusmux
DESKTOP
        if command -v update-desktop-database >/dev/null 2>&1; then
            update-desktop-database "$applications" >/dev/null 2>&1 || true
        fi
        if [ "$set_default" -eq 1 ]; then
            distro_id=unknown
            distro_like=
            if [ -r /etc/os-release ]; then
                # shellcheck disable=SC1091
                . /etc/os-release
                distro_id=${ID:-unknown}
                distro_like=${ID_LIKE:-}
            fi
            case " $distro_id $distro_like " in
                *debian*|*ubuntu*|*linuxmint*|*pop*|*elementary*) alternatives_tool=update-alternatives ;;
                *fedora*|*rhel*|*centos*|*rocky*|*almalinux*) alternatives_tool=alternatives ;;
                *) alternatives_tool= ;;
            esac
            if [ -n "$alternatives_tool" ] && command -v "$alternatives_tool" >/dev/null 2>&1; then
                system_bin=/usr/local/bin/rusmux
                sudo install -m 755 "$binary" "$system_bin"
                if [ "$alternatives_tool" = update-alternatives ]; then
                    sudo update-alternatives --install /usr/bin/x-terminal-emulator x-terminal-emulator "$system_bin" 50
                    sudo update-alternatives --set x-terminal-emulator "$system_bin"
                else
                    sudo alternatives --install /usr/bin/x-terminal-emulator x-terminal-emulator "$system_bin" 50
                    sudo alternatives --set x-terminal-emulator "$system_bin"
                fi
            else
                printf 'No supported alternatives setup detected; choose RusmuX in desktop terminal preferences.\n'
            fi
        fi
        ;;
    Darwin)
        app="$HOME/Applications/Rusmux.app"
        iconset="$app/Contents/Resources/Rusmux.iconset"
        mkdir -p "$HOME/Applications" "$app/Contents/MacOS" "$app/Contents/Resources" "$iconset"
        install -m 755 "$binary" "$app/Contents/MacOS/rusmux"
        install -m 644 "$root/assets/icons/rusmux-16.png" "$iconset/icon_16x16.png"
        install -m 644 "$root/assets/icons/rusmux-32.png" "$iconset/icon_16x16@2x.png"
        install -m 644 "$root/assets/icons/rusmux-32.png" "$iconset/icon_32x32.png"
        install -m 644 "$root/assets/icons/rusmux-64.png" "$iconset/icon_32x32@2x.png"
        install -m 644 "$root/assets/icons/rusmux-128.png" "$iconset/icon_128x128.png"
        install -m 644 "$root/assets/icons/rusmux-256.png" "$iconset/icon_128x128@2x.png"
        install -m 644 "$root/assets/icons/rusmux-256.png" "$iconset/icon_256x256.png"
        install -m 644 "$root/assets/icons/rusmux-512.png" "$iconset/icon_256x256@2x.png"
        install -m 644 "$root/assets/icons/rusmux-512.png" "$iconset/icon_512x512.png"
        install -m 644 "$root/assets/icons/rusmux-1024.png" "$iconset/icon_512x512@2x.png"
        iconutil --convert icns "$iconset" --output "$app/Contents/Resources/Rusmux.icns"
        rm -rf "$iconset"
        cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>rusmux</string>
    <key>CFBundleIdentifier</key><string>dev.rusmux.terminal</string>
    <key>CFBundleName</key><string>RusmuX</string>
    <key>CFBundleIconFile</key><string>Rusmux</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
</dict>
</plist>
PLIST
        ;;
    *) printf 'Unsupported operating system: %s\n' "$kernel" >&2; exit 1 ;;
esac

printf 'RusmuX %s installed. Open a new shell, then run: rusmux\n' "$version"
