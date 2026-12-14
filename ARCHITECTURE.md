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
    Graphics[Bounded Kitty PNG side channel]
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
    UI --> Graphics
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

Input travels in the opposite direction: window key or paste events are encoded as terminal bytes and written to the PTY master. A window resize updates the PTY size and resizes the parser grid. Scrollback and selection are frontend state layered on the parser's screen.

## Responsibilities and ownership

| Area | Current implementation | Responsibility |
|---|---|---|
| Window/events | `winit` | Window lifecycle, keyboard, mouse, resize, focus, and redraw events |
| PTY/process | `portable-pty` | Create a native PTY, spawn the selected shell, read output off the UI thread, write user input, and propagate terminal dimensions |
| Terminal state | `vt100` | Parse terminal output into a cell grid with colors, cursor, alternate screen, and scrollback |
| Terminal callbacks | `TerminalCallbacks` | Capture OSC window-title changes for the window title |
| Rendering | `swash`/`skrifa` + `pixels`/WGPU + `softbuffer` | Rasterize text and terminal cells into a reusable packed CPU frame; copy it directly to the WGPU texture, swizzle color channels in a cached GPU shader, and present it, with a software window-surface fallback |
| Inline graphics | `graphics::KittyGraphics` + `image` | Bounded side-channel parser for direct PNG Kitty transfers, chunk assembly, a capped image cache, basic placements, and deletion |
| Clipboard | `arboard` | Copy selected text and paste text, including bracketed-paste delimiters when enabled |
| CLI | `clap` | Parse shell selection and command arguments |

The event loop owns `App` and a vector of terminal tabs. Each tab owns one PTY parser and may own a second split-pane PTY. Each pane owns its writer, child process control handle, parser, image state, and bounded output receiver. Reader threads send immutable byte chunks through a 64-item synchronous channel and a small winit wakeup event. At 16 KiB per read, each pane's queued PTY output is capped near 1 MiB; if the UI falls behind, that reader blocks and PTY backpressure slows its child. Child-watcher threads wait for each shell and update a shared liveness flag. UI state and terminal parsing remain on the event-loop thread to avoid concurrent mutation of screen grids.

## Startup and runtime flow

1. Parse `--shell` and trailing command arguments. If no shell is specified, use `$SHELL`; otherwise let `portable-pty` select the platform default program.
2. Create a native window, initialize WGPU presentation with a cached frame-conversion shader and softbuffer fallback, load a system font (or `RUSMUX_FONT`), and calculate the initial rows and columns from pixel size and cell metrics.
3. Open a PTY with those dimensions, spawn the child with `TERM=xterm-256color`, `COLORTERM=truecolor`, and `TERM_PROGRAM=Rusmux`, then split PTY reading and writing across the reader thread and UI-owned terminal state.
4. Parse PTY output and scan a bounded side channel for Kitty direct-PNG sequences. Render the active tab's one or two panes and tab strip when the window requests a redraw.
5. On resize, update every tab and pane's PTY/parser dimensions. Closing a pane or tab terminates only its child processes; closing the window terminates all remaining processes.

Keyboard shortcuts create/switch/close tabs, split a tab into two side-by-side PTYs, focus either pane, and spawn another RusmuX process for a separate window. The quick-action palette launches a fixed list of direct program/argument pairs in new tabs; it does not pass user-provided command strings through a shell. Appearance settings are read from and saved to a user TOML file. The palette currently covers formatting, Clippy, tests, `cargo audit`, and Git review commands. `RUSMUX_RENDERER=software` forces the fallback; `RUSMUX_RENDERER=gpu` makes WGPU initialization mandatory.

## Failure handling

- **Window or graphics setup:** startup returns an error with context if window or surface setup fails. WGPU adapter/device setup falls back to softbuffer unless `RUSMUX_RENDERER=gpu` requires it. Frame allocation, resize, upload, and present errors are reported with context.
- **Inline graphics:** APC collection is limited to 8 MiB; decoded PNG dimensions and allocation are limited, cached image pixels are capped at 4 MiB per pane, and placements at 128 per pane. Invalid/unsupported transfers are ignored. Kitty file and shared-memory transfer modes are never opened, avoiding terminal-sequence-controlled filesystem access.
- **Font discovery:** `RUSMUX_FONT` is tried first, followed by known Linux/macOS monospace font paths. Font reads are capped at 64 MiB. If an explicit font cannot be read or parsed, startup fails with its path and error; if no fallback font parses, startup requests `RUSMUX_FONT`.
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
    Source --> Kernel{uname kernel}
    Binary --> Kernel
    Kernel -->|Linux| Distro[Read /etc/os-release]
    Kernel -->|Darwin| Mac[Create ~/Applications/Rusmux.app]
    Distro --> UserBin[Install to ~/.local/bin]
    Mac --> UserBin
    UserBin --> Profile[Add ~/.local/bin to detected shell profile once]
    UserBin --> Desktop[Linux: write user desktop entry]
    Distro --> OptIn{--no-default?}
    OptIn -->|Yes| Done[Finish user install]
    OptIn -->|No, supported alternatives tool| System[Install /usr/local/bin/rusmux with sudo]
    System --> Default[Select x-terminal-emulator alternative]
    OptIn -->|No, unsupported distro| Manual[Keep install; print desktop-specific instructions]
```

The installer performs a user install and attempts to set Linux's `x-terminal-emulator` default on supported distro families. That step installs a system copy with `sudo` and changes a system-wide alternatives link; pass `--no-default` to skip it. Debian-family systems commonly expose `x-terminal-emulator` through `update-alternatives`; Fedora/RHEL-family systems use the `alternatives` tool, but desktop launchers can also store their own terminal preference. macOS receives an app bundle and a PATH command; there is no universal supported command-line API to replace Terminal.app as the default terminal for all applications.

## Current design limits

The renderer rasterizes cells and glyphs into a CPU framebuffer; WGPU copies packed pixels and performs channel conversion/presentation when available, and softbuffer is the fallback. It is not yet a GPU cell/glyph renderer. No Kitty performance-parity claim is made: repeatable, controlled comparisons against a named Kitty version on matching hardware have not been run. The current Kitty graphics support handles bounded direct PNG upload, chunking, basic placement/reuse, and deletion; it does not implement the entire protocol. `vt100` supplies a useful screen parser but RusmuX does not yet implement all terminal query replies, mouse reporting, font fallback/shaping, nested panes, or Sixel/iTerm2 image protocols. These are known design gaps, not hidden optional modules.

The supplied logo is embedded into the executable for the window icon. The install script uses generated PNG sizes for the Linux desktop launcher and builds a macOS `.icns` bundle from the same source. Run `cargo run --example generate-icons` after replacing the logo.

The app's font rasterizer was moved to `swash`/`skrifa`; `cargo audit` still reports `ttf-parser` as unmaintained through the Linux-only `winit -> sctk-adwaita -> ab_glyph` dependency chain. See [SECURITY.md](SECURITY.md) for the audited status and handling plan.

Next, move the pane tree, terminal state, protocol/image cache, and renderer out of `src/main.rs` behind explicit module interfaces. Keep the event loop as the only owner of mutable terminal state, and preserve the PTY byte-stream boundary so shell compatibility remains independent of the renderer. Performance work and proposed distinctive features are tracked in [ROADMAP.md](ROADMAP.md).
