<div align="center">
  <img src="assets/RusmuX-Logo.png" alt="RusmuX logo" width="220" />

  # RusmuX

  ### A Rust terminal with a window, a shell, and absolutely no interest in being a shell script.

  <p>
    <a href="https://github.com/Karmanya03/RusmuX/actions/workflows/ci.yml"><img src="https://github.com/Karmanya03/RusmuX/actions/workflows/ci.yml/badge.svg" alt="Quick CI status"></a>
    <img src="https://img.shields.io/badge/language-Rust-orange?logo=rust" alt="Built with Rust">
    <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-blue" alt="Linux and macOS">
    <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT License">
    <img src="https://img.shields.io/badge/status-early%20days-yellow" alt="Early development">
  </p>

  **RusmuX** is a native-window terminal emulator written in Rust. It launches your shell in a pseudoterminal, parses terminal output, and draws it in a resizable desktop window.

  [Features](#what-it-can-do) | [Install](#get-it-running) | [Build](#build-from-source) | [Architecture](ARCHITECTURE.md) | [Kali VM](TESTING_KALI_VMWARE.md) | [Roadmap](ROADMAP.md)
</div>

---

## The honest opening

RusmuX is early-stage. It opens a shell and handles common terminal work; it is **not yet a Kitty replacement**, and we do not claim it is faster than Kitty. That claim needs real, repeatable benchmarks, not a confident adjective wearing a tiny benchmark hat.

## What it can do

- Open a native, resizable window and run your shell through a real PTY.
- Parse common VT-style output, alternate screens, ANSI attributes, 256-color and RGB cells, and bounded scrollback.
- Handle keyboard navigation, Ctrl-letter input, clipboard copy/paste, bracketed paste, and drag selection.
- Render with a CPU framebuffer and a bounded glyph cache.
- Use the RusmuX logo as the app icon on the window, Linux launcher, and macOS app bundle.
- Keep PTY output buffering bounded and give useful errors when startup or terminal I/O fails.

No tabs, panes, GPU renderer, font shaping, terminal image protocols, or complete terminal compatibility yet. See [current limits](#known-limits), or the [roadmap](ROADMAP.md) for what we want to explore next.

## Get it running

You need Git, Rust 1.88+, and a working Linux or macOS desktop development environment. On Linux, install the native build packages first (Debian, Ubuntu, or Kali example):

```sh
sudo apt update && sudo apt install -y build-essential pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev
```

On macOS, install Xcode Command Line Tools with `xcode-select --install`. Install Rust with [rustup](https://rust-lang.org/tools/install) if needed.

**One-line install:** this clones the latest `main`, builds RusmuX, installs the app and icons, adds `~/.local/bin` to your detected shell profile, and launches no remote script. Run it in your Linux or macOS terminal:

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

RusmuX does not yet implement Kitty/Sixel/iTerm2 image protocols, GPU rendering, tabs or panes, font fallback or shaping, mouse reporting to terminal programs, hyperlinks, configurable profiles, or all terminal query replies. Some full-screen applications may rely on unsupported behavior. Keep your regular terminal installed; RusmuX is still learning its letters.

The renderer uses a CPU framebuffer. Performance improvements and measurement plans are in [ROADMAP.md](ROADMAP.md). Comparisons with Kitty or other terminals should wait for matched workloads on the same hardware.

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
