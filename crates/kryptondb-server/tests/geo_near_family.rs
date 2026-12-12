//! The `$near`/`$nearSphere` family: the contract mongod 9.0.9 implements.
//!
//! Every expected value here was produced by a real `mongod` 9.0.9 (the
//! reference server the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-12/geo-near.md`.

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

fn find(router: &Router, coll: &str, filter: Document) -> Document {
    router
        .handle(op(doc! { "find": coll, "filter": filter, "$db": "t" }))
        .body
}

fn find_with(router: &Router, coll: &str, filter: Document, extra: Document) -> Document {
    let mut body = doc! { "find": coll, "filter": filter, "$db": "t" };
    for (k, v) in extra {
        body.insert(k, v);
    }
    router.handle(op(body)).body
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
    first_batch(reply)
        .iter()
        .map(|d| d.get_i32("_id").unwrap_or(-1))
        .collect()
}

/// The four points the probe measures: the origin, a point one unit east, a
/// point one unit north, and a point half a unit north.
fn legacy_points() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "loc": [0.0, 0.0] },
        doc! { "_id": 2, "loc": [1.0, 0.0] },
        doc! { "_id": 3, "loc": [0.0, 1.0] },
        doc! { "_id": 4, "loc": [0.0, 0.5] },
    ]
}

fn geojson_points() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [0.0, 0.0] } },
        doc! { "_id": 2, "loc": { "type": "Point", "coordinates": [1.0, 0.0] } },
        doc! { "_id": 3, "loc": { "type": "Point", "coordinates": [0.0, 1.0] } },
        doc! { "_id": 4, "loc": { "type": "Point", "coordinates": [0.0, 0.5] } },
    ]
}

fn index(router: &Router, coll: &str, index_type: &str) {
    router.handle(op(doc! {
        "createIndexes": coll,
        "indexes": [{ "key": { "loc": index_type }, "name": "loc" }],
        "$db": "t",
    }));
}

/// A `$near` query comes back ordered by distance. The two points at the
/// same distance (one unit east, one unit north) keep mongod's index order
/// there, which KryptonDB cannot reproduce: it keeps the insertion order.
/// The measured record says so; this test pins the distance order.
#[test]
fn near_orders_by_distance() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    let reply = find(&router, "t", doc! { "loc": { "$near": [0.0, 0.0] } });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    // mongod answers [1, 4, 3, 2]: the same distance order, with the
    // equidistant pair the other way round.
    assert_eq!(ids(&reply), vec![1, 4, 2, 3], "{:?}", reply);
}

/// A limited find orders by distance too (the limited path is its own).
#[test]
fn a_limited_near_find_orders_by_distance() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    let reply = find_with(
        &router,
        "t",
        doc! { "loc": { "$near": [0.0, 0.0] } },
        doc! { "limit": 2 },
    );
    assert_eq!(ids(&reply), vec![1, 4], "{:?}", reply);
}

/// A requested sort wins over the distance order: mongod answers
/// [4, 3, 2, 1] for a `{$_id: -1}` sort.
#[test]
fn a_requested_sort_wins_over_the_distance_order() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    let reply = find_with(
        &router,
        "t",
        doc! { "loc": { "$near": [0.0, 0.0] } },
        doc! { "sort": { "_id": -1 } },
    );
    assert_eq!(ids(&reply), vec![4, 3, 2, 1], "{:?}", reply);
}

/// A `2dsphere` index serves a legacy pair for `$nearSphere`: mongod
/// accepts it, and the distance is in RADIANS (the operand decides the
/// unit, not the index type).
#[test]
fn near_sphere_serves_a_legacy_pair_on_a_2dsphere_index() {
    let router = router();
    insert(&router, "t", geojson_points());
    index(&router, "t", "2dsphere");
    let reply = find(&router, "t", doc! { "loc": { "$nearSphere": [0.0, 0.0] } });
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(ids(&reply), vec![1, 4, 2, 3], "{:?}", reply);
    // Radians: every point is within 0.0175 rad, so a 0.75 rad minimum
    // distance leaves nothing. (In meters the same bound would leave the
    // three distant points.)
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$nearSphere": [0.0, 0.0], "$minDistance": 0.75 } },
    );
    assert_eq!(ids(&reply), Vec::<i32>::new(), "{:?}", reply);
}

/// `$near` on a `2dsphere` index wants a GeoJSON point: a legacy pair is
/// refused with mongod's code 291.
#[test]
fn near_refuses_a_legacy_pair_on_a_2dsphere_index() {
    let router = router();
    insert(&router, "t", geojson_points());
    index(&router, "t", "2dsphere");
    let reply = find(&router, "t", doc! { "loc": { "$near": [0.0, 0.0] } });
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 291, "{:?}", reply);
    // mongod 9.0.9 wraps the planner's sentence in its plan enumerator's own
    // description of the query it could not plan: the namespace with the plan
    // cache's `Tree` suffix, the geo field, the distance bound (six significant
    // digits, and the largest double when there is none), the sphere flag, and
    // the command's sort and projection (`scripts/perf-campaign/probe_geo_near.py`
    // records the same text from the server).
    assert_eq!(
        msg,
        "error enumerating plans for query: ns=t.tTree: GEONEAR  field=loc maxdist=1.79769e+308 isNearSphere=0\nSort: {}\nProj: {}\n planner returned error :: caused by :: unable to find index for $geoNear query"
    );
}

/// A GeoJSON point takes no sibling: a bound beside it is mongod's code 2.
/// The check runs before the index rule: on a `2d` index the same query is
/// code 2, not 291.
#[test]
fn a_geojson_operand_takes_no_sibling() {
    let sphere = router();
    insert(&sphere, "t", geojson_points());
    index(&sphere, "t", "2dsphere");
    let reply = find(
        &sphere,
        "t",
        doc! { "loc": { "$near": { "$geometry": { "type": "Point", "coordinates": [0.0, 0.0] } },
        "$maxDistance": 0.75 } },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{:?}", reply);
    assert_eq!(
        msg,
        "geo near accepts just one argument when querying for a GeoJSON point. Extra field found: $maxDistance: 0.75"
    );
    // The index rule is not reached: a `2d` index answers the same way.
    let plain = router();
    insert(&plain, "t", legacy_points());
    index(&plain, "t", "2d");
    let reply = find(
        &plain,
        "t",
        doc! { "loc": { "$near": { "$geometry": { "type": "Point", "coordinates": [0.0, 0.0] } },
        "$minDistance": 0.75 } },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{:?}", reply);
    assert_eq!(
        msg,
        "geo near accepts just one argument when querying for a GeoJSON point. Extra field found: $minDistance: 0.75"
    );
}

/// The same bound INSIDE the operand document is accepted, and a GeoJSON
/// point measures in METERS: 0.75 m keeps the origin alone, and a 0.75 m
/// minimum distance drops everything but the distant points.
#[test]
fn a_geojson_operand_measures_in_meters() {
    let router = router();
    insert(&router, "t", geojson_points());
    index(&router, "t", "2dsphere");
    let origin = doc! { "type": "Point", "coordinates": [0.0, 0.0] };
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "$geometry": origin.clone(), "$maxDistance": 0.75 } } },
    );
    assert_eq!(ids(&reply), vec![1], "{:?}", reply);
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "$geometry": origin, "$minDistance": 0.75 } } },
    );
    assert_eq!(ids(&reply), vec![4, 2, 3], "{:?}", reply);
}

/// A bare GeoJSON point is the operand too, without the `$geometry`
/// wrapper: mongod accepts it.
#[test]
fn a_bare_geojson_point_is_a_near_operand() {
    let router = router();
    insert(&router, "t", geojson_points());
    index(&router, "t", "2dsphere");
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "type": "Point", "coordinates": [0.0, 0.0] } } },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(ids(&reply), vec![1, 4, 2, 3], "{:?}", reply);
}

/// A bound that is not a number, or is negative, is refused with
/// mongod's own codes: the sibling form carries them, the bound inside the
/// operand document is a BadValue. The check runs before the index rule.
#[test]
fn a_bound_is_validated_like_mongod() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    for (value, code, message) in [
        (
            Bson::String("x".to_string()),
            16895,
            "$maxDistance must be a number",
        ),
        (Bson::Int32(-1), 16896, "$maxDistance must be non-negative"),
    ] {
        let reply = find(
            &router,
            "t",
            doc! { "loc": { "$near": [0.0, 0.0], "$maxDistance": value } },
        );
        let (got_code, got_message) = error_of(&reply);
        assert_eq!(got_code, code, "{:?}", reply);
        assert_eq!(got_message, message, "{:?}", reply);
    }
    // The same two, inside the operand document: mongod's BadValue.
    let origin = doc! { "type": "Point", "coordinates": [0.0, 0.0] };
    for (value, message) in [
        (
            Bson::String("x".to_string()),
            "$maxDistance must be a number",
        ),
        (Bson::Int32(-1), "$maxDistance must be non-negative"),
    ] {
        let reply = find(
            &router,
            "t",
            doc! { "loc": { "$near": { "$geometry": origin.clone(), "$maxDistance": value } } },
        );
        let (got_code, got_message) = error_of(&reply);
        assert_eq!(got_code, 2, "{:?}", reply);
        assert_eq!(got_message, message, "{:?}", reply);
    }
}

/// A bare GeoJSON point takes a sibling bound (mongod answers the query),
/// and a polygon is not a point.
#[test]
fn a_bare_geojson_point_takes_a_sibling() {
    let router = router();
    insert(&router, "t", geojson_points());
    index(&router, "t", "2dsphere");
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "type": "Point", "coordinates": [0.0, 0.0] },
        "$maxDistance": 0.75 } },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(ids(&reply), vec![1], "{:?}", reply);
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": { "type": "Polygon",
        "coordinates": [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]] } } },
    );
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{:?}", reply);
    assert_eq!(
        msg,
        "invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ [ [ -1, -1 ], [ -1, 1 ], [ 1, 1 ], [ 1, -1 ], [ -1, -1 ] ] ] }"
    );
}

/// A legacy pair measures in coordinate units: a 0.75 unit maximum
/// distance keeps the origin and the half-unit point.
#[test]
fn a_legacy_pair_measures_in_coordinate_units() {
    let router = router();
    insert(&router, "t", legacy_points());
    index(&router, "t", "2d");
    let reply = find(
        &router,
        "t",
        doc! { "loc": { "$near": [0.0, 0.0], "$maxDistance": 0.75 } },
    );
    assert_eq!(ids(&reply), vec![1, 4], "{:?}", reply);
}
