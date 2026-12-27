#![no_main]

use libfuzzer_sys::fuzz_target;
use yrs::{Any, Doc, JsonPath, JsonPathEval, Map, Transact, WriteTxn};

fuzz_target!(|data: &[u8]| {
    let Ok(expr) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(path) = JsonPath::parse(expr) else {
        return;
    };
    let sample = Any::from_json(r#"{"a":[1,2,3],"b":{"c":"hello"}}"#).unwrap();
    let _: Vec<_> = sample.json_path(&path).take(64).collect();

    let doc = Doc::with_client_id(1);
    {
        let mut txn = doc.transact_mut();
        let m = txn.get_or_insert_map("a");
        m.insert(&mut txn, "k", "v");
    }
    let txn = doc.transact();
    let _: Vec<_> = txn.json_path(&path).take(64).collect();
});
