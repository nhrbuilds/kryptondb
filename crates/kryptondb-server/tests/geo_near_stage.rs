//! The `$geoNear` STAGE: the operand and the index it rides, mongod's rules.
//!
//! Every expected value here was produced by a real `mongod` 8.3.9 (the
//! reference server the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-06/geo-near-stage.md`.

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
    assert_eq!(
        error_of(&reply),
        (291, "unable to find index for $geoNear query".to_string())
    );
    // A legacy pair on a `2dsphere` index: no plan, unless it is spherical.
    let reply = geo_near(
        &router,
        "s2ds",
        doc! { "near": [0.0, 0.0], "key": "loc", "distanceField": "d" },
    );
    assert_eq!(
        error_of(&reply),
        (291, "unable to find index for $geoNear query".to_string())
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
