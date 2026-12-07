//! A `$lookup` `let` expression that ERRORS fails the command, the way
//! mongod does.
//!
//! mongod does not swallow the error and bind `null`: it fails the command
//! with the executor's message and the error's own code (probed on mongod
//! 8.3.9 and 9.0.8, 2026-12-07: an `$add` with a string is code 14,
//! TypeMismatch).
//!
//! A `let` expression that is a field path resolving to nothing is still
//! bound to MISSING, not to `null` — that is mongod's rule too, and it is
//! pinned here so the two do not get confused.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "local", vec![doc! { "_id": 1, "k": "v" }])
        .unwrap();
    e.insert_documents(
        "t",
        "foreign",
        vec![doc! { "_id": 2, "k": "v" }, doc! { "_id": 3 }],
    )
    .unwrap();
    Router::new(e)
}

/// A `$lookup` whose `let` binds `expr`.
fn lookup_with_let(expr: Bson) -> Document {
    doc! {
        "aggregate": "local",
        "pipeline": [{ "$lookup": {
            "from": "foreign",
            "let": { "lk": expr },
            "pipeline": [{ "$match": { "$expr": { "$eq": ["$k", "$$lk"] } } }],
            "as": "out",
        } }],
        "$db": "t",
    }
}

#[test]
fn an_erroring_let_expression_fails_the_command() {
    let r = router();
    let resp = r.handle(op(lookup_with_let(
        doc! { "$add": [1, "notanumber"] }.into(),
    )));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "the error must not be swallowed: {:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(14)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("codeName"),
        Some(&Bson::String("TypeMismatch".into())),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("Executor error during aggregate command on namespace: t.local :: caused by :: $add only supports numeric or date types, not string"),
        "{:?}",
        resp.body
    );
}

#[test]
fn a_let_binding_a_missing_field_is_missing_not_null() {
    let r = router();
    let resp = r.handle(op(lookup_with_let("$nosuchfield".into())));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "a missing field is not an error: {:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1, "{:?}", resp.body);
    // The binding is MISSING, so the match finds the foreign document that
    // has no k at all -- and not the one whose k is "v" (probed on mongod
    // 8.3.9 and 9.0.8).
    let out = batch[0].get_array("out").expect("out");
    assert_eq!(out.len(), 1, "{:?}", batch[0]);
    assert_eq!(
        out[0].as_document().unwrap().get_i32("_id"),
        Ok(3),
        "{:?}",
        batch[0]
    );
}
