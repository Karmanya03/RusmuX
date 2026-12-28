## RusmuX 2.7.1

RusmuX 2.7.1 adds an Unlimited scrollback option to Preferences. It keeps the same single-window renderer, bounded input handling, and selection behavior.

### Unlimited scrollback

- **Check/uncheck option.** Preferences > Terminal now has an **Unlimited scrollback** row with `[x] Enabled` / `[ ] Disabled`. It is off by default.
- **Scrollback lines is greyed out when on.** While unlimited mode is enabled, the **Scrollback lines** row is dimmed, skipped by keyboard and wheel navigation, and ignored by clicks. Turning the option off restores the normal line limit.
- **Applies live to open panes.** Toggling the option, or changing the finite line limit, updates every open pane and split without resetting its screen. Turning unlimited mode off trims each pane to the configured line limit and clamps the scroll position.
- **Made for large output.** Scrollback rows are stored in a growable ring buffer, rows are added in amortized constant time, and rendering, scrolling, and scrollbar math touch only visible rows. Workspace scrollback snapshots stay capped at 512 lines and 32 KiB per pane. The startup banner shows `Scrollback : Unlimited` while the option is on.
- **Local parser patch.** The bundled `vt100` 0.18.1 copy in `vendor/vt100` adds `set_scrollback_capacity`, which changes capacity in place and drops only the oldest rows when shrinking. No new external dependencies were added.

### Validation

- `cargo test unlimited`, the full test suite, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo fmt --all -- --check` pass.
- New unit tests cover settings round-trip and legacy defaults, `effective_scrollback`, parser capacity changes from bounded to unlimited and back, offset clamping on shrink, and settings validation with unlimited mode on.
- Live Windows check on the release binary (software renderer): enabled Unlimited scrollback in Preferences, confirmed the check row showed `[x] Enabled` and Scrollback lines was greyed out and skipped by clicks and arrow navigation, ran 25,000 lines while capped and then 15,000 lines after enabling unlimited, scrolled to the oldest retained rows (`1`, `2`, `3`, ...), toggled unlimited off and confirmed the row was active again, Scrollback lines changed 10000 to 11000 live, and huge scrollback trimmed back to the cap with the view clamped. Preferences persisted `unlimited_scrollback` to `config.toml`. Linux and macOS live checks were not run.
