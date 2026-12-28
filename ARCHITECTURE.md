# Rusmux architecture

This document describes the implementation that exists in this repository. The code is currently concentrated in `src/main.rs`; the conceptual boundaries below are intended to guide its next extraction into modules as features grow.

## System view

```mermaid
flowchart LR
    User[Keyboard, mouse, window manager]
    UI[winit window and event loop]
    Input[Input and clipboard handling]
    PTY[portable-pty master]
    Shell[User shell or command]
    Reader[PTY reader thread]
    Parser[vt100 screen parser]
    Callbacks[Terminal callbacks]
    Graphics[Bounded Kitty image protocol side channel]
    Renderer[Cell renderer]
    Font[swash/Skrifa font scaler and glyph cache]
    Frame[CPU cell and glyph framebuffer]
    GPU[WGPU texture presentation]
    Fallback[softbuffer software surface]

    User --> UI
    UI --> Input
    Input --> PTY
    PTY <--> Shell
    Shell --> PTY
    PTY --> Reader
    Reader -->|event-loop user event| UI
    UI --> Parser
    UI -->|preserve original PTY bytes| Graphics
    Graphics -->|bounded protocol replies| PTY
    Parser --> Callbacks
    Parser --> Renderer
    Graphics --> Renderer
    Font --> Renderer
    Renderer --> Frame
    Frame --> GPU
    Frame --> Fallback
    GPU --> UI
    Fallback --> UI
```

The PTY master is the boundary between the emulator and the child process. The shell sees a terminal device, not a pipe, so interactive programs can use normal terminal input, output, and resize behavior.

## Output and redraw sequence

```mermaid
sequenceDiagram
    participant P as Shell process
    participant T as PTY master
    participant R as Reader thread
    participant E as winit event loop
    participant V as vt100 parser
    participant G as CPU cell and glyph renderer
    participant W as WGPU presentation
    participant S as softbuffer fallback

    P->>T: terminal bytes / ANSI sequences
    T->>R: read available bytes
    R->>E: send user event
    E->>V: parse bytes into screen state
    V-->>E: title callback or updated screen
    E->>G: request redraw
    G->>G: paint cells, glyphs, images, and cursor
    G->>W: upload RGBA frame when GPU available
    W-->>E: present WGPU texture
    G->>S: present frame if WGPU unavailable or disabled
    S-->>E: present software surface
```

Input travels in the opposite direction: window key or paste events are encoded as terminal bytes and written to the PTY master. The encoder follows the active keyboard protocol: legacy xterm, xterm `modifyOtherKeys`, or the Kitty keyboard protocol with per-screen flag stacks (disambiguate, alternate keys, event types, all keys as escape codes, and associated text). When the running program enables xterm mouse reporting, pointer press, release, motion and wheel events are encoded (SGR, legacy or UTF-8) and written to the PTY; holding `Shift` keeps local selection. Mouse release is forwarded even outside the terminal area, and wheel deltas keep their fractional remainder. Arrow, Home and End keys follow application cursor mode, and the cursor draws the block, bar or underline style requested with DECSCUSR. A window resize updates the PTY size and resizes the parser grid. Scrollback and selection are frontend state layered on the parser's screen.

## Responsibilities and ownership

| Area | Current implementation | Responsibility |
|---|---|---|
| Window/events | `winit` | Window lifecycle, keyboard, mouse, resize, focus, and redraw events |
| UI layout and clipping | `src/main.rs` helpers | Shared `Rect`, two-row `top_bar_layout` (menu row above, tab row below, plus button and status pill in their rows), `modal_rect`, `fit_text`, and a thread-local clip stack (`ClipGuard`) keep menus, tabs, panels, banner regions, panes, and Kitty image pixels inside their own bounds |
| Overlay state | `OverlayKind` / `active_overlay()` | Makes menus and modal panels mutually exclusive; each modal is a centred card over a dimmed backdrop with a `MenuAction` table for menus |
| Accessibility | `accesskit` + `accesskit_winit` | Expose tab labels and active visible pane text; screen-reader tab activation selects the tab |
| Shell detection | `shell.rs` | Detect the machine's shell (PowerShell 7, Windows PowerShell, cmd.exe on Windows; `$SHELL`, passwd login shell, then platform fallback on Unix) and build the arguments that run a quick-action command in that shell |
| PTY/process | `portable-pty` | Create a native PTY, spawn the selected shell, read output off the UI thread, write user input, and propagate terminal dimensions |
| Terminal state | `vt100` (local copy in `vendor/vt100`) | Parse terminal output into a cell grid with colors, cursor, alternate screen, and scrollback; the local copy adds live scrollback-capacity changes so Preferences can apply limits and unlimited mode to open panes without resetting the screen |
| Terminal replies | `terminal_queries.rs` | Bounded scanner for DSR, DA, DECRQM, OSC color and text/cell/pixel size queries; original output bytes still go to `vt100` |
| Terminal clipboard | `TerminalCallbacks` + `decode_osc52` | Opt-in OSC 52 clipboard writes (off by default in preferences): bounded to 512 KiB encoded and 256 KiB decoded text, strips controls and bidi overrides, reports writes or blocks, and never answers clipboard reads |
| Terminal callbacks | `TerminalCallbacks` | Capture OSC titles, bounded OSC 8 links, bounded OSC 133 command metadata, and bell requests |
| Fonts | `fonts.rs` + `swash` | Discover curated monospace families in standard font directories with bounded scanning, resolve the `Auto` default or a validated family preference, and keep a bounded fallback chain for missing glyphs; `RUSMUX_FONT` still overrides with a direct file path |
| Rendering | `swash`/`skrifa` + `pixels`/WGPU + `softbuffer` | Rasterize text and terminal cells into a reusable packed CPU frame; cache glyphs, shaped ASCII runs, primary ASCII charmap and chrome/banner metrics; skip default-background fills and blank cells; blend with integer divide-by-255; copy the frame directly to the WGPU texture, swizzle channels in a cached GPU shader, and present it, with a software window-surface fallback. Output-driven redraws are paced to one frame per 8 ms; cursor blink toggles every 530 ms while focused and resets while typing |
| Inline graphics | `graphics::KittyGraphics` + `image` | Bounded side-channel parser for direct PNG/RGB/RGBA Kitty transfers, chunk assembly, a capped image cache, basic placements/deletion, and protocol query/acknowledgement replies |
| Clipboard | `arboard` | Copy selected text and paste text, including bracketed-paste delimiters when enabled; pasted control characters are stripped, risky pasted text is reviewed by the paste guard before sending, and multi-line pastes require confirmation only when bracketed paste is off |
| Paste guard | `command_guard.rs` | Static pattern checks for high-risk shell pastes (download-and-pipe, destructive recursive delete, disk writes, world-writable root, encoded payload execution, fork bombs); returns short reason labels for the confirmation modal and never executes or rewrites the text |
| Preferences and local storage | `settings.rs`, `workspace.rs`, `fonts.rs`, `history.rs`, `storage.rs` | Validate and persist preferences, workspace layout, optional plain-text scrollback snapshots, and opt-in local history; atomic private writes, size limits, and symlink refusal |
| Startup banner | `banner.rs` | Build the fastfetch-style local card from allowlisted identity values, the local clock, a time-aware greeting, a security tip, and a fixed hand-built RUSMUX ASCII wordmark with a `native rust terminal` tagline |
| CLI | `clap` | Parse shell selection and command arguments |
| Process controls | `process_controls.rs` on Windows | Apply opt-in execution-speed throttling and explicit working-set trimming to inactive PTY child processes; sample working-set sizes for the resource panel; no elevation is requested |

The event loop owns `App` and a vector of terminal tabs. Each tab owns one PTY parser and may own a second split-pane PTY; the split ratio and validated OSC 7 working directories are persisted with the workspace layout. When the user enables Restore scrollback, the workspace also stores a bounded plain-text tail per pane (validated on load, replayed before the fresh shell prompt); Restore session controls whether the workspace is loaded and saved. Preferences can change the scrollback capacity of every open pane live, including an opt-in unlimited mode that keeps all rows in a growable ring buffer; only visible rows are drawn or measured, and workspace snapshots stay bounded. Each pane owns its writer, child process control handle, parser, image state, current directory, and bounded output receiver. Reader threads send immutable byte chunks through a 64-item synchronous channel and a small winit wakeup event. At 16 KiB per read, each pane's queued PTY output is capped near 1 MiB; if the UI falls behind, that reader blocks and PTY backpressure slows its child. Child-watcher threads wait for each shell and update a shared liveness flag. UI state and terminal parsing remain on the event-loop thread to avoid concurrent mutation of screen grids. Bounded side scanners answer terminal queries, track DEC focus/synchronized-update modes and keyboard protocol stacks (Kitty flags and `modifyOtherKeys`) beside `vt100`, and collect Kitty graphics replies; all pass the original output unchanged to the screen parser.

The AccessKit tree exposes tab labels and visible text from active panes. It is intentionally read-only apart from selecting tabs, omits modal panels and off-screen scrollback, and is initialized before the window is shown.

On Windows, efficiency mode is disabled by default and can be enabled in preferences. When enabled, RusmuX uses `SetProcessInformation` to throttle execution speed for inactive tab/pane child processes and clears the throttle when they become active. A separate preferences action can manually request trimming the working sets of inactive direct PTY child processes. Trimming may cause paging delays when a shell resumes. `Ctrl+Shift+R` opens a resource panel that measures time to first frame and samples each live direct shell process's resident working set once per second; its total is a sum, so shared pages can be counted more than once. From that panel, `P` stops draining the selected inactive pane's bounded PTY queue and applies process throttling; queued output is preserved and activation resumes draining. This provides backpressure but does not stop child work that does not write to the PTY. These controls do not suspend a process, target descendants, nor request elevation; API failures are reported to stderr and the preferences panel reports trim results.

## Startup and runtime flow

1. Parse `--shell` and trailing command arguments. If no shell is specified, auto-detect the machine's shell: on Windows prefer PowerShell 7, then Windows PowerShell, then `cmd.exe`; on Unix prefer `$SHELL`, then the login shell from `/etc/passwd`, then the platform fallback list (zsh first on macOS; bash, zsh, fish, then sh on Linux).
2. Load preferences first, then create a hidden native window using the saved size and decoration settings, initialize WGPU presentation with a cached frame-conversion shader and softbuffer fallback, discover curated fonts and load the preferred family (`Auto` resolves to a platform-appropriate monospace font, while `RUSMUX_FONT` overrides with a direct file path), calculate the initial rows and columns from pixel size, padding, and cell metrics, and build the local startup banner. Initialize the AccessKit adapter before showing the window.
3. Open a PTY with those dimensions, spawn the child with `TERM=xterm-256color`, `COLORTERM=truecolor`, and `TERM_PROGRAM=Rusmux`, then split PTY reading and writing across the reader thread and UI-owned terminal state.
4. Parse PTY output, track DEC focus and synchronized-update modes, answer supported terminal queries, and scan bounded side channels for Kitty image sequences and replies. Render the two-row top bar (menu bar with status pill, then tab strip with new-tab button), the active tab's one or two clipped panes, the optional scrollbar in a reserved gutter, and at most one active menu or centred modal panel when the window requests a redraw. Menu dropdowns start below the tab row. The active pane's parser grid excludes the scrollbar gutter so cells never draw beneath it. The startup banner, when enabled, draws an opaque backdrop over the content area before its centred fastfetch-style card; its fixed wordmark art is rebuilt with the card at startup or when reopened from View.
5. On resize, update every tab and pane's PTY/parser dimensions. Closing a pane or tab terminates only its child processes; closing the window or using Session > Quit runs one shutdown path that saves preferences and the workspace, terminates all remaining processes, and exits.

Keyboard shortcuts create/switch/close tabs, move tabs, split a tab into two side-by-side PTYs, focus either pane, navigate scrollback, zoom the font, toggle fullscreen, lock input, copy a diagnostics snapshot, and spawn another RusmuX process for a separate window. The quick-action palette is filterable and launches a fixed, allowlisted list of Development and Security commands in new tabs. On Linux/macOS, commands run through the detected login shell (`-l -c ...`). On Windows they run through PowerShell (`-NoLogo -Command ...`); if the interactive default shell is `cmd.exe`, `action_shell()` selects `powershell.exe` so PowerShell-syntax actions still work. The palette query only filters the static list and never reaches the shell; each action stores a Unix command and a Windows PowerShell command, so platform-specific entries such as system information, disk usage, and security checks show and run the matching variant. The security group is read-only (listening ports, established connections, UDP sockets, top processes, user/privileges, firewall status, network configuration, logged-in sessions). Input lock blocks keyboard, IME, paste, and mouse-report writes to the PTY while leaving selection, copy, and panels usable; the diagnostics copy contains only version, platform, shell family, renderer, tab count, and settings flags. Appearance settings are read from and saved to a user TOML file. `RUSMUX_RENDERER=software` forces the fallback; `RUSMUX_RENDERER=gpu` makes WGPU initialization mandatory. `RUSMUX_PROFILE_RENDER=1` logs rolling p50/p95 CPU frame composition and composition-plus-presentation times every 120 redraws.

## Failure handling

- **Window or graphics setup:** startup returns an error with context if window or surface setup fails. WGPU adapter/device setup falls back to softbuffer unless `RUSMUX_RENDERER=gpu` requires it. Frame allocation, resize, upload, and present errors are reported with context.
- **Inline graphics:** APC collection is limited to 8 MiB; decoded PNG dimensions and allocation are limited, cached image pixels are capped at 4 MiB per pane, and placements at 128 per pane. Invalid/unsupported transfers are ignored. Kitty file and shared-memory transfer modes are never opened, avoiding terminal-sequence-controlled filesystem access.
- **Font discovery:** `RUSMUX_FONT` is tried first; otherwise the validated font-family preference resolves to a curated family discovered in standard system/user font folders (bounded directory depth, directory count, and entry count), with `Auto` choosing a platform default. Curated fallback faces and known platform monospace/text/symbol paths follow; up to six faces and 96 MiB total are retained, and each file is capped at 64 MiB. Missing glyphs use the first fallback face that contains them. If an explicit `RUSMUX_FONT` cannot be read or parsed, startup fails with its path and error; if no default font parses, startup requests `RUSMUX_FONT`. Changing the font preference in-app reloads the chain and falls back to the previous chain on failure.
- **PTY and process startup:** PTY open, reader/writer creation, shell spawn, and worker-thread spawn each return contextual startup errors.
- **PTY I/O:** read failure ends the reader thread; write/flush failure is logged without panicking the UI thread.
- **Resize:** invalid zero-sized dimensions are ignored; PTY resize errors are logged and the parser grid remains at its prior size.
- **Clipboard:** clipboard initialization is optional. If the OS clipboard is unavailable, terminal input and display still work; paste/copy operations simply have no clipboard data source.
- **Mutex recovery:** poisoned shared state is recovered with `into_inner()` so a previous thread panic does not automatically panic the UI loop.

## Platform and installation model

```mermaid
flowchart TD
    Start{Choose installer} -->|Build from source| Source[scripts/install.sh]
    Start -->|Verified release archive| Binary[scripts/install-binary.sh]
    Start -->|Experimental Windows package| Win[Per-user setup executable or PowerShell archive installer]
    Source --> Kernel{uname kernel}
    Binary --> Kernel
    Kernel -->|Linux| Distro[Read /etc/os-release]
    Kernel -->|Darwin| Mac[Create ~/Applications/Rusmux.app]
    Distro --> UserBin[Install to ~/.local/bin]
    Mac --> UserBin
    UserBin --> Profile[Add ~/.local/bin to detected shell profile once]
    UserBin --> Desktop[Linux: write user desktop entry]
    Distro --> OptIn{--set-default?}
    Win --> WinUser[Install under LocalAppData; no elevation]
    WinUser --> WinPath[Add install directory to user PATH]
    OptIn -->|No| Done[Finish user install]
    OptIn -->|Yes, supported alternatives tool| System[Install /usr/local/bin/rusmux with sudo]
    System --> Default[Select x-terminal-emulator alternative]
    OptIn -->|No, unsupported distro| Manual[Keep install; print desktop-specific instructions]
```

The Linux/macOS installer performs a user install and changes no system-wide terminal settings by default. Passing `--set-default` on supported Linux distributions installs a system copy with `sudo` and changes the `x-terminal-emulator` alternatives link. Debian-family systems commonly expose `x-terminal-emulator` through `update-alternatives`; Fedora/RHEL-family systems use the `alternatives` tool, but desktop launchers can also store their own terminal preference. macOS receives an app bundle and a PATH command; there is no universal supported command-line API to replace Terminal.app as the default terminal for all applications. Experimental Windows releases include an Inno Setup executable configured with `PrivilegesRequired=lowest` and a PowerShell ZIP installer that verifies the archive SHA-256. Both install under `%LOCALAPPDATA%\Programs\RusmuX`; the PowerShell installer also modifies only the current user's PATH. Neither artifact is digitally signed.

## Current design limits

The renderer rasterizes cells and glyphs into a CPU framebuffer; WGPU copies packed pixels and performs channel conversion/presentation when available, and softbuffer is the fallback. It is not yet a GPU cell/glyph renderer. No Kitty performance-parity claim is made: repeatable, controlled comparisons against a named Kitty version on matching hardware have not been run. The current bounded Kitty graphics subset handles direct PNG/RGB/RGBA uploads, chunking, storage and reuse, cropping, cell-pixel offsets, protocol/feature queries, acknowledgements, and basic deletion; file/SHM transfer, animation, z-order, and all deletion selectors remain unsupported. RusmuX answers common cursor/status, device-attribute, OSC color, DEC mode, text-grid, cell-pixel and terminal-pixel queries, while complete VT/ECMA-48 conformance still requires a broader external corpus and interactive vim/tmux compatibility checks. Nested panes and Sixel/iTerm2 image protocols remain unsupported. Linux/macOS desktop use has not been validated on physical machines, and Windows/macOS packages are unsigned. Ligature shaping for ASCII runs is implemented through `swash`. The curated font picker covers ordinary monospace families and a platform-aware `Auto` default; custom font browsing in the UI is not implemented (use `RUSMUX_FONT`). Session restoration covers layout, working directories, and opt-in plain-text scrollback; running processes and command history are not restored.

The supplied logo is embedded into the executable for the window icon. The install script uses generated PNG sizes for the Linux desktop launcher and builds a macOS `.icns` bundle from the same source. Run `cargo run --example generate-icons` after replacing the logo.

The app's font rasterizer was moved to `swash`/`skrifa`; `cargo audit` still reports `ttf-parser` as unmaintained through the Linux-only `winit -> sctk-adwaita -> ab_glyph` dependency chain. Windows builds use the native ConPTY implementation in `portable-pty`, prefer PowerShell 7 then Windows PowerShell then `cmd.exe`, and store preferences under `%APPDATA%\RusmuX`. Unix builds select `$SHELL`, then the `/etc/passwd` login shell, then platform fallbacks (zsh on macOS; bash/zsh/fish/sh on Linux) and store preferences under `~/.config/rusmux/config.toml`. Their external executable manifest requests `asInvoker`; package archives must keep `rusmux.exe.manifest` beside `rusmux.exe`. See [SECURITY.md](SECURITY.md) for the audited status and handling plan.

Next, move the pane tree, terminal state, protocol/image cache, and renderer out of `src/main.rs` behind explicit module interfaces. Keep the event loop as the only owner of mutable terminal state, and preserve the PTY byte-stream boundary so shell compatibility remains independent of the renderer. Performance work and proposed distinctive features are tracked in [ROADMAP.md](ROADMAP.md).
