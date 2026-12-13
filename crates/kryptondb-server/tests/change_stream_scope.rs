//! Change streams must be scoped to the namespace they were opened on.
//!
//! A watch on `db.a` must not observe writes to `db.b`, and dropping `db.b`
//! must not close a cursor watching `db.a`. Real mongod scopes every change
//! stream to its collection (or database, for a cluster-wide stream).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn open_watch(router: &Router, db: &str, coll: &str) -> i64 {
    let resp = router.handle(op(doc! {
        "aggregate": coll,
        "pipeline": [{ "$changeStream": {} }],
        "$db": db,
    }));
    let c = resp.body.get("cursor").unwrap().as_document().unwrap();
    c.get("id").unwrap().as_i64().unwrap()
}

fn next_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("nextBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

/// A collection-level watch must not see another collection's writes.
#[test]
fn collection_watch_ignores_other_collections() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "a", vec![doc! {"_id": 1}]).unwrap();
    e.insert_documents("t", "b", vec![doc! {"_id": 1}]).unwrap();
    let router = Router::new(e.clone());

    let cursor_id = open_watch(&router, "t", "a");

    // Write to the OTHER collection only.
    e.insert_documents("t", "b", vec![doc! {"_id": 2}]).unwrap();
    e.update_documents(
        "t",
        "b",
        &doc! {"_id": 1},
        &doc! {"$set": {"v": 1}},
        false,
        false,
    )
    .unwrap();
    e.delete_documents("t", "b", &doc! {"_id": 1}, None)
        .unwrap();

    let resp = router.handle(op(doc! {"getMore": cursor_id, "batchSize": 10, "$db": "t"}));
    let batch = next_batch(&resp.body);
    assert!(
        batch.is_empty(),
        "a watch on t.a must not deliver t.b events, got {:?}",
        batch
    );

    // Now write to the watched collection: it MUST be delivered.
    e.insert_documents("t", "a", vec![doc! {"_id": 2}]).unwrap();
    let resp = router.handle(op(doc! {"getMore": cursor_id, "batchSize": 10, "$db": "t"}));
    let batch = next_batch(&resp.body);
    assert_eq!(
        batch.len(),
        1,
        "the watched collection's own write must be delivered, got {:?}",
        batch
    );
    assert_eq!(
        batch[0]
            .get_document("ns")
            .unwrap()
            .get_str("coll")
            .unwrap(),
        "a"
    );
}

/// A watch must not be closed by a drop in a different collection.
#[test]
fn drop_in_other_collection_does_not_close_watch() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "a", vec![doc! {"_id": 1}]).unwrap();
    e.insert_documents("t", "b", vec![doc! {"_id": 1}]).unwrap();
    let router = Router::new(e.clone());

    let cursor_id = open_watch(&router, "t", "a");

    // Drop the other collection: this invalidates t.b only.
    let _ = e.drop_collection("t", "b");

    e.insert_documents("t", "a", vec![doc! {"_id": 2}]).unwrap();
    let resp = router.handle(op(doc! {"getMore": cursor_id, "batchSize": 10, "$db": "t"}));
    let batch = next_batch(&resp.body);
    assert_eq!(
        batch.len(),
        1,
        "the watch must survive an unrelated drop and still deliver its own write: {:?}",
        batch
    );
    assert_ne!(
        batch[0].get_str("operationType").unwrap(),
        "invalidate",
        "an unrelated drop must not invalidate this cursor"
    );
}

/// A watch must not see writes in another DATABASE.
#[test]
fn collection_watch_ignores_other_databases() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "a", vec![doc! {"_id": 1}]).unwrap();
    e.insert_documents("other", "a", vec![doc! {"_id": 1}])
        .unwrap();
    let router = Router::new(e.clone());

    let cursor_id = open_watch(&router, "t", "a");
    e.insert_documents("other", "a", vec![doc! {"_id": 2}])
        .unwrap();

    let resp = router.handle(op(doc! {"getMore": cursor_id, "batchSize": 10, "$db": "t"}));
    assert!(
        next_batch(&resp.body).is_empty(),
        "a watch on t.a must not deliver other.a events"
    );
}
