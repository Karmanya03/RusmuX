#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../src/graphics.rs"]
mod graphics;

fuzz_target!(|data: &[u8]| {
    let mut parser = graphics::KittyGraphics::default();
    let chunk_size = data
        .first()
        .map_or(1, |first| usize::from(first % 64) + 1);
    for chunk in data.chunks(chunk_size) {
        parser.feed(chunk, 0, 0);
    }
    for placement in parser.placements() {
        std::hint::black_box((
            placement.image.width,
            placement.image.height,
            placement.col,
            placement.row,
            placement.placement_id,
            placement.columns,
            placement.rows,
        ));
    }
});
