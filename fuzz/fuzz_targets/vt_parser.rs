#![no_main]

use libfuzzer_sys::fuzz_target;
use std::num::NonZeroU16;

fuzz_target!(|data: &[u8]| {
    let mut parser = vt100::Parser::new(
        NonZeroU16::new(24).expect("row count is nonzero"),
        NonZeroU16::new(80).expect("column count is nonzero"),
        10_000,
    );
    parser.process(data);
});
