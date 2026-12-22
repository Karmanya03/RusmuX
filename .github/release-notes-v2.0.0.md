## RusmuX 2.0.0

RusmuX 2.0.0 adds Windows support and the features that were previously listed as future work: workspace restore, scrollback search, command blocks, local session history, OSC 8 hyperlinks, font fallback and ligature shaping, a scrollbar indicator, accessibility, paste confirmation, tab rename, and Windows resource controls.

### Highlights

- Short, concise and unique tab and window names: shell paths become friendly names such as `PowerShell`, `cmd`, `zsh`, `bash` or `fish`; duplicate tab names get numeric suffixes such as `PowerShell 2`; quick actions use their own short names; the window title follows the active tab. Tab rename is limited to 16 characters.
- xterm mouse reporting for terminal programs (SGR, legacy and UTF-8 encodings; press, release, motion and wheel; `Shift` bypasses reporting for selection), application cursor keys, and DECSCUSR block/bar/underline cursor styles.
- Windows x86_64 archive and per-user setup executable. Builds choose PowerShell 7, Windows PowerShell, then Command Prompt when no shell is specified. The manifest requests `asInvoker`; no administrator rights are requested.
- Shell auto-detection for every platform: Windows picks PowerShell 7, Windows PowerShell, then Command Prompt; Linux and macOS pick `$SHELL`, then the `/etc/passwd` login shell, then platform fallbacks (zsh first on macOS; bash, zsh, fish, then sh on Linux). The quick-action palette runs allowlisted commands through the detected shell and shows the matching PowerShell or Unix command.
- Efficiency mode that applies execution-speed throttling to inactive direct PTY child processes, manual working-set trimming for inactive shells, a resource panel with startup time and per-pane working-set samples, and background output pause/resume through bounded PTY backpressure.
- Workspace restore for tab names, two-pane split proportions, and active tab/pane selection. Restored panes start fresh shells.
- Scrollback search (`Ctrl+Shift+F`), a scrollback position indicator, renameable tabs (`F2`), and paste confirmation for multi-line clipboard text.
- OSC 133 command blocks with exit status and duration, plus opt-in local session search with a 2,000-entry cap and clear-history action.
- OSC 8 HTTP(S) hyperlinks that open on Ctrl/Command-click.
- Font fallback chain and shaping-based ligatures for fonts that provide them (for example Cascadia Code or Fira Code); set `RUSMUX_FONT` to choose the primary font.
- High-contrast rendering, Windows system high-contrast detection, and an AccessKit tree for tab names and visible active-pane text.
- Release builds unwind instead of aborting, and PTY parsing panics are caught per pane.

### Security and supply chain

- The release workflow publishes target-specific CycloneDX SBOMs and GitHub Sigstore attestations for build provenance and SBOMs.
- `cargo-fuzz` targets cover the VT parser and Kitty graphics APC state machine, and focused VT conformance tests are checked in.
- Release packages are not Authenticode-signed, notarized, or detached-signed yet. Checksums detect accidental corruption only. See `SECURITY.md`.

### Known limits

- Nested pane trees, GPU cell/glyph rasterization, Sixel/iTerm2 images, Kitty file/shared-memory transfers, and some terminal query replies remain unimplemented.
- Ligature shaping applies to contiguous printable ASCII cells with the same style in the primary font.
- Automatic timed working-set trimming is not implemented; trimming is manual.
