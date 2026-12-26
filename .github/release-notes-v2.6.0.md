## RusmuX 2.6.0

RusmuX 2.6.0 is a performance and terminal-fidelity release. It makes everyday output faster, renders more text attributes, adds an opt-in clipboard path, and replaces the random startup art with a clean RUSMUX wordmark.

### Performance

- **Cached glyph lookup and ligature shaping.** Primary-font ASCII character lookup is computed once per font, and shaped runs are cached in a bounded map. Repeated frames no longer rebuild font charmaps or reshape the same ASCII runs for every cell.
- **Cached chrome and banner metrics.** Top-bar, modal, and banner cell metrics are measured only when the font family or size changes instead of twice per frame.
- **Faster cell drawing.** Cells that already equal the default background skip a redundant rectangle fill, blank cells skip glyph work, the active clip rectangle is read once per glyph, alpha blending uses an integer divide-by-255 shortcut with a full-opacity fast path, and glyph/shaping caches use a small FNV hasher.
- **Output frame pacing.** Output-driven redraws are coalesced to at most one frame per 8 ms during heavy output. The first frame and all input-driven redraws still go out immediately.
- **Consistent high-contrast palette.** System high contrast now uses the same black/white/yellow palette for the frame background, top bar, and terminal cells, so default-background skipping stays correct.

### Terminal advances

- **Italic and dim text.** SGR 3 renders with a cached synthetic slant; SGR 2 darkens the foreground toward the cell background. Glyph cache keys include the italic flag.
- **Blinking cursor.** The cursor blinks every 530 ms while focused, becomes solid while typing, and can be turned off with **Cursor blink** in Preferences. Focus changes redraw immediately.
- **Opt-in OSC 52 clipboard writes.** Enable **OSC 52 clipboard** in Preferences to allow terminal programs to set the system clipboard. Writes are bounded to 512 KiB of encoded data and 256 KiB of decoded text, strip control characters and bidi overrides, and are reported in the status pill. Clipboard read queries are never answered. The setting is off by default.
- **Readable startup banner.** The banner now shows a fixed five-line RUSMUX ASCII wordmark with a `native rust terminal` tagline and fixed cyan/green accents. Random glyph strips, random dimensions, and procedural sigils are removed.

### Validation

- New unit tests cover OSC 52 decoding, bounds, control stripping, and the parser callback; fast alpha division; dim color math; cursor blink phases and recent input; output frame pacing; italic cache keys and rasterization; and the fixed banner wordmark.
- Local checks on Windows: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked` (110 unit tests plus 20 VT conformance tests), and a release build.
- Live Linux and macOS desktop checks were not available for this change. Packages remain unsigned, and CPU-side terminal/glyph rendering remains the performance path.
