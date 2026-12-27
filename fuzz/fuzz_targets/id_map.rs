#![no_main]

use libfuzzer_sys::fuzz_target;
use yrs::updates::decoder::Decode;
use yrs::{DecodeLimits, IdMap, IdSet, StateVector};

fuzz_target!(|data: &[u8]| {
    let limits = DecodeLimits {
        max_clients: 1_024,
        max_delete_ranges: 4_096,
        max_decoded_elements: 8_192,
        ..DecodeLimits::default()
    };
    let _ = StateVector::decode_v1_with_limits(data, &limits);
    let _ = StateVector::decode_v1_with_limits(data, &limits.with_reject_trailing_bytes(true));
    let _ = IdSet::decode_v1(data);
    let _ = IdMap::<String>::decode_v1(data);
});
