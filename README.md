<div align="center">
  <img src="assets/RusmuX-Banner.png" alt="RusmuX logo" width="220" />

  # RusmuX

  ### A Rust terminal with a window, a shell, and absolutely no interest in being a shell script.

  <p>
    <a href="https://github.com/Karmanya03/RusmuX/actions/workflows/ci.yml"><img src="https://github.com/Karmanya03/RusmuX/actions/workflows/ci.yml/badge.svg" alt="Quick CI status"></a>
    <img src="https://img.shields.io/badge/language-Rust-orange?logo=rust" alt="Built with Rust">
    <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-blue" alt="Linux, macOS, and Windows">
    <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT License">
    <img src="https://img.shields.io/badge/version-2.7.1-green" alt="Version 2.7.1">
  </p>

  **RusmuX** is a native-window terminal emulator written in Rust. It launches your shell in a pseudoterminal, parses terminal output, and draws it in a resizable desktop window.

  [Features](#what-it-can-do) | [Install](#get-it-running) | [Build](#build-from-source) | [Architecture](ARCHITECTURE.md) | [Kali VM](TESTING_KALI_VMWARE.md) | [Roadmap](ROADMAP.md)
</div>

---

## The honest opening

RusmuX 2.7.1 adds an **Unlimited scrollback** option under Preferences > Terminal. It is a check/uncheck row: when enabled, the **Scrollback lines** row is greyed out and no longer selectable, and every open pane keeps all scrollback without a line cap. Toggling the option applies live to existing panes, and the scrollback capacity changes in place without resetting the screen. It builds on 2.7.0, which added mouse cursor placement in the terminal and mouse control in the built-in panels. Terminal cell and glyph drawing remains CPU-side; Kitty performance parity has not been measured.

## What it can do

- Open a native, resizable window and run your shell through a real PTY.
- Keep tab names and the window title short, concise and unique: shell paths become friendly names (`PowerShell`, `cmd`, `zsh`, `bash`, `fish`), duplicates get numeric suffixes (`PowerShell 2`), and the window title follows the active tab. Rename a tab with `F2` or `Ctrl+Shift+Alt+T` (up to 16 characters). Tab labels are clipped with an ellipsis when space is tight.
- Use a two-row top bar: Session, Actions, Edit, View, and Help menus sit in the menu-bar row with the status pill on its right, and the clipped terminal tab strip sits in its own row below with the new-tab `+` button. Tab labels end with an ellipsis when space is tight. Menu dropdowns open below both rows, and menus close when another menu or panel opens or when you click outside.
- Parse common VT-style output, alternate screens, ANSI attributes (bold, dim, italic, underline, inverse), 256-color and RGB cells, and bounded scrollback. Enable **Unlimited scrollback** in Preferences > Terminal to remove the line cap; the **Scrollback lines** row is greyed out while it is on. Toggling it applies live to open panes.
- Handle keyboard navigation, plain `Ctrl+C` for terminal SIGINT, Kitty-style copy/paste (`Ctrl+Shift+C` / `Ctrl+Insert`, `Ctrl+Shift+V` / `Shift+Insert`), bracketed paste, and drag selection. Printable ASCII, shifted symbols, Unicode text, and the spacebar are sent as UTF-8; `Ctrl` letters and special characters emit their ASCII control bytes; arrows, Home/End, Insert/Delete, PageUp/PageDown, BackTab, and F1-F24 keys use standard xterm sequences, including modifier parameters and application cursor mode. Modern TUIs get full Kitty keyboard protocol support (queries, push/pop/set flags, disambiguated `CSI u` keys, alternate keys, repeat/release events, report-all-keys, and associated text), with xterm `modifyOtherKeys` fallback. `Shift`/`Ctrl`/`Alt+Enter`, `Shift+Tab`, `Alt`+key combos, `Ctrl+Backspace`, and AltGr text are encoded so TUIs such as OpenCode can distinguish them. Text fields in search, history search, the quick-action palette, and tab rename also accept spaces.
- Lock terminal input with `Ctrl+Shift+L` (or View > Lock Terminal Input). While locked, typed keys, IME text, pastes, and mouse reports to the shell are blocked with a visible `INPUT LOCKED` pill; selection, copy, menus, and panels still work. `Ctrl+Shift+I` copies a short diagnostics snapshot with only app version, platform, shell family, renderer, tab count, and settings flags (no environment values, paths, command text, or output).
- Support xterm mouse reporting (SGR, legacy and UTF-8 encodings; press, release, motion and wheel events) for terminal programs, with `Shift` held to keep local selection. Mouse button state is released even when the pointer leaves the terminal, and fractional touchpad wheel deltas accumulate instead of being dropped. A plain left click on the prompt row moves the shell cursor on the same row with arrow keys (primary screen, visible cursor, no scrollback, no mouse reporting; turn it off with **Click moves cursor** in Preferences > Terminal). Double-click selects a word and triple-click selects a line, dragging the scrollbar thumb scrolls the pane, the wheel over the tab row switches tabs, right-click copies the selection or pastes when nothing is selected, double-clicking empty tab-row space opens a new tab, and clicking the status pill opens Preferences. In Preferences, the palette, Resource budget, and Session search, click a row to select it; in Preferences click the value column to change it; click the selected palette row to run it or the selected resource row to pause/resume it. The wheel scrolls those lists and Help, and clicking outside a panel closes it. Tab, close, and `+` buttons highlight on hover. Application cursor keys and DECSCUSR cursor styles (block, bar, underline) are supported too, with a configurable blinking cursor that stays solid while you type.
- Opt in to terminal clipboard writes with **OSC 52 clipboard** in preferences (off by default). Writes are limited to 512 KiB of encoded data and 256 KiB of decoded text, strip control characters and bidi overrides, and clipboard read requests are never answered; a notice reports each write or block.
- Report standard focus-in and focus-out events to the active pane when a program enables DEC private mode 1004; the reported mode is also available through DECRQM.
- Honor DEC synchronized updates (mode 2026) by deferring PTY-driven redraws until the program disables the mode; DECRQM reports its tracked state.
- Open multiple independent PTY tabs in one window, switch with `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Ctrl+Shift+Left`, or `Ctrl+Shift+Right`, reorder with `Ctrl+Shift+,` / `Ctrl+Shift+.`, and open separate windows with `Ctrl+Shift+N` or `Ctrl+Shift+Enter`.
- Split a tab into two independently running shell panes with `Ctrl+Shift+D`; drag the divider to resize them, focus either pane with `Alt+Left` / `Alt+Right`, and close the focused pane with `Ctrl+Shift+W`.
- Restore the last window's tab/split layout, custom tab names, split proportions, active tab/pane, and shell working directories at startup; each restored pane starts a fresh shell. Enable or disable this in Preferences under **Session** (`Restore session`, on by default). Working-directory restore uses OSC 7 reports from the shell integrations documented below. Optionally enable **Restore scrollback** to reopen each pane with a bounded plain-text tail of its previous output (off by default because terminal output can contain sensitive text).
- Group OSC 133 shell-integration commands with their exit status and duration (`Ctrl+Shift+B` opens recent blocks).
- Search saved local command/output excerpts (`Ctrl+Shift+H`); local history capture is opt-in in preferences.
- Pick a readable terminal font in preferences from available curated monospace families (Cascadia Mono/Code, Consolas, Lucida Console, JetBrains Mono, Fira Code, Source Code Pro, IBM Plex Mono, Roboto Mono, Hack, Inconsolata, Anonymous Pro, Droid Sans Mono, Liberation Mono, Noto Sans Mono, Ubuntu Mono, Cousine, Menlo, SF Mono, and Monaco). The default **Auto** choice prefers Noto Sans Mono when installed, then falls back to a sensible platform font (Cascadia Mono on Windows, SF Mono/Menlo on macOS, JetBrains Mono or Liberation Mono on Linux) and keeps a bounded chain for missing glyphs. Cell metrics reserve ascent and descent correctly, and fallback glyphs render at the same point size and baseline as the primary font so characters keep even height and alignment.
- Customize the window and terminal in the built-in preferences panel (`Ctrl+,`): theme presets (Midnight, Matrix, Cyberpunk, Nord, Catppuccin, Dracula, Paper, Kali, Tokyo Night, Gruvbox, Solarized Dark), font family, font size, window padding, cursor shape, cursor blink, scrollbar visibility, background/foreground/accent colors, window decorations, remembered window size, copy-on-select, click-moves-cursor, scrollback limit, unlimited scrollback, bell, startup banner, high contrast, local history, OSC 52 clipboard, paste guard, restore session, and restore scrollback. Scrollable Help (`F1`) lists keys and About; all panels are centred cards with a dim backdrop, are mutually exclusive, and never overlap the top bar.
- Open new tabs and split panes in the active shell's reported working directory, clear the active pane's scrollback with `Ctrl+Shift+K` (Edit > Clear Scrollback), and close a tab with a middle-click on its tab label.
- Ring a brief visual bell border for `BEL` or `ESC g` output; it can be turned off in preferences. In full-screen programs that do not request mouse reporting, the mouse wheel sends Up/Down arrow keys.
- Show a built-in startup banner with a fastfetch-style detail card: `operator@machine`, OS/platform, shell, terminal version, theme, renderer, local time, session mode, telemetry, history state, scrollback limit, open tab count, input-lock state, greeting, tip, and security advice. The left column is a fixed, hand-built RUSMUX ASCII wordmark with a `native rust terminal` tagline, so every launch shows the same readable logo instead of random glyph noise. The banner is an opaque screen over the terminal content, with a responsive centred panel, wrapped info text, clipped art/info columns, and a footer that stays inside the card. It reads only allowlisted local identity values and the local clock, and never prints environment dumps, paths, tokens, or history; press any key or click to dismiss it.
- Zoom the terminal font with `Ctrl+Shift+=` / `Ctrl+Shift+-` or `Ctrl+Wheel`, reset with `Ctrl+Shift+0` or `Ctrl+Shift+Backspace`, toggle fullscreen with `F11` or `Ctrl+Shift+F11`, and scroll output with Kitty-style `Ctrl+Shift+Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End` (or `Shift+PageUp`/`PageDown`).
- Review OSC 8 HTTP(S) links in a confirmation modal before opening them with Ctrl+Click / Command+Click; the URL is validated again before the system handler receives it.
- On Windows, opt in to efficiency mode to apply Windows execution-speed throttling to inactive RusmuX shell processes; active shells are restored to normal scheduling. Preferences also provide an explicit working-set trim action for inactive shells, and `Ctrl+Shift+R` opens startup and direct-child working-set measurements. In that panel, select a background shell and press `P` to pause/resume its output; resuming it by focusing the tab or pane is automatic.
- Auto-detect the best shell for the machine: PowerShell 7, Windows PowerShell, then Command Prompt on Windows; `$SHELL`, the `/etc/passwd` login shell, then the platform default on Linux/macOS.
- Launch allowlisted local developer and security checks from the searchable quick-action palette (`Ctrl+Shift+P`) without typing command lines. Type to filter titles, commands, or groups; paste/multi-line text is not accepted as a command. Security checks are read-only: listening TCP ports, active established connections, UDP listening sockets, top processes, current user and privileges, firewall profile status, network configuration, logged-in sessions, running services, startup programs, scheduled tasks, SSH keys and config, recent sign-ins, kernel hardening, network neighbors, and secret-like environment variable names (names only, never values). Commands run through the detected shell on Linux/macOS and through PowerShell on Windows (even when the interactive default shell is `cmd.exe`); platform-specific entries show the matching PowerShell or Unix command.
- Present frames through WGPU when an adapter is available, with a software-surface fallback for VMs and older systems. The GPU handles packed-frame channel conversion and presentation; cell and glyph rasterization remains CPU-side.
- Display direct PNG, RGB, and RGBA images through a bounded Kitty graphics subset: transmit/store (`a=t`), transmit/place (`a=T`), reuse (`a=p`), source cropping, cell-pixel offsets, feature queries (`a=q`), image/placement acknowledgements, chunked transfers, and basic deletion.
- Use the RusmuX logo as the app icon on the window, Linux launcher, and macOS app bundle.
- Keep PTY output buffering bounded and give useful errors when startup or terminal I/O fails.
- Reply to common DSR, DA, OSC color, DECRQM, and terminal size queries, including cursor, text grid, cell pixel and terminal pixel reports.

RusmuX is still filling out pane, rendering, and image-protocol support. See [current limits](#known-limits), or the [roadmap](ROADMAP.md) for the parts still to explore.

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+T` | New shell tab |
| `F2` / `Ctrl+Shift+Alt+T` | Rename the current tab (`Enter` saves, `Esc` cancels) |
| `Ctrl+Shift+D` | Split active tab into two side-by-side shells |
| `Ctrl+Shift+Left` / `Ctrl+Shift+Right` | Previous / next tab (Kitty-compatible) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+Shift+,` / `Ctrl+Shift+.` | Move active tab backward / forward |
| `Ctrl+Shift+W` / `Ctrl+Shift+Q` | Close active pane, or close the tab when it has one pane |
| `Ctrl+Shift+F` / `Ctrl+Shift+/` | Search the active pane's scrollback (`Enter` next, `Shift+Enter`/`Up` previous, `Esc` close) |
| `Ctrl+Shift+K` | Clear the active pane's scrollback |
| `Ctrl+Shift+Up` / `Ctrl+Shift+Down` | Scroll output one line |
| `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown` | Scroll output one page (Kitty-compatible) |
| `Ctrl+Shift+Home` / `Ctrl+Shift+End` | Scroll to oldest / newest output |
| `Shift+PageUp` / `Shift+PageDown` | Scroll output one page |
| `Ctrl+Shift+C` / `Ctrl+Insert` | Copy current selection (`Ctrl+C` still sends SIGINT) |
| `Ctrl+Shift+V` / `Shift+Insert` | Paste from clipboard (multi-line text asks first) |
| `Ctrl+Shift+B` | Show recent OSC 133 command blocks |
| `Ctrl+Shift+H` | Search locally saved command and output excerpts |
| `Ctrl+Shift+P` | Searchable quick action palette (developer and security checks) |
| `Ctrl+Shift+L` | Lock / unlock terminal input |
| `Ctrl+Shift+I` | Copy a safe diagnostics snapshot |
| `F11` / `Ctrl+Shift+F11` | Toggle fullscreen |
| `Ctrl+Shift+=` / `Ctrl+Shift+-` / `Ctrl+Wheel` | Font larger / smaller |
| `Ctrl+Shift+0` / `Ctrl+Shift+Backspace` | Reset font size |
| Right-click | Copy the selection, or paste when nothing is selected |
| Left-click prompt row | Move the shell cursor on the same row (toggle in Preferences > Terminal) |
| Click rows / value column / wheel in panels | Select settings, run palette actions, pause resource rows, scroll lists; click outside closes |
| Double-click / Triple-click | Select a word / select a line |
| Drag the scrollbar | Scroll the active pane |
| Wheel on the tab bar | Switch to previous / next tab |
| Double-click empty tab row | Open a new tab |
| Click the status pill | Open Preferences |
| Middle-click a tab | Close that tab |
| `Ctrl+Click` / `Command+Click` | Review and confirm an OSC 8 HTTP(S) hyperlink before opening |
| `Alt+Left` / `Alt+Right` | Focus left or right split pane |
| `Ctrl+Shift+N` / `Ctrl+Shift+Enter` | Open a separate RusmuX window |
| `Ctrl+,` | Preferences: appearance, window, and terminal options |
| `Ctrl+Shift+R` | Windows: resource budget panel (`P` pauses/resumes selected background output) |
| `F1` | Scrollable shortcut list and About |
| `Esc` | Close the open menu or panel |

Pasting multiple lines displays a preview and requires `Enter` to send; press `Esc` to cancel. When the running program enables bracketed paste, the paste is sent in one bounded chunk without the preview. Single-line pastes are sent immediately. With **Paste guard** on (the default), pasted text that matches high-risk shell patterns (download-and-pipe to a shell, recursive deletion of a root, home, or system path, direct disk writes, world-writable root paths, encoded payload execution, or a fork bomb) opens a review modal that lists each reason before anything reaches the shell; press `Enter` to send anyway or `Esc` to cancel. Paste guard is a warning aid, not a sandbox, and can be turned off in Preferences > Terminal.
When output has scrollback and the scrollbar is shown, a thin indicator on the right edge shows the current position and the grid reserves a 6 px gutter so terminal cells do not draw under it; it is visual only, while the mouse wheel and scroll shortcuts move the view.
Command blocks require a shell integration that emits OSC 133 prompt/command markers. Source the matching script from your interactive shell startup file: `scripts/shell-integration/bash.sh` in `~/.bashrc`, `scripts/shell-integration/zsh.zsh` in `~/.zshrc`, `scripts/shell-integration/fish.fish` in `~/.config/fish/config.fish`, or add `. 'C:\path\to\RusmuX\scripts\shell-integration\powershell.ps1'` to your PowerShell `$PROFILE`. Restart the shell after editing its startup file. RusmuX records only the last 512 blocks in memory per pane; no shell hooks are installed automatically and command blocks are not persisted.
To persist local session search data, enable **Save local command history** in preferences. Capture is off by default. `history.log` beside the preferences stores at most 2,000 command/status/duration records with up to 512 bytes of output excerpt per command; use `Ctrl+Shift+Delete` in the session search panel to clear it. This data is local, unencrypted, and is not included in workspace restoration.

On macOS, `Command+C` and `Command+V` also work in place of the copy and paste shortcuts. On Windows, plain `Ctrl+V` pastes as well; `Ctrl+Shift+V` and `Shift+Insert` always paste. The quick-action palette includes formatting, strict Clippy, tests, Rust dependency audit, Git status/diff checks, system information, disk usage, and read-only security checks (listening ports, active connections, UDP sockets, top processes, user/privileges, firewall status, network configuration, logged-in sessions, running services, startup programs, scheduled tasks, SSH keys and config, recent sign-ins, kernel hardening, network neighbors, and secret-like environment variable names). It detects the machine type and shell at startup: Linux and macOS run commands through your detected shell (`$SHELL`, else the login shell from `/etc/passwd`, else zsh on macOS or bash/zsh/fish/sh on Linux); Windows runs PowerShell-syntax actions through `powershell.exe` so they also work when the default shell is `cmd.exe`. Commands that differ by system show the right version in the palette (for example `Get-NetTCPConnection -State Listen` on Windows and `ss -tulpn` on Unix). Actions run as separate tabs and require selecting an entry and pressing Enter. They never evaluate arbitrary user text.

The graphics path tries WGPU first and falls back to a software window surface when no usable GPU adapter is available. Set `RUSMUX_RENDERER=software` to force the fallback, or `RUSMUX_RENDERER=gpu` to require WGPU (startup returns an error if it cannot initialize). In WGPU mode, the app copies packed CPU pixels directly and uses a cached shader for channel conversion and presentation; terminal cells, glyphs, and Kitty images are still rasterized on the CPU. Rendering keeps glyph and ligature-shaping caches with fast FNV hashing, measures chrome and banner metrics only when the font or size changes, caches the primary ASCII character map and active clip rectangle, skips default-background fills and blank cells, uses faster integer alpha blending, and coalesces output-driven redraws to at most one frame per 8 ms.

For local rendering measurements, set `RUSMUX_PROFILE_RENDER=1` before launch. RusmuX prints rolling p50/p95 CPU composition and composition-plus-presentation times every 120 frames. In both RusmuX and Kitty, run the same deterministic workload from the repo root, for example `python3 scripts/bench/render-workload.py stream --lines 20000`; other modes are `unicode`, `colors`, and `prompts`. This is a measurement aid, not a Kitty comparison. For a fair comparison, use the same machine, display size, font, output workload, renderer/vsync settings, repeat each run, and record frame timings, completion time, and memory.

The preferences panel changes settings immediately and saves them to `~/.config/rusmux/config.toml` (or `$XDG_CONFIG_HOME/rusmux/config.toml`; macOS uses `~/Library/Application Support/Rusmux/config.toml`; Windows uses `%APPDATA%\RusmuX\config.toml`). It is grouped into Appearance, Window, Terminal, Session, and Performance sections. Window decorations can be turned off for a frameless window; drag the empty tab-bar area to move it. Remembered window size is saved on close. The scrollback limit applies to new tabs and the next launch; existing parsers keep the limit they started with. You can edit the TOML file directly for custom hex colors. On Unix, preference, workspace, and history files are created owner-only (0600) in an owner-only folder when RusmuX creates it, and symbolic links are refused.
High-contrast mode uses a black background, white text, yellow links/accents, and overrides terminal-provided foreground/background colors. On Windows, the system high-contrast setting enables it automatically; it can also be toggled manually in preferences. AccessKit exposes tab names and the active terminal pane(s)' visible text to screen readers; screen-reader activation can select a tab. Terminal text is read-only, and the accessibility tree does not yet include modal panels or off-screen scrollback.

The last workspace layout is stored separately in `workspace.toml` beside the preferences. **Restore session** is on by default in Preferences > Session; RusmuX restores tab names, split panes and proportions, active tab/pane, and shell working directories reported by OSC 7. Source the matching shell integration to keep working-directory restore current. **Restore scrollback** is opt-in (off by default): when enabled, RusmuX saves a bounded plain-text tail of up to 32 KiB per pane (256 KiB total) in `workspace.toml` and replays it as plain text before the fresh shell prompt; colors and escape sequences are not restored. RusmuX still starts fresh shells and does not restore running processes, in-flight jobs, or shell command history. Missing or invalid directories fall back to the shell's normal startup directory. Launching RusmuX with command arguments skips workspace restore and does not overwrite the saved layout. Turning Restore session off also stops workspace saving, leaving an existing saved layout untouched; the workspace and scrollback snapshots are local, unencrypted, and owner-only on Unix.

## Get it running

### Install a release binary (recommended)

The installer detects Linux/macOS and CPU architecture, downloads the matching release archive, verifies its SHA-256 checksum, installs the app and icons under your home directory, and adds `~/.local/bin` to your shell startup file. It does not need Git or Rust. You need `curl`, `tar`, and `sha256sum` (or macOS `shasum`). On Linux, RusmuX also needs the normal X11/Wayland desktop runtime libraries for your distro. Windows users use the ZIP archive or the per-user setup executable instead.

```sh
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL \
  https://raw.githubusercontent.com/Karmanya03/RusmuX/v2.7.1/scripts/install-release.sh \
  -o install-rusmux.sh
less install-rusmux.sh
sh install-rusmux.sh
```

Review the downloaded script before running it. It verifies the archive against the published SHA-256 file, which detects accidental corruption but is not a digital signature or independent publisher authentication. The installer only changes the current user's files by default. To explicitly register RusmuX as `x-terminal-emulator` on supported Debian-family and Fedora-family distributions (requires `sudo`):

```sh
sh install-rusmux.sh --set-default
```

Remove the reviewed bootstrap script afterward with `rm install-rusmux.sh`.

The GNU Linux archives are built on Ubuntu 22.04 for a broad glibc baseline. The `linux-x86_64-musl` archive is dynamically linked to musl; it still needs the Linux desktop libraries supplied by the system. It is not a fully static, dependency-free GUI binary. RusmuX publishes Linux x86_64 GNU and musl, Linux ARM64 GNU, and macOS Intel and Apple Silicon archives. Unsupported OS/CPU combinations get a clear installer error.

Windows packages include `rusmux.exe`, its adjacent `asInvoker` manifest, a ZIP archive, and a per-user setup executable with an optional desktop shortcut. Both installation paths use `%LOCALAPPDATA%\Programs\RusmuX` and do not request administrator privileges. The archive and setup executable are not Authenticode-signed; checksums do not authenticate their publisher. To install the latest published release from PowerShell, run `irm https://raw.githubusercontent.com/Karmanya03/RusmuX/main/scripts/install-windows.ps1 | iex`. This adds the install directory to your user PATH; open a new PowerShell window and run `rusmux`. The setup executable can also create a desktop shortcut. If the v2.7.1 release is not published yet, download the ZIP or setup executable from the latest available [GitHub Release](https://github.com/Karmanya03/RusmuX/releases).

Release builds are configured to publish target-specific CycloneDX SBOMs and GitHub Sigstore attestations for provenance and SBOMs. After a release is built with this workflow, verify a downloaded asset with `gh attestation verify <asset> --repo Karmanya03/RusmuX`. These attestations improve traceability but do not replace Authenticode signatures, macOS notarization, or detached Linux release signatures.

### Update an existing install

If RusmuX is already installed, the update script downloads the latest release, verifies its SHA-256 checksum, and overwrites the existing binary, icons, and app bundle (or Windows executable and manifest) in place. Preferences, workspace, and local history are left untouched. On Linux/macOS:

```sh
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/Karmanya03/RusmuX/main/scripts/update-release.sh | sh
```

On Windows PowerShell (close any running RusmuX windows first):

```powershell
irm https://raw.githubusercontent.com/Karmanya03/RusmuX/main/scripts/update-windows.ps1 | iex
```

To refresh the system `x-terminal-emulator` copy on Linux as well, pass `--set-default` (`... | sh -s -- --set-default`). If a system copy exists at `/usr/local/bin/rusmux` or `rusmux` resolves to another path, the updater warns you to refresh it instead of silently leaving an older command in place. To pin a specific release, pass `--version 2.7.1` on Linux/macOS or run the Windows script with `-Version 2.7.1`. Review the downloaded script before running it; like the installer, checksum verification detects accidental corruption but is not a publisher signature.

### Build from source

For development, install Git, Rust 1.88+, and a working desktop development environment. On Windows, install the MSVC C++ build tools and Rust's `x86_64-pc-windows-msvc` target. Windows builds choose PowerShell 7, Windows PowerShell, then Command Prompt when no shell is specified. Linux and macOS builds use `$SHELL` when it points to a valid shell, otherwise the login shell from `/etc/passwd`, otherwise the platform fallback list (zsh on macOS; bash, zsh, fish, then sh on Linux).

On Linux, install the native build packages first (Debian, Ubuntu, or Kali example):

```sh
sudo apt update && sudo apt install -y build-essential pkg-config libx11-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev
```

On macOS, install Xcode Command Line Tools with `xcode-select --install`. Install Rust with [rustup](https://rust-lang.org/tools/install) if needed.

The source installer builds RusmuX with the locked dependencies, installs the app and icons, adds `~/.local/bin` to your detected shell profile, and launches no remote script. Run it in your Linux or macOS terminal:

```sh
git clone --depth 1 https://github.com/Karmanya03/RusmuX.git "$HOME/RusmuX" && (cd "$HOME/RusmuX" && sh scripts/install.sh)
```

The source installer does not change system-wide terminal settings by default. To explicitly register `x-terminal-emulator` on supported Linux distributions (requires `sudo`):

```sh
git clone --depth 1 https://github.com/Karmanya03/RusmuX.git "$HOME/RusmuX" && (cd "$HOME/RusmuX" && sh scripts/install.sh --set-default)
```

The source checkout stays at `~/RusmuX`. To update and reinstall later, run `git -C "$HOME/RusmuX" pull --ff-only && (cd "$HOME/RusmuX" && sh scripts/install.sh)`.

Then open a new shell and run:

```sh
rusmux
rusmux --shell zsh
rusmux -- /bin/bash --noprofile
```

Without `--shell`, RusmuX auto-detects the shell for the current machine: PowerShell on Windows, and your login or preferred Unix shell on Linux and macOS.

The command is `rusmux`; the project is styled **RusmuX**. Capitalization is for the logo. Your shell executable is lowercase because filesystems already have enough opinions.

The installer detects Linux distribution/kernel or macOS, installs to `~/.local/bin`, and creates a desktop entry or macOS app bundle. Linux's default terminal setting is distro-dependent. macOS has no universal command to replace Terminal.app for every app.

## Build from source

```sh
cargo build --release --locked
cargo run --release
cargo test --locked
```

Linux needs an X11 or Wayland desktop and the native libraries used by Winit. macOS needs Xcode Command Line Tools. RusmuX scans standard system and user font folders for curated monospace families and uses **Auto** by default, preferring Noto Sans Mono when installed (then Cascadia Mono on Windows, SF Mono/Menlo on macOS, JetBrains Mono/Liberation Mono on Linux). Pick another family in Preferences > Font. `RUSMUX_FONT=/path/to/font.ttf` overrides the preference and chooses the primary TTF/OTF font directly; the fallback chain for missing glyphs remains bounded.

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

RusmuX implements resizable side-by-side two-pane splits and persists their proportions. Its bounded Kitty graphics subset supports direct PNG/RGB/RGBA transfers, chunked uploads, image storage/reuse, crop and cell-pixel offsets, feature/protocol queries, acknowledgements, and basic deletion. File/shared-memory transfers, animation, z-ordering, and all deletion selectors remain unsupported. Sixel/iTerm2 images, nested pane trees, GPU cell/glyph rasterization, and many VT behaviors remain unsupported. Common terminal status, device attribute, OSC color, DEC mode, grid-size, cell-pixel, and terminal-pixel queries are answered, but this is not full VT/ECMA-48 conformance; interactive vim/tmux compatibility and Kitty performance parity have not been verified. OSC 8 HTTP(S) hyperlinks open only after Ctrl/Command-click shows a confirmation modal and the URL is re-validated. OSC 52 clipboard writes are opt-in and write-only; clipboard reads are never answered, and italic text uses a cached synthetic slant rather than a separate italic font file. Menu dropdowns and centred modal panels are drawn as one exclusive overlay at a time; the top-bar tab strip ellipsizes labels instead of overlapping the status pill. Restoring scrollback is opt-in and plain-text only (bounded per pane and in total), and restores fresh shells rather than running processes or in-flight jobs. Ligature shaping applies to contiguous printable ASCII cells with the same style in the primary font and needs a font that provides ligatures. Windows release packages are not Authenticode-signed. Linux/macOS interactive use still needs real-machine verification. Efficiency mode is opt-in; working-set trimming is manual, affects only inactive direct child shells, and can cause paging delays when they resume. Pausing an output stream applies bounded PTY backpressure and process throttling but does not suspend arbitrary child computation. Some full-screen applications may rely on missing behavior. Keep your regular terminal installed; RusmuX is still learning its letters.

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
