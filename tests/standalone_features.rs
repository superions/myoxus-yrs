use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use yrs::block::ClientID;
use yrs::encoding::read::{Error, MalformedKind};
use yrs::sync::awareness::{Awareness, AwarenessUpdate, AwarenessUpdateEntry};
use yrs::sync::time::Timestamp;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Array, DecodeLimits, Doc, GetString, Map, MapPrelim, ReadTxn, StateVector,
    Text, Transact, Update, UpdateSummary, WriteTxn,
};

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn update_and_related_types_are_unconditionally_send_sync() {
    assert_send_sync::<Update>();
    assert_send_sync::<DecodeLimits>();
    assert_send_sync::<UpdateSummary>();

    // Exercise actually sending a decoded Update containing nested types & subdoc across threads
    // (must work even under --no-default-features).
    let d1 = Doc::with_client_id(1);
    {
        let mut txn = d1.transact_mut();
        let text = txn.get_or_insert_text("t");
        text.insert(&mut txn, 0, "cross-thread");
        let map = txn.get_or_insert_map("m");
        map.insert(&mut txn, "nested", MapPrelim::from([("k", "v")]));
    }
    let bytes = d1.transact().encode_state_as_update_v1(&StateVector::default());
    let decoded = Update::decode_v1_with_limits(&bytes, &DecodeLimits::default().with_reject_trailing_bytes(true))
        .expect("valid update decodes");

    let handle = std::thread::spawn(move || {
        let summary = decoded.summary();
        assert!(summary.item_count >= 3);
        decoded
    });
    let returned = handle.join().unwrap();
    let d2 = Doc::with_client_id(2);
    d2.transact_mut().apply_update(returned).unwrap();
    assert_eq!(d2.get_or_insert_text("t").get_string(&d2.transact()), "cross-thread");
}

#[test]
fn decode_limits_trailing_bytes_v1_v2_and_state_vector() {
    let doc = Doc::with_client_id(1);
    doc.get_or_insert_text("t").insert(&mut doc.transact_mut(), 0, "hello");
    let mut v1 = doc.transact().encode_state_as_update_v1(&StateVector::default());
    let mut v2 = doc.transact().encode_state_as_update_v2(&StateVector::default());
    let mut sv = doc.transact().state_vector().encode_v1();

    let strict = DecodeLimits::default().with_reject_trailing_bytes(true);
    let lax = DecodeLimits::default().with_reject_trailing_bytes(false);

    // Clean payloads pass strict mode
    assert!(Update::decode_v1_with_limits(&v1, &strict).is_ok());
    assert!(Update::decode_v2_with_limits(&v2, &strict).is_ok());
    assert!(StateVector::decode_v1_with_limits(&sv, &strict).is_ok());

    // Appending a trailing byte fails strict mode with TrailingBytes, passes lax mode
    v1.push(0xAA);
    v2.push(0xBB);
    sv.push(0xCC);

    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &strict),
        Err(Error::Malformed(MalformedKind::TrailingBytes))
    ));
    assert!(Update::decode_v1_with_limits(&v1, &lax).is_ok());

    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &strict),
        Err(Error::Malformed(MalformedKind::TrailingBytes))
    ));
    assert!(Update::decode_v2_with_limits(&v2, &lax).is_ok());

    assert!(matches!(
        StateVector::decode_v1_with_limits(&sv, &strict),
        Err(Error::Malformed(MalformedKind::TrailingBytes))
    ));
    assert!(StateVector::decode_v1_with_limits(&sv, &lax).is_ok());
}

#[test]
fn decode_limits_enforce_every_configured_bound() {
    // Multi-client document with strings, binary, nested Any, multiple blocks, and deletes
    let d1 = Doc::with_client_id(1);
    let d2 = Doc::with_client_id(2);
    {
        let mut t1 = d1.transact_mut();
        let text = t1.get_or_insert_text("text");
        text.insert(&mut t1, 0, "0123456789abcdef"); // 16-byte string
        text.remove_range(&mut t1, 0, 2); // delete range 1
        text.remove_range(&mut t1, 3, 2); // delete range 2
        let arr = t1.get_or_insert_array("arr");
        arr.push_back(&mut t1, Any::Buffer(Arc::from(&[1u8; 32][..])));
        let nested_any = Any::Array(Arc::from([Any::Array(Arc::from([Any::Array(Arc::from([
            Any::from(1i64),
            Any::from(2i64),
            Any::from(3i64),
        ]))]))]));
        arr.push_back(&mut t1, nested_any);
    }
    let u1 = d1.transact().encode_state_as_update_v1(&StateVector::default());
    d2.transact_mut().apply_update(Update::decode_v1(&u1).unwrap()).unwrap();
    {
        let mut t2 = d2.transact_mut();
        t2.get_or_insert_text("text").insert(&mut t2, 0, "peer2");
    }
    let v1 = d2.transact().encode_state_as_update_v1(&StateVector::default());
    let v2 = d2.transact().encode_state_as_update_v2(&StateVector::default());
    let sv = d2.transact().state_vector().encode_v1();

    // Baseline default & unlimited succeed
    assert!(Update::decode_v1_with_limits(&v1, &DecodeLimits::default()).is_ok());
    assert!(Update::decode_v2_with_limits(&v2, &DecodeLimits::default()).is_ok());
    assert!(Update::decode_v1_with_limits(&v1, &DecodeLimits::unlimited()).is_ok());
    assert!(Update::decode_v2_with_limits(&v2, &DecodeLimits::unlimited()).is_ok());

    // max_clients
    let lim = DecodeLimits {
        max_clients: 1,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        StateVector::decode_v1_with_limits(&sv, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));

    // max_blocks
    let lim = DecodeLimits {
        max_blocks: 2,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));

    // max_delete_ranges
    let lim = DecodeLimits {
        max_delete_ranges: 1,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));

    // max_string_bytes
    let lim = DecodeLimits {
        max_string_bytes: 8,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));

    // max_binary_bytes
    let lim = DecodeLimits {
        max_binary_bytes: 16,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));

    // max_any_entries
    let lim = DecodeLimits {
        max_any_entries: 2,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));

    // max_depth
    let lim = DecodeLimits {
        max_depth: 2,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::MaxDepthExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::MaxDepthExceeded))
    ));

    // max_decoded_elements
    let lim = DecodeLimits {
        max_decoded_elements: 2,
        ..DecodeLimits::default()
    };
    assert!(matches!(
        Update::decode_v1_with_limits(&v1, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
    assert!(matches!(
        Update::decode_v2_with_limits(&v2, &lim),
        Err(Error::Malformed(MalformedKind::LimitExceeded))
    ));
}

#[test]
fn update_summary_inspects_without_doc_allocation() {
    // Empty update
    let empty = Update::decode_v1(Update::EMPTY_V1).unwrap();
    let s = empty.summary();
    assert!(s.client_ranges.is_empty());
    assert_eq!(s.block_count, 0);
    assert_eq!(s.item_count, 0);
    assert!(!s.has_delete_set);
    assert_eq!(s.delete_range_count, 0);
    assert_eq!(s.max_nesting_depth, 0);

    // Nested YMaps + delete set across two clients
    let d1 = Doc::with_client_id(10);
    {
        let mut t1 = d1.transact_mut();
        let root = t1.get_or_insert_map("root");
        let lvl1 = root.insert(&mut t1, "l1", MapPrelim::default());
        let lvl2 = lvl1.insert(&mut t1, "l2", MapPrelim::default());
        let lvl3 = lvl2.insert(&mut t1, "l3", MapPrelim::default());
        lvl3.insert(&mut t1, "leaf", "value");
        let txt = t1.get_or_insert_text("txt");
        txt.insert(&mut t1, 0, "abcdef");
        txt.remove_range(&mut t1, 1, 2);
    }
    let u1 = d1.transact().encode_state_as_update_v1(&StateVector::default());
    let d2 = Doc::with_client_id(20);
    d2.transact_mut().apply_update(Update::decode_v1(&u1).unwrap()).unwrap();
    {
        let mut t2 = d2.transact_mut();
        t2.get_or_insert_text("txt").insert(&mut t2, 0, "xy");
    }
    let full = d2.transact().encode_state_as_update_v1(&StateVector::default());
    let parsed = Update::decode_v1(&full).unwrap();
    let summary = parsed.summary();

    assert_eq!(summary.client_ranges.len(), 2);
    assert_eq!(summary.client_ranges[&ClientID::new(10)].0, 0);
    assert!(summary.client_ranges[&ClientID::new(10)].1 > 0);
    assert_eq!(summary.client_ranges[&ClientID::new(20)], (0, 2));
    assert!(summary.item_count >= 6);
    assert_eq!(summary.block_count, summary.item_count);
    assert!(summary.has_delete_set);
    assert_eq!(summary.delete_range_count, 1);
    // root -> l1 -> l2 -> l3 -> leaf creates a parent-ID chain of depth 3
    assert!(summary.max_nesting_depth >= 3);
}

#[test]
fn awareness_max_clients_and_evict_stale() {
    let now = Arc::new(AtomicU64::new(1_000));
    let clock_ref = now.clone();
    let clock = move || -> Timestamp { clock_ref.load(Ordering::SeqCst) };

    let mut awareness = Awareness::with_clock(Doc::with_client_id(1), clock).with_max_clients(Some(3));
    assert_eq!(awareness.max_clients(), Some(3));

    // Set local client state (occupies slot 1 of 3)
    awareness.set_local_state_raw(r#"{"user":"local"}"#);

    let removed_events: Arc<Mutex<Vec<ClientID>>> = Arc::new(Mutex::new(Vec::new()));
    let removed_cb = removed_events.clone();
    awareness.on_change("track", move |_, e, _| {
        removed_cb.lock().unwrap().extend_from_slice(e.removed());
    });

    // Apply updates from 4 distinct remote clients; only the first 2 remote clients fit (total 3).
    let mut clients = HashMap::new();
    for id in [2u64, 3, 4, 5] {
        clients.insert(
            ClientID::new(id),
            AwarenessUpdateEntry {
                clock: 1,
                json: format!(r#"{{"id":{id}}}"#).into(),
            },
        );
    }
    awareness.apply_update(AwarenessUpdate { clients }).unwrap();
    assert_eq!(awareness.iter().count(), 3);
    assert!(awareness.local_state_raw().is_some());

    // Find which 2 remote clients were accepted
    let accepted: Vec<ClientID> = awareness
        .iter()
        .map(|(cid, _)| cid)
        .filter(|&cid| cid != ClientID::new(1))
        .collect();
    assert_eq!(accepted.len(), 2);
    let kept_fresh = accepted[0];
    let becomes_stale = accepted[1];

    // Advance time to 5_000 and refresh only `kept_fresh`
    now.store(5_000, Ordering::SeqCst);
    let mut refresh = HashMap::new();
    refresh.insert(
        kept_fresh,
        AwarenessUpdateEntry {
            clock: 2,
            json: r#"{"fresh":true}"#.into(),
        },
    );
    awareness.apply_update(AwarenessUpdate { clients: refresh }).unwrap();

    // Advance time to 12_000 and evict entries with age >= 10_000:
    // - local client (t=1_000, age=11_000) MUST NOT be evicted
    // - `becomes_stale` (t=1_000, age=11_000) MUST be evicted + notified
    // - `kept_fresh` (t=5_000, age=7_000) MUST remain
    now.store(12_000, Ordering::SeqCst);
    let evicted = awareness.evict_stale(10_000);
    assert_eq!(evicted, vec![becomes_stale]);
    assert_eq!(awareness.iter().count(), 2);
    assert!(awareness.local_state_raw().is_some());
    assert!(awareness.meta(kept_fresh).is_some());
    assert!(awareness.meta(becomes_stale).is_none());
    assert_eq!(*removed_events.lock().unwrap(), vec![becomes_stale]);

    // Now that a slot freed up, a new remote client (99) can join
    let mut newcomer = HashMap::new();
    newcomer.insert(
        ClientID::new(99),
        AwarenessUpdateEntry {
            clock: 1,
            json: r#"{"new":true}"#.into(),
        },
    );
    awareness.apply_update(AwarenessUpdate { clients: newcomer }).unwrap();
    assert_eq!(awareness.iter().count(), 3);
    assert!(awareness.meta(ClientID::new(99)).is_some());

    // Disconnecting a client creates a tombstone (`data: None`), which `evict_stale` also reclaims
    // without firing duplicate removal notifications.
    removed_events.lock().unwrap().clear();
    awareness.remove_state(ClientID::new(99));
    assert_eq!(*removed_events.lock().unwrap(), vec![ClientID::new(99)]);
    removed_events.lock().unwrap().clear();

    now.store(30_000, Ordering::SeqCst);
    let evicted2 = awareness.evict_stale(10_000);
    assert!(evicted2.contains(&ClientID::new(99)));
    assert!(evicted2.contains(&kept_fresh));
    assert!(!evicted2.contains(&ClientID::new(1)));
    // Only `kept_fresh` still had live data; client 99 was already a null tombstone
    assert_eq!(*removed_events.lock().unwrap(), vec![kept_fresh]);
    assert_eq!(awareness.iter().count(), 1);
    assert!(awareness.local_state_raw().is_some());
}
