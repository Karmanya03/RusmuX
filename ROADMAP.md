# Rusmux roadmap

RusmuX now has tabs, two-pane splits, persisted preferences and shell directories, a WGPU frame-presentation path with a software fallback, and a bounded Kitty direct PNG/RGB/RGBA subset with transmit/put/query replies. The WGPU path still receives a CPU-rasterized frame; these are development goals beyond that current hybrid design. Speed claims will be based on repeatable measurements against named terminal versions and workloads on the same hardware.

## Performance work

Windows builds provide opt-in execution-speed throttling, explicit manual working-set trimming, a resource panel with startup-to-first-frame time and per-pane direct-child working-set measurements, and background output pause/resume through bounded PTY backpressure. All platforms also support opt-in rolling frame timing with `RUSMUX_PROFILE_RENDER=1` and deterministic stream, Unicode, color, and prompt workloads in `scripts/bench/render-workload.py`. These diagnostics do not yet measure input-to-visible latency or provide an apples-to-apples Kitty benchmark. Automatic timed trimming remains future work.

1. Record input-to-visible latency, throughput, frame time, and memory on the reproducible workloads, then compare the same runs with named Kitty versions on the same hardware.
2. Profile parsing, glyph rasterization, cell painting, and surface presentation separately before choosing optimizations.
3. Track changed screen cells and redraw only affected regions, including cursor, selection, and scrollback invalidation.
4. Replace full-frame CPU rasterization with changed-cell GPU rectangle and glyph-atlas batches. Preserve CPU presentation as a fallback and keep PTY/shell operation independent from graphics initialization.
5. Keep output buffering bounded and coalesce redundant redraw wakeups under sustained output.

## Differentiating features to evaluate

- **Non-overlapping chrome and panels:** the shared top-bar layout, clip stack, ellipsis labels, exclusive centred modal cards with a dim backdrop, opaque responsive startup banner, and scrollbar gutter are implemented. Moving layout and panels out of `src/main.rs` into small modules remains future cleanup.
- **Kitty-aligned bindings and CyberSec shortcuts:** tab switching/moving, scrollback keys, font zoom (including `Ctrl+Wheel`), fullscreen, search aliases, input lock, safe diagnostics copy, link confirmation, clear scrollback, middle-click tab close, and read-only security quick actions are implemented. Configurable keybindings and a command prompt mode (like Kitty's `kitty +kitten`/remote control) remain future work.
- **Command blocks in scrollback:** basic OSC 133 blocks show command, duration, and exit status, with bounded in-memory history and gutter markers. Sourceable Bash, Zsh, Fish, and PowerShell integrations are included; other shells and richer scrollback navigation remain future work.
- **Local session search:** opt-in local search now indexes bounded command/status/duration data and short output excerpts, with a fixed 2,000-entry cap and clear-history action. Per-age retention controls and richer cross-session grouping remain future work.
- **Safe session capsules:** export a reproducible session description with selected environment keys, working directory, and replayable input; redact likely secrets and show the redaction preview before export.
- **Workspace launch recipes:** versionable layouts that start a set of shells and working directories without bundling a shell language or silently executing a project file.
- **Adaptive rendering:** reduce work while the window is hidden or unchanged, then prioritize prompt and cursor updates when interaction resumes.
- **Terminal graphics coverage:** extend beyond direct PNG Kitty uploads toward documented transfer, placement, scrolling, query, and deletion semantics; implement iTerm2/Sixel only behind independent decoders and explicit memory budgets.
- **Workspace layouts and session continuity:** RusmuX restores tab names, resizable two-pane split proportions, active tab/pane selection, and validated OSC 7 working directories, starting fresh shells. Preferences toggle Restore session and opt-in Restore scrollback (bounded plain-text excerpt). New tabs and splits inherit the active shell's directory. Full process/job continuity, command-history restoration, and nested split trees remain future work.
- **Terminal input and bells:** Visual bell for `BEL`/`ESC g`, alternate-screen wheel-to-arrow scrolling, and search previous/next are implemented. Configurable notifications, OSC 52 clipboard opt-in, and Kitty keyboard protocol remain future work.
- **Terminal conformance:** use curated VT/ECMA-48 test streams and application compatibility checks before claiming support for particular terminal behaviors.
- **Accessibility:** manual high-contrast rendering, Windows high-contrast detection, and an AccessKit tree for tab names and visible active-pane text are implemented, including screen-reader tab activation. Modal-panel semantics, off-screen scrollback navigation, and non-Windows platform high-contrast detection remain future work.
- **Fonts:** A curated preference picker discovers ordinary monospace families in standard font folders and defaults to a platform-appropriate choice (`Auto`), backed by a bounded fallback chain and shaping-based ligatures for contiguous printable ASCII cells in the primary font. Full run shaping across style boundaries, fallback ligatures, and custom font-file browsing in preferences remain future work (`RUSMUX_FONT` still accepts a direct path).

Security and privacy review are required before implementing integrations that capture command text, environment values, or scrollback. Features should be opt-in when they record or export shell data.

The VT parser and Kitty graphics APC state machine have bounded `cargo-fuzz` targets with scheduled/manual CI runs. Focused conformance tests cover printable text, cursor positioning, line/character insertion and erasure, scroll regions, SGR color, application cursor and mouse modes, focus reporting, bracketed paste, alternate screen, scrollback, and every input split point in representative sequences. Terminal replies cover DSR, DA, OSC colors, DECRQM, text/cell/pixel size queries, and Kitty graphics protocol queries. A broad external VT/ECMA-48 suite and interactive application compatibility checks remain future work.
