# Security policy

## Reporting a vulnerability

Please do not disclose suspected vulnerabilities in public issues. If GitHub private vulnerability reporting is enabled for this repository, use its **Report a vulnerability** flow. Until then, contact the repository owner privately and include the affected version, platform, impact, and a minimal reproduction. Do not include secrets or real personal data in a report.

Supported versions: only the latest source on the default branch is currently supported. There are no signed releases yet.

Experimental Windows archives and setup executables are not Authenticode-signed. Their SHA-256 files detect accidental corruption but do not independently authenticate release provenance; do not treat them as equivalent to signed packages.

The release workflow is configured to publish CycloneDX SBOMs and create GitHub Sigstore attestations for build provenance and SBOMs. Existing 1.2.0 release assets predate this workflow. Future attestations are verifiable with `gh attestation verify <asset> --repo Karmanya03/RusmuX`, but they do not provide Authenticode signing, macOS notarization, or detached Linux signatures.

## 2.1.0 security review (2026-12-22)

A focused review of RusmuX 2.1.0 checked local file handling, terminal input and output paths, hyperlink opening, Kitty graphics parsing, process controls, and configuration parsing. Fixed findings:

- Local preference, workspace, and history files used default umask permissions, which on Unix commonly allow group or other users to read them. History can contain command text and output excerpts. Files are now created owner-only (0600) inside a 0700 directory when RusmuX creates it; atomic writes use uniquely named temporary files opened with `create_new`, and reads or appends refuse symbolic links.
- Preference and workspace reads had no size limit. Limits are now 64 KiB for preferences and 128 KiB for the workspace; history keeps its 8 MiB limit.
- Paste forwarded terminal control bytes except NUL. An untrusted clipboard could place ESC, C1, or bidi control characters into the PTY. Paste now strips C0/C1 controls and bidi overrides while keeping CR, LF, and TAB, and still confirms multi-line pastes.
- OSC 8 link validation ran only when parsing output. Opening a link now validates it again: HTTP(S) only, at most 2048 bytes, no control characters or whitespace.
- Settings validation now also bounds window padding and remembered window dimensions. Older preference files load with safe defaults.

The banner reads only allowlisted local identity values (`USERNAME`, `USER`, `LOGNAME`, `COMPUTERNAME`, `HOSTNAME`), keeps short printable ASCII identity characters, and prints no environment dump, paths, tokens, or history. Residual risks: configuration and history files are not encrypted; a local process running with the same user rights can still read files that user owns. Release packages remain unsigned. `cargo audit` should be rerun after the dependency update in 2.1.0.

## 2.3.0 security review (2026-12-23)

A focused review of the 2.3.0 UI, shortcut, and CyberSec additions checked input lock, diagnostics copy, quick actions, and link opening:

- Input lock (`Ctrl+Shift+L`) blocks keyboard input, IME commit, paste, and mouse-report writes to the PTY. Local selection, copy, menus, and panels remain available; unlocking requires the shortcut or menu action. It is a local guard against accidental keystrokes, not a session lock, and the shell process keeps running.
- The diagnostics snapshot (`Ctrl+Shift+I`) includes only version, platform, shell family, renderer label, tab count, and settings flags. It excludes environment values, file paths, command text, and terminal output.
- Quick actions remain a fixed, allowlisted table. The new palette search field only filters static titles, commands, and groups, and never sends text to the shell. The eight Security actions are read-only inspection commands (listening ports, established connections, UDP sockets, top processes, user/privileges, firewall status, network configuration, logged-in sessions); they run in a new tab only after selection and Enter. On Windows, `cmd.exe` as default shell runs palette actions through `powershell.exe` so PowerShell syntax is not evaluated by `cmd.exe`.
- OSC 8 links now open only after Ctrl/Command-click shows a confirmation modal and the URL is validated again. The URL is never opened from the modal without an explicit Enter.
- Clipping is a drawing guard only: menus and modal panels are exclusive, but they do not change shell permissions or sandbox terminal programs.

## 2.4.0 security review (2026-12-23)

A focused review of the font picker, session continuity, and new terminal actions found and fixed these issues:

- The Session > Quit menu action previously exited the event loop without saving the workspace, saving preferences, or terminating child shells. All exit paths now go through one shutdown routine that remembers the window size, saves preferences and the workspace, terminates every pane's child process, and then exits.
- The font preference is validated against the curated monospace allowlist (`auto` or a known family name) rather than accepting arbitrary strings or paths. Font discovery scans only standard system and user font directories with depth, directory-count, and entry-count limits, and only matches known regular-weight file names. `RUSMUX_FONT` remains an explicit user-controlled local file override, still bounded to 64 MiB per face and six faces / 96 MiB total.
- Optional scrollback restoration is off by default. When enabled it stores only a bounded plain-text tail (at most 32 KiB per pane and 256 KiB total) in the owner-only workspace file. Snapshots are validated on load: bounded base64, bounded UTF-8, and no control characters, ESC sequences, or bidi overrides are accepted, so a modified workspace file cannot replay terminal escape sequences on startup. The workspace read limit is now 1 MiB to hold both layout and snapshots.
- Bell output (`BEL` and `ESC g`) only sets an atomic flag consumed on the UI thread and draws a short visual border; it never invokes a shell, audio device, or external command.
- Clear scrollback clears the active parser's scrollback and resets link/command-block metadata that referenced those rows. New tabs/splits reuse only the validated OSC 7 working directory already held for the active pane. Alternate-screen wheel arrows and search navigation are ignored while input is locked where they would write to the PTY.

The 2026-12-23 `cargo audit` rerun against the 2.4.0 lockfile (394 dependencies) again found no known vulnerabilities and the same four unmaintained-dependency maintenance warnings listed below.

## 2.5.0 security and stability review (2026-12-24)

A font-rendering and stress-test pass over 2.5.0 found and fixed these issues:

- The glyph cache key did not include the font size, so text drawn at different sizes in one frame (terminal, top bar, preferences, banner) could reuse glyphs rasterized for another size. This caused uneven glyph heights and overlapping text at large font sizes. The cache key now includes the point size for single and shaped glyphs, and the cache is still cleared on font or size change.
- Fallback glyphs now rasterize at the same point size and shared baseline as the primary font. The earlier x-height scaling could make fallback characters look larger or smaller than primary characters. Monospace fallback faces keep their native side bearings; only proportional fallback faces are centered in the cell.
- The DejaVu Sans Mono family and DejaVu fallback paths were removed from the curated font list and fallback chain.
- Invisible Unicode format, bidi-control, and variation-selector characters are no longer drawn as missing-glyph boxes over neighboring text.
- Quick actions now ignore a `--shell` override that names a non-shell program and fall back to the detected system shell, so the fixed allowlisted commands are still run by a real shell.

The 2026-12-24 stress run covered the release binary with WGPU and software rendering, Unicode and fallback glyph sweeps at font sizes 10 to 32, color and cursor sequences, malformed and random bytes, Kitty graphics payloads, alternate screen, scrollback, search, settings, palette, tab and split management, rename, input lock, mouse selection and copy, window maximize, and font cycling. No crash was observed after the fixes above.

## 2.5.1 keyboard input review (2026-12-24)

A keyboard-input review of 2.5.0 found that the spacebar and several key classes were dropped or encoded incorrectly:

- Winit reports `NamedKey::Space` on all platforms, while text entry only accepted `Key::Character`. Spacebar text now works in the terminal and in search, history search, the quick-action palette, and tab rename.
- Control keys now cover the full ASCII control range (`Ctrl+@`, `Ctrl+[`, `Ctrl+\\`, `Ctrl+]`, `Ctrl+^`, `Ctrl+_`, `Ctrl+?`, and `Ctrl+Space` in addition to `Ctrl+letters`).
- Navigation and function keys now emit standard xterm sequences with modifier parameters, application cursor mode for arrows/Home/End, BackTab for `Shift+Tab`, and F5-F24 sequences that were previously missing.
- IME commit text is now routed to active text fields instead of being discarded while an overlay is open; terminal IME commits still respect input lock.

The keyboard encoding path is pure and covered by unit tests; release packages remain unsigned.

## Audit snapshot

The audit on 2026-12-22 ran `cargo audit` against the RusmuX 2.2.0 development lockfile (394 resolved crate dependencies). It found **no known vulnerable advisories** and four informational unmaintained-dependency warnings. None has a fixed version listed by RustSec:

- [`RUSTSEC-2026-0192`](https://rustsec.org/advisories/RUSTSEC-2026-0192.html): `ttf-parser 0.25.1` is pulled into the Linux graph by `winit -> sctk-adwaita -> ab_glyph -> owned_ttf_parser`; RusmuX's own glyph rasterization uses `swash`.
- [`RUSTSEC-2026-0371`](https://rustsec.org/advisories/RUSTSEC-2026-0371.html), [`RUSTSEC-2026-0370`](https://rustsec.org/advisories/RUSTSEC-2026-0370.html), and [`RUSTSEC-2026-0372`](https://rustsec.org/advisories/RUSTSEC-2026-0372.html): `zbus_names`, `zvariant`, and `zvariant_derive` are Linux accessibility dependencies pulled through `accesskit_winit -> accesskit_unix -> atspi/zbus`. RustSec marks these crates unmaintained as their APIs were merged into newer `zbus` releases. The current `accesskit` Linux backend depends on the older graph; keep these warnings visible until upstream updates the compatible stack.

All four reports are maintenance warnings, not confirmed vulnerabilities. Do not suppress them. Re-run `cargo audit` after dependency updates.

The app loads local font files only. It caps each font file at 64 MiB and the retained fallback chain at six faces/96 MiB, and uses `swash` for its own glyph parsing and rasterization. Users should only set `RUSMUX_FONT` to a font they trust. Kitty graphics input is parsed from a side channel with an 8 MiB APC limit, 2048-pixel per-axis PNG decoder limits, a 1-megapixel decoded-image cap, a 4 MiB cached-pixel limit, and 128 placements per pane. The parser only accepts direct PNG data and does not open escape-sequence-provided paths or shared-memory names. PTY output is placed on a bounded 64-chunk channel (16 KiB per chunk) to apply backpressure instead of allowing unbounded output buffering. Terminal-provided window titles are control-character filtered and capped at 128 characters. Closing panes/windows requests their child processes to terminate.

## Security checks

Run these before release and after dependency changes:

```sh
cargo test --locked
cargo audit
cargo tree --target all -i ttf-parser
```

Review any new `cargo audit` result rather than adding an ignore entry without documenting why. Quick CI checks formatting, lint, tests, and a release build on every push and pull request. A separate scheduled GitHub Actions workflow checks the lockfile for RustSec advisories weekly and can also be run manually.

## 2.6.0 security and stability review (2026-12-26)

- **OSC 52 clipboard writes are opt-in and bounded.** The setting is off by default. `decode_osc52` accepts only empty, `c`, `p`, or `s0` selections, rejects queries (`?`), invalid base64, and payloads above 512 KiB encoded or 256 KiB decoded, and strips C0/C1 controls except newline and tab plus bidi overrides before any text reaches the system clipboard. Clipboard read requests (`OSC 52 ; c ; ?`) are ignored, so terminal output cannot exfiltrate clipboard data. Every accepted write or block is reported in the status pill.
- **Rendering caches are bounded and keyed safely.** Glyph cache entries include character, bold, italic, and point size and clear at 8192 entries; shaped-run cache entries clear at 1024 entries and are invalidated with the glyph cache on font or size changes; ASCII charmap and metrics are recomputed only on font changes.
- **Frame pacing keeps input responsive.** Only PTY-output-driven redraws are coalesced to an 8 ms interval; keyboard, mouse, focus, resize, and timer redraws still request frames immediately. Synchronized-update mode still defers output redraws as before.
- **Banner art is fixed.** The startup banner uses a constant printable-ASCII wordmark and no longer uses generated or random patterns; identity sanitization and allowlisted environment reads are unchanged.

## Post-2.6.0 security, paste guard, and stress review (2026-12-28)

This pass audited local file access, paste handling, terminal side channels, quick actions, and graphical protocol bounds, then added focused stress and feature tests in `src/stress_tests.rs` and `src/command_guard.rs`:

- **Local files refuse symbolic links on the open itself.** `read_limited_string` and `append_private` now open with `O_NOFOLLOW` on Unix in addition to the earlier metadata checks, which narrows the race window where a symlink could replace a checked file before it is opened.
- **Paste guard is a warning aid, not a sandbox.** With `paste_guard` on by default, `command_guard::assess_paste` scans pasted text for high-risk patterns: download-and-pipe to a shell, in-memory PowerShell download execution, base64 or `-enc` payload execution, recursive deletion of a root, home, or system path, direct disk writes or formatting, world-writable root permissions, and fork bombs. A match opens a review modal that shows the preview plus each reason and requires `Enter` to send or `Esc` to cancel. The same sanitization still strips C0/C1 controls and bidi overrides before any bytes reach the PTY. Because matching is static text analysis, it can miss obfuscated commands and can warn on harmless text that contains a dangerous pattern. Disable it in Preferences > Terminal when needed.
- **Right-click local copy/paste uses the same paths.** When the running program does not capture mouse input (or `Shift` is held), right-click copies the current selection and clears it, or calls the clipboard paste path (sanitize, paste guard, bracketed paste) when nothing is selected. In programs with mouse reporting active, right-click is still sent to the program so TUI context menus keep working.
- **New security quick actions stay read-only and allowlisted.** Running services, startup programs, scheduled tasks, SSH keys and config, recent sign-ins, kernel hardening, network neighbors, and secret-like environment variable names are static entries with separate Unix and Windows commands. The environment check prints variable names only (`cut -d= -f1` on Unix, `-ExpandProperty Name` on Windows) and never values. Tests reject destructive verbs, redirects, and pipes at the start of security action commands.
- **Mouse gestures are local UI actions.** Scrollbar drag, wheel-over-tab switching, double-click new tab, double-click word and triple-click line selection, and status-pill preference opening only change local view or selection state (except paste). They do not bypass input lock: paste still refuses while input is locked.
- **Stress and feature tests added.** Tests now flood the VT parser with sustained mixed output and deterministic pseudo-random malformed bytes, flood terminal queries, keyboard protocol stacks, Kitty graphics placements/chunks, OSC 8 links, and OSC 52 writes, and check that pending buffers, scrollback, link spans, command blocks, and placements stay bounded. Further tests cover the paste pipeline, settings boundaries across the full font-size and padding byte range, hostile workspace files (33 tabs, NaN split ratio, out-of-range active tab), word and line selection boundaries, scrollbar drag math, wheel accumulation, and keyboard encoding across printable ASCII and named keys under legacy, `modifyOtherKeys`, and Kitty flag combinations.

- **Selection copy keeps the final cell.** `contents_between` treats the end column as exclusive, so copy now passes an exclusive end column. Word, line, and drag selections copy the full selected text.

A 2.6.1 live check on Windows drove the application window: menus, quick-action palette and security actions, preferences and theme switching, tabs (new, close, double-click), paste guard (risky paste blocked, benign paste sent), and mouse word selection with right-click copy. The suite floods 3,000 output lines in an interactive PowerShell tab without a crash or frozen prompt. Live Linux and macOS checks were not run, and `cargo audit` was not run for this pass; no new dependencies were added. The stress tests run in `cargo test --locked` on all CI platforms.

## Trust boundaries and limits

- The configured shell is executed directly with argument separation; Rusmux does not interpolate the command through a shell.
- The child shell inherits the launching user's environment and permissions. Rusmux is not a sandbox and does not restrict commands run by the user.
- On Windows, the optional efficiency mode applies execution-speed throttling only to inactive direct PTY child processes. It is disabled by default and requests no elevation. Preferences also offer a manual working-set trim for inactive direct child shells; this may increase paging delays when they resume. Neither control suspends processes or applies to descendants.
- The Windows resource panel samples working-set sizes for direct PTY child processes only. Its summed value can double-count shared pages, and its measurements are informational rather than a complete accounting of memory used by a tab's descendants.
- Resource-panel pause stops UI draining of a selected inactive pane's bounded PTY queue, preserving bytes while applying execution-speed throttling. This is not a process suspension mechanism; child work that does not write to the PTY may continue.
- Windows release manifests request `asInvoker`; RusmuX does not request administrator privileges. The per-user setup executable uses `PrivilegesRequired=lowest`, and the PowerShell archive installer verifies SHA-256 before extraction. Neither installer requires or invokes UAC.
- Unlimited scrollback is opt-in and off by default. When enabled, all scrollback rows stay in process memory, so memory use grows with terminal output until the scrollback is cleared, the pane closes, or the option is turned off (which trims to the configured line limit). Rendering, scrolling, and scrollbar math still touch only visible rows, and Restore scrollback snapshots remain capped at 32 KiB per pane and 256 KiB total.
- Terminal sequences from child programs can alter the emulated screen and window title. OSC 52 clipboard writes are opt-in (off by default), bounded, sanitized, and reported; clipboard reads from terminal output are never answered.
- Release builds use unwinding rather than abort-on-panic. Panics while parsing a PTY output chunk are caught at that boundary, the affected shell is terminated, and the pane reports the failure instead of taking down the entire application.
- OSC 8 hyperlinks are limited to bounded, validated HTTP(S) URLs. Ctrl/Command-click opens a confirmation modal; the URL is validated again and passed to the system URL handler only after Enter.
- Workspace restoration stores tab names, split presence/proportions, active selection, and bounded absolute working directories in `workspace.toml`; it does not persist commands, environment values, shell history, or scrollback unless the user opts in to Restore scrollback, which stores a bounded plain-text output tail (no colors or escape sequences) in the same owner-only file. Working directories are accepted from OSC 7 only when they use a local `file://` URI and currently name an existing directory. Child programs can emit OSC 7, so the saved directory is shell-reported terminal data rather than an authenticated fact. Workspace files are size-limited (1 MiB) and written owner-only on Unix; scrollback snapshots are local, unencrypted, and may contain sensitive output, so leave Restore scrollback off on shared machines.
- The font picker only resolves curated family names to files discovered in standard font directories; it never turns preference text into a path. `RUSMUX_FONT` remains a local file override controlled by the launching user. The visual bell is a local 280 ms border flash; no sound or external notification is emitted.
- Middle-click tab close, clear scrollback, search previous/next, and alternate-screen wheel arrows are local UI actions. Alternate-screen wheel arrows and clear-scrollback reset only affect the focused pane; input lock still blocks PTY writes.
- The startup banner shows a sanitized username, machine name, platform, detected shell, local clock time, terminal/theme/renderer labels, scrollback/tab/input-lock flags, greeting, tip, and a fixed hand-built ASCII wordmark. It makes no network requests and reads no files outside allowlisted environment variables and the local clock.
- OSC 133 command blocks retain at most 512 command strings and status/duration records in memory per pane. RusmuX does not install shell hooks or persist this command data.
- Child processes can emit OSC 133 directly and thereby forge displayed command metadata; treat command-block labels as terminal output, not a trusted audit log.
- High-contrast rendering is a user-selected visual preference, follows the Windows system high-contrast setting, and overrides colors reported by terminal programs. The AccessKit tree exposes tab labels and visible text from the active terminal pane(s), and screen-reader tab activation is supported. Terminal text is read-only; modal panels and off-screen scrollback are not exposed.
- Input lock and the diagnostics snapshot are local UI safeguards. Input lock does not stop the shell process or block terminal output; it only prevents keyboard, IME, paste, and mouse-report writes until unlocked.
- Local command history is disabled by default. When enabled it stores at most 2,000 command/status/duration records and up to 512 bytes of output excerpt per command in an owner-only file in the user's config directory on Unix; it is unencrypted and can be cleared from the search panel.
- Clipboard paste sends selected clipboard text to the active shell after stripping terminal control characters (CR, LF, and TAB stay). Multi-line pastes require confirmation and show a sanitized first-line preview; single-line pastes are sent immediately. Treat pasted commands and clipboard contents as untrusted.
- Linux installation is per-user by default. Explicit `--set-default` behavior uses `sudo` to add `/usr/local/bin/rusmux` and change the `x-terminal-emulator` alternatives group. The update scripts (`scripts/update-release.sh` and `scripts/update-windows.ps1`) download the latest or pinned release over HTTPS, verify its SHA-256 checksum, and overwrite the current user's installation in place; they leave preferences, workspace, and local history untouched, require no elevation unless `--set-default` is passed, and the Windows updater refuses to overwrite an executable that is currently running. Review downloaded bootstrap scripts before running them. Release checksums detect accidental corruption but do not authenticate the publisher.
- Bounded weekly/manual `cargo-fuzz` targets now cover the VT parser and Kitty APC graphics state machine, with small checked-in seed corpora and dictionaries. No sustained fuzzing campaign, sanitizer run, formal verification, or independent third-party penetration test has been completed. This snapshot is not a security certification.
