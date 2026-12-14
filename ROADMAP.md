# Rusmux roadmap

RusmuX now has tabs, two-pane splits, persisted preferences, a WGPU frame-presentation path with a software fallback, and a bounded Kitty direct-PNG subset. The WGPU path still receives a CPU-rasterized frame; these are development goals beyond that current hybrid design. Speed claims will be based on repeatable measurements against named terminal versions and workloads on the same hardware.

## Performance work

1. Add reproducible workloads for sustained PTY output, large scrollback, Unicode text, and many small prompt updates. Record input-to-visible latency, throughput, frame time, and memory.
2. Profile parsing, glyph rasterization, cell painting, and surface presentation separately before choosing optimizations.
3. Track changed screen cells and redraw only affected regions, including cursor, selection, and scrollback invalidation.
4. Replace full-frame CPU rasterization with changed-cell GPU rectangle and glyph-atlas batches. Preserve CPU presentation as a fallback and keep PTY/shell operation independent from graphics initialization.
5. Keep output buffering bounded and coalesce redundant redraw wakeups under sustained output.

## Differentiating features to evaluate

- **Command blocks in scrollback:** group output by prompt/command and display duration and exit status, while preserving ordinary terminal stream behavior for shell integrations that opt in.
- **Local session search:** index command/output metadata locally with explicit retention controls and no network account or telemetry requirement.
- **Safe session capsules:** export a reproducible session description with selected environment keys, working directory, and replayable input; redact likely secrets and show the redaction preview before export.
- **Workspace launch recipes:** versionable layouts that start a set of shells and working directories without bundling a shell language or silently executing a project file.
- **Adaptive rendering:** reduce work while the window is hidden or unchanged, then prioritize prompt and cursor updates when interaction resumes.
- **Terminal graphics coverage:** extend beyond direct PNG Kitty uploads toward documented transfer, placement, scrolling, query, and deletion semantics; implement iTerm2/Sixel only behind independent decoders and explicit memory budgets.
- **Nested pane layouts:** replace the current two-pane split with a resizable split tree and saved workspace layouts. Keep per-pane PTY dimensions, focus, scrollback, and selection isolated.
- **Terminal conformance:** use curated VT/ECMA-48 test streams and application compatibility checks before claiming support for particular terminal behaviors.

Security and privacy review are required before implementing integrations that capture command text, environment values, or scrollback. Features should be opt-in when they record or export shell data.
