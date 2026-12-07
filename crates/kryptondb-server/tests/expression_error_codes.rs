//! The expression error codes mongod answers with.
//!
//! A failure in an expression is reported in one of two shapes, and mongod
//! chooses between them by WHEN it raised the error:
//!
//! A specification that is invalid is refused in the stage's shape --
//! *"Invalid $project :: caused by :: <the reason>"* -- with the code the
//! reason carries (31325 for an unknown expression, 17308 for an unsupported
//! `$meta` field). A failure while the expression RUNS is reported in the
//! executor's shape -- *"Executor error during aggregate command on
//! namespace: <ns> :: caused by :: <the reason>"* -- or bare, when the reason
//! is a metadata the query cannot have (40218).
//!
//! Measured on mongod 8.3.9 and 9.0.8 (2026-12-07).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(e)
}

/// The error of a `$project` that carries `expr`.
fn project_error(r: &Router, expr: Bson) -> Document {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": expr } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    resp.body
}

fn assert_error(body: &Document, code: i32, message: &str) {
    assert_eq!(body.get("code"), Some(&Bson::Int32(code)), "{body:?}");
    assert_eq!(body.get_str("errmsg"), Ok(message), "{body:?}");
}

#[test]
fn an_unknown_expression_is_refused_in_the_stage_shape() {
    let r = router();
    let body = project_error(&r, doc! { "$sampleRate": 0.5 }.into());
    assert_error(
        &body,
        31325,
        "Invalid $project :: caused by :: Unknown expression $sampleRate",
    );
}

#[test]
fn an_unsupported_meta_field_is_refused_in_the_stage_shape() {
    let r = router();
    let body = project_error(&r, doc! { "$meta": "bogusField" }.into());
    assert_error(
        &body,
        17308,
        "Invalid $project :: caused by :: Unsupported $meta field: bogusField",
    );
}

#[test]
fn a_missing_metadata_is_refused_bare() {
    let r = router();
    // The metadata a search would supply is not there.
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": { "$meta": "searchRootDocumentId" } } }],
        "$db": "t",
    }));
    assert_error(
        &resp.body,
        40218,
        "query requires $search root document id metadata, but it is not available",
    );
    // The text score is the same kind of metadata.
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": { "$meta": "textScore" } } }],
        "$db": "t",
    }));
    assert_error(
        &resp.body,
        40218,
        "query requires text score metadata, but it is not available",
    );
}

#[test]
fn a_bad_hash_algorithm_is_refused_in_the_executor_shape() {
    let r = router();
    let body = project_error(
        &r,
        doc! { "$hash": { "input": "x", "algorithm": "bogus" } }.into(),
    );
    assert_error(
        &body,
        10754002,
        "Executor error during aggregate command on namespace: t.c :: caused by :: Currently, the only supported algorithms for $hash are 'md5', 'sha256' and 'xxh64', found: bogus",
    );
}
