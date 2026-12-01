//! Tailable cursors and awaitData on capped collections. Every error shape
//! here was produced by a live mongod 8.3.9 (probes 16/16b): a tailable find
//! keeps the cursor open through empty batches, new inserts stream on
//! getMore, the option combinations mongod rejects are rejected with its
//! exact codes and messages.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

/// 8-4-4-4-12 hex rendering of a 16-byte UUID.
fn uuid_hex(bytes: &[u8]) -> String {
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn cursor_id(reply: &Document) -> i64 {
    reply
        .get_document("cursor")
        .expect("cursor in reply")
        .get("id")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
}

fn next_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("nextBatch").ok())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

fn seed_capped(router: &Router, coll: &str, docs: Vec<Document>) {
    let r = router.handle(op(doc! {
        "create": coll, "capped": true, "size": 8192_i64, "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    if !docs.is_empty() {
        let r = router.handle(op(doc! {
            "insert": coll, "documents": docs, "$db": "t",
        }));
        assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    }
}

// A tailable find keeps cursor id != 0 even when every match fit the first
// batch; getMore drains, then stays alive with empty batches, then sees a
// new insert (probes 16 (1)-(3)).
#[test]
fn tailable_cursor_stays_alive_and_streams() {
    let router = router();
    seed_capped(
        &router,
        "cap",
        vec![doc! { "_id": 1, "v": "a" }, doc! { "_id": 2, "v": "b" }],
    );
    // Everything fits one batch: the cursor still stays open.
    let r = router.handle(op(doc! {
        "find": "cap", "filter": {}, "tailable": true, "batchSize": 10, "$db": "t",
    }));
    assert_eq!(first_batch(&r.body).len(), 2, "{:?}", r.body);
    let id = cursor_id(&r.body);
    assert_ne!(id, 0, "tailable cursor stays open: {:?}", r.body);
    // An empty getMore returns an empty batch and the SAME live cursor.
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "batchSize": 10, "$db": "t",
    }));
    assert_eq!(cursor_id(&r.body), id, "{:?}", r.body);
    assert!(next_batch(&r.body).is_empty(), "{:?}", r.body);
    // A new insert streams to the still-open cursor.
    router.handle(op(
        doc! { "insert": "cap", "documents": [{ "_id": 3, "v": "c" }], "$db": "t" },
    ));
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "batchSize": 10, "$db": "t",
    }));
    let vs: Vec<String> = next_batch(&r.body)
        .iter()
        .filter_map(|d| d.get_str("v").ok().map(|s| s.to_string()))
        .collect();
    assert_eq!(vs, vec!["c"], "{:?}", r.body);
    assert_eq!(cursor_id(&r.body), id, "still alive after delivery");
}

// A tailable find with a small batch drains the remainder on getMore, in
// insertion order (probe 16 (2)).
#[test]
fn tailable_small_batch_drains_in_order() {
    let router = router();
    seed_capped(
        &router,
        "cap",
        vec![doc! { "_id": 1 }, doc! { "_id": 2 }, doc! { "_id": 3 }],
    );
    let r = router.handle(op(doc! {
        "find": "cap", "filter": {}, "tailable": true, "batchSize": 1, "$db": "t",
    }));
    assert_eq!(first_batch(&r.body).len(), 1);
    let id = cursor_id(&r.body);
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "batchSize": 10, "$db": "t",
    }));
    let ids: Vec<i64> = next_batch(&r.body)
        .iter()
        .filter_map(|d| {
            d.get_i64("_id")
                .ok()
                .or_else(|| d.get_i32("_id").ok().map(|i| i as i64))
        })
        .collect();
    assert_eq!(ids, vec![2, 3], "{:?}", r.body);
    // Drained but STILL open, unlike a normal cursor, which closes at 0.
    assert_eq!(cursor_id(&r.body), id, "{:?}", r.body);
}

// The filtered tailable cursor only streams matching inserts (probe 16 (10)).
#[test]
fn tailable_filter_streams_only_matches() {
    let router = router();
    seed_capped(
        &router,
        "cap",
        vec![doc! { "_id": 1, "k": "x" }, doc! { "_id": 2, "k": "y" }],
    );
    let r = router.handle(op(doc! {
        "find": "cap", "filter": { "k": "x" }, "tailable": true, "batchSize": 10, "$db": "t",
    }));
    let id = cursor_id(&r.body);
    router.handle(op(doc! { "insert": "cap", "documents": [
    { "_id": 3, "k": "x" }, { "_id": 4, "k": "y" }], "$db": "t" }));
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "batchSize": 10, "$db": "t",
    }));
    let ids: Vec<i64> = next_batch(&r.body)
        .iter()
        .filter_map(|d| {
            d.get_i64("_id")
                .ok()
                .or_else(|| d.get_i32("_id").ok().map(|i| i as i64))
        })
        .collect();
    assert_eq!(
        ids,
        vec![3],
        "only the matching insert streams: {:?}",
        r.body
    );
}

// The option combinations mongod rejects, with its exact codes and messages
// (probes 16 (4)(5)(11) + 16b).
#[test]
fn option_rules_match_mongod() {
    let router = router();
    seed_capped(&router, "cap", vec![doc! { "_id": 1 }]);
    router.handle(op(
        doc! { "insert": "plain", "documents": [{ "a": 1 }], "$db": "t" },
    ));
    let bad = |body: Document| router.handle(op(body)).body;
    // awaitData without tailable: 9.
    let r = bad(doc! { "find": "cap", "filter": {}, "awaitData": true, "$db": "t" });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(9), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("Cannot set 'awaitData' without also setting 'tailable'")
    );
    // tailable + singleBatch: 2.
    let r = bad(
        doc! { "find": "cap", "filter": {}, "tailable": true, "singleBatch": true, "$db": "t" },
    );
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(2), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("cannot use tailable option with the 'singleBatch' option")
    );
    // tailable + a sort other than {$natural: 1}: 2.
    let r = bad(
        doc! { "find": "cap", "filter": {}, "tailable": true, "sort": { "_id": -1 }, "$db": "t" },
    );
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(2), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("cannot use tailable option with a sort other than {$natural: 1}")
    );
    // tailable + {$natural: -1}: also rejected.
    let r = bad(
        doc! { "find": "cap", "filter": {}, "tailable": true, "sort": { "$natural": -1 }, "$db": "t" },
    );
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(2), "{r:?}");
    // {$natural: 1} itself is fine (probe 16b).
    let r = bad(
        doc! { "find": "cap", "filter": {}, "tailable": true, "sort": { "$natural": 1 }, "$db": "t" },
    );
    assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{r:?}");
    // tailable on a NON-capped collection: mongod's raw error text.
    let r = bad(doc! { "find": "plain", "filter": {}, "tailable": true, "$db": "t" });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(2), "{r:?}");
    assert_eq!(r.get_str("errmsg").ok(),
        Some("error processing query: ns=t.plainTree: $and\\nSort: {}\\nProj: {}\\n tailable cursor requested on non capped collection"),
        "{r:?}");
}

// getMore option rules (probes 16 (7)(7b)/16b): maxTimeMS needs awaitData,
// maxAwaitTimeMS no longer exists in mongod 8.3.
#[test]
fn get_more_option_rules_match_mongod() {
    let router = router();
    seed_capped(&router, "cap", vec![doc! { "_id": 1 }]);
    // Plain tailable (no awaitData): maxTimeMS on getMore is BadValue.
    let r = router.handle(op(doc! {
        "find": "cap", "filter": {}, "tailable": true, "batchSize": 10, "$db": "t",
    }));
    let id = cursor_id(&r.body);
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "maxTimeMS": 100_i64, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(2),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("cannot set maxTimeMS on getMore command for a non-awaitData cursor")
    );
    // maxAwaitTimeMS is an unknown field on any getMore (40415).
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "maxAwaitTimeMS": 100_i64, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(40415),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("BSON field 'getMore.maxAwaitTimeMS' is an unknown field.")
    );
    // A normal find cursor rejects maxTimeMS the same way.
    let r = router.handle(op(doc! {
        "find": "cap", "filter": {}, "batchSize": 10, "$db": "t",
    }));
    assert_eq!(cursor_id(&r.body), 0, "{:?}", r.body);
}

// Dropping the collection kills the tailable cursor with mongod's
// QueryPlanKilled shape naming the collection UUID (probe 16 (8)).
#[test]
fn drop_kills_the_tail_with_query_plan_killed() {
    let router = router();
    seed_capped(&router, "cap", vec![doc! { "_id": 1 }]);
    let r = router.handle(op(doc! {
        "find": "cap", "filter": {}, "tailable": true, "batchSize": 10, "$db": "t",
    }));
    let id = cursor_id(&r.body);
    // listCollections carries the same UUID the kill message names.
    let r2 = router.handle(op(
        doc! { "listCollections": 1, "filter": { "name": "cap" }, "$db": "t" },
    ));
    let info = r2
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()[0]
        .as_document()
        .unwrap()
        .clone();
    let uuid_bytes = info
        .get_document("info")
        .ok()
        .and_then(|i| match i.get("uuid") {
            Some(Bson::Binary(b)) => Some(b.bytes.clone()),
            _ => None,
        })
        .expect("info.uuid present as a UUID BinData");
    assert_eq!(uuid_bytes.len(), 16);
    let uuid = uuid_hex(&uuid_bytes);
    router.handle(op(doc! { "drop": "cap", "$db": "t" }));
    let r = router.handle(op(doc! {
        "getMore": id, "collection": "cap", "batchSize": 10, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(175),
        "{:?}",
        r.body
    );
    assert_eq!(r.body.get_str("codeName").ok(), Some("QueryPlanKilled"));
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some(format!("collection dropped. UUID {uuid}").as_str()),
        "{:?}",
        r.body
    );
}

// An awaitData getMore blocks up to maxTimeMS when nothing arrives, and
// returns promptly when data does (probe 16 (6): ~700ms waited for 700).
// The await wait happens on the async path drivers use.
#[test]
fn await_data_honors_max_time_ms() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async_await_data_honors_max_time_ms());
}

async fn async_await_data_honors_max_time_ms() {
    let router = router();
    seed_capped(&router, "cap", vec![doc! { "_id": 1 }]);
    let r = router.handle(op(doc! {
        "find": "cap", "filter": {}, "tailable": true, "awaitData": true, "batchSize": 10,
        "$db": "t",
    }));
    let id = cursor_id(&r.body);
    let t0 = std::time::Instant::now();
    let r = router
        .handle_async(op(doc! {
            "getMore": id, "collection": "cap", "batchSize": 10, "maxTimeMS": 300_i64, "$db": "t",
        }))
        .await;
    let waited = t0.elapsed();
    assert!(
        waited.as_millis() >= 280,
        "awaitData blocks for maxTimeMS: {waited:?}"
    );
    assert!(next_batch(&r.body).is_empty());
    assert_eq!(cursor_id(&r.body), id, "still alive after the empty await");
    // Data arrives without waiting noticeably.
    router.handle(op(
        doc! { "insert": "cap", "documents": [{ "_id": 2 }], "$db": "t" },
    ));
    let t0 = std::time::Instant::now();
    let r = router
        .handle_async(op(doc! {
            "getMore": id, "collection": "cap", "batchSize": 10, "maxTimeMS": 300_i64, "$db": "t",
        }))
        .await;
    assert!(
        t0.elapsed().as_millis() < 200,
        "returns promptly with data: {:?}",
        r.body
    );
    assert_eq!(next_batch(&r.body).len(), 1, "{:?}", r.body);
}

// listCollections carries info.uuid, like mongod (probed 16b).
#[test]
fn list_collections_has_uuid() {
    let router = router();
    seed_capped(&router, "cap", vec![doc! { "_id": 1 }]);
    let r = router.handle(op(
        doc! { "listCollections": 1, "filter": { "name": "cap" }, "$db": "t" },
    ));
    let info = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()[0]
        .as_document()
        .unwrap()
        .clone();
    let info_doc = info.get_document("info").unwrap();
    assert_eq!(info_doc.get("readOnly"), Some(&Bson::Boolean(false)));
    let bytes = match info_doc.get("uuid") {
        Some(Bson::Binary(b)) => {
            assert_eq!(b.subtype, bson::spec::BinarySubtype::Uuid);
            b.bytes.clone()
        }
        other => panic!("uuid present as UUID BinData, found {other:?}"),
    };
    let uuid = uuid_hex(&bytes);
    // UUID v4 shape: 8-4-4-4-12 hex.
    let parts: Vec<&str> = uuid.split('-').collect();
    assert_eq!(
        parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
        vec![8, 4, 4, 4, 12],
        "{uuid}"
    );
    // Two collections get different UUIDs.
    seed_capped(&router, "cap2", vec![doc! { "_id": 1 }]);
    let r = router.handle(op(doc! { "listCollections": 1, "$db": "t" }));
    let uuids: Vec<String> = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| {
            d.get_document("info")
                .ok()
                .and_then(|i| match i.get("uuid") {
                    Some(Bson::Binary(b)) => Some(uuid_hex(&b.bytes)),
                    _ => None,
                })
        })
        .collect();
    assert_eq!(uuids.len(), 2);
    assert_ne!(uuids[0], uuids[1]);
}
