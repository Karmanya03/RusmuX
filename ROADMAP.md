# Rusmux roadmap

Rusmux is currently a CPU-rendered terminal with multiple PTY tabs and preferences. This roadmap describes future goals beyond the 1.0.0 feature set. Speed claims will be based on repeatable measurements against named terminal versions and workloads on the same hardware.

## Performance work

1. Add reproducible workloads for sustained PTY output, large scrollback, Unicode text, and many small prompt updates. Record input-to-visible latency, throughput, frame time, and memory.
2. Profile parsing, glyph rasterization, cell painting, and surface presentation separately before choosing optimizations.
3. Track changed screen cells and redraw only affected regions, including cursor, selection, and scrollback invalidation.
4. Evaluate a GPU text/rectangle renderer with an atlas and a CPU fallback. Keep font shaping, terminal state, and presentation behind clear interfaces so GPU failure does not break shell execution.
5. Keep output buffering bounded and coalesce redundant redraw wakeups under sustained output.

## Differentiating features to evaluate

- **Command blocks in scrollback:** group output by prompt/command and display duration and exit status, while preserving ordinary terminal stream behavior for shell integrations that opt in.
- **Local session search:** index command/output metadata locally with explicit retention controls and no network account or telemetry requirement.
- **Safe session capsules:** export a reproducible session description with selected environment keys, working directory, and replayable input; redact likely secrets and show the redaction preview before export.
- **Workspace launch recipes:** versionable layouts that start a set of shells and working directories without bundling a shell language or silently executing a project file.
- **Adaptive rendering:** reduce work while the window is hidden or unchanged, then prioritize prompt and cursor updates when interaction resumes.

Security and privacy review are required before implementing integrations that capture command text, environment values, or scrollback. Features should be opt-in when they record or export shell data.
