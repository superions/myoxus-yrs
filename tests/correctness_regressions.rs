use std::collections::HashMap;
use std::convert::TryFrom;
use std::sync::Arc;

use yrs::block::{ClientID, BLOCK_ITEM_STRING_REF_NUMBER};
use yrs::encoding::serde::from_any;
use yrs::encoding::write::Write;
use yrs::types::ToJson;
#[cfg(feature = "weak")]
use yrs::types::text::YChange;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::{Encode, Encoder, EncoderV1};
use yrs::{
    any, merge_updates_v1, Any, Assoc, Doc, GetString, In, IndexedSequence, Map, OffsetKind,
    Options, Out, ReadTxn, Snapshot, StateVector, Text, Transact, UndoManager, Update, ID,
};

#[test]
fn yrs04_emoji_yarray_to_json_no_infinite_loop() {
    // Construct a YArray holding an ItemContent::String with non-BMP emoji (as produced by Yjs or wire)
    let mut enc = EncoderV1::new();
    enc.write_var(1u32); // 1 client
    enc.write_var(1u32); // 1 block
    enc.write_var(1u64); // client 1
    enc.write_var(0u32); // clock 0
    enc.write_u8(BLOCK_ITEM_STRING_REF_NUMBER);
    enc.write_parent_info(true);
    enc.write_string("arr");
    enc.write_string("a😀b");
    enc.write_var(0u32); // empty delete set
    let bytes = enc.to_vec();

    let doc = Doc::with_options(Options {
        client_id: ClientID::new(2),
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    });
    let arr = doc.get_or_insert_array("arr");
    {
        let mut txn = doc.transact_mut();
        txn.apply_update(Update::decode_v1(&bytes).unwrap())
            .unwrap();
    }
    let json = arr.to_json(&doc.transact());
    assert_eq!(json, any!(["a", "😀", "b"]));

    // Also verify under OffsetKind::Bytes
    let doc_bytes = Doc::with_options(Options {
        client_id: ClientID::new(3),
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    });
    let arr_bytes = doc_bytes.get_or_insert_array("arr");
    {
        let mut txn = doc_bytes.transact_mut();
        txn.apply_update(Update::decode_v1(&bytes).unwrap())
            .unwrap();
    }
    assert_eq!(arr_bytes.to_json(&doc_bytes.transact()), any!(["a", "😀", "b"]));
}

#[test]
fn yrs04_surrogate_pair_split_keeps_utf8_content_len_exact_issue_801() {
    // Peer 1 inserts an emoji; Peer 2 deletes half of its UTF-16 surrogate pair (clock 1)
    let d1 = Doc::with_options(Options {
        client_id: ClientID::new(1),
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    });
    let t1 = d1.get_or_insert_text("t");
    {
        let mut txn = d1.transact_mut();
        t1.push(&mut txn, "a😀b"); // UTF-8: 1 + 4 + 1 = 6 bytes; UTF-16: 1 + 2 + 1 = 4 units
    }
    let u1 = d1.transact().encode_state_as_update_v1(&StateVector::default());

    // Delete UTF-16 offset 2 (middle of the emoji surrogate pair: clocks 1..3 -> delete clock 2 len 1)
    let mut del_enc = EncoderV1::new();
    del_enc.write_var(0u32); // 0 struct clients
    del_enc.write_var(1u32); // 1 delete client
    del_enc.write_var(1u64); // client 1
    del_enc.write_var(1u32); // 1 range
    del_enc.write_var(2u32); // clock 2 (second half of surrogate pair)
    del_enc.write_var(1u32); // len 1

    let d2 = Doc::with_options(Options {
        client_id: ClientID::new(2),
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    });
    let t2 = d2.get_or_insert_text("t");
    {
        let mut txn = d2.transact_mut();
        txn.apply_update(Update::decode_v1(&u1).unwrap()).unwrap();
        txn.apply_update(Update::decode_v1(&del_enc.to_vec()).unwrap())
            .unwrap();
        // Now delete ALL remaining text: must NOT underflow parent.content_len!
        let remaining_len = t2.len(&txn);
        assert_eq!(remaining_len as usize, t2.get_string(&txn).len());
        t2.remove_range(&mut txn, 0, remaining_len);
        assert_eq!(t2.len(&txn), 0);
        assert_eq!(t2.get_string(&txn), "");
    }
}

#[test]
fn yrs04_item_slice_encode_clears_has_right_origin_when_right_trimmed() {
    // Create an item with a right_origin by inserting between two existing items, then encode snapshot
    // trimming that item on the right!
    let doc = Doc::with_options(Options {
        client_id: ClientID::new(1),
        skip_gc: true,
        ..Options::default()
    });
    let text = doc.get_or_insert_text("t");
    {
        let mut txn = doc.transact_mut();
        text.insert(&mut txn, 0, "ab");
    }
    {
        let mut txn = doc.transact_mut();
        text.insert(&mut txn, 1, "XYZ"); // item clock 2..5 has right_origin = (1, 1)
    }
    // Create a snapshot cutting right in the middle of "XYZ" (clock 4 instead of 5)
    let mut sv = StateVector::default();
    sv.set_max(ClientID::new(1), 4);
    let snap = Snapshot::new(sv, Default::default());
    let mut snap_enc = EncoderV1::new();
    doc.transact()
        .encode_state_from_snapshot(&snap, &mut snap_enc)
        .unwrap();
    let encoded = snap_enc.to_vec();

    // Decoding and applying the snapshot update must NOT corrupt the wire stream!
    let restored = Doc::with_client_id(2);
    let rtext = restored.get_or_insert_text("t");
    {
        let mut txn = restored.transact_mut();
        txn.apply_update(Update::decode_v1(&encoded).unwrap())
            .unwrap();
    }
    assert_eq!(rtext.get_string(&restored.transact()), "aXYb");
}

#[test]
fn yrs04_encoder_v2_large_clock_diff_over_2_30_and_2_31() {
    // Wire update with clock > 2^31 round-trips cleanly through V2 encoder/decoder AND integrates
    let mut enc = EncoderV1::new();
    enc.write_var(1u32);
    enc.write_var(1u32);
    enc.write_var(1u64);
    enc.write_var(0x9000_0000u32); // > 2^31
    enc.write_u8(BLOCK_ITEM_STRING_REF_NUMBER);
    enc.write_parent_info(true);
    enc.write_string("t");
    enc.write_string("hi");
    enc.write_var(0u32);

    let u1 = Update::decode_v1(&enc.to_vec()).unwrap();
    let v2 = u1.encode_v2();
    let u2 = Update::decode_v2(&v2).unwrap();
    assert_eq!(u1, u2);

    let doc = Doc::with_client_id(2);
    let text = doc.get_or_insert_text("t");
    {
        let mut txn = doc.transact_mut();
        txn.apply_update(u2).unwrap();
    }
    assert_eq!(text.get_string(&doc.transact()), "hi");
}

#[test]
fn yrs04_deterministic_write_json_and_state_vector_encode() {
    // 1. StateVector::encode omits zero clocks and sorts deterministically regardless of insertion order
    let mut sv1 = StateVector::default();
    sv1.set_max(ClientID::new(10), 3);
    sv1.set_max(ClientID::new(50), 1);
    sv1.set_max(ClientID::new(30), 0); // zero clock must be omitted

    let mut sv2 = StateVector::default();
    sv2.set_max(ClientID::new(50), 1);
    sv2.set_max(ClientID::new(10), 3);

    assert_eq!(sv1.encode_v1(), sv2.encode_v1());
    let decoded = StateVector::decode_v1(&sv1.encode_v1()).unwrap();
    assert!(!decoded.contains_client(&ClientID::new(30)));

    // 2. Serialize for Any (used by EncoderV1::write_json for Format/Embed attributes) is deterministic
    let mut m1 = HashMap::new();
    m1.insert("z".to_string(), Any::from(1i64));
    m1.insert("a".to_string(), Any::from(2i64));
    m1.insert("m".to_string(), Any::from(3i64));
    let a1 = Any::Map(Arc::new(m1));

    let mut m2 = HashMap::new();
    m2.insert("m".to_string(), Any::from(3i64));
    m2.insert("z".to_string(), Any::from(1i64));
    m2.insert("a".to_string(), Any::from(2i64));
    let a2 = Any::Map(Arc::new(m2));

    let s1 = serde_json::to_string(&a1).unwrap();
    let s2 = serde_json::to_string(&a2).unwrap();
    assert_eq!(s1, r#"{"a":2,"m":3,"z":1}"#);
    assert_eq!(s1, s2);
}

#[test]
fn yrs04_state_vector_contains_strict_less_than() {
    let empty = StateVector::default();
    assert!(!empty.contains(&ID::new(ClientID::new(1), 0)));

    let mut sv = StateVector::default();
    sv.set_max(ClientID::new(1), 3);
    assert!(sv.contains(&ID::new(ClientID::new(1), 0)));
    assert!(sv.contains(&ID::new(ClientID::new(1), 2)));
    assert!(!sv.contains(&ID::new(ClientID::new(1), 3)));
}

#[test]
fn yrs04_merge_updates_item_vs_gc_total_order_and_delete_set_preserved() {
    // Create update with Item at (1, 0) and another update with GC at (1, 0) -> #797 total order
    let d1 = Doc::with_client_id(1);
    let t1 = d1.get_or_insert_text("t");
    t1.push(&mut d1.transact_mut(), "a");
    let u_item = d1.transact().encode_state_as_update_v1(&StateVector::default());

    t1.remove_range(&mut d1.transact_mut(), 0, 1);
    let u_gc = d1.transact().encode_state_as_update_v1(&StateVector::default());

    // Merging Item + GC in both orders must not panic with non-total-order sort violation
    let merged_a = merge_updates_v1([u_item.as_slice(), u_gc.as_slice()]).unwrap();
    let merged_b = merge_updates_v1([u_gc.as_slice(), u_item.as_slice()]).unwrap();
    let mut dec_a = Update::decode_v1(&merged_a).unwrap();
    let dec_b = Update::decode_v1(&merged_b).unwrap();
    assert!(!dec_a.delete_set().is_empty());
    assert!(!dec_b.delete_set().is_empty());

    // Update::merge must preserve other.delete_set
    let mut u_a = Update::decode_v1(&u_item).unwrap();
    let u_b = Update::decode_v1(&u_gc).unwrap();
    assert!(u_a.delete_set().is_empty());
    u_a.merge(u_b);
    assert!(!u_a.delete_set().is_empty());

    // Suppress unused mut warning
    let _ = &mut dec_a;
}

#[test]
fn yrs04_in_doc_subdoc_and_nested_subdoc_guards() {
    let root = Doc::with_client_id(1);
    let sub1 = Doc::with_client_id(2);
    let sub2 = Doc::with_client_id(3);

    // Insert sub1 via In::Doc into root map (previously dropped subdoc!)
    let map = root.get_or_insert_map("m");
    {
        let mut txn = root.transact_mut();
        map.insert(&mut txn, "child", In::Doc(sub1.clone()));
    }
    assert!(matches!(map.get(&root.transact(), "child"), Some(Out::YDoc(_))));
    assert!(sub1.parent_doc().is_some());

    // 2-level nested subdoc (sub2 inside sub1) must succeed (previously panicked checking txn.parent_doc()!)
    let sub1_map = sub1.get_or_insert_map("m");
    {
        let mut txn = sub1.transact_mut();
        sub1_map.insert(&mut txn, "grandchild", sub2.clone());
    }
    assert!(sub2.parent_doc().is_some());

    // Self-insertion must panic cleanly without deadlocking
    let self_doc = Doc::with_client_id(4);
    let self_map = self_doc.get_or_insert_map("m");
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut txn = self_doc.transact_mut();
        self_map.insert(&mut txn, "self", self_doc.clone());
    }));
    assert!(res.is_err());
}

#[test]
fn yrs04_any_try_from_bounds_and_deserialize_seq_type_mismatch() {
    assert!(u16::try_from(Any::from(-1i64)).is_err());
    assert!(u16::try_from(Any::from(100_000i64)).is_err());
    assert!(i16::try_from(Any::from(100_000i64)).is_err());
    assert!(u32::try_from(Any::from(-5i64)).is_err());
    assert_eq!(u16::try_from(Any::from(42i64)).unwrap(), 42u16);

    // Deserializing non-Array Any as Vec<i32> must return Err(TypeMismatch)
    let err: Result<Vec<i32>, _> = from_any(&Any::from(123i64));
    assert!(err.is_err());
}

#[test]
fn yrs04_sticky_index_root_after_and_undo_merged_redone_issue_674_799() {
    let doc = Doc::with_client_id(1);
    let text = doc.get_or_insert_text("t");
    let mut um = UndoManager::new();
    um.expand_scope(&doc, &text);

    {
        let mut txn = doc.transact_mut();
        text.push(&mut txn, "a");
    }
    um.reset();
    {
        let mut txn = doc.transact_mut();
        text.remove_range(&mut txn, 0, 1); // delete "a"
    }
    um.reset();
    // Undo deleting "a" -> redoes "a"
    assert!(um.undo_blocking());
    assert_eq!(text.get_string(&doc.transact()), "a");
    // Append "bc" immediately after redone "a" (can squash with redone "a" into "abc"!)
    {
        let mut txn = doc.transact_mut();
        text.push(&mut txn, "bc");
    }
    um.reset();
    // Undo appending "bc", then redo deleting "a" (#674: must not over-delete adjacent text)
    assert!(um.undo_blocking());
    assert_eq!(text.get_string(&doc.transact()), "a");
    assert!(um.redo_blocking());
    assert_eq!(text.get_string(&doc.transact()), "abc");

    // StickyIndex at root Assoc::After resolves cleanly
    let end_idx = text.sticky_index(&doc.transact_mut(), 3, Assoc::After);
    assert!(end_idx.is_some());
}

#[cfg(feature = "weak")]
#[test]
fn yrs04_weak_quote_inverted_range_and_unlink_all_and_diff_emoji() {
    use yrs::Quotable;

    let doc = Doc::with_client_id(1);
    let text = doc.get_or_insert_text("t");
    {
        let mut txn = doc.transact_mut();
        text.push(&mut txn, "a😀bc");
    }
    let txn = doc.transact();
    // Inverted range must return Err(OutOfBounds), never underflow panic
    assert!(text.quote(&txn, std::ops::Range { start: 3, end: 1 }).is_err());
    // Valid quote over emoji + DiffAssembler::process with start/end inside emoji text
    let quote_prelim = text.quote(&txn, 1..5).unwrap(); // bytes 1..5 == "😀"
    drop(txn);
    let root_map = doc.get_or_insert_map("links");
    let link = {
        let mut txn = doc.transact_mut();
        root_map.insert(&mut txn, "q", quote_prelim)
    };
    let txn = doc.transact();
    let s = link.get_string(&txn);
    assert!(!s.is_empty());
    drop(txn);

    // Deleting the link unlinks cleanly without touching unquoted tail items
    {
        let mut txn = doc.transact_mut();
        root_map.remove(&mut txn, "q");
    }
    // Diff with sticky bounds on emoji string must not panic
    let doc2 = Doc::with_client_id(2);
    let t2 = doc2.get_or_insert_text("t");
    {
        let mut txn = doc2.transact_mut();
        t2.push(&mut txn, "héllo😀world");
    }
    let txn = doc2.transact();
    let diff = t2.diff(&txn, YChange::identity);
    assert_eq!(diff.len(), 1);
}
