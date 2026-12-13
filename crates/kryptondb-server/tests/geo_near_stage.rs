//! The `$geoNear` STAGE: the operand and the index it rides, mongod's rules.
//!
//! Every expected value here was produced by a real `mongod` 9.0.9 (the
//! reference server the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-13/geo-near-stage.md`.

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
            "l2d",
            vec![
                doc! { "_id": 1, "loc": [0.0, 0.0] },
                doc! { "_id": 2, "loc": [1.0, 0.0] },
                doc! { "_id": 3, "loc": [0.0, 1.0] },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "l2d", &doc! { "loc": "2d" })
        .unwrap();
    engine
        .insert_documents(
            "t",
            "s2ds",
            vec![
                doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [0.0, 0.0] } },
                doc! { "_id": 2, "loc": { "type": "Point", "coordinates": [1.0, 0.0] } },
                doc! { "_id": 3, "loc": { "type": "Point", "coordinates": [0.0, 1.0] } },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "s2ds", &doc! { "loc": "2dsphere" })
        .unwrap();
    // A collection with NO geospatial index.
    engine
        .insert_documents("t", "plain", vec![doc! { "_id": 1, "loc": [0.0, 0.0] }])
        .unwrap();
    Router::new(engine)
}

fn geo_near(router: &Router, coll: &str, spec: Document) -> Document {
    router
        .handle(op(doc! { "aggregate": coll,
        "pipeline": [{ "$geoNear": spec }],
        "cursor": {}, "$db": "t" }))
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

fn distances(reply: &Document) -> Vec<(i32, f64)> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document().cloned())
                .map(|d| {
                    (
                        d.get_i32("_id").unwrap_or(-1),
                        d.get_f64("d").unwrap_or(f64::NAN),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A legacy pair rides a `2d` index, and the distance is the planar
/// coordinate distance -- before this, KryptonDB answered the query with an
/// empty result set where mongod answers three documents.
#[test]
fn a_legacy_near_rides_a_2d_index() {
    let router = router();
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d" },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured, vec![(1, 0.0), (2, 1.0), (3, 1.0)], "{:?}", reply);
}

/// The operand and the index go together: a GeoJSON point rides a
/// `2dsphere` index, and a legacy pair rides a `2d` one (or a `2dsphere`
/// one with `spherical: true`).
#[test]
fn the_operand_and_the_index_go_together() {
    let router = router();
    let point = doc! { "type": "Point", "coordinates": [0.0, 0.0] };
    // A GeoJSON point on a `2d` index: no plan.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": point.clone(), "key": "loc", "distanceField": "d" },
    );
    // mongod 9.0.9's plan enumerator describes the query it could not plan,
    // then prints the aggregation's collation (`probe_geo_geonear.py` records
    // the same text from the server).
    assert_eq!(
        error_of(&reply),
        (291, "error enumerating plans for query: ns=t.l2dTree: GEONEAR  field=loc maxdist=1.79769e+308 isNearSphere=0\nSort: {}\nProj: {}\nCollation: { locale: \"simple\" }\n planner returned error :: caused by :: unable to find index for $geoNear query".to_string())
    );
    // A legacy pair on a `2dsphere` index: no plan, unless it is spherical.
    let reply = geo_near(
        &router,
        "s2ds",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (291, "error enumerating plans for query: ns=t.s2dsTree: GEONEAR  field=loc maxdist=1.79769e+308 isNearSphere=0\nSort: {}\nProj: {}\nCollation: { locale: \"simple\" }\n planner returned error :: caused by :: unable to find index for $geoNear query".to_string())
    );
    // A GeoJSON point on a `2dsphere` index: answered, in metres.
    let reply = geo_near(
        &router,
        "s2ds",
        doc! { "near": point, "key": "loc", "distanceField": "d" },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured[0], (1, 0.0), "{:?}", reply);
    assert_eq!(measured[1], (2, 111318.84502145034), "{:?}", reply);
    assert_eq!(measured[2], (3, 111318.84502145034), "{:?}", reply);
}

/// A spherical measurement is the S2 angle in radians, precise to the last
/// bit mongod prints.
#[test]
fn a_spherical_distance_is_the_s2_angle_in_radians() {
    let router = router();
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d",
        "spherical": true },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured[0], (1, 0.0), "{:?}", reply);
    assert_eq!(measured[1], (2, 0.017453292519943295), "{:?}", reply);
    assert_eq!(measured[2], (3, 0.017453292519943295), "{:?}", reply);
}

/// The bounds and the multiplier ride the same distance.
#[test]
fn the_bounds_and_the_multiplier_ride_the_same_distance() {
    let router = router();
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d",
        "maxDistance": 0.5 },
    );
    assert_eq!(distances(&reply), vec![(1, 0.0)], "{:?}", reply);
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d",
        "distanceMultiplier": 2.0 },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured, vec![(1, 0.0), (2, 2.0), (3, 2.0)], "{:?}", reply);
}

/// The stage's own shape: mongod's refusals, in mongod's order.
#[test]
fn the_stage_refuses_what_mongod_refuses() {
    let router = router();
    // A missing `near`.
    let reply = geo_near(&router, "l2d", doc! { "key": "loc", "distanceField": "d" });
    assert_eq!(
        error_of(&reply),
        (5860400, "$geoNear requires a 'near' argument".to_string()),
        "{:?}",
        reply
    );
    // A `near` that is not a point at all.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": 5, "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (
            5860401,
            "$geoNear requires near argument to be a GeoJSON object or a legacy point(array)"
                .to_string()
        ),
        "{:?}",
        reply
    );
    // A `key` that is not a string.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": 5, "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (
            14,
            "$geoNear parameter 'key' must be of type string but found type: int".to_string()
        ),
        "{:?}",
        reply
    );
    // A `distanceField` that is not a string.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": 5 },
    );
    assert_eq!(
        error_of(&reply),
        (
            16606,
            "$geoNear requires that the 'distanceField' option is a String".to_string()
        ),
        "{:?}",
        reply
    );
    // An `includeLocs` that is not a string.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d", "includeLocs": 5 },
    );
    assert_eq!(
        error_of(&reply),
        (
            16607,
            "$geoNear requires that 'includeLocs' option is a String".to_string()
        ),
        "{:?}",
        reply
    );
    // An argument mongod does not know.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d", "zzUnknown": 1 },
    );
    assert_eq!(
        error_of(&reply),
        (2, "Unknown argument to $geoNear: zzUnknown".to_string()),
        "{:?}",
        reply
    );
    // A collection with no geospatial index at all: the stage's `key` names a
    // field no index serves, which is the plan enumerator's sentence.
    let reply = geo_near(
        &router,
        "plain",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (291, "error enumerating plans for query: ns=t.plainTree: GEONEAR  field=loc maxdist=1.79769e+308 isNearSphere=0\nSort: {}\nProj: {}\nCollation: { locale: \"simple\" }\n planner returned error :: caused by :: unable to find index for $geoNear query".to_string()),
        "{:?}",
        reply
    );
}

/// The `near` operand of the stage: a legacy pair of two or three numbers,
/// a legacy {x, y} object, and a GeoJSON point -- and nothing else.
#[test]
fn the_operand_of_the_stage_is_mongods() {
    let router = router();
    // One number: refused, and the array is named.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [1.0], "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { 0: 1.0 }".to_string()
        ),
        "{:?}",
        reply
    );
    // Four numbers: refused, and every element is named.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [1.0, 2.0, 3.0, 4.0], "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }"
                .to_string()
        ),
        "{:?}",
        reply
    );
    // A GeoJSON point without coordinates: refused, and the document is named.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": { "type": "Point" }, "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (
            2,
            "invalid point provided to geo near query: { type: \"Point\" }".to_string()
        ),
        "{:?}",
        reply
    );
    // A legacy {x, y} object: answered, like the pair.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": { "x": 0.0, "y": 0.0 }, "key": "loc", "distanceField": "d" },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured, vec![(1, 0.0), (2, 1.0), (3, 1.0)], "{:?}", reply);
}

/// `spherical` is mongod's truthiness, not a boolean: only `false`, a zero
/// and `null` measure on the plane.
#[test]
fn a_spherical_that_is_not_a_boolean_is_still_spherical() {
    let router = router();
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d",
        "spherical": 5 },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured[1], (2, 0.017453292519943295), "{:?}", reply);
    // A zero measures on the plane.
    let reply = geo_near(
        &router,
        "l2d",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d",
        "spherical": 0 },
    );
    let mut measured = distances(&reply);
    measured.sort_by_key(|(id, _)| *id);
    assert_eq!(measured[1], (2, 1.0), "{:?}", reply);
}
