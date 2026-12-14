## RusmuX 1.2.0

RusmuX 1.2.0 expands the WGPU presentation path with a cached fullscreen shader. The terminal still rasterizes its cells, glyphs, and inline images on the CPU; packed frame bytes are copied directly into the WGPU texture, and the GPU performs channel conversion and presentation. A software surface remains available as a fallback.

### Included features

- Side-by-side two-PTY tab splits.
- WGPU frame presentation with a cached channel-conversion shader and a software fallback.
- Bounded Kitty direct-PNG transfers, chunk assembly, basic reuse/placements, and deletion.
- Updated architecture, security, and Kali VMware guidance.

### Performance and compatibility scope

- This release does **not** claim performance parity with Kitty. Controlled same-machine benchmarks against a named Kitty version have not been completed.
- Cell and glyph rasterization are still CPU-side; direct GPU terminal-cell rendering, a persistent GPU glyph atlas, and dirty-cell rendering remain future work.
- Kitty graphics support is a limited PNG subset, and VT/ECMA-48 behavior is not complete. See the README known-limits section before relying on full-screen applications.
