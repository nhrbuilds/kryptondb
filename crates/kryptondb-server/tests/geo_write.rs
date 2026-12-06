//! The geo WRITE refusals: a geospatial index refuses a document it cannot
//! key, and the refusal carries mongod's code, message and `errInfo`.
//!
//! Every expected value here was produced by a real `mongod` 9.0.8 (the
//! MongoDB 9.0 reference the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-06/geo-write.md`.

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

fn insert(router: &Router, coll: &str, docs: Vec<Document>) -> Document {
    router
        .handle(op(doc! { "insert": coll, "documents": docs, "$db": "t" }))
        .body
}

/// Create the collection and its geospatial index, mongod's order: the
/// index must exist before the document is written.
fn with_index(router: &Router, coll: &str, spec: Document) {
    router.handle(op(
        doc! { "insert": coll, "documents": [ { "_id": 0 } ], "$db": "t" },
    ));
    router.handle(op(
        doc! { "createIndexes": coll, "indexes": [ { "key": spec, "name": "g" } ], "$db": "t" },
    ));
}

/// The writeError of a refused insert, if any.
fn write_error(reply: &Document) -> Option<Document> {
    reply
        .get_array("writeErrors")
        .ok()?
        .first()
        .and_then(|e| e.as_document())
        .cloned()
}

fn code_of(reply: &Document) -> i32 {
    match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    }
}

fn message_of(reply: &Document) -> String {
    reply.get_str("errmsg").unwrap_or_default().to_string()
}

/// The `2dsphere` index refuses a GeoJSON point whose coordinates are not
/// numbers: mongod 9.0's code 510, with the `errInfo` that names the
/// failing path, the reason and the failing element.
#[test]
fn a_two_dsphere_index_refuses_a_bad_point_with_code_510() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(
        &router,
        "c",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": ["a", "b"] } }],
    );
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"
    );
    let info = err
        .get_document("errInfo")
        .expect("the writeError carries an errInfo");
    assert_eq!(info.get_str("failingPath").unwrap(), "loc");
    assert_eq!(info.get_i32("underlyingCode").unwrap(), 2);
    assert_eq!(
        info.get_str("underlyingReason").unwrap(),
        "Point must only contain numeric elements, instead got type string"
    );
    assert_eq!(
        info.get_document("failingElement").unwrap(),
        &doc! { "type": "Point", "coordinates": ["a", "b"] }
    );
}

/// A coordinate outside the WGS84 bounds is refused with the bounds reason.
#[test]
fn a_two_dsphere_index_refuses_an_out_of_bounds_point() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(
        &router,
        "c",
        vec![doc! { "_id": 3, "loc": { "type": "Point", "coordinates": [200.0, 0.0] } }],
    );
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Could not extract geo keys at path 'loc' for document with _id 3: Longitude/latitude is out of bounds, lng: 200 lat: 0"
    );
}

/// A value that is neither an array nor a document is not a geometry at all.
#[test]
fn a_two_dsphere_index_refuses_a_scalar_value() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(&router, "c", vec![doc! { "_id": 5, "loc": 7 }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Could not extract geo keys at path 'loc' for document with _id 5: geo element must be an array or object, got int"
    );
}

/// A document that names no GeoJSON type is not a geometry.
#[test]
fn a_two_dsphere_index_refuses_a_document_without_a_type() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(&router, "c", vec![doc! { "_id": 8, "loc": { "foo": 1 } }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Could not extract geo keys at path 'loc' for document with _id 8: unknown GeoJSON type (type field missing or not a string)"
    );
}

/// A legacy coordinate pair is accepted by a `2dsphere` index, and so is a
/// document without the indexed field.
#[test]
fn a_two_dsphere_index_accepts_a_legacy_pair_and_a_missing_field() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(
        &router,
        "c",
        vec![
            doc! { "_id": 10, "loc": [1.0, 2.0] },
            doc! { "_id": 11, "loc": { "x": 1.0, "y": 2.0 } },
            doc! { "_id": 12 },
            doc! { "_id": 13, "loc": { "type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]]] } },
        ],
    );
    assert!(write_error(&reply).is_none(), "no document may be refused");
    assert_eq!(reply.get_i32("n").unwrap(), 4);
}

/// The `2d` index has its own codes: a single-element location, a value
/// that is not a legacy coordinate pair, and a longitude out of range.
#[test]
fn a_two_d_index_refuses_with_its_own_codes() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2d" });

    let reply = insert(&router, "c", vec![doc! { "_id": 1, "loc": [1.0] }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 13068);
    assert_eq!(
        message_of(&err),
        "geo field only has 1 element :: caused by :: { _id: 1, loc: [ 1.0 ] }"
    );

    let reply = insert(&router, "c", vec![doc! { "_id": 2, "loc": [1.0, "b"] }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 13026);
    assert_eq!(
        message_of(&err),
        "geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 2, loc: [ 1.0, \"b\" ] }"
    );

    let reply = insert(
        &router,
        "c",
        vec![doc! { "_id": 3, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } }],
    );
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 16804);
    assert_eq!(
        message_of(&err),
        "location object expected, location array not in correct format"
    );

    let reply = insert(&router, "c", vec![doc! { "_id": 4, "loc": [200.0, 0.0] }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 13027);
    assert_eq!(
        message_of(&err),
        "point not in interval of [ -180, 180 ] :: caused by :: { _id: 4, loc: [ 200.0, 0.0 ] }"
    );
}

/// The refusal is PER DOCUMENT: the earlier documents of the batch stay
/// written, exactly as mongod writes them.
#[test]
fn a_refused_document_leaves_the_earlier_documents_written() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(
        &router,
        "c",
        vec![
            doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } },
            doc! { "_id": 2, "loc": { "type": "Point", "coordinates": ["a", "b"] } },
        ],
    );
    assert_eq!(reply.get_i32("n").unwrap(), 1);
    let err = write_error(&reply).expect("the second document must be refused");
    assert_eq!(err.get_i32("index").unwrap(), 1);
    assert_eq!(code_of(&err), 510);
    // The seed document the index was created on, and the first document of
    // the batch: the refused one left nothing behind.
    let count = router
        .handle(op(doc! { "count": "c", "$db": "t" }))
        .body
        .get_i32("n")
        .unwrap();
    assert_eq!(count, 2);
    let refused = router
        .handle(op(doc! { "find": "c", "filter": { "_id": 2 }, "$db": "t" }))
        .body
        .get("cursor")
        .and_then(|c| c.as_document())
        .and_then(|c| c.get("firstBatch"))
        .and_then(|b| b.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(refused, 0);
}

/// A collection with no geospatial index stores every document.
#[test]
fn a_collection_without_a_geo_index_stores_everything() {
    let router = router();
    let reply = insert(
        &router,
        "c",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": ["a", "b"] } }],
    );
    assert!(write_error(&reply).is_none());
    assert_eq!(reply.get_i32("n").unwrap(), 1);
}

/// The `2d` index reads a document's first two elements as the pair: one
/// element is too few, and a non-numeric second element is not a legacy
/// coordinate pair at all.
#[test]
fn a_two_d_index_reads_a_documents_first_two_elements() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2d" });

    let reply = insert(&router, "c", vec![doc! { "_id": 1, "loc": { "x": 1.0 } }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 13068);
    assert_eq!(
        message_of(&err),
        "geo field only has 1 element :: caused by :: { _id: 1, loc: { x: 1.0 } }"
    );

    let reply = insert(
        &router,
        "c",
        vec![doc! { "_id": 2, "loc": { "x": 1.0, "y": "a" } }],
    );
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 13026);
    assert_eq!(
        message_of(&err),
        "geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 2, loc: { x: 1.0, y: \"a\" } }"
    );

    // A document with three numeric elements is a legacy pair.
    let reply = insert(
        &router,
        "c",
        vec![doc! { "_id": 3, "loc": { "x": 1.0, "y": 2.0, "z": 3.0 } }],
    );
    assert!(write_error(&reply).is_none());
}

/// A legacy coordinate pair outside the longitude range is refused by the
/// `2d` index; the latitude is not range-checked.
#[test]
fn a_two_d_index_range_checks_the_longitude_only() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2d" });
    let reply = insert(&router, "c", vec![doc! { "_id": 1, "loc": [180.0, 0.0] }]);
    assert!(write_error(&reply).is_none());
    let reply = insert(&router, "c", vec![doc! { "_id": 2, "loc": [0.0, 180.0] }]);
    assert!(write_error(&reply).is_none());
    let reply = insert(&router, "c", vec![doc! { "_id": 3, "loc": [180.5, 0.0] }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 13027);
}

/// A `2dsphere` index reads a legacy coordinate pair's own range: the flat
/// projection's limits, which are the longitude's and the latitude's.
#[test]
fn a_two_dsphere_index_refuses_a_legacy_pair_outside_the_flat_range() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = insert(&router, "c", vec![doc! { "_id": 1, "loc": [200.0, 0.0] }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Could not extract geo keys at path 'loc' for document with _id 1: can't project geometry from FLAT CRS into spherical CRS"
    );
    let reply = insert(&router, "c", vec![doc! { "_id": 2, "loc": [0.0, 91.0] }]);
    let err = write_error(&reply).expect("the document must be refused");
    assert_eq!(code_of(&err), 510);
}
