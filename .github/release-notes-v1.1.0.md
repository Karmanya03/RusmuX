## RusmuX 1.1.0

This release is planned to add side-by-side two-PTY tab splits, a WGPU frame-presentation path with a software fallback, and limited Kitty direct-PNG graphics support.

### Graphics and compatibility scope

- WGPU uploads and presents the CPU-rasterized terminal frame; cell/glyph rasterization is not yet performed directly on the GPU.
- Kitty graphics support is limited to direct PNG, chunked transfer, simple image reuse/placements, and deletion. It does not cover all queries, acknowledgements, formats, transfer mediums, or placement behavior.
- The terminal parser still does not provide complete VT/ECMA-48 or Kitty compatibility. See the README's known limits before using full-screen applications.
