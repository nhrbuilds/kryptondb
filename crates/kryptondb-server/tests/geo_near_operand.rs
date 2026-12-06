//! The `$near`/`$nearSphere` operand's own shape, mongod 8.3.9's rules.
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
    Router::new(Arc::new(Engine::new()))
}

fn insert(router: &Router, coll: &str, docs: Vec<Document>) {
    router.handle(op(doc! { "insert": coll, "documents": docs, "$db": "t" }));
}

fn find(router: &Router, coll: &str, filter: Document) -> Document {
    router
        .handle(op(doc! { "find": coll, "filter": filter, "$db": "t" }))
        .body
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

fn ids(reply: &Document) -> Vec<i32> {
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
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect()
}

fn index(router: &Router, coll: &str, index_type: &str) {
    router.handle(op(doc! {
        "createIndexes": coll,
        "indexes": [{ "key": { "loc": index_type }, "name": "loc" }],
        "$db": "t",
    }));
}

fn legacy_points() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "loc": [0.0, 0.0] },
        doc! { "_id": 2, "loc": [1.0, 0.0] },
    ]
}

fn geojson_points() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [0.0, 0.0] } },
        doc! { "_id": 2, "loc": { "type": "Point", "coordinates": [1.0, 0.0] } },
    ]
}

fn polygon() -> Document {
    doc! { "type": "Polygon",
    "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]] }
}

/// A scalar operand is mongod's "near must be first in": the operator's own
/// name is in the message, so `$near` and `$nearSphere` differ.
#[test]
fn a_scalar_operand_is_refused() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    for (operator, message) in [
        ("$near", "near must be first in: { $near: 5 }"),
        ("$nearSphere", "near must be first in: { $nearSphere: 5 }"),
    ] {
        let mut operand = Document::new();
        operand.insert(operator, 5);
        let mut filter = Document::new();
        filter.insert("loc", operand);
        let reply = find(&router, "t", filter);
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 2, "{:?}", reply);
        assert_eq!(msg, message, "{:?}", reply);
    }
    // A string and a null are refused the same way.
    let reply = find(&router, "t", doc! { "loc": { "$near": "abc" } });
    assert_eq!(
        error_of(&reply),
        (2, "near must be first in: { $near: \"abc\" }".to_string())
    );
    let reply = find(&router, "t", doc! { "loc": { "$near": null } });
    assert_eq!(
        error_of(&reply),
        (2, "near must be first in: { $near: null }".to_string())
    );
}

/// A legacy coordinate pair carries TWO or THREE numbers (the third is the
/// altitude); mongod refuses anything else and names the whole array.
#[test]
fn a_legacy_pair_carries_two_or_three_numbers() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    // Three numbers: the query is answered, ordered by distance.
    let reply = find(&router, "t", doc! { "loc": { "$near": [1.0, 2.0, 3.0] } });
    assert_eq!(ids(&reply), vec![2, 1], "{:?}", reply);
    // Four: refused.
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": [1.0, 2.0, 3.0, 4.0] } },
    );
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }"
                .to_string()
        )
    );
    // One: refused.
    let reply = find(&router, "t", doc! { "loc": { "$near": [1.0] } });
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { 0: 1.0 }".to_string()
        )
    );
    // None: refused, with an empty document.
    let reply = find(&router, "t", doc! { "loc": { "$near": [] } });
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: {}".to_string()
        )
    );
    // A pair of strings: refused, and every element is named.
    let reply = find(&router, "t", doc! { "loc": { "$near": ["a", "b"] } });
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { 0: \"a\", 1: \"b\" }".to_string()
        )
    );
}

/// A `$geometry` that is not a POINT is refused, mongod's message and all:
/// before this, KryptonDB answered the query with an empty result where
/// mongod refuses it (a silent wrong answer).
#[test]
fn a_geometry_that_is_not_a_point_is_refused() {
    let router = router();
    insert(&router, "s", geojson_points());
    index(&router, "s", "2dsphere");
    let reply = find(
        &router,
        "s",
        doc! { "loc": { "$near": { "$geometry": polygon() } } },
    );
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point in geo near query $geometry argument: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }  Expected geojson geometry with type Point, but got type Polygon"
                .to_string()
        )
    );
    // A `$geometry` that is not a document at all.
    let reply = find(
        &router,
        "s",
        doc! { "loc": { "$near": { "$geometry": 5 } } },
    );
    assert_eq!(
        error_of(&reply),
        (2, "$geometry is required for geo near query".to_string())
    );
}

/// The geometry is validated BEFORE the operand's other keys: mongod names
/// the geometry when both are wrong.
#[test]
fn the_geometry_is_validated_before_the_operand_keys() {
    let router = router();
    insert(&router, "s", geojson_points());
    index(&router, "s", "2dsphere");
    let reply = find(
        &router,
        "s",
        doc! { "loc": { "$near": { "$geometry": polygon(), "foo": 1 } } },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{:?}", reply);
    assert!(
        msg.starts_with("invalid point in geo near query $geometry argument:"),
        "{:?}",
        reply
    );
}

/// A bare GeoJSON point is the operand too, and only a POINT is a point.
#[test]
fn a_bare_point_is_the_operand_and_only_a_point_is_a_point() {
    let router = router();
    insert(&router, "s", geojson_points());
    index(&router, "s", "2dsphere");
    // The bare point is answered.
    let reply = find(
        &router,
        "s",
        doc! { "loc": { "$near": { "type": "Point", "coordinates": [0.0, 0.0] } } },
    );
    assert_eq!(ids(&reply), vec![1, 2], "{:?}", reply);
    // A polygon is refused, and the whole document is named.
    let reply = find(&router, "s", doc! { "loc": { "$near": polygon() } });
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }"
                .to_string()
        )
    );
    // A document that is not a point at all.
    let reply = find(&router, "s", doc! { "loc": { "$near": { "foo": 1 } } });
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { foo: 1 }".to_string()
        )
    );
}
