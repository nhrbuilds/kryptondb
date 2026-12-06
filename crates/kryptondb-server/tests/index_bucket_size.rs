//! The `bucketSize` index option, the way mongod 8.3.9 reads it.
//!
//! mongod accepts `bucketSize` on ANY index, with any numeric value, and
//! stores it as index metadata: it does not change the bucketing of a
//! time-series collection, and `listIndexes` echoes it back as a double.
//! A value that is not a number is a TypeMismatch (14).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document().cloned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn index_of(reply: &Document, name: &str) -> Document {
    first_batch(reply)
        .into_iter()
        .find(|d| d.get_str("name").unwrap_or_default() == name)
        .unwrap_or_default()
}

/// A bucket size is accepted on any index and echoed back as a double,
/// whatever the client sent (probed against mongod 8.3.9).
#[test]
fn a_bucket_size_is_accepted_and_echoed_as_a_double() {
    let router = router();
    router.handle(op(doc! { "create": "c", "$db": "t" }));
    let reply = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "a": 1 }, "name": "a_1", "bucketSize": 100 }],
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        reply.body
    );
    let reply = router
        .handle(op(doc! { "listIndexes": "c", "$db": "t" }))
        .body;
    let index = index_of(&reply, "a_1");
    assert_eq!(
        index.get("bucketSize"),
        Some(&Bson::Double(100.0)),
        "mongod echoes the bucket size as a double: {:?}",
        index
    );
    // A double and a decimal keep their value.
    router.handle(op(doc! { "create": "d", "$db": "t" }));
    router.handle(op(doc! {
        "createIndexes": "d",
        "indexes": [{ "key": { "a": 1 }, "name": "a_1", "bucketSize": 2.5 }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! { "listIndexes": "d", "$db": "t" }))
        .body;
    let index = index_of(&reply, "a_1");
    assert_eq!(
        index.get("bucketSize"),
        Some(&Bson::Double(2.5)),
        "{:?}",
        index
    );
}

/// A bucket size that is not a number is refused with mongod's code and
/// message (probed against mongod 8.3.9).
#[test]
fn a_bucket_size_that_is_not_a_number_is_refused() {
    let router = router();
    router.handle(op(doc! { "create": "c", "$db": "t" }));
    let reply = router
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "a": 1 }, "name": "a_1", "bucketSize": "100" }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(14),
        "{:?}",
        reply
    );
    assert_eq!(
        reply.get("codeName").and_then(|v| v.as_str()),
        Some("TypeMismatch")
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("Error in specification { key: { a: 1 }, name: \"a_1\", bucketSize: \"100\" } :: caused by :: The field 'bucketSize' must be a number, but got string"),
        "{:?}",
        reply
    );
}

/// The bucket size of a time-series collection's index is metadata: the
/// documents read back exactly as they went in (probed against mongod
/// 8.3.9, where the buckets are identical with and without it).
#[test]
fn a_bucket_size_on_a_time_series_index_changes_nothing() {
    let router = router();
    let reply = router.handle(op(doc! {
        "create": "ts",
        "timeseries": { "timeField": "t", "metaField": "m", "granularity": "seconds" },
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        reply.body
    );
    let reply = router.handle(op(doc! {
        "createIndexes": "ts",
        "indexes": [{ "key": { "m": 1 }, "name": "m_1", "bucketSize": 60 }],
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        reply.body
    );
    router.handle(op(doc! {
        "insert": "ts",
        "documents": [{ "t": bson::DateTime::from_millis(1767225600000), "m": 1, "v": 1 }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! { "find": "ts", "filter": { "m": 1 }, "$db": "t" }))
        .body;
    let batch = first_batch(&reply);
    assert_eq!(batch.len(), 1, "{:?}", reply);
    assert_eq!(batch[0].get("v").and_then(|v| v.as_i32()), Some(1));
    let reply = router
        .handle(op(doc! { "listIndexes": "ts", "$db": "t" }))
        .body;
    let index = index_of(&reply, "m_1");
    assert_eq!(
        index.get("bucketSize"),
        Some(&Bson::Double(60.0)),
        "{:?}",
        index
    );
}
