## RusmuX 2.3.0

RusmuX 2.3.0 rebuilds the window chrome and panels so that nothing overlaps, and adds Kitty-style shortcuts plus read-only CyberSec tools.

### Clean, non-overlapping UI

- The top bar is split into two rows. The five menus and status pill sit in the menu-bar row; the terminal tab strip and new-tab button sit in their own row below. Menu dropdowns open below both rows.
- Tab labels and menu rows use clipped areas and ellipsis truncation instead of spilling into neighbours.
- Only one modal panel or menu is open at a time. Help, Preferences, Quick Actions, Resource Monitor, Rename, Paste confirmation, Search, Command Blocks, History Search, and Link Confirmation are centred cards with a dimmed backdrop and their own scroll areas.
- Child panels (Help, Quick Actions, search lists, resource rows) clip their rows so long text cannot draw over headers or footers.
- The startup banner is an opaque screen over the terminal content with a fastfetch-style detail card: operator@machine, OS, shell, terminal version, theme, renderer, local time, session, telemetry, history, scrollback, tabs, input-lock state, greeting, and tip. Its ASCII art is generated from the launch seed across six families (sigil, shield, radar, circuit, lock, terminal), with random shapes, sizes, accents, and glyph strip. Opening the banner again from View generates a new piece. The card is responsive with wrapped info, clipped art/info columns, and an inside footer.
- The terminal grid reserves a 6 px gutter when the scrollbar is shown, so cells never render under it. Minimum window size is 480 x 320.

### Kitty-style and terminal shortcuts

- `Ctrl+Shift+Left` / `Right` and `Ctrl+Tab` / `Ctrl+Shift+Tab` switch tabs.
- `Ctrl+Shift+,` / `.` move the active tab backward or forward.
- `Ctrl+Shift+Alt+T` renames the tab, alongside `F2`.
- `Ctrl+Shift+Up` / `Down`, `PageUp` / `PageDown`, and `Home` / `End` scroll output; `Shift+PageUp` / `PageDown` also work.
- `Ctrl+Shift+C` / `Ctrl+Insert` copy and `Ctrl+Shift+V` / `Shift+Insert` paste. Plain `Ctrl+C` sends SIGINT to the terminal again.
- `Ctrl+Shift+=` / `-` zoom the font, `Ctrl+Shift+0` / `Ctrl+Shift+Backspace` reset it.
- `F11` / `Ctrl+Shift+F11` toggles fullscreen; `F1` opens the scrollable shortcut/About panel.
- `Ctrl+Shift+F` or `Ctrl+Shift+/` searches scrollback.

### CyberSec and safety features

- `Ctrl+Shift+L` locks terminal input. Keys, IME text, pastes, and mouse reports to the shell are blocked with an `INPUT LOCKED` status pill; selection, copy, menus, and panels remain usable.
- `Ctrl+Shift+I` copies a safe diagnostics snapshot: app version, platform, shell family, renderer, tab count, and a few settings flags. It includes no environment values, paths, command text, or terminal output.
- The quick-action palette (`Ctrl+Shift+P`) is now filterable and scrollable, and groups actions under Development and Security.
- New read-only security quick actions: listening TCP ports, established connections, UDP listening sockets, top processes, user and privileges, firewall profile status, network configuration, and logged-in sessions. Each has Unix and Windows variants and only runs after explicit selection and Enter in a new tab.
- Ctrl/Command-click on an OSC 8 link now opens a confirmation modal with the validated URL; `Enter` opens it and `Esc` cancels. The URL is validated again before opening.

### Fixes

- Quick actions on Windows run PowerShell-syntax commands through `powershell.exe` when the default shell is `cmd.exe`.
- Help columns are sized so long key chords are not cut off, and the Quick Actions header shows a short shell name instead of a full program path.

### Known limits

- Panels are not yet exposed in the AccessKit tree; only tab labels and visible active-pane text are.
- Packages remain unsigned. Live Linux/macOS desktop checks were not available in this change.
- GPU glyph rasterization, Sixel/iTerm2 graphics, nested pane trees, and Kitty performance parity are not part of this release.
