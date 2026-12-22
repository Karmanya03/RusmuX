## RusmuX 2.2.0

RusmuX 2.2.0 expands the terminal compatibility layer with tested replies to common terminal queries and a wider curated VT behavior suite.

### Terminal compatibility

- Replies to cursor and device status reports, primary and secondary device attributes, OSC 10/11/12 color queries, DEC mode queries, and text-grid, cell-pixel, and terminal-pixel size queries.
- DEC mode reports use the state tracked by the terminal parser; unsupported modes are reported as unknown.
- Programs can enable DEC focus reporting (mode 1004) and receive standard focus-in/focus-out events. Mode tracking is bounded and works across PTY chunk boundaries.
- DEC synchronized updates (mode 2026) defer PTY-driven redraws until the application ends its update batch; DEC mode queries report the tracked state.
- The conformance tests cover character and line insertion/erasure, scroll regions, cursor and mouse modes, alternate screen, true color, scrollback, wrapping, and arbitrary input split points.
- Linux, macOS, and Windows CI each run formatting, Clippy, tests, and an optimized build.
- `RUSMUX_PROFILE_RENDER=1` logs rolling p50/p95 frame composition and composition-plus-presentation timing for local performance work.
- `scripts/bench/render-workload.py` provides repeatable stream, Unicode, color, and prompt workloads for local measurements across terminals.
- Workspace restore now remembers valid OSC 7 working directories per pane; Bash, Zsh, Fish, and PowerShell integrations report the current directory.
- The Kitty graphics subset supports bounded direct PNG/RGB/RGBA data, image storage (`a=t`), source crops and cell-pixel offsets, protocol/feature queries and acknowledgements, transmit/place, cached put, chunked upload, and bounded deletion. File/SHM transfer, animation, z-ordering, and all deletion selectors are not yet implemented.

### Known limits

- This is a focused suite, not full VT/ECMA-48 conformance. A broader external sequence corpus and interactive vim/tmux testing remain necessary.
- Rendering metrics are diagnostic only; no Kitty comparison or parity claim is included.
- RusmuX does not claim Kitty performance parity. Cell/glyph drawing remains CPU-side, and controlled Kitty benchmarks have not been run.
- Sixel/iTerm2 graphics, nested pane trees, and most Kitty graphics protocol features are not implemented.
- Windows installer and macOS packages remain unsigned until publisher signing certificates and notarization credentials are configured.
- Real Linux/macOS interactive testing remains outstanding; CI verifies builds and tests, not desktop behavior on physical machines.
