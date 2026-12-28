## RusmuX 2.6.1

RusmuX 2.6.1 is a usability, security, and terminal-fidelity update. It builds on 2.6.0 and adds safer paste handling, more read-only security checks, new themes, and mouse gestures that match common desktop terminals.

### User experience

- **Paste guard.** Pasting text that looks risky (remote script pipes, `sudo`, destructive disk commands, encoded or fork-bomb payloads) now opens a review modal with a preview and the reasons it was flagged. Press Enter to send or Esc to cancel. Turn it off in Preferences > Terminal > Paste guard.
- **More security quick actions.** The Security group in the Actions palette now also lists running services, startup programs, scheduled tasks, SSH keys and config, recent sign-ins, kernel hardening, network neighbors, and secret-like environment variable names. All are read-only and allowlisted per platform.
- **New themes.** Kali, Tokyo Night, Gruvbox, and Solarized Dark are available in Preferences (11 themes total).
- **Mouse gestures.** Double-click selects a word and triple-click selects a line. Dragging the scrollbar thumb scrolls the pane. The wheel over the tab row switches tabs. Right-click copies the selection or pastes when nothing is selected (when the application does not use mouse reporting, or while Shift is held). Double-clicking empty tab-row space opens a new tab. Clicking the status pill opens Preferences. Tab, close, and `+` buttons highlight on hover.

### Security hardening

- On Unix, preference, workspace, and history files are opened with `O_NOFOLLOW`, so a symbolic link cannot redirect reads or appends to another file.

### Validation

- New unit and stress tests cover the paste risk detector, read-only quick actions, settings round-trips and bounds, hostile workspace files, mixed output, malformed random byte floods, terminal query floods, keyboard protocol stacks, graphics placement floods, the paste pipeline, word and line selection, scrollbar and wheel math, keyboard encoding protocols, and link and OSC 52 floods.
- Live checks on Windows drove the application window: menus, quick-action palette, preferences, themes, tabs, paste guard, mouse selection and right-click copy/paste.
- Live Linux and macOS desktop checks were not available for this release. Packages remain unsigned, and CPU-side terminal and glyph rendering remains the performance path.
