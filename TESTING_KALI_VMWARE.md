# Test RusmuX in Kali Linux on VMware

This is a native Linux GUI test. Run it from Kali's logged-in desktop session, not from a text-only TTY or an SSH session without display forwarding.

## 1. Prepare the VM

Use a Kali VMware image or VM with a desktop environment. The prebuilt Kali VMware image normally includes `open-vm-tools` and `open-vm-tools-desktop`. For a manually installed guest, install them if needed:

```sh
sudo apt update
sudo apt install -y open-vm-tools open-vm-tools-desktop fuse
sudo reboot
```

Kali's VMware guide recommends the distro's `open-vm-tools` packages. RusmuX tries WGPU frame presentation and falls back to a software window surface when an adapter is unavailable. If presentation glitches, compare both paths using the `RUSMUX_RENDERER` setting below.

## 2. Get the source into Kali

To try the 2.2.0 development changes, build the current source branch:

```sh
git clone https://github.com/Karmanya03/RusmuX.git
cd RusmuX
```

For an offline VM, transfer the workspace with a VMware shared folder. Kali's shared-folder helper can be installed in `kali-tweaks` under **Virtualization**; then mount the share and copy the source to Kali's local disk (exclude `target/`, which contains host build artifacts):

```sh
sudo mount-shared-folders
rsync -a --exclude target/ /mnt/hgfs/RusmuX/ "$HOME/RusmuX/"
cd "$HOME/RusmuX"
```

If the shared folder has a different name, use its actual directory under `/mnt/hgfs/`. Building on Kali's local disk avoids cross-filesystem build and permission issues.

## 3. Install build tools

Install native build packages and Rust:

```sh
sudo apt update
sudo apt install -y build-essential pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
rustc --version
cargo --version
```

Rust 1.88 or newer is required. The `rustup` command above is the official Rust installer. If Rust is already installed, update the stable toolchain with `rustup update stable` instead.

## 4. Build and launch

```sh
cargo run --release
```

`cargo run --release` should open RusmuX in a separate desktop window and start Kali's configured shell inside it. Run `RUSMUX_RENDERER=software cargo run --release` to force softbuffer, or `RUSMUX_RENDERER=gpu cargo run --release` to require WGPU and show an initialization error if it is unavailable. Run `rusmux --shell /bin/bash` to select Bash explicitly.

## 5. Exercise terminal behavior

In Rusmux, try these checks:

```sh
printf 'normal \033[31mred\033[0m \033[1;32mbold green\033[0m\n'
printf '\033]2;Rusmux title test\007'
seq 1 1000
printf 'grid=%s\n' "$(stty size)"
printf '\033[14t\033[16t\033[18t\033[?1$p\033[?2004$p'
```

The last line exercises terminal pixel/cell/grid size replies and DEC mode queries. The reply bytes may appear as control text in the shell, which is expected for this manual probe.

Use `Ctrl+Shift+D` to open a second shell beside the first, `Alt+Left` / `Alt+Right` to switch focus, and `Ctrl+Shift+W` to close the focused pane. Then try this Kitty direct-PNG sample:

```sh
printf '\033_Ga=T,f=100,q=1;iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==\033\\'
```

The first graphics milestone only handles direct PNG data and basic placements. `kitty +kitten icat` may still use unsupported feature queries or placement controls.

- Confirm ANSI colors and bold text render.
- Resize the window and check that the shell prompt and `stty size` follow the new grid.
- Open `vim`, `less`, and `top`/`htop`, then verify arrow keys, resize, alternate-screen exit, and mouse behavior. Try `tmux` if installed; compatibility is not complete, so record the first broken interaction with its escape sequence and app/version.
- Scroll up and down through the numbered output.
- Drag to select text, then use Ctrl+C to copy and Ctrl+V to paste. Ctrl+C without a selection should send the normal interrupt byte to the shell.
- Type `exit` to close the shell, then close the Rusmux window.

If the window fails to open, confirm this is the desktop session and that `echo "$DISPLAY $WAYLAND_DISPLAY"` shows a display. If WGPU presentation glitches in VMware, try the software backend, then power off the VM and compare VMware's **Accelerated 3D graphics** setting. Keep the VM snapshot available while testing; this app is still under compatibility development.
