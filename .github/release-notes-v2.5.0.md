## RusmuX 2.5.0

RusmuX 2.5.0 is a font-rendering and stability release. It makes terminal text keep one consistent height and alignment, removes DejaVu Sans Mono, and fixes issues found during a full stress pass over the application.

### Fonts

- All glyphs now rasterize at the same point size and shared baseline. Caps, lowercase letters, symbols, and fallback glyphs no longer render at different sizes because of x-height scaling.
- The glyph cache key now includes the font size. Previously the terminal, top bar, preferences panel, and banner shared one cache, so text at different sizes could reuse glyphs drawn for another size. This caused uneven character heights and overlapping preferences text at large font sizes.
- Monospace fallback faces keep their native side bearings so symbols stay on the character grid; only proportional fallback faces are centered in the cell.
- **DejaVu Sans Mono** was removed from the supported font list and from the Linux/macOS fallback paths. An old preference that names it falls back to the default font.
- The default remains **Auto** (Noto Sans Mono when installed, then Cascadia Mono on Windows, SF Mono/Menlo on macOS, and JetBrains Mono or Liberation Mono on Linux).

### Fixes

- Invisible Unicode format, bidi-control, and variation-selector characters are no longer drawn as missing-glyph boxes over adjacent text.
- Quick actions (palette and Actions menu) now fall back to the detected system shell when `--shell` points to a non-shell program such as a REPL or editor. Previously the fixed quick-action commands were passed to that program and failed.
- Refreshed the logo and banner artwork in `assets/`.

### Validation

- Local checks passed on Windows: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, and a release build.
- A stress pass on the release binary exercised WGPU and software presentation, Unicode and fallback glyph sweeps at font sizes 10 to 32, SGR and cursor sequences, malformed and random byte streams, Kitty graphics payloads, alternate screen, heavy scrollback, search, preferences, quick-action palette, tab and split management, rename, input lock, mouse selection and copy, window maximize, and font cycling. Rendering and interaction bugs found in this pass are fixed above.
- Packages remain unsigned. Live Linux and macOS desktop checks were not available in this change.

### Known limits

- Missing glyphs still show a replacement box when no installed fallback font has the character (for example CJK or color emoji on a machine without matching fonts).
- Restore scrollback remains plain text only and does not restore scrollback colors or running processes.
