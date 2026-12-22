## RusmuX 2.1.0

RusmuX 2.1.0 adds Kitty-style window customization, a cyber-security startup banner, and a security audit with hardening fixes.

### Highlights

- **New preferences panel (`Ctrl+,`)**: grouped into Appearance, Window, Terminal, and Performance sections with a scrolling list and color swatches.
  - Appearance: seven theme presets (Midnight, Matrix, Cyberpunk, Nord, Catppuccin, Dracula, Paper), font size, window padding, default cursor shape (Block, Bar, Underline), scrollbar visibility, and individual background/foreground/accent colors.
  - Window: window decorations on/off (frameless mode; drag the empty tab bar to move), remembered window size, and copy-on-select.
  - Terminal: scrollback limit, startup banner on/off, high contrast, and opt-in local history.
  - Performance (Windows): efficiency mode and trim inactive shells.
- **Cyber-security startup banner**: shows operator name, machine name, platform, detected shell, a time-aware greeting, a rotating security tip, and randomly selected ASCII art with a fresh generated glyph strip each launch. It reads only allowlisted local identity values (username, machine name) and never prints environment dumps, paths, tokens, or history. Press any key or click to dismiss.
- **Theme updates**: Matrix and Cyberpunk theme presets; links use the active accent color.

### Security audit and fixes

- Local preference, workspace, and history files on Unix are now created with owner-only permissions (0600) in an owner-only directory (0700) when RusmuX creates it.
- Atomic writes use uniquely named temporary files opened with `create_new`, so a pre-planted link cannot redirect a write. Configuration, workspace, and history reads refuse symbolic links and enforce size limits (64 KiB preferences, 128 KiB workspace, 8 MiB history).
- Pasted clipboard text now strips terminal control characters, C1 controls, and bidi overrides while keeping newlines, carriage returns, and tabs.
- OSC 8 hyperlinks are validated again before opening and reject whitespace in URLs, in addition to the existing HTTP(S)-only rule.
- Settings validation now covers window padding and remembered window dimensions; old configuration files still load with safe defaults.

### Checks

- `cargo fmt --all`, strict Clippy, unit tests, VT conformance tests, release build, and Linux target compile check.
- Live Windows test of the banner, preferences panel, window options, resizing, copy-on-select, and paste sanitization.

### Known limits

- Nested pane trees, GPU cell/glyph rasterization, Sixel/iTerm2 images, Kitty file/shared-memory transfers, and some terminal query replies remain unimplemented.
- Release packages are still not Authenticode-signed, notarized, or detached-signed. See `SECURITY.md`.
