## RusmuX 2.7.0

RusmuX 2.7.0 adds mouse cursor placement in the terminal and mouse control in the built-in panels. It keeps the same single-window renderer, bounded input handling, and selection behavior.

### Mouse improvements

- **Click to move the typing cursor.** A plain left click on the shell prompt row moves the shell cursor to that cell by sending the matching Left/Right arrow keys. It works on the primary screen when the cursor is visible and the view is not scrolled. It does not run in mouse-reporting apps, alternate-screen apps, or while Shift, Ctrl, Alt, or Command is held. Turn it off in Preferences > Terminal > Click moves cursor.
- **Selection is unchanged.** Dragging still selects text, double-click still selects a word, triple-click still selects a line, right-click still copies a selection or pastes, and `Ctrl+Shift+C` still copies. A plain click now clears a stale single-cell selection before moving the cursor.
- **Mouse in panels.** Click rows in Preferences, the Quick actions palette, Resource budget, and Session search to select them. Click the value column in Preferences to change that option. Click an already-selected row in Preferences or Resource budget to change/toggle it, and in the palette to run the action. The mouse wheel scrolls these lists and the Help panel. Click outside a panel card to close it.

### Validation

- `cargo fmt --all -- --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` pass. New unit tests cover same-row click-to-cursor encoding, bounds, caps, and panel row hit-testing.
- No new dependencies were added. The desktop UI was not visually verified for this release on a live window; Linux and macOS live checks were not run.
