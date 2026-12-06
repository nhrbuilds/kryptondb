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

/// A time-series collection: a `2dsphere` index on a measurement field is
/// the `data` path, and mongod refuses a measurement it cannot key with
/// code 511.
#[test]
fn a_time_series_index_refuses_a_measurement_it_cannot_key() {
    let router = router();
    router.handle(op(doc! { "create": "ts",
    "timeseries": { "timeField": "t", "metaField": "m" }, "$db": "t" }));
    router.handle(op(doc! { "createIndexes": "ts",
    "indexes": [ { "key": { "loc": "2dsphere" }, "name": "g" } ], "$db": "t" }));

    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836800000)), "m": 1,
      "loc": { "type": "Point", "coordinates": ["a", "b"] } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the measurement must be refused");
    assert_eq!(code_of(&err), 511);
    let message = message_of(&err);
    assert!(
        message.starts_with(
            "Could not extract geo keys at path 'data.loc' for document with _id ObjectId('"
        ),
        "the message names the data path: {}",
        message
    );
    assert!(
        message.ends_with(": Point must only contain numeric elements, instead got type string")
    );
    let info = err
        .get_document("errInfo")
        .expect("the writeError carries an errInfo");
    assert_eq!(info.get_str("failingPath").unwrap(), "data.loc");
    assert_eq!(info.get_i32("underlyingCode").unwrap(), 2);
    assert_eq!(
        info.get_document("failingElement").unwrap(),
        &doc! { "type": "Point", "coordinates": ["a", "b"] }
    );
}

/// A time-series collection's `2dsphere` index stores points only.
#[test]
fn a_time_series_index_takes_points_only() {
    let router = router();
    router.handle(op(doc! { "create": "ts",
    "timeseries": { "timeField": "t", "metaField": "m" }, "$db": "t" }));
    router.handle(op(doc! { "createIndexes": "ts",
    "indexes": [ { "key": { "loc": "2dsphere" }, "name": "g" } ], "$db": "t" }));

    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
        { "t": Bson::DateTime(bson::DateTime::from_millis(1577836800000)), "m": 1,
          "loc": { "type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]]] } } ],
        "$db": "t" }));
    let err = write_error(&reply.body).expect("the measurement must be refused");
    assert_eq!(code_of(&err), 511);
    assert!(message_of(&err)
        .ends_with(": Time-series collections '2dsphere' indexes only support point data"));

    // A legacy coordinate pair and a measurement without the field are
    // accepted.
    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836800000)), "m": 1, "loc": [1.0, 2.0] },
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836801000)), "m": 1 } ], "$db": "t" }));
    assert!(write_error(&reply.body).is_none());
    assert_eq!(reply.body.get_i32("n").unwrap(), 2);
}

/// A geospatial index on the META field is the `meta` path, and mongod
/// reports it with code 510.
#[test]
fn a_time_series_meta_field_index_reports_the_meta_path() {
    let router = router();
    router.handle(op(doc! { "create": "ts",
    "timeseries": { "timeField": "t", "metaField": "m" }, "$db": "t" }));
    router.handle(op(doc! { "createIndexes": "ts",
    "indexes": [ { "key": { "m.loc": "2dsphere" }, "name": "g" } ], "$db": "t" }));

    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836800000)),
      "m": { "loc": { "type": "Point", "coordinates": ["a", "b"] } } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the measurement must be refused");
    assert_eq!(code_of(&err), 510);
    assert!(message_of(&err).starts_with(
        "Could not extract geo keys at path 'meta.loc' for document with _id ObjectId('"
    ));
}

/// A time-series collection that already holds a bucket answers the
/// unresolvable GeoJSON type with the plan executor's name in front --
/// the write went through the update path (probed 9.0.8). Every other
/// refusal of that path is bare.
#[test]
fn a_time_series_update_path_names_the_plan_executor() {
    let router = router();
    router.handle(op(doc! { "create": "ts",
    "timeseries": { "timeField": "t", "metaField": "m" }, "$db": "t" }));
    router.handle(op(doc! { "createIndexes": "ts",
    "indexes": [ { "key": { "loc": "2dsphere" }, "name": "g" } ], "$db": "t" }));
    // A good measurement: the collection now holds a bucket.
    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836800000)), "m": 1,
      "loc": { "type": "Point", "coordinates": [1.0, 2.0] } } ], "$db": "t" }));
    assert!(write_error(&reply.body).is_none());

    // A document that names no GeoJSON type: the index layer refuses it,
    // on the update path.
    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836801000)), "m": 1,
      "loc": { "foo": 1 } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the measurement must be refused");
    assert_eq!(code_of(&err), 511);
    assert!(message_of(&err).starts_with(
        "Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc'"
    ));

    // A point with bad coordinates is refused by the time-series layer,
    // and that refusal is bare.
    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836802000)), "m": 1,
      "loc": { "type": "Point", "coordinates": ["a", "b"] } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the measurement must be refused");
    assert!(message_of(&err).starts_with("Could not extract geo keys at path 'data.loc'"));
}

/// The time-series path reports a legacy pair outside the bounds with its
/// own code (167551) and the WGS84 message, not the flat projection's.
#[test]
fn a_time_series_legacy_pair_outside_the_bounds_has_its_own_code() {
    let router = router();
    router.handle(op(doc! { "create": "ts",
    "timeseries": { "timeField": "t", "metaField": "m" }, "$db": "t" }));
    router.handle(op(doc! { "createIndexes": "ts",
    "indexes": [ { "key": { "loc": "2dsphere" }, "name": "g" } ], "$db": "t" }));

    let reply = router.handle(op(doc! { "insert": "ts", "documents": [
    { "t": Bson::DateTime(bson::DateTime::from_millis(1577836800000)), "m": 1,
      "loc": [200.0, 0.0] } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the measurement must be refused");
    assert_eq!(code_of(&err), 167551);
    assert!(message_of(&err).ends_with(": Longitude/latitude is out of bounds, lng: 200 lat: 0"));
}

/// An update that writes a value the geospatial index cannot key is
/// refused by the writeError, and mongod names the plan executor that
/// ran the update (probed 9.0.8).
#[test]
fn an_update_that_writes_a_bad_point_names_the_update_executor() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    insert(
        &router,
        "c",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } }],
    );
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": { "_id": 1 }, "u": { "$set": {
        "loc": { "type": "Point", "coordinates": ["a", "b"] } } } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the update must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"
    );
    let info = err
        .get_document("errInfo")
        .expect("the writeError carries an errInfo");
    assert_eq!(info.get_str("failingPath").unwrap(), "loc");
    assert_eq!(info.get_i32("underlyingCode").unwrap(), 2);
    assert_eq!(
        info.get_document("failingElement").unwrap(),
        &doc! { "type": "Point", "coordinates": ["a", "b"] }
    );
    // The document is NOT modified.
    let found = router.handle(op(doc! { "find": "c", "filter": { "_id": 1 }, "$db": "t" }));
    let cursor = found.body.get_document("cursor").expect("a cursor");
    let batch = cursor.get_array("firstBatch").expect("the batch");
    let first = batch[0]
        .as_document()
        .expect("the document must still be there");
    assert_eq!(
        first
            .get_document("loc")
            .unwrap()
            .get_array("coordinates")
            .unwrap()[0],
        Bson::Double(1.0)
    );
}

/// An upsert that writes a value the index cannot key is refused, and the
/// document is not created (probed 9.0.8).
#[test]
fn an_update_upsert_that_writes_a_bad_point_is_refused() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": { "_id": 9 }, "u": { "$set": {
        "loc": { "type": "Point", "coordinates": ["a", "b"] } } },
      "upsert": true } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the upsert must be refused");
    assert_eq!(code_of(&err), 510);
    assert_eq!(
        message_of(&err),
        "Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 9: Point must only contain numeric elements, instead got type string"
    );
    let found = router.handle(op(doc! { "find": "c", "filter": { "_id": 9 }, "$db": "t" }));
    let count = found.body.get_i32("n").unwrap_or(0);
    assert_eq!(count, 0, "the upserted document must not exist");
}

/// A replacement that writes a value the index cannot key is refused the
/// same way (probed 9.0.8).
#[test]
fn a_replacement_that_writes_a_bad_point_is_refused() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    insert(
        &router,
        "c",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } }],
    );
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": { "_id": 1 }, "u": { "_id": 1,
        "loc": { "type": "Point", "coordinates": ["a", "b"] } } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the replacement must be refused");
    assert_eq!(code_of(&err), 510);
    assert!(message_of(&err)
        .starts_with("Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1"));
}

/// A findAndModify that writes a value the index cannot key is a COMMAND
/// error, and it names the findAndModify executor (probed 9.0.8).
#[test]
fn a_find_and_modify_that_writes_a_bad_point_names_its_executor() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    insert(
        &router,
        "c",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } }],
    );
    let reply = router.handle(op(doc! { "findAndModify": "c", "query": { "_id": 1 },
    "update": { "$set": { "loc": { "type": "Point", "coordinates": ["a", "b"] } } },
    "$db": "t" }));
    assert_eq!(code_of(&reply.body), 510);
    assert_eq!(
        message_of(&reply.body),
        "Plan executor error during findAndModify :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string"
    );
    assert_eq!(
        reply.body.get_str("codeName").unwrap(),
        "GeoKeyExtractionFailed"
    );
    let info = reply
        .body
        .get_document("errInfo")
        .expect("the error carries an errInfo");
    assert_eq!(info.get_str("failingPath").unwrap(), "loc");
}

/// A findAndModify upsert that writes a value the index cannot key is
/// refused, and the document is not created (probed 9.0.8).
#[test]
fn a_find_and_modify_upsert_that_writes_a_bad_point_is_refused() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    let reply = router.handle(op(doc! { "findAndModify": "c", "query": { "_id": 8 },
    "update": { "$set": { "loc": { "type": "Point", "coordinates": ["a", "b"] } } },
    "upsert": true, "$db": "t" }));
    assert_eq!(code_of(&reply.body), 510);
    assert_eq!(
        message_of(&reply.body),
        "Plan executor error during findAndModify :: caused by :: Could not extract geo keys at path 'loc' for document with _id 8: Point must only contain numeric elements, instead got type string"
    );
    let found = router.handle(op(doc! { "find": "c", "filter": { "_id": 8 }, "$db": "t" }));
    assert_eq!(found.body.get_i32("n").unwrap_or(0), 0);
}

/// A multi update applies the documents it managed and stops at the one
/// the index refuses (probed 9.0.8): the earlier document keeps its
/// change, the failing one does not.
#[test]
fn a_multi_update_applies_the_earlier_documents_and_stops_at_the_refusal() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    insert(
        &router,
        "c",
        vec![
            doc! { "_id": 1, "which": 1, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } },
            doc! { "_id": 2, "which": 2, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } },
        ],
    );
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": {}, "multi": true, "u": [ { "$set": { "tag": "touched", "loc": { "$cond": {
        "if": { "$eq": ["$which", 2] },
        "then": { "type": "Point", "coordinates": ["a", "b"] },
        "else": { "type": "Point", "coordinates": [1.0, 2.0] } } } } } ] } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the second document must be refused");
    assert_eq!(code_of(&err), 510);
    assert!(message_of(&err)
        .starts_with("Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2"));
    // mongod counts nothing for the failed statement.
    assert_eq!(reply.body.get_i32("n").unwrap(), 0);
    assert_eq!(reply.body.get_i32("nModified").unwrap(), 0);
    // The first document kept its change, the second one did not.
    let found = router.handle(op(
        doc! { "find": "c", "filter": { "_id": { "$gte": 1 } }, "$db": "t" },
    ));
    let cursor = found.body.get_document("cursor").expect("a cursor");
    let batch = cursor
        .get_array("firstBatch")
        .expect("the documents must be there");
    let first = batch[0].as_document().unwrap();
    let second = batch[1].as_document().unwrap();
    assert_eq!(first.get_i32("_id").unwrap(), 1);
    assert_eq!(first.get_str("tag").unwrap(), "touched");
    assert_eq!(second.get_i32("_id").unwrap(), 2);
    assert!(
        second.get("tag").is_none(),
        "the refused document keeps no change"
    );
}

/// The 2d index refuses an update with its own code, under the same
/// plan-executor prefix (probed 9.0.8).
#[test]
fn a_two_d_index_refuses_an_update_with_its_own_code() {
    let router = router();
    with_index(&router, "c", doc! { "p": "2d" });
    insert(&router, "c", vec![doc! { "_id": 1, "p": [1.0, 2.0] }]);
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": { "_id": 1 }, "u": { "$set": { "p": [200.0, 0.0] } } } ], "$db": "t" }));
    let err = write_error(&reply.body).expect("the update must be refused");
    assert_eq!(code_of(&err), 13027);
    assert_eq!(
        message_of(&err),
        "Plan executor error during update :: caused by :: point not in interval of [ -180, 180 ] :: caused by :: { _id: 1, p: [ 200.0, 0.0 ] }"
    );
}

/// An update that does not touch the indexed field is accepted, and so is
/// one that removes the field (probed 9.0.8).
#[test]
fn an_update_that_does_not_touch_the_geo_field_is_accepted() {
    let router = router();
    with_index(&router, "c", doc! { "loc": "2dsphere" });
    insert(
        &router,
        "c",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [1.0, 2.0] } }],
    );
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": { "_id": 1 }, "u": { "$set": { "x": 1 } } } ], "$db": "t" }));
    assert!(write_error(&reply.body).is_none());
    let reply = router.handle(op(doc! { "update": "c", "updates": [
    { "q": { "_id": 1 }, "u": { "$unset": { "loc": "" } } } ], "$db": "t" }));
    assert!(write_error(&reply.body).is_none());
}
