//! A `getMore` that names no `batchSize` fills its batch the way mongod does.
//!
//! mongod's first `find` batch is 101 documents; a `getMore` with no
//! `batchSize` keeps filling the reply up to its 16 MB limit (probed 8.3.9:
//! 99,898 documents in ONE reply). kryptondb paged at 101, so an unbounded
//! find paid 990 round trips for the same result.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(n: i32) -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let docs: Vec<Document> = (0..n)
        .map(|i| doc! { "_id": i, "i": i, "pad": "x".repeat(40) })
        .collect();
    let resp = router.handle(op(doc! {
        "insert": "c",
        "documents": docs,
        "$db": "gm",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "insert failed");
    router
}

/// The reply as a document: the composed bytes when the wire lane built it,
/// the parsed body otherwise.
fn reply_doc(resp: &OpMsg) -> Document {
    match resp.raw_body.clone() {
        Some(bytes) => bson::from_slice(&bytes).expect("decode"),
        None => resp.body.clone(),
    }
}

fn batch_of(resp: &OpMsg, field: &str) -> Vec<Document> {
    let decoded = reply_doc(resp);
    let cursor = decoded.get_document("cursor").expect("cursor").clone();
    match cursor.get(field) {
        Some(Bson::Array(items)) => items
            .iter()
            .map(|b| b.as_document().cloned().expect("a document"))
            .collect(),
        other => panic!("{field} is not an array: {other:?}"),
    }
}

fn cursor_id(resp: &OpMsg) -> i64 {
    reply_doc(resp)
        .get_document("cursor")
        .expect("cursor")
        .get_i64("id")
        .expect("cursor id")
}

fn find_all(router: &Router) -> OpMsg {
    router.handle(op(doc! {
        "find": "c",
        "filter": { "i": { "$gte": 0 } },
        "projection": { "i": 1, "_id": 0 },
        "$db": "gm",
    }))
}

#[test]
fn a_get_more_without_a_batch_size_fills_its_batch() {
    let router = router_with(5_000);
    let first = find_all(&router);
    assert_eq!(
        batch_of(&first, "firstBatch").len(),
        101,
        "the first find batch is 101 documents"
    );
    let id = cursor_id(&first);
    assert_ne!(id, 0, "the cursor is still open");

    // No batchSize: the whole remainder comes back in one reply, the way
    // mongod fills a getMore batch.
    let more = router.handle(op(doc! {
        "getMore": id,
        "collection": "c",
        "$db": "gm",
    }));
    assert_eq!(
        batch_of(&more, "nextBatch").len(),
        5_000 - 101,
        "a getMore with no batchSize must fill its batch, not page at 101"
    );
    assert_eq!(cursor_id(&more), 0, "the cursor is exhausted");

    // An explicit batchSize still drains exactly that many.
    let first = find_all(&router);
    let id = cursor_id(&first);
    let more = router.handle(op(doc! {
        "getMore": id,
        "collection": "c",
        "batchSize": 10_i32,
        "$db": "gm",
    }));
    assert_eq!(
        batch_of(&more, "nextBatch").len(),
        10,
        "an explicit batchSize drains exactly that many"
    );
}
