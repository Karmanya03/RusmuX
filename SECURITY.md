# Security policy

## Reporting a vulnerability

Please do not disclose suspected vulnerabilities in public issues. If GitHub private vulnerability reporting is enabled for this repository, use its **Report a vulnerability** flow. Until then, contact the repository owner privately and include the affected version, platform, impact, and a minimal reproduction. Do not include secrets or real personal data in a report.

Supported versions: only the latest source on the default branch is currently supported. There are no signed releases yet.

## Audit snapshot

The latest audit on 2026-12-14 ran `cargo audit` against the checked-in 1.1.0 development lockfile (334 resolved crate dependencies, including the WGPU backend). It reported **no known vulnerable advisories** and one informational unmaintained-dependency warning:

- [`RUSTSEC-2026-0192`](https://rustsec.org/advisories/RUSTSEC-2026-0192.html): `ttf-parser 0.25.1` is unmaintained, with no fixed release listed by RustSec. It enters the Linux dependency graph through `winit -> sctk-adwaita -> ab_glyph -> owned_ttf_parser -> ttf-parser`; the app's own font rasterization uses `swash`. `winit` still brings the target-specific dependency, so the warning remains in `cargo audit`. The RustSec advisory classifies this as unmaintained, not as a confirmed vulnerability. A [public upstream issue](https://github.com/harfbuzz/ttf-parser/issues/217) mentions a privately discussed possible algorithmic-complexity denial of service, but does not publish a reproduction or establish that this app is exploitable. Treat this as an unresolved upstream risk, keep monitoring the dependency tree, and do not suppress the advisory.

The app loads local font files only. It caps the bytes read for a font at 64 MiB and uses `swash` for its own glyph parsing and rasterization. Users should only set `RUSMUX_FONT` to a font they trust. Kitty graphics input is parsed from a side channel with an 8 MiB APC limit, 2048-pixel per-axis PNG decoder limits, a 1-megapixel decoded-image cap, a 4 MiB cached-pixel limit, and 128 placements per pane. The parser only accepts direct PNG data and does not open escape-sequence-provided paths or shared-memory names. PTY output is placed on a bounded 64-chunk channel (16 KiB per chunk) to apply backpressure instead of allowing unbounded output buffering. Terminal-provided window titles are control-character filtered and capped at 128 characters. Closing panes/windows requests their child processes to terminate.

## Security checks

Run these before release and after dependency changes:

```sh
cargo test --locked
cargo audit
cargo tree --target all -i ttf-parser
```

Review any new `cargo audit` result rather than adding an ignore entry without documenting why. Quick CI checks formatting, lint, tests, and a release build on every push and pull request. A separate scheduled GitHub Actions workflow checks the lockfile for RustSec advisories weekly and can also be run manually.

## Trust boundaries and limits

- The configured shell is executed directly with argument separation; Rusmux does not interpolate the command through a shell.
- The child shell inherits the launching user's environment and permissions. Rusmux is not a sandbox and does not restrict commands run by the user.
- Terminal sequences from child programs can alter the emulated screen and window title. OSC clipboard read/write requests are not implemented.
- Clipboard paste sends selected clipboard text to the active shell. Treat pasted commands and clipboard contents as untrusted.
- Linux `--set-default` installer behavior uses `sudo` to add `/usr/local/bin/rusmux` and change the `x-terminal-emulator` alternatives group. Review the installer before running it; `--no-default` avoids this system-wide change.
- No fuzzing campaign, sanitizer run, formal verification, or independent third-party penetration test has been completed. This snapshot is not a security certification.
