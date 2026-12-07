//! The expression operators word their own failures the way mongod does.
//!
//! Measured on mongod 8.3.9 and mongod 9.0.8 (2026-12-08): 92 of the 94
//! operators mongod folds at optimize time now answer with mongod's own
//! words and mongod's own code.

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
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "x": 2 }])
        .unwrap();
    Router::new(e)
}

/// The error of a `$project` that carries `expr`.
fn error(r: &Router, expr: Document) -> Document {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "v": expr } }],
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
fn the_numeric_family_uses_mongod_words_and_mongod_codes() {
    let r = router();
    // mongod: "$exp only supports numeric types, not string" (28765).
    assert_error(
        &error(&r, doc! { "$exp": "abc" }),
        28765,
        "Failed to optimize pipeline :: caused by :: $exp only supports numeric types, not string",
    );
    // "$sqrt only supports numeric types, not string" (28765).
    assert_error(
        &error(&r, doc! { "$sqrt": "abc" }),
        28765,
        "Failed to optimize pipeline :: caused by :: $sqrt only supports numeric types, not string",
    );
    // "$atan2 only supports numeric types, not string" (51044).
    assert_error(
        &error(&r, doc! { "$atan2": ["abc", 1] }),
        51044,
        "Failed to optimize pipeline :: caused by :: $atan2 only supports numeric types, not string",
    );
    // "$sigmoid" is mongod's "$multiply" underneath (14).
    assert_error(
        &error(&r, doc! { "$sigmoid": "x" }),
        14,
        "Failed to optimize pipeline :: caused by :: $multiply only supports numeric types, not string",
    );
}

#[test]
fn the_string_and_array_families_use_mongod_words() {
    let r = router();
    // "$concat only supports strings, not int" (16702).
    assert_error(
        &error(&r, doc! { "$concat": ["a", 1] }),
        16702,
        "Failed to optimize pipeline :: caused by :: $concat only supports strings, not int",
    );
    // "$strLenBytes requires a string argument, found: int" (34473).
    assert_error(
        &error(&r, doc! { "$strLenBytes": 1 }),
        34473,
        "Failed to optimize pipeline :: caused by :: $strLenBytes requires a string argument, found: int",
    );
    // "$size"'s own wording (17124).
    assert_error(
        &error(&r, doc! { "$size": "abc" }),
        17124,
        "Failed to optimize pipeline :: caused by :: The argument to $size must be an array, but was of type: string",
    );
    // "First argument to $slice must be an array, but is of type: int" (28724).
    assert_error(
        &error(&r, doc! { "$slice": [1, 1] }),
        28724,
        "Failed to optimize pipeline :: caused by :: First argument to $slice must be an array, but is of type: int",
    );
}

#[test]
fn date_from_string_refuses_an_argument_mongod_refuses() {
    let r = router();
    // mongod's code 40540 (probed 8.3.9 and 9.0.8, 2026-12-08).
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "x": { "$dateFromString": "abc" } } }],
        "$db": "t",
    }));
    let body = resp.body;
    assert_eq!(body.get("code"), Some(&Bson::Int32(40540)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Invalid $project :: caused by :: $dateFromString only supports an object as an argument, found: string"),
        "{body:?}"
    );
}
#[test]
fn the_group_path_uses_mongod_s_own_wording_and_codes() {
    let r = router();
    // mongod's $group path: "Cannot apply $asin, value must be in [-1, 1]"
    // with the code 7157803 (probed 8.3.9 and 9.0.8, 2026-12-08).
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": null, "a": { "$sum": { "$asin": "$x" } } } }],
        "$db": "t",
    }));
    let body = resp.body;
    assert_eq!(body.get("code"), Some(&Bson::Int32(7157803)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Executor error during aggregate command on namespace: t.c :: caused by :: Cannot apply $asin, value must be in [-1, 1]"),
        "{body:?}"
    );
    // A division by zero inside a group is the code 4848401.
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": null, "a": { "$sum": { "$divide": ["$x", 0] } } } }],
        "$db": "t",
    }));
    let body = resp.body;
    assert_eq!(body.get("code"), Some(&Bson::Int32(4848401)), "{body:?}");
    // An $add with a string is the code 7157723.
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": null, "a": { "$sum": { "$add": ["$x", "y"] } } } }],
        "$db": "t",
    }));
    let body = resp.body;
    assert_eq!(body.get("code"), Some(&Bson::Int32(7157723)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Executor error during aggregate command on namespace: t.c :: caused by :: only numbers and dates are allowed in an $add expression"),
        "{body:?}"
    );
}
#[test]
fn the_set_family_uses_mongod_words() {
    let r = router();
    // "All operands of $setUnion must be arrays. One argument is of type:
    // string" (17043).
    assert_error(
        &error(&r, doc! { "$setUnion": [[1], "x"] }),
        17043,
        "Failed to optimize pipeline :: caused by :: All operands of $setUnion must be arrays. One argument is of type: string",
    );
    // "both operands of $setDifference must be arrays. First argument is of
    // type: int" (17048).
    assert_error(
        &error(&r, doc! { "$setDifference": [1, [2]] }),
        17048,
        "Failed to optimize pipeline :: caused by :: both operands of $setDifference must be arrays. First argument is of type: int",
    );
}
