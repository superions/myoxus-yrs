use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
#[cfg(feature = "sync")]
use yrs::DeepObservable;
use yrs::types::xml::{XmlElementPrelim, XmlFragment, XmlTextPrelim};
use yrs::{
    Any, Array, Doc, GetString, Map, MapPrelim, Observable, Text, Transact,
    UndoManager, Xml, XmlOut,
};

#[test]
fn yrs02_any_to_json_appends_to_non_empty_utf8_buffer_safely() {
    let mut buf = String::from("€€€🎉:");
    Any::from(42).to_json(&mut buf);
    assert_eq!(buf, "€€€🎉:42");

    let mut buf2 = String::from("prefix=");
    Any::from("hello").to_json(&mut buf2);
    assert_eq!(buf2, "prefix=\"hello\"");
}

#[test]
fn yrs02_doc_as_raw_borrows_without_consuming() {
    let doc = Doc::with_client_id(1);
    let raw1 = doc.as_raw();
    let raw2 = doc.as_raw();
    assert_eq!(raw1, raw2);
    assert!(!raw1.is_null());
    // Doc is still live and usable after as_raw(&self)
    let text = doc.get_or_insert_text("t");
    text.insert(&mut doc.transact_mut(), 0, "ok");
    assert_eq!(text.get_string(&doc.transact()), "ok");
}

#[test]
fn yrs02_events_allow_simultaneous_shared_access_without_aliasing_ub() {
    let doc = Doc::with_client_id(1);
    let text = doc.get_or_insert_text("t");
    let array = doc.get_or_insert_array("a");
    let map = doc.get_or_insert_map("m");
    let xml = doc.get_or_insert_xml_fragment("x");

    let seen = Arc::new(AtomicUsize::new(0));

    let s = seen.clone();
    text.observe("t", move |txn, e| {
        let d1 = e.delta(txn);
        let d2 = e.delta(txn);
        assert_eq!(d1, d2);
        s.fetch_add(1, Ordering::SeqCst);
    });

    let s = seen.clone();
    array.observe("a", move |txn, e| {
        let d1 = e.delta(txn);
        let d2 = e.delta(txn);
        assert_eq!(d1, d2);
        let i1 = e.inserts(txn);
        let i2 = e.inserts(txn);
        assert_eq!(i1, i2);
        s.fetch_add(1, Ordering::SeqCst);
    });

    let s = seen.clone();
    map.observe("m", move |txn, e| {
        let k1 = e.keys(txn);
        let k2 = e.keys(txn);
        assert_eq!(k1, k2);
        s.fetch_add(1, Ordering::SeqCst);
    });

    let s = seen.clone();
    xml.observe("x", move |txn, e| {
        let d1 = e.delta(txn);
        let d2 = e.delta(txn);
        let k1 = e.keys(txn);
        let k2 = e.keys(txn);
        assert_eq!(d1, d2);
        assert_eq!(k1, k2);
        s.fetch_add(1, Ordering::SeqCst);
    });

    let xml_text = {
        let mut txn = doc.transact_mut();
        text.insert(&mut txn, 0, "hi");
        array.push_back(&mut txn, 1);
        map.insert(&mut txn, "k", "v");
        let elem = xml.push_back(&mut txn, XmlElementPrelim::empty("div"));
        elem.insert_attribute(&mut txn, "id", "1");
        xml.push_back(&mut txn, XmlTextPrelim::new("xt"))
    };

    let s = seen.clone();
    xml_text.observe("xt", move |txn, e| {
        let d1 = e.delta(txn);
        let d2 = e.delta(txn);
        let k1 = e.keys(txn);
        let k2 = e.keys(txn);
        assert_eq!(d1, d2);
        assert_eq!(k1, k2);
        s.fetch_add(1, Ordering::SeqCst);
    });

    {
        let mut txn = doc.transact_mut();
        xml_text.push(&mut txn, "!");
        xml_text.insert_attribute(&mut txn, "bold", "true");
    }

    assert_eq!(seen.load(Ordering::SeqCst), 5);
    assert!(matches!(xml.get(&doc.transact(), 0), Some(XmlOut::Element(_))));
}

#[test]
fn yrs02_undo_manager_drop_during_active_transaction_no_panic_no_uaf() {
    let doc = Doc::with_client_id(1);
    let text = doc.get_or_insert_text("body");
    let mut undo = UndoManager::new();
    undo.expand_scope(&doc, &text);
    text.push(&mut doc.transact_mut(), "first");

    {
        // Hold an active write transaction while dropping UndoManager!
        let mut txn = doc.transact_mut();
        text.push(&mut txn, " second");
        drop(undo);
        // txn commits on drop here: registered Weak observer must not UAF or panic!
    }

    // Subsequent transactions and doc drop must also remain completely safe.
    text.push(&mut doc.transact_mut(), " third");
    assert_eq!(text.get_string(&doc.transact()), "first second third");
}

#[test]
fn yrs02_undo_manager_nested_scope_deleted_and_gcd_no_uaf() {
    let doc = Doc::with_client_id(1);
    let root = doc.get_or_insert_map("root");
    let nested = {
        let mut txn = doc.transact_mut();
        root.insert(&mut txn, "child", MapPrelim::default())
    };

    let mut undo = UndoManager::new();
    undo.expand_scope(&doc, &nested);
    nested.insert(&mut doc.transact_mut(), "k", "v1");

    // Delete the nested map via root (outside undo's scope) so its Box<Branch> is GC'd!
    {
        let mut txn = doc.transact_mut();
        root.remove(&mut txn, "child");
    }

    // Subsequent commits and clear/undo calls must not dereference the GC'd BranchPtr!
    root.insert(&mut doc.transact_mut(), "other", "v2");
    undo.clear_all();
    assert!(!undo.undo_blocking());
}

#[cfg(feature = "sync")]
#[test]
fn yrs02_concurrent_observe_and_commit_and_undo_stress() {
    use std::sync::Barrier;

    let doc = Doc::with_client_id(1);
    let text = doc.get_or_insert_text("shared");
    let root = doc.get_or_insert_map("root");
    let hits = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(3));

    let d1 = doc.clone();
    let t1 = text.clone();
    let b1 = barrier.clone();
    let h1 = hits.clone();
    let obs_thread = std::thread::spawn(move || {
        b1.wait();
        for i in 0..40usize {
            let h = h1.clone();
            t1.observe(i, move |_, _| {
                h.fetch_add(1, Ordering::Relaxed);
            });
            t1.observe_deep(1000 + i, move |_, _| {});
            t1.unobserve(i);
            t1.unobserve_deep(1000 + i);
        }
        let _ = d1.transact();
    });

    let d2 = doc.clone();
    let t2 = text.clone();
    let b2 = barrier.clone();
    let writer_thread = std::thread::spawn(move || {
        b2.wait();
        for _ in 0..40 {
            t2.push(&mut d2.transact_mut(), "a");
        }
    });

    let d3 = doc.clone();
    let r3 = root.clone();
    let b3 = barrier.clone();
    let undo_thread = std::thread::spawn(move || {
        let mut undo = UndoManager::new();
        undo.expand_scope(&d3, &r3);
        b3.wait();
        for i in 0..20 {
            r3.insert(&mut d3.transact_mut(), format!("k{i}"), i as i64);
            undo.reset();
            if i % 2 == 0 {
                let _ = undo.undo_blocking();
                let _ = undo.redo_blocking();
            }
        }
        undo.clear_all();
    });

    obs_thread.join().unwrap();
    writer_thread.join().unwrap();
    undo_thread.join().unwrap();

    assert_eq!(text.get_string(&doc.transact()).len(), 40);
}
