<div align="center">
  <img src="assets/RusmuX-Logo.png" alt="RusmuX logo" width="220" />

  # RusmuX

  ### A Rust terminal with a window, a shell, and absolutely no interest in being a shell script.

  <p>
    <a href="https://github.com/Karmanya03/RusmuX/actions/workflows/ci.yml"><img src="https://github.com/Karmanya03/RusmuX/actions/workflows/ci.yml/badge.svg" alt="Quick CI status"></a>
    <img src="https://img.shields.io/badge/language-Rust-orange?logo=rust" alt="Built with Rust">
    <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-blue" alt="Linux and macOS">
    <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT License">
    <img src="https://img.shields.io/badge/version-1.1.0--dev-orange" alt="Version 1.1.0 development">
  </p>

  **RusmuX** is a native-window terminal emulator written in Rust. It launches your shell in a pseudoterminal, parses terminal output, and draws it in a resizable desktop window.

  [Features](#what-it-can-do) | [Install](#get-it-running) | [Build](#build-from-source) | [Architecture](ARCHITECTURE.md) | [Kali VM](TESTING_KALI_VMWARE.md) | [Roadmap](ROADMAP.md)
</div>

---

## The honest opening

RusmuX 1.0.0 is the latest tagged release. The `main` branch is now developing version 1.1.0 with split panes, a hybrid WGPU path, and an initial Kitty PNG subset; these new features are not in the 1.0.0 download yet. It is **not yet a Kitty replacement**, and we do not claim it is faster than Kitty. That claim needs real, repeatable benchmarks, not a confident adjective wearing a tiny benchmark hat.

## What it can do

- Open a native, resizable window and run your shell through a real PTY.
- Parse common VT-style output, alternate screens, ANSI attributes, 256-color and RGB cells, and bounded scrollback.
- Handle keyboard navigation, Ctrl-letter input, clipboard copy/paste, bracketed paste, and drag selection.
- Open multiple independent PTY tabs in one window, switch with `Ctrl+Tab`, and open separate windows with `Ctrl+Shift+N`.
- Split a tab into two independently running shell panes with `Ctrl+Shift+D`; focus either pane with `Alt+Left` / `Alt+Right`, and close the focused pane with `Ctrl+Shift+W`.
- Customize font size, scrollback limit, and colors in the built-in preferences panel (`Ctrl+,`); preferences persist in a TOML file.
- Launch allowlisted local developer/security checks from the quick-action palette (`Ctrl+Shift+P`) without typing command lines.
- Present frames through WGPU when an adapter is available, with a software-surface fallback for VMs and older systems. Cell and glyph rasterization remains CPU-side in this hybrid renderer.
- Display direct PNG images sent through a bounded subset of the Kitty graphics protocol, including chunked transfers, image reuse, and basic deletion.
- Use the RusmuX logo as the app icon on the window, Linux launcher, and macOS app bundle.
- Keep PTY output buffering bounded and give useful errors when startup or terminal I/O fails.

RusmuX is still filling out pane, rendering, and image-protocol support. See [current limits](#known-limits), or the [roadmap](ROADMAP.md) for the parts still to explore.

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+T` | New shell tab |
| `Ctrl+Shift+D` | Split active tab into two side-by-side shells |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+Shift+W` | Close active pane, or close the tab when it has one pane |
| `Alt+Left` / `Alt+Right` | Focus left or right split pane |
| `Ctrl+Shift+N` | Open a separate RusmuX window |
| `Ctrl+,` | Appearance and preferences |
| `Ctrl+Shift+P` | Quick action palette |

On macOS, the Command key works in place of Ctrl for these shortcuts. The quick-action palette includes formatting, strict Clippy, tests, Rust dependency audit, and Git status/diff checks. Actions run as separate tabs and require selecting an entry and pressing Enter. They do not evaluate arbitrary shell text.

The graphics path tries WGPU first and falls back to a software window surface when no usable GPU adapter is available. Set `RUSMUX_RENDERER=software` to force the fallback, or `RUSMUX_RENDERER=gpu` to require WGPU (startup returns an error if it cannot initialize). The current WGPU path presents the CPU-rendered frame; it does not yet rasterize terminal cells or glyphs directly on the GPU.

The appearance panel changes font size and color settings immediately and saves them to `~/.config/rusmux/config.toml` (or `$XDG_CONFIG_HOME/rusmux/config.toml`; macOS uses `~/Library/Application Support/Rusmux/config.toml`). The scrollback limit applies to new tabs and the next launch; existing parsers keep the limit they started with. You can edit the TOML file directly for custom hex colors.

## Get it running

### Install a release binary (recommended)

The installer detects Linux/macOS and CPU architecture, downloads the matching **RusmuX 1.0.0 release archive**, verifies its SHA-256 checksum, installs the app and icons under your home directory, and adds `~/.local/bin` to your shell startup file. It does not need Git or Rust. These stable binaries do not yet include the 1.1.0 development features listed above. You need `curl`, `tar`, and `sha256sum` (or macOS `shasum`). On Linux, RusmuX also needs the normal X11/Wayland desktop runtime libraries for your distro.

```sh
curl -fsSL https://raw.githubusercontent.com/Karmanya03/RusmuX/v1.0.0/scripts/install-release.sh | sh
```

The default installer registers RusmuX as `x-terminal-emulator` on supported Debian-family and Fedora-family distributions, which asks `sudo` to install a small launcher in `/usr/local/bin`. To install only for your account and skip that system-wide default-terminal registration:

```sh
curl -fsSL https://raw.githubusercontent.com/Karmanya03/RusmuX/v1.0.0/scripts/install-release.sh | sh -s -- --no-default
```

The GNU Linux archives are built on Ubuntu 22.04 for a broad glibc baseline. The `linux-x86_64-musl` archive is dynamically linked to musl; it still needs the Linux desktop libraries supplied by the system. It is not a fully static, dependency-free GUI binary. RusmuX publishes Linux x86_64 GNU and musl, Linux ARM64 GNU, and macOS Intel and Apple Silicon archives. Unsupported OS/CPU combinations get a clear installer error.

### Build from source

For development, install Git, Rust 1.88+, and a working Linux or macOS desktop development environment. On Linux, install the native build packages first (Debian, Ubuntu, or Kali example):

```sh
sudo apt update && sudo apt install -y build-essential pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev
```

On macOS, install Xcode Command Line Tools with `xcode-select --install`. Install Rust with [rustup](https://rust-lang.org/tools/install) if needed.

The source installer clones the repository, builds RusmuX, installs the app and icons, adds `~/.local/bin` to your detected shell profile, and launches no remote script. Run it in your Linux or macOS terminal:

```sh
git clone --depth 1 https://github.com/Karmanya03/RusmuX.git "$HOME/RusmuX" && (cd "$HOME/RusmuX" && sh scripts/install.sh)
```

On supported Linux distributions, the installer also sets `x-terminal-emulator` and asks for `sudo` to install its system alternative. To skip that system-wide change, use this version instead:

```sh
git clone --depth 1 https://github.com/Karmanya03/RusmuX.git "$HOME/RusmuX" && (cd "$HOME/RusmuX" && sh scripts/install.sh --no-default)
```

The source checkout stays at `~/RusmuX`. To update and reinstall later, run `git -C "$HOME/RusmuX" pull --ff-only && (cd "$HOME/RusmuX" && sh scripts/install.sh)`.

Then open a new shell and run:

```sh
rusmux
rusmux --shell zsh
rusmux -- /bin/bash --noprofile
```

The command is `rusmux`; the project is styled **RusmuX**. Capitalization is for the logo. Your shell executable is lowercase because filesystems already have enough opinions.

The installer detects Linux distribution/kernel or macOS, installs to `~/.local/bin`, and creates a desktop entry or macOS app bundle. Linux's default terminal setting is distro-dependent. macOS has no universal command to replace Terminal.app for every app.

## Build from source

```sh
cargo build --release --locked
cargo run --release
cargo test --locked
```

Linux needs an X11 or Wayland desktop and the native libraries used by Winit. macOS needs Xcode Command Line Tools. RusmuX looks for common DejaVu/Liberation fonts on Linux and Menlo on macOS; set `RUSMUX_FONT=/path/to/font.ttf` to select a TTF/OTF font.

To regenerate platform icon sizes after changing the supplied logo:

```sh
cargo run --example generate-icons
```

## Make it earn its terminal emulator badge

In the app, try a color, a title update, and enough output to test scrolling:

```sh
printf 'plain \033[31mred\033[0m and \033[1;32mbold green\033[0m\n'
printf '\033]2;A suspiciously well-behaved title\007'
seq 1 1000
```

Resize the window, check `stty size`, scroll, select/copy/paste some text, then type `exit`. If you want a guided Kali-on-VMware pass, follow [the test checklist](TESTING_KALI_VMWARE.md). For display trouble, confirm RusmuX is running inside your desktop session, not a text-only TTY.

## What happens inside

```mermaid
flowchart LR
    Keys[Keyboard and clipboard] --> App[Window and input]
    App --> PTY[PTY]
    PTY <--> Shell[Your shell]
    PTY --> Queue[Bounded output queue]
    Queue --> Parser[VT parser]
    Parser --> Screen[Terminal screen]
    Screen --> Render[CPU renderer and glyph cache]
    Render --> Window[Desktop window]
```

More detail lives in [ARCHITECTURE.md](ARCHITECTURE.md). The key design choice: the shell talks to a PTY, while the UI thread owns and updates the terminal screen. The output queue is bounded, so a chatty command cannot turn the event queue into an accidental memory balloon.

## Known limits

RusmuX implements side-by-side two-pane splits and a limited Kitty graphics subset: direct PNG transfers (`f=100`), chunked transfers, basic image reuse/placements, and deletion. File/shared-memory transfers, raw pixel formats, image animation, advanced placement controls, and protocol acknowledgements/queries are not implemented. Sixel/iTerm2 images, nested/reconfigurable pane trees, GPU cell/glyph rasterization, font fallback or shaping, mouse reporting to terminal programs, hyperlinks, and several terminal query replies also remain unsupported. Some full-screen applications may rely on missing behavior. Keep your regular terminal installed; RusmuX is still learning its letters.

The hybrid renderer rasterizes terminal cells and glyphs on the CPU, then presents the frame with WGPU when available. Performance improvements and measurement plans are in [ROADMAP.md](ROADMAP.md). Comparisons with Kitty or other terminals should wait for matched workloads on the same hardware.

## Security and reporting

RusmuX runs commands as your user; it is not a sandbox. See [SECURITY.md](SECURITY.md) for trust boundaries, dependency audit status, and how to report a vulnerability privately after repository reporting is enabled. Please don't post suspected vulnerabilities in public issues.

## Project docs

- [Architecture and Mermaid diagrams](ARCHITECTURE.md)
- [Security policy](SECURITY.md)
- [Performance and feature roadmap](ROADMAP.md)
- [Kali Linux in VMware test guide](TESTING_KALI_VMWARE.md)
- [MIT license](LICENSE)

## Uninstall

Remove `~/.local/bin/rusmux`, `~/.local/share/applications/rusmux.desktop`, and `~/.local/share/icons/hicolor/256x256/apps/rusmux.png`. On macOS, remove `~/Applications/Rusmux.app`. Remove the PATH line added to your shell profile. If you changed Linux's `x-terminal-emulator`, select another alternative before removing `/usr/local/bin/rusmux`.
