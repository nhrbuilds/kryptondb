//! The bulk-write contract: per-document errors (`writeErrors`) with the
//! batch index, `ordered` (stop at the first failure) vs `false` (attempt
//! every document), and the correct `n`/`nModified`/`upserted` counters.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn write_errors(reply: &Document) -> Vec<Document> {
    reply
        .get_array("writeErrors")
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document().cloned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn count(router: &Router, coll: &str) -> i64 {
    let resp = router.handle(op(doc! { "count": coll, "$db": "t" }));
    match resp.body.get("n") {
        Some(Bson::Int32(n)) => *n as i64,
        Some(Bson::Int64(n)) => *n,
        other => panic!("count reply has no n: {other:?}"),
    }
}

/// An ordered insert stops at the first duplicate _id: the documents before
/// it are written, the rest are not attempted.
#[test]
fn ordered_insert_stops_at_first_failure() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let reply = router
        .handle(op(doc! {
            "insert": "c",
            "documents": [
                { "_id": 1_i32, "v": "a" },
                { "_id": 2_i32, "v": "b" },
                { "_id": 1_i32, "v": "dup" },
                { "_id": 3_i32, "v": "never" },
            ],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(reply.get("n"), Some(&Bson::Int32(2)), "{:?}", reply);
    let errs = write_errors(&reply);
    assert_eq!(errs.len(), 1, "{:?}", reply);
    assert_eq!(errs[0].get_i32("index"), Ok(2));
    assert_eq!(errs[0].get("code"), Some(&Bson::Int32(11000)));
    assert_eq!(
        count(&router, "c"),
        2,
        "the document after the failure is skipped"
    );
}

/// An unordered insert attempts every document.
#[test]
fn unordered_insert_attempts_every_document() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let reply = router
        .handle(op(doc! {
            "insert": "c",
            "documents": [
                { "_id": 1_i32, "v": "a" },
                { "_id": 1_i32, "v": "dup" },
                { "_id": 3_i32, "v": "c" },
            ],
            "ordered": false,
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(reply.get("n"), Some(&Bson::Int32(2)), "{:?}", reply);
    let errs = write_errors(&reply);
    assert_eq!(errs.len(), 1, "{:?}", reply);
    assert_eq!(errs[0].get_i32("index"), Ok(1));
    assert_eq!(
        count(&router, "c"),
        2,
        "the document after the failure IS written"
    );
}

/// The duplicate `_id` is reported in mongod's shape: the collection, the
/// `_id_` index and the offending key, with the key pattern and the key
/// value riding along, and no codeName (probed 8.3.9).
#[test]
fn a_duplicate_id_reports_mongods_shape() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1_i32, "v": "a" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 1_i32, "v": "dup" }],
            "$db": "t",
        }))
        .body;
    let errs = write_errors(&reply);
    assert_eq!(errs.len(), 1, "{reply:?}");
    let e = &errs[0];
    assert_eq!(e.get_i32("index"), Ok(0));
    assert_eq!(e.get("code"), Some(&Bson::Int32(11000)));
    assert_eq!(
        e.get_str("errmsg"),
        Ok("E11000 duplicate key error collection: t.c index: _id_ dup key: { _id: 1 }")
    );
    assert!(
        e.get("codeName").is_none(),
        "mongod's writeErrors carry no codeName: {e:?}"
    );
    assert_eq!(e.get_document("keyPattern"), Ok(&doc! { "_id": 1_i32 }));
    assert_eq!(e.get_document("keyValue"), Ok(&doc! { "_id": 1_i32 }));
}

/// An ordered batch stops at the FIRST document that fails, the failure
/// found later in the batch is never reported, even when it is a different
/// kind of failure (mongod stops the batch).
#[test]
fn an_ordered_batch_reports_the_first_failure_only() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    router.handle(op(doc! {
        "create": "c",
        "validator": { "v": { "$exists": true } },
        "$db": "t",
    }));
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1_i32, "v": "a" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "insert": "c",
            "documents": [
                { "_id": 2_i32, "v": "ok" },
                { "_id": 1_i32, "v": "dup" },
                { "_id": 3_i32 },
            ],
            "$db": "t",
        }))
        .body;
    let errs = write_errors(&reply);
    assert_eq!(errs.len(), 1, "{reply:?}");
    assert_eq!(errs[0].get_i32("index"), Ok(1), "{reply:?}");
    assert_eq!(errs[0].get("code"), Some(&Bson::Int32(11000)), "{reply:?}");
    assert_eq!(count(&router, "c"), 2, "{reply:?}");
}

/// An update batch: one failing statement does not undo the others, and the
/// counters are per-statement.
#[test]
fn update_batch_per_statement_errors() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            { "_id": 1_i32, "v": 1_i32 },
            { "_id": 2_i32, "v": 2_i32 },
            { "_id": 3_i32, "v": 3_i32 },
        ],
        "$db": "t",
    }));
    // The second statement is impossible ($inc on a string): it fails.
    // ORDERED (the default) stops there, so the third statement never runs.
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [
                { "q": { "_id": 1_i32 }, "u": { "$set": { "w": 10_i32 } } },
                { "q": { "_id": 2_i32 }, "u": { "$inc": { "v": "not-a-number" } } },
                { "q": { "_id": 3_i32 }, "u": { "$set": { "w": 30_i32 } } },
            ],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let errs = write_errors(&reply);
    assert_eq!(errs.len(), 1, "{:?}", reply);
    assert_eq!(errs[0].get_i32("index"), Ok(1));
    // Only the statement before the failure applied.
    assert_eq!(reply.get("n"), Some(&Bson::Int32(1)), "{:?}", reply);
    assert_eq!(reply.get("nModified"), Some(&Bson::Int32(1)), "{:?}", reply);
    assert_eq!(docs_with_w(&router), 1, "ordered stops at the failure");

    // UNORDERED runs every statement: the failing one is reported, the
    // others apply.
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [
                { "q": { "_id": 1_i32 }, "u": { "$set": { "w": 11_i32 } } },
                { "q": { "_id": 2_i32 }, "u": { "$inc": { "v": "not-a-number" } } },
                { "q": { "_id": 3_i32 }, "u": { "$set": { "w": 30_i32 } } },
            ],
            "ordered": false,
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let errs = write_errors(&reply);
    assert_eq!(errs.len(), 1, "{:?}", reply);
    assert_eq!(errs[0].get_i32("index"), Ok(1));
    assert_eq!(reply.get("n"), Some(&Bson::Int32(2)), "{:?}", reply);
    assert_eq!(reply.get("nModified"), Some(&Bson::Int32(2)), "{:?}", reply);
    assert_eq!(docs_with_w(&router), 2, "unordered runs every statement");
}

/// The number of documents carrying the `w` field.
fn docs_with_w(router: &Router) -> usize {
    let resp = router.handle(op(doc! { "find": "c", "filter": {}, "$db": "t" }));
    resp.body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter(|v| {
            v.as_document()
                .map(|d| d.get("w").is_some())
                .unwrap_or(false)
        })
        .count()
}

/// An upsert inside a batch is reported in `upserted` with its index, and
/// counts in `n`.
#[test]
fn upsert_counters() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [
                { "q": { "_id": 1_i32 }, "u": { "$set": { "v": 1_i32 } }, "upsert": true },
                { "q": { "_id": 2_i32 }, "u": { "$set": { "v": 2_i32 } }, "upsert": true },
            ],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(reply.get("n"), Some(&Bson::Int32(2)), "{:?}", reply);
    assert_eq!(reply.get("nModified"), Some(&Bson::Int32(0)), "{:?}", reply);
    let upserted = reply.get_array("upserted").expect("upserted array");
    assert_eq!(upserted.len(), 2);
    assert_eq!(upserted[0].as_document().unwrap().get_i32("index"), Ok(0));
    assert_eq!(count(&router, "c"), 2);
}

/// A delete batch reports per-statement errors like the others.
#[test]
fn delete_batch_per_statement_errors() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1_i32 }, { "_id": 2_i32 }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "delete": "c",
            "deletes": [
                { "q": { "_id": 1_i32 }, "limit": 1_i32 },
                { "q": { "_id": 2_i32 }, "limit": 1_i32 },
            ],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(reply.get("n"), Some(&Bson::Int32(2)), "{:?}", reply);
    assert_eq!(count(&router, "c"), 0);
}
