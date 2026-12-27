#![no_main]

use libfuzzer_sys::fuzz_target;
use yrs::encoding::read::Cursor;
use yrs::sync::awareness::{Awareness, AwarenessUpdate};
use yrs::sync::{Message, MessageReader};
use yrs::updates::decoder::{Decode, DecoderV1};
use yrs::Doc;

fuzz_target!(|data: &[u8]| {
    let mut awareness = Awareness::new(Doc::with_client_id(1)).with_max_clients(Some(64));
    if let Ok(update) = AwarenessUpdate::decode_v1(data) {
        let _ = awareness.apply_update(update);
        let _ = awareness.evict_stale(0);
    }
    let _ = Message::decode_v1(data);
    let mut decoder = DecoderV1::new(Cursor::new(data));
    for msg in MessageReader::new(&mut decoder).take(32) {
        let _ = msg;
    }
});
