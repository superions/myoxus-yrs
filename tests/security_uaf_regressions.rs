use yrs::block::{ClientID, HAS_ORIGIN, HAS_PARENT_SUB, HAS_RIGHT_ORIGIN};
use yrs::encoding::read::{Error, MalformedKind};
use yrs::encoding::write::Write;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::{Encoder, EncoderV1};
use yrs::{Doc, GetString, Map, MapPrelim, ReadTxn, StateVector, Text, Transact, Update, ID};

const CONTENT_STRING_TAG: u8 = 4;
const CONTENT_TYPE_TAG: u8 = 7;
const TYPE_REF_MAP: u8 = 1;

#[test]
fn ysr01_reject_clock_wrap_u32_overflow() {
    // Reproducer for y-crdt#787 / #806 Sec. 1:
    // First block at clock = u32::MAX - 1 with length 2 wraps u32 clock to 0 if unchecked,
    // allowing a second block in the same client section to collide with live clock 0.
    let mut enc = EncoderV1::new();
    enc.write_var(1u32); // 1 client section
    enc.write_var(2u32); // 2 blocks
    enc.write_var(1u64); // client 1
    enc.write_var(u32::MAX - 1); // starting clock near u32::MAX

    // Block 1: string "ab" (len 2 -> next_clock = u32::MAX + 1 -> overflow!)
    enc.write_info(CONTENT_STRING_TAG);
    enc.write_parent_info(true);
    enc.write_string("t");
    enc.write_string("ab");

    // Block 2: string "x" would have wrapped to clock 0
    enc.write_info(CONTENT_STRING_TAG);
    enc.write_parent_info(true);
    enc.write_string("t");
    enc.write_string("x");

    // Empty delete set
    enc.write_var(0u32);

    let payload = enc.to_vec();
    let err = Update::decode_v1(&payload).expect_err("clock wrap must be rejected");
    assert!(
        matches!(err, Error::Malformed(MalformedKind::ClockOverflow)),
        "expected ClockOverflow, got {err:?}"
    );
}

#[test]
fn yrs01_reject_duplicate_non_empty_client_section() {
    // Reproducer for y-crdt#787 / #806 Sec. 1:
    // Two non-empty block sections for the same ClientID in one update used to append
    // onto the same VecDeque and overwrite live linked Items in BlockStore::push.
    let mut enc = EncoderV1::new();
    enc.write_var(2u32); // 2 client sections

    // Section 1: client 1, clock 0, 1 block ("hello")
    enc.write_var(1u32);
    enc.write_var(1u64);
    enc.write_var(0u32);
    enc.write_info(CONTENT_STRING_TAG);
    enc.write_parent_info(true);
    enc.write_string("t");
    enc.write_string("hello");

    // Section 2: client 1 AGAIN, clock 0, 1 block ("world")
    enc.write_var(1u32);
    enc.write_var(1u64);
    enc.write_var(0u32);
    enc.write_info(CONTENT_STRING_TAG);
    enc.write_parent_info(true);
    enc.write_string("t");
    enc.write_string("world");

    // Empty delete set
    enc.write_var(0u32);

    let payload = enc.to_vec();
    let err = Update::decode_v1(&payload).expect_err("duplicate client section must be rejected");
    assert!(
        matches!(err, Error::Malformed(MalformedKind::DuplicateClient)),
        "expected DuplicateClient, got {err:?}"
    );
}

#[test]
fn yrs01_cross_parent_and_cross_sub_neighbors_are_gcd_without_uaf() {
    // Reproducer for y-crdt#806 Sec. 7 & cross-parent/cross-sub orphan/squash UAF:
    // Item 0 in root "a", Item 1 in root "b", Item 2 claims left=Item 0 and right=Item 1.
    let doc = Doc::with_client_id(10);
    let ta = doc.get_or_insert_text("a");
    let tb = doc.get_or_insert_text("b");

    let mut enc = EncoderV1::new();
    enc.write_var(1u32); // 1 client
    enc.write_var(3u32); // 3 blocks
    enc.write_var(1u64); // client 1
    enc.write_var(0u32); // clock 0

    // (1, 0): "x" in root "a"
    enc.write_info(CONTENT_STRING_TAG);
    enc.write_parent_info(true);
    enc.write_string("a");
    enc.write_string("x");

    // (1, 1): "y" in root "b"
    enc.write_info(CONTENT_STRING_TAG);
    enc.write_parent_info(true);
    enc.write_string("b");
    enc.write_string("y");

    // (1, 2): "z" with origin=(1,0) in "a" AND right_origin=(1,1) in "b"
    enc.write_info(CONTENT_STRING_TAG | HAS_ORIGIN | HAS_RIGHT_ORIGIN);
    enc.write_left_id(&ID::new(ClientID::new(1), 0));
    enc.write_right_id(&ID::new(ClientID::new(1), 1));
    enc.write_string("z");

    enc.write_var(0u32); // empty delete set

    let update = Update::decode_v1(&enc.to_vec()).unwrap();
    {
        let mut txn = doc.transact_mut();
        txn.apply_update(update).unwrap();
    }

    assert_eq!(ta.get_string(&doc.transact()), "x");
    assert_eq!(tb.get_string(&doc.transact()), "y");

    // Also test cross-parent_sub inside a nested YMap followed by deleting & GC'ing the parent map.
    let doc2 = Doc::with_client_id(11);
    let root = doc2.get_or_insert_map("r");

    let mut enc2 = EncoderV1::new();
    enc2.write_var(1u32);
    enc2.write_var(4u32);
    enc2.write_var(2u64);
    enc2.write_var(0u32);

    // (2, 0): nested Map inside root "r" at key "m"
    enc2.write_info(CONTENT_TYPE_TAG | HAS_PARENT_SUB);
    enc2.write_parent_info(true);
    enc2.write_string("r");
    enc2.write_string("m");
    enc2.write_var(TYPE_REF_MAP);

    // (2, 1): "s" in (2, 0).start (parent_sub = None)
    enc2.write_info(CONTENT_STRING_TAG);
    enc2.write_parent_info(false);
    enc2.write_left_id(&ID::new(ClientID::new(2), 0));
    enc2.write_string("s");

    // (2, 2): "k" in (2, 0).map["k"] (parent_sub = Some("k"))
    enc2.write_info(CONTENT_STRING_TAG | HAS_PARENT_SUB);
    enc2.write_parent_info(false);
    enc2.write_left_id(&ID::new(ClientID::new(2), 0));
    enc2.write_string("k");
    enc2.write_string("v");

    // (2, 3): cross-sub item with origin=(2,1) (parent_sub=None) & right_origin=(2,2) (parent_sub=Some("k"))
    enc2.write_info(CONTENT_STRING_TAG | HAS_ORIGIN | HAS_RIGHT_ORIGIN);
    enc2.write_left_id(&ID::new(ClientID::new(2), 1));
    enc2.write_right_id(&ID::new(ClientID::new(2), 2));
    enc2.write_string("bad");

    // Delete (2, 0) in the same update -> triggers delete + GC on commit
    enc2.write_var(1u32); // 1 client in ds
    enc2.write_var(2u64); // client 2
    enc2.write_var(1u32); // 1 range
    enc2.write_var(0u32); // clock 0
    enc2.write_var(1u32); // len 1

    let update2 = Update::decode_v1(&enc2.to_vec()).unwrap();
    {
        let mut txn = doc2.transact_mut();
        txn.apply_update(update2).unwrap();
    }
    assert!(root.get(&doc2.transact(), "m").is_none());

    // Subsequent delete of (2, 2) must not touch freed Box<Branch>.
    let mut enc3 = EncoderV1::new();
    enc3.write_var(0u32);
    enc3.write_var(1u32);
    enc3.write_var(2u64);
    enc3.write_var(1u32);
    enc3.write_var(2u32);
    enc3.write_var(1u32);
    let update3 = Update::decode_v1(&enc3.to_vec()).unwrap();
    doc2.transact_mut().apply_update(update3).unwrap();
}

#[test]
fn yrs01_gc_origin_item_is_garbage_collected() {
    // Create a doc with a nested map containing a child, delete the nested map so the
    // child becomes Block::GC on commit. Then apply a remote item whose origin points
    // to the GC'd child and whose right_origin points to a live item in another root.
    let doc = Doc::with_client_id(1);
    let root = doc.get_or_insert_map("root");
    let live_text = doc.get_or_insert_text("live");

    {
        let mut txn = doc.transact_mut();
        let nested = root.insert(&mut txn, "m", MapPrelim::default()); // (1, 0)
        nested.insert(&mut txn, "k", "child"); // (1, 1)
        live_text.insert(&mut txn, 0, "ok"); // (1, 2..4)
    }
    {
        let mut txn = doc.transact_mut();
        root.remove(&mut txn, "m"); // deletes (1, 0) and (1, 1); commit GCs (1, 1) to Block::GC
    }

    // Remote client 2 tries to insert an item with origin=(1, 1) [GC!] and right_origin=(1, 2) [live!].
    let mut enc = EncoderV1::new();
    enc.write_var(1u32);
    enc.write_var(1u32);
    enc.write_var(2u64);
    enc.write_var(0u32);
    enc.write_info(CONTENT_STRING_TAG | HAS_ORIGIN | HAS_RIGHT_ORIGIN);
    enc.write_left_id(&ID::new(ClientID::new(1), 1));
    enc.write_right_id(&ID::new(ClientID::new(1), 2));
    enc.write_string("injected");
    enc.write_var(0u32);

    let update = Update::decode_v1(&enc.to_vec()).unwrap();
    {
        let mut txn = doc.transact_mut();
        txn.apply_update(update).unwrap();
    }

    // The malformed item must have been GC'd rather than spliced into `live_text`.
    assert_eq!(live_text.get_string(&doc.transact()), "ok");
}

#[test]
fn yrs01_deep_50k_nested_map_delete_and_gc_on_2mib_stack() {
    // Reproducer for y-crdt#821: 50,000-level nested YMap delete + GC sync on a 2 MiB stack.
    let handle = std::thread::Builder::new()
        .name("deep-nested-map-50k".into())
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            const DEPTH: usize = 50_000;
            let doc1 = Doc::with_client_id(1);
            let root1 = doc1.get_or_insert_map("root");
            {
                let mut txn = doc1.transact_mut();
                let mut curr = root1.insert(&mut txn, "top", MapPrelim::default());
                for _ in 0..DEPTH {
                    curr = curr.insert(&mut txn, "c", MapPrelim::default());
                }
                curr.insert(&mut txn, "leaf", "done");
            }

            let initial_update = doc1.transact().encode_state_as_update_v1(&StateVector::default());

            let doc2 = Doc::with_client_id(2);
            let root2 = doc2.get_or_insert_map("root");
            {
                let mut txn = doc2.transact_mut();
                txn.apply_update(Update::decode_v1(&initial_update).unwrap())
                    .unwrap();
            }

            // Delete the 50,000-deep chain on doc1 (iterative delete + iterative GC)
            let sv_before_delete = doc1.transact().state_vector();
            {
                let mut txn = doc1.transact_mut();
                root1.remove(&mut txn, "top");
            }
            assert!(root1.get(&doc1.transact(), "top").is_none());

            // Sync deletion to doc2 (iterative apply_delete -> delete + iterative GC)
            let delete_update = doc1.transact().encode_state_as_update_v1(&sv_before_delete);
            {
                let mut txn = doc2.transact_mut();
                txn.apply_update(Update::decode_v1(&delete_update).unwrap())
                    .unwrap();
            }
            assert!(root2.get(&doc2.transact(), "top").is_none());
        })
        .expect("spawn 2 MiB worker thread");

    handle.join().expect("deep nested map thread must not overflow stack or panic");
}
