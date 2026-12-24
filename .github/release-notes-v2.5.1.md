## RusmuX 2.5.1

RusmuX 2.5.1 is a keyboard-input fix release. It restores spacebar typing and rounds out terminal key encoding across Linux, macOS, and Windows.

### Keyboard fixes

- **Spacebar input is fixed.** Winit reports the spacebar as `NamedKey::Space` instead of `Key::Character(" ")` on Linux, macOS, and Windows. Text entry now accepts both forms, so spaces work in the terminal and in the search, history search, quick-action palette, and tab-rename fields.
- Printable ASCII, shifted symbols, and Unicode characters are forwarded to the PTY as UTF-8.
- `Ctrl` letters and special characters (`@`, `[`, `\\`, `]`, `^`, `_`, `?`, and `Space`) emit their full ASCII control bytes instead of only letters.
- `Shift+Tab` sends BackTab (`ESC [ Z`).
- Arrow keys, Home/End, Insert/Delete, PageUp/PageDown, and F1-F24 emit standard xterm sequences. Modified navigation and function keys include the correct modifier parameter, and unmodified arrow/Home/End keys honor application cursor mode.
- IME text commits now work in the rename, search, history search, and palette text fields instead of being dropped while an overlay is open.

### Validation

- Added unit tests covering alphanumeric, shifted, special-character, and Unicode text; spacebar as text and as `Ctrl+Space`; the ASCII control range; navigation keys in normal and application cursor modes; and modified function/navigation sequences.
- Local checks on Windows: `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, and a release build.
- Live Linux and macOS desktop checks were not available in this change; the fix targets the shared winit `NamedKey::Space` behavior on all platforms. Packages remain unsigned.
