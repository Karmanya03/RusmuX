## RusmuX 2.4.0

RusmuX 2.4.0 adds a curated terminal font picker, session continuity preferences, and a round of everyday terminal features while tightening shutdown and workspace handling.

### Fonts

- New **Font** preference (Appearance) cycles through ordinary monospace families discovered in standard system and user font folders: Cascadia Mono, Cascadia Code, Consolas, Lucida Console, JetBrains Mono, Fira Code, Source Code Pro, IBM Plex Mono, Roboto Mono, Hack, Inconsolata, Anonymous Pro, Droid Sans Mono, DejaVu Sans Mono, Liberation Mono, Noto Sans Mono, Ubuntu Mono, Cousine, Menlo, SF Mono, and Monaco.
- The default is **Auto**, which prefers Noto Sans Mono when installed, then falls back to Cascadia Mono on Windows, SF Mono/Menlo on macOS, and JetBrains Mono or Liberation Mono on Linux, with a bounded fallback chain for missing glyphs.
- Fallback glyphs are scaled to the primary font's x-height/cap-height so mixed-font characters stay visually even, and primary glyphs use native side bearings instead of per-glyph ink centering.
- `RUSMUX_FONT` still overrides the preference with a direct TTF/OTF path.

### Rendering fixes

- Fixed terminal cell height calculation: swash reports `descent` as a positive distance below the baseline, and the cell previously subtracted it. Cells now reserve ascent + descent + leading across the loaded font chain, so descenders are no longer clipped or overwritten by the next row's background fill.
- Wide characters now paint both cells of their background span without overwriting the glyph.
- Cell width now matches the font's advance width instead of adding an extra pixel per cell.

### Update scripts

- Added `scripts/update-release.sh` (Linux/macOS) and `scripts/update-windows.ps1` (Windows) to verify and overwrite an existing installation in place with the latest or pinned release, plus one-line update commands in the README. The Unix updater verifies the installed version after writing and warns if `rusmux` resolves to a different copy such as `/usr/local/bin/rusmux`.

### Session continuity

- New **Session** section in Preferences (`Ctrl+,`):
  - **Restore session** (on by default) restores tabs, split panes and proportions, custom tab names, active tab/pane, and OSC 7 working directories. Turn it off to stop loading/saving `workspace.toml` while keeping any existing saved layout.
  - **Restore scrollback** (off by default, opt-in) saves a bounded plain-text tail of up to 32 KiB per pane (256 KiB total) in `workspace.toml` and replays it before the fresh shell prompt. Colors are not restored and snapshots are validated to contain no escape sequences or control characters.
- New tabs and split panes inherit the active shell's reported working directory.
- Session > Quit now uses the same shutdown path as closing the window: preferences and workspace are saved and child shells are terminated before exit.
- Restore still starts fresh shells; running processes, in-flight jobs, and shell command history are not resumed.

### Terminal features

- **Visual bell** for `BEL` and `ESC g` with a short border flash; toggle **Bell** in Preferences > Terminal.
- **Clear scrollback** with `Ctrl+Shift+K` or Edit > Clear Scrollback (also resets link and command-block metadata tied to cleared rows).
- **`Ctrl+Wheel`** (or Command+Wheel) zooms the terminal font.
- **Middle-click a tab** to close it.
- **Scrollback search**: `Shift+Enter` or `Up` finds the previous match; `Down`/`Enter` finds the next.
- **Alternate-screen wheel scrolling** sends Up/Down arrow keys when a full-screen program has not enabled mouse reporting (hold `Shift` to keep local scroll behavior).
- New-tab and split actions open in the active pane's working directory.

### Security and hardening

- Shutdown path saves preferences/workspace and terminates all child shells, including Session > Quit.
- Font preference is validated against the curated allowlist and never used as a file path; discovery scans bounded standard font directories.
- Scrollback snapshots are plain text only, base64/bounds validated on load, owner-only on Unix, and capped per pane and in total; workspace read limit raised to 1 MiB.
- Bell handling uses an atomic flag and local drawing only; no audio or external command.

### Validation

- `cargo test --locked`, strict Clippy, formatting, release build, `cargo audit` (no known vulnerabilities; four documented unmaintained-dependency warnings), and a local release stress run were completed before tagging.

### Known limits

- Restore scrollback is plain text only and does not restore scrollback colors or running processes.
- Packages remain unsigned. Live Linux/macOS desktop checks were not available in this change.
- GPU glyph rasterization, Sixel/iTerm2 graphics, nested pane trees, OSC 52 clipboard, and Kitty keyboard protocol are not part of this release.
