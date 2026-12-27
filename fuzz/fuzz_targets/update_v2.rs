#![no_main]

use libfuzzer_sys::fuzz_target;
use yrs::{DecodeLimits, Doc, ReadTxn, StateVector, Transact, Update};

fuzz_target!(|data: &[u8]| {
    let limits = DecodeLimits {
        max_clients: 1_024,
        max_blocks: 4_096,
        max_delete_ranges: 4_096,
        max_string_bytes: 65_536,
        max_binary_bytes: 65_536,
        max_any_entries: 4_096,
        max_decoded_elements: 16_384,
        ..DecodeLimits::default()
    };
    if let Ok(update) = Update::decode_v2_with_limits(data, &limits) {
        let _ = update.summary();
        let doc = Doc::new();
        {
            let mut txn = doc.transact_mut();
            let _ = txn.apply_update(update);
        }
        let _ = doc
            .transact()
            .encode_state_as_update_v2(&StateVector::default());
    }
});
