//! The shape of an expression failure, and WHEN mongod raises it.
//!
//! mongod words an expression failure by the moment it raised the failure
//! (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-07):
//!
//! * a CONSTANT expression is folded by mongod's optimizer before the
//!   pipeline runs, so its failure is the optimizer's: "Failed to optimize
//!   pipeline :: caused by :: <the reason>" -- and it fails the command
//!   even when the collection is empty;
//! * an expression that reads the document fails WHILE it runs, so its
//!   failure is the executor's: "Executor error during aggregate command
//!   on namespace: <ns> :: caused by :: <the reason>";
//! * a specification mongod refuses to parse is refused in the stage's own
//!   shape: "Invalid $project :: caused by :: <the reason>", and bare in
//!   the stages mongod does not validate ("$match"'s "$expr");
//! * a metadata the query cannot have is bare.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

/// A router over one collection with one document.
fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "x": 2 }])
        .unwrap();
    Router::new(e)
}

/// The error of a pipeline, or a panic.
fn failure(r: &Router, pipeline: Vec<Document>) -> Document {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": pipeline,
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

const OPTIMIZE: &str =
    "Failed to optimize pipeline :: caused by :: cannot apply $asin to 2, value must be in [-1,1]";
const EXECUTOR: &str = "Executor error during aggregate command on namespace: t.c :: caused by :: cannot apply $asin to 2, value must be in [-1,1]";

#[test]
fn a_constant_failure_is_the_optimizers_in_every_stage() {
    let r = router();
    // $project
    assert_error(
        &failure(&r, vec![doc! { "$project": { "a": { "$asin": 2 } } }]),
        50989,
        OPTIMIZE,
    );
    // $addFields
    assert_error(
        &failure(&r, vec![doc! { "$addFields": { "a": { "$asin": 2 } } }]),
        50989,
        OPTIMIZE,
    );
    // $set
    assert_error(
        &failure(&r, vec![doc! { "$set": { "a": { "$asin": 2 } } }]),
        50989,
        OPTIMIZE,
    );
    // $replaceWith
    assert_error(
        &failure(&r, vec![doc! { "$replaceWith": { "$asin": 2 } }]),
        50989,
        OPTIMIZE,
    );
    // $group's accumulator
    assert_error(
        &failure(
            &r,
            vec![doc! { "$group": { "_id": null, "a": { "$sum": { "$asin": 2 } } } }],
        ),
        50989,
        OPTIMIZE,
    );
    // $bucket's groupBy
    assert_error(
        &failure(
            &r,
            vec![doc! {
                "$bucket": { "groupBy": { "$asin": 2 }, "boundaries": [0, 10] }
            }],
        ),
        50989,
        OPTIMIZE,
    );
    // $match optimizes its "$expr" on its own, so its failure carries one
    // more "caused by".
    assert_error(
        &failure(&r, vec![doc! { "$match": { "$expr": { "$asin": 2 } } }]),
        50989,
        "Failed to optimize pipeline :: caused by :: Failed to optimize expression :: caused by :: cannot apply $asin to 2, value must be in [-1,1]",
    );
}

#[test]
fn a_constant_failure_is_refused_before_a_document_is_read() {
    // mongod refuses a constant failure even when the pipeline reads no
    // document at all (probed 8.3.9: the optimizer folds the expression
    // before the scan).
    let e = Arc::new(Engine::new());
    let r = Router::new(e);
    assert_error(
        &failure(&r, vec![doc! { "$project": { "a": { "$asin": 2 } } }]),
        50989,
        OPTIMIZE,
    );
}

#[test]
fn a_runtime_failure_is_the_executors_in_every_stage() {
    let r = router();
    assert_error(
        &failure(&r, vec![doc! { "$project": { "a": { "$asin": "$x" } } }]),
        50989,
        EXECUTOR,
    );
    assert_error(
        &failure(&r, vec![doc! { "$addFields": { "a": { "$asin": "$x" } } }]),
        50989,
        EXECUTOR,
    );
    assert_error(
        &failure(&r, vec![doc! { "$set": { "a": { "$asin": "$x" } } }]),
        50989,
        EXECUTOR,
    );
    assert_error(
        &failure(&r, vec![doc! { "$replaceWith": { "$asin": "$x" } }]),
        50989,
        EXECUTOR,
    );
    assert_error(
        &failure(&r, vec![doc! { "$match": { "$expr": { "$asin": "$x" } } }]),
        50989,
        EXECUTOR,
    );
}

#[test]
fn an_unknown_operator_is_refused_in_the_stage_shape() {
    let r = router();
    // $project says "Unknown expression $X" with the code 31325.
    assert_error(
        &failure(
            &r,
            vec![doc! { "$project": { "a": { "$sampleRate": 0.5 } } }],
        ),
        31325,
        "Invalid $project :: caused by :: Unknown expression $sampleRate",
    );
    // $addFields says "Unrecognized expression '$X'" with the code 168.
    assert_error(
        &failure(
            &r,
            vec![doc! { "$addFields": { "a": { "$sampleRate": 0.5 } } }],
        ),
        168,
        "Invalid $addFields :: caused by :: Unrecognized expression '$sampleRate'",
    );
    // $set names itself.
    assert_error(
        &failure(&r, vec![doc! { "$set": { "a": { "$sampleRate": 0.5 } } }]),
        168,
        "Invalid $set :: caused by :: Unrecognized expression '$sampleRate'",
    );
    // $match's "$expr" is bare.
    assert_error(
        &failure(
            &r,
            vec![doc! { "$match": { "$expr": { "$sampleRate": 0.5 } } }],
        ),
        168,
        "Unrecognized expression '$sampleRate'",
    );
}

#[test]
fn a_metadata_failure_is_bare() {
    let r = router();
    assert_error(
        &failure(
            &r,
            vec![doc! { "$project": { "a": { "$meta": "searchRootDocumentId" } } }],
        ),
        40218,
        "query requires $search root document id metadata, but it is not available",
    );
}

#[test]
fn a_constant_failure_inside_a_field_expression_is_the_optimizers() {
    // mongod folds the constant part of an expression (probed 8.3.9).
    let r = router();
    assert_error(
        &failure(
            &r,
            vec![doc! { "$project": { "a": { "$add": [ "$x", { "$asin": 2 } ] } } }],
        ),
        50989,
        OPTIMIZE,
    );
}
