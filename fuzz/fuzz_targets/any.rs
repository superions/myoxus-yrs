#![no_main]

use libfuzzer_sys::fuzz_target;
use yrs::encoding::read::Cursor;
use yrs::updates::decoder::DecoderV1;
use yrs::{Any, DecodeLimits};

fuzz_target!(|data: &[u8]| {
    let limits = DecodeLimits {
        max_depth: 128,
        max_string_bytes: 32_768,
        max_binary_bytes: 32_768,
        max_any_entries: 4_096,
        ..DecodeLimits::default()
    };
    let mut decoder = DecoderV1::new(Cursor::new(data));
    if let Ok(val) = Any::decode_with_limits(&mut decoder, &limits) {
        let mut json = String::new();
        val.to_json(&mut json);
        let _ = Any::from_json(&json);
        let _ = format!("{val}");
        val.drop_iterative();
    }
    if let Ok(s) = std::str::from_utf8(data) {
        if let Ok(val) = Any::from_json(s) {
            val.drop_iterative();
        }
    }
});
