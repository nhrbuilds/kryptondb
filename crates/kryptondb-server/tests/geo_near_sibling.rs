//! The unknown sibling beside `$near`: mongod 8.3.9's own code.
//!
//! An unknown key beside a `$near`/`$nearSphere` clause is refused with
//! mongod's location error 34413, not with the generic unknown-operator
//! refusal (code 2). In an aggregation `$match` the context refusal
//! (5626500) comes first.
//!
//! Every expected value here was produced by a real `mongod` 8.3.9 (the
//! reference server the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-06/geo-near-open.md`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1, "loc": [0.0, 0.0], "arr": [{ "loc": [0.0, 0.0] }] },
                doc! { "_id": 2, "loc": [1.0, 0.0], "arr": [{ "loc": [1.0, 0.0] }] },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "c", &doc! { "loc": "2d" })
        .unwrap();
    Router::new(engine)
}

fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    let msg = reply.get_str("errmsg").unwrap_or_default().to_string();
    (code, msg)
}

fn near_sibling() -> Document {
    doc! { "loc": { "$near": [0.0, 0.0], "zzUnknown": 1 } }
}

/// The refusal is mongod's 34413, in every path that reads the filter.
#[test]
fn an_unknown_sibling_beside_near_is_refused_with_34413() {
    let router = router();
    let expected = (
        34413,
        "invalid argument in geo near query: zzUnknown".to_string(),
    );
    let find = router
        .handle(op(
            doc! { "find": "c", "filter": near_sibling(), "$db": "t" },
        ))
        .body;
    assert_eq!(error_of(&find), expected, "{:?}", find);
    let count = router
        .handle(op(
            doc! { "count": "c", "query": near_sibling(), "$db": "t" },
        ))
        .body;
    assert_eq!(error_of(&count), expected, "{:?}", count);
    let distinct = router
        .handle(op(
            doc! { "distinct": "c", "key": "loc", "query": near_sibling(), "$db": "t" },
        ))
        .body;
    assert_eq!(error_of(&distinct), expected, "{:?}", distinct);
    let and = router
        .handle(op(
            doc! { "find": "c", "filter": { "$and": [near_sibling()] }, "$db": "t" },
        ))
        .body;
    assert_eq!(error_of(&and), expected, "{:?}", and);
    let elem = router
        .handle(op(doc! { "find": "c",
        "filter": { "arr": { "$elemMatch": near_sibling() } },
        "$db": "t" }))
        .body;
    assert_eq!(error_of(&elem), expected, "{:?}", elem);
    let sphere = router
        .handle(op(doc! { "find": "c",
        "filter": { "loc": { "$nearSphere": [0.0, 0.0], "zzUnknown": 1 } },
        "$db": "t" }))
        .body;
    assert_eq!(error_of(&sphere), expected, "{:?}", sphere);
}

/// In an aggregation the CONTEXT refusal comes first (5626500), like mongod.
#[test]
fn an_aggregation_match_refuses_the_context_first() {
    let router = router();
    let reply = router
        .handle(op(doc! { "aggregate": "c",
        "pipeline": [{ "$match": near_sibling() }],
        "cursor": {}, "$db": "t" }))
        .body;
    assert_eq!(error_of(&reply).0, 5626500, "{:?}", reply);
}

/// An unknown operator that is NOT beside a near clause keeps the generic
/// refusal.
#[test]
fn an_unknown_operator_elsewhere_keeps_the_generic_refusal() {
    let router = router();
    let reply = router
        .handle(op(
            doc! { "find": "c", "filter": { "loc": { "$zzUnknown": 1 } }, "$db": "t" },
        ))
        .body;
    assert_eq!(
        error_of(&reply),
        (2, "unknown operator: $zzUnknown".to_string())
    );
}
