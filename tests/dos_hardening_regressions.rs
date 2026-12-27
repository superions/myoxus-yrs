use yrs::Text;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use yrs::block::{ClientID, ItemContent};
use yrs::encoding::read::{Cursor, Error as ReadError, MalformedKind, Read};
use yrs::encoding::write::Write;
use yrs::sync::awareness::{AwarenessUpdate, AwarenessUpdateEntry};
use yrs::sync::protocol::{
    DefaultProtocol, Message, MessageReader, Protocol, MAX_MESSAGES_PER_FRAME, MSG_QUERY_AWARENESS,
    MSG_SYNC,
};
use yrs::sync::Awareness;
use yrs::types::{AsPrelim, ToJson};
use yrs::updates::decoder::{Decode, DecoderV1, DecoderV2};
use yrs::updates::encoder::{Encode, Encoder, EncoderV1};
use yrs::{
    any, Any, Doc, GetString, IdMap, IdSet, JsonPath, JsonPathEval, Map,
    MapPrelim, ReadTxn, StateVector, Transact, Update, XmlElementPrelim, XmlFragment,
};

#[test]
fn yrs03_client_id_bounds_enforced_at_decode_boundaries() {
    // >= 2^53 is invalid in default (u64) mode; > u32::MAX is invalid in small-client mode.
    assert!(ClientID::try_new(1u64 << 53).is_none());
    assert!(ClientID::try_new(u64::MAX).is_none());
    assert!(ClientID::try_new(42).is_some());
    #[cfg(feature = "small-client")]
    assert!(ClientID::try_new(u32::MAX as u64 + 1).is_none());
    #[cfg(not(feature = "small-client"))]
    assert!(ClientID::try_new(u32::MAX as u64 + 1).is_some());

    // StateVector wire payload with client ID = 2^53
    let mut sv_enc = EncoderV1::new();
    sv_enc.write_var(1u32); // 1 client
    sv_enc.write_var(1u64 << 53);
    sv_enc.write_var(1u32);
    assert!(matches!(
        StateVector::decode_v1(&sv_enc.to_vec()),
        Err(ReadError::Malformed(MalformedKind::InvalidClientId))
    ));

    // Update V1 wire payload with client ID = 2^53
    let mut up_enc = EncoderV1::new();
    up_enc.write_var(1u32); // 1 client
    up_enc.write_var(1u32); // 1 block
    up_enc.write_var(1u64 << 53);
    up_enc.write_var(0u32); // clock
    up_enc.write_u8(0); // GC block
    up_enc.write_var(1u32); // len
    up_enc.write_var(0u32); // empty delete set
    assert!(matches!(
        Update::decode_v1(&up_enc.to_vec()),
        Err(ReadError::Malformed(MalformedKind::InvalidClientId))
    ));

    // AwarenessUpdate wire payload with client ID = 2^53
    let mut aw_enc = EncoderV1::new();
    aw_enc.write_var(1u32);
    aw_enc.write_var(1u64 << 53);
    aw_enc.write_var(1u32);
    aw_enc.write_string("null");
    assert!(matches!(
        AwarenessUpdate::decode_v1(&aw_enc.to_vec()),
        Err(ReadError::Malformed(MalformedKind::InvalidClientId))
    ));
}

#[test]
fn yrs03_preallocation_bombs_rejected_without_oom() {
    // 6-byte StateVector declaring ~2^32 clients
    let sv_bomb = [0xFFu8, 0xFF, 0xFF, 0xFF, 0x0F, 0x00];
    assert!(StateVector::decode_v1(&sv_bomb).is_err());

    // Tiny Update V1 declaring millions of clients
    let up_bomb = [0xFFu8, 0xFF, 0xFF, 0x7A];
    assert!(Update::decode_v1(&up_bomb).is_err());

    // Tiny Any array & map declaring huge element counts
    let any_arr_bomb = [117u8, 0xFF, 0xFF, 0xFF, 0x7A];
    assert!(Any::decode(&mut Cursor::new(&any_arr_bomb)).is_err());
    let any_map_bomb = [118u8, 0xFF, 0xFF, 0xFF, 0x7A];
    assert!(Any::decode(&mut Cursor::new(&any_map_bomb)).is_err());

    // Tiny AwarenessUpdate declaring huge client count
    let aw_bomb = [0xFFu8, 0xFF, 0xFF, 0x7A];
    assert!(AwarenessUpdate::decode_v1(&aw_bomb).is_err());
}

#[test]
fn yrs03_varint_and_cursor_overflow_edge_cases() {
    // Overlong 11-byte u64 varint must fail with InvalidVarInt (not shift overflow)
    let overlong_u64 = [0x80u8; 11];
    assert!(matches!(
        Cursor::new(&overlong_u64).read_var::<u64>(),
        Err(ReadError::InvalidVarInt)
    ));
    assert!(matches!(
        Cursor::new(&overlong_u64).read_var::<u32>(),
        Err(ReadError::InvalidVarInt)
    ));
    // 10th byte > 1 for u64 overflows 64 bits
    let overflow_10th = [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
    assert!(matches!(
        Cursor::new(&overflow_10th).read_var::<u64>(),
        Err(ReadError::InvalidVarInt)
    ));

    // Signed varint encoding -i64::MIN (sign bit set with magnitude 2^63)
    // First byte: 0xC0 (cont=1, sign=1, 6 bits=0), next 8 bytes 0x80, 10th byte 0x02 (bit 63 set)
    let neg_i64_min = [0xC0, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
    let val = Cursor::new(&neg_i64_min).read_var::<i64>().unwrap();
    assert_eq!(val, i64::MIN);

    // Signed varint magnitude > 2^63 must fail
    let neg_overflow = [0xC1, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02];
    assert!(matches!(
        Cursor::new(&neg_overflow).read_var::<i64>(),
        Err(ReadError::InvalidVarInt)
    ));

    // Cursor::read_exact usize::MAX overflow guard
    let mut cur = Cursor::new(&[1u8, 2, 3]);
    cur.read_u8().unwrap();
    assert!(matches!(
        cur.read_exact(usize::MAX),
        Err(ReadError::EndOfBuffer(_))
    ));
}

#[test]
fn yrs03_decoder_v2_rle_and_string_loop_and_element_limit() {
    // 27-byte V2 payload with huge RLE run count / malformed sub-decoders must not hang or panic
    let mut v2_rle_bomb = vec![0u8]; // feature flag
    // 9 sub-decoder byte buffers: keys, client, left_clock, right_clock, info, string, parent_info, type_ref, len
    for i in 0..9 {
        if i == 1 {
            // client_decoder (UIntOptRle): negative value + huge repeat count
            let buf = [0xC0u8, 0x7F, 0xFF, 0xFF, 0xFF, 0x7F];
            v2_rle_bomb.push(buf.len() as u8);
            v2_rle_bomb.extend_from_slice(&buf);
        } else {
            v2_rle_bomb.push(0);
        }
    }
    v2_rle_bomb.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x7F]); // rest: huge client count
    assert!(Update::decode_v2(&v2_rle_bomb).is_err());

    // V2 string decoder with length > remaining string bytes must return Err, never infinite loop
    let mut v2_str_bomb = vec![0u8];
    for i in 0..9 {
        if i == 5 {
            // string_decoder: empty string buffer, length stream [100]
            let buf = [0u8, 100u8];
            v2_str_bomb.push(buf.len() as u8);
            v2_str_bomb.extend_from_slice(&buf);
        } else if i == 4 {
            // info_decoder: RLE of string block info (tag 4 = Content::String)
            let buf = [4u8];
            v2_str_bomb.push(buf.len() as u8);
            v2_str_bomb.extend_from_slice(&buf);
        } else if i == 1 || i == 6 || i == 7 || i == 8 {
            let buf = [1u8];
            v2_str_bomb.push(buf.len() as u8);
            v2_str_bomb.extend_from_slice(&buf);
        } else {
            v2_str_bomb.push(0);
        }
    }
    v2_str_bomb.extend_from_slice(&[1, 1, 0, 0]);
    assert!(Update::decode_v2(&v2_str_bomb).is_err());

    // Custom low element limit on DecoderV2
    let doc = Doc::with_client_id(1);
    {
        let text = doc.get_or_insert_text("t");
        let mut txn = doc.transact_mut();
        for i in 0..20 {
            text.insert(&mut txn, i, "a");
            text.format(&mut txn, i, 1, HashMap::from([(Arc::from("k"), Any::from(i as i64))]));
        }
    }
    let v2 = doc.transact().encode_state_as_update_v2(&StateVector::default());
    let mut dec = DecoderV2::with_element_limit(Cursor::new(&v2), 5).unwrap();
    let res = Update::decode(&mut dec);
    assert!(matches!(
        res,
        Err(ReadError::Malformed(MalformedKind::LimitExceeded))
    ));
}

#[test]
fn yrs03_id_map_and_id_set_malformed_decode_no_panic() {
    // IdMap with out-of-bounds attr_id (> visited_attributions.len())
    let mut enc = EncoderV1::new();
    enc.write_var(1u32); // 1 client
    enc.write_var(1u64); // client diff
    enc.write_var(1u32); // 1 range
    enc.write_var(0u32); // clock
    enc.write_var(1u32); // len
    enc.write_var(1u32); // 1 attr
    enc.write_var(999usize); // OOB attr_id!
    assert!(IdMap::<String>::decode_v1(&enc.to_vec()).is_err());

    // IdMap with out-of-bounds attr_name_id
    let mut enc2 = EncoderV1::new();
    enc2.write_var(1u32);
    enc2.write_var(1u64);
    enc2.write_var(1u32);
    enc2.write_var(0u32);
    enc2.write_var(1u32);
    enc2.write_var(1u32);
    enc2.write_var(0usize); // valid attr_id == 0
    enc2.write_var(999usize); // OOB attr_name_id!
    assert!(IdMap::<String>::decode_v1(&enc2.to_vec()).is_err());

    // IdSet with clock + len overflow
    let mut ds_enc = EncoderV1::new();
    ds_enc.write_var(1u32); // 1 client
    ds_enc.write_var(1u64); // client
    ds_enc.write_var(1u32); // 1 range
    ds_enc.write_var(u32::MAX - 2);
    ds_enc.write_var(10u32); // overflows u32
    assert!(matches!(
        IdSet::decode_v1(&ds_enc.to_vec()),
        Err(ReadError::Malformed(MalformedKind::ClockOverflow))
    ));

    // IdSet with empty range len == 0
    let mut ds_zero = EncoderV1::new();
    ds_zero.write_var(1u32);
    ds_zero.write_var(1u64);
    ds_zero.write_var(1u32);
    ds_zero.write_var(5u32);
    ds_zero.write_var(0u32);
    assert!(matches!(
        IdSet::decode_v1(&ds_zero.to_vec()),
        Err(ReadError::Malformed(MalformedKind::EmptyBlock))
    ));
}

#[test]
fn yrs03_content_json_exact_length_roundtrip() {
    let content = ItemContent::JSON(vec!["\"hello\"".to_string(), "42".to_string()]);
    let mut enc = EncoderV1::new();
    content.encode(&mut enc);
    let bytes = enc.to_vec();
    let mut dec = DecoderV1::new(Cursor::new(&bytes));
    let decoded = ItemContent::decode(&mut dec, yrs::block::BLOCK_ITEM_JSON_REF_NUMBER).unwrap();
    assert_eq!(decoded, content);
}

#[test]
fn yrs03_deep_any_and_deep_branch_no_stack_overflow() {
    // 200,000 nested Any arrays on wire must be rejected cleanly with MaxDepthExceeded
    let mut deep_wire = vec![117u8; 200_000 * 2];
    for i in 0..200_000 {
        deep_wire[i * 2] = 117; // Array
        deep_wire[i * 2 + 1] = 1; // len = 1
    }
    deep_wire.push(126); // Null
    let res = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || Any::decode(&mut Cursor::new(&deep_wire)))
        .unwrap()
        .join()
        .unwrap();
    assert!(matches!(
        res,
        Err(ReadError::Malformed(MalformedKind::MaxDepthExceeded))
    ));

    // Programmatically constructed 5,000-deep Any: iterative encode, to_json, Display, drop_iterative on 2 MiB stack
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut val = Any::from(1i64);
            for _ in 0..5_000 {
                val = Any::Array(Arc::from([val]));
            }
            let mut enc = EncoderV1::new();
            val.encode(&mut enc);
            let mut json = String::new();
            val.to_json(&mut json);
            assert!(json.starts_with("[[["));
            let disp = format!("{}", val);
            assert!(disp.starts_with("[[["));
            val.drop_iterative();
        })
        .unwrap()
        .join()
        .unwrap();

    // 5,000-deep Branch (YMap & YXmlElement): to_json, get_string, as_prelim on 2 MiB stack
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let doc = Doc::with_client_id(1);
            let root = doc.get_or_insert_map("m");
            {
                let mut txn = doc.transact_mut();
                let mut curr = root.clone();
                for _ in 0..5_000 {
                    curr = curr.insert(&mut txn, "n", MapPrelim::default());
                }
                curr.insert(&mut txn, "leaf", 42i64);
            }
            let txn = doc.transact();
            let _json = root.to_json(&txn);
            let _prelim = root.as_prelim(&txn);
            drop(txn);

            let xml_doc = Doc::with_client_id(2);
            let frag = xml_doc.get_or_insert_xml_fragment("x");
            {
                let mut txn = xml_doc.transact_mut();
                let mut curr = frag.push_back(&mut txn, XmlElementPrelim::empty("a"));
                for _ in 0..5_000 {
                    curr = curr.push_back(&mut txn, XmlElementPrelim::empty("a"));
                }
            }
            let txn = xml_doc.transact();
            let s = frag.get_string(&txn);
            assert!(s.starts_with("<a><a>"));
            assert!(s.ends_with("</a></a>"));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn yrs03_json_path_panics_and_map_into_iter_deleted() {
    // Unclosed single quote inside brackets (previously panicked on &slice[1..0])
    assert!(JsonPath::parse("$[']").is_err());
    assert!(JsonPath::parse("[']").is_err());
    assert!(JsonPath::parse("$['a', ']").is_err());
    // Unclosed bracket
    assert!(JsonPath::parse("$['abc'").is_err());
    // Step by == 0 (previously panicked in Iterator::step_by(0))
    assert!(JsonPath::parse("$[0:5:0]").is_err());

    // Reversed slice bounds from > to must return empty instead of underflow panic
    let data = any!({ "arr": [1, 2, 3, 4] });
    let path = JsonPath::parse("$.arr[3:1]").unwrap();
    assert!(data.json_path(&path).next().is_none());

    // Extreme negative index must return empty instead of overflow panic
    let neg_path = JsonPath::parse("$.arr[-2147483648]").unwrap();
    assert!(data.json_path(&neg_path).next().is_none());

    // MapIntoIter must skip deleted entries
    let doc = Doc::with_client_id(1);
    let map = doc.get_or_insert_map("m");
    {
        let mut txn = doc.transact_mut();
        map.insert(&mut txn, "keep", 1i64);
        map.insert(&mut txn, "drop", 2i64);
        map.remove(&mut txn, "drop");
    }
    let txn = doc.transact();
    let entries: Vec<_> = map.into_iter(&txn).collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0.as_ref(), "keep");
}

#[test]
fn yrs03_awareness_and_protocol_hardening() {
    // 1. remove_state precedence bug: removing an unknown client must not fire on_change
    let mut awareness = Awareness::new(Doc::with_client_id(1));
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    awareness.on_change("sub", move |_, _, _| {
        c.fetch_add(1, Ordering::SeqCst);
    });
    awareness.remove_state(ClientID::new(999));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 2. Spoofed u32::MAX clock for local client must not overflow or brick local updates
    awareness.set_local_state_raw("{\"a\":1}");
    let mut clients = HashMap::new();
    clients.insert(
        ClientID::new(1),
        AwarenessUpdateEntry {
            clock: u32::MAX,
            json: "null".into(),
        },
    );
    awareness.apply_update(AwarenessUpdate { clients }).unwrap();
    assert!(awareness.local_state_raw().is_some());
    let (clock_after, _) = awareness.meta(ClientID::new(1)).unwrap();
    assert!(clock_after < u32::MAX, "local clock must not be bricked at u32::MAX");
    awareness.set_local_state_raw("{\"a\":2}");
    assert_eq!(awareness.meta(ClientID::new(1)).unwrap().0, clock_after + 1);

    // 3. Panic-safe observer dispatch in Awareness: panicking callback does not erase observers
    let mut aw2 = Awareness::new(Doc::with_client_id(10));
    let observed = Arc::new(AtomicUsize::new(0));
    let obs_clone = observed.clone();
    aw2.on_change("panicker", move |_, _, _| {
        if obs_clone.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("boom");
        }
    });
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        aw2.set_local_state_raw("{\"v\":1}");
    }));
    aw2.set_local_state_raw("{\"v\":2}");
    assert_eq!(observed.load(Ordering::SeqCst), 2);

    // 4. Protocol amplification cap (> MAX_MESSAGES_PER_FRAME MSG_QUERY_AWARENESS bytes)
    let flood = vec![MSG_QUERY_AWARENESS; MAX_MESSAGES_PER_FRAME + 10];
    let res = DefaultProtocol.handle(&mut awareness, &flood);
    assert!(res.is_err());

    // 5. Message::Custom tag >= 128 round-trips cleanly
    let custom = Message::Custom(200, vec![1, 2, 3]);
    let encoded = custom.encode_v1();
    let decoded = Message::decode_v1(&encoded).unwrap();
    assert_eq!(decoded, custom);

    // 6. MessageReader distinguishes clean EOF from mid-message truncation
    let truncated = [MSG_SYNC]; // tag present, missing SyncMessage payload
    let mut dec = DecoderV1::new(Cursor::new(&truncated));
    let mut reader = MessageReader::new(&mut dec);
    let item = reader.next().expect("truncated message must yield Some(Err)");
    assert!(matches!(item, Err(ReadError::EndOfBuffer(_))));
}

#[test]
fn yrs03_doc_observer_restored_after_callback_panic() {
    let doc = Doc::with_client_id(1);
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    doc.observe_update_v1("sub", move |_, _| {
        if c.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("observer panic");
        }
    }).unwrap();

    let text = doc.get_or_insert_text("t");
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut txn = doc.transact_mut();
        text.push(&mut txn, "first");
    }));
    {
        let mut txn = doc.transact_mut();
        text.push(&mut txn, "second");
    }
    assert_eq!(count.load(Ordering::SeqCst), 2);
}
