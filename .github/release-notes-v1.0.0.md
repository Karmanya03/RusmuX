## RusmuX 1.0.0

This is the first versioned RusmuX release. It includes independent PTY tabs, separate windows, persisted appearance preferences, and a keyboard-driven palette for a fixed set of local developer/security checks.

### Installers and binaries

Linux x86_64 GNU, Linux x86_64 musl, Linux aarch64 GNU, macOS arm64, and macOS x86_64 archives are attached with SHA-256 sidecars. The musl-target binary dynamically loads desktop libraries; it is not a self-contained static GUI executable. Install the X11 or Wayland runtime libraries provided by your musl distribution.

### Compatibility limits

RusmuX uses a CPU framebuffer. It does not implement terminal image protocols, pane layouts, font shaping/fallback, mouse reporting to terminal programs, or all terminal queries. Some full-screen applications may not work correctly. This release does not claim performance parity with Kitty or other mature terminals.

The quick-action palette runs only its built-in direct program/argument pairs. It does not run arbitrary text from a config file. Dependency auditing requires `cargo-audit` to be installed.
