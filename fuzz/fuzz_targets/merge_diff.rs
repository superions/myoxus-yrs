#![no_main]

use libfuzzer_sys::fuzz_target;
use yrs::updates::encoder::Encode;
use yrs::{DecodeLimits, StateVector, Update, diff_updates_v1, merge_updates_v1};

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let split = (data[0] as usize) % data.len();
    let (a, b) = data[1..].split_at(split.min(data.len() - 1));
    let limits = DecodeLimits {
        max_clients: 512,
        max_blocks: 2_048,
        max_delete_ranges: 2_048,
        max_string_bytes: 32_768,
        max_binary_bytes: 32_768,
        max_any_entries: 2_048,
        max_decoded_elements: 8_192,
        ..DecodeLimits::default()
    };
    let ua = Update::decode_v1_with_limits(a, &limits);
    let ub = Update::decode_v1_with_limits(b, &limits);
    if let (Ok(ua), Ok(ub)) = (ua, ub) {
        let sv = ua.state_vector().encode_v1();
        let e1 = ua.encode_v1();
        let e2 = ub.encode_v1();
        let _ = merge_updates_v1([e1.as_slice(), e2.as_slice()]);
        let _ = diff_updates_v1(&e2, &sv);
        let _ = StateVector::decode_v1_with_limits(&sv, &limits.with_reject_trailing_bytes(true));
    }
});
