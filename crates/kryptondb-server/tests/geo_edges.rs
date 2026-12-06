//! Geospatial edge cases, each pinned against a live mongod 8.3.9 (probe 19
//! and its follow-up): antimeridian wrap, pole polygons, caps wider than a
//! hemisphere, boundary touch, mongod's ring-validation messages, and the
//! point-vs-linestring asymmetry (vertices match, edge interiors do not).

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
    let r = router.handle(op(
        doc! { "insert": coll, "documents": docs, "$db": "geo19" },
    ));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
}

fn find(router: &Router, coll: &str, filter: Document) -> Document {
    router
        .handle(op(doc! { "find": coll, "filter": filter, "$db": "geo19" }))
        .body
}

fn ids(reply: &Document) -> Vec<i64> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document())
                .filter_map(|d| {
                    d.get_i64("_id")
                        .ok()
                        .or_else(|| d.get_i32("_id").ok().map(|i| i as i64))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn err_of(reply: &Document) -> (i32, String) {
    (
        reply.get("code").and_then(|v| v.as_i32()).unwrap_or(-1),
        reply.get_str("errmsg").unwrap_or_default().to_string(),
    )
}

fn seed_sphere(router: &Router) {
    insert(
        router,
        "sp",
        vec![
            doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [175, 0] } },
            doc! { "_id": 2, "loc": { "type": "Point", "coordinates": [-175, 0] } },
            doc! { "_id": 3, "loc": { "type": "Point", "coordinates": [160, 0] } },
            doc! { "_id": 4, "loc": { "type": "Point", "coordinates": [-160, 0] } },
            doc! { "_id": 5, "loc": { "type": "Point", "coordinates": [0, 89] } },
            doc! { "_id": 6, "loc": { "type": "Point", "coordinates": [0, 70] } },
            doc! { "_id": 7, "loc": { "type": "Point", "coordinates": [100, 0] } },
            doc! { "_id": 8, "loc": { "type": "Point", "coordinates": [-150, 0] } },
            doc! { "_id": 9, "loc": { "type": "Point", "coordinates": [0, -85] } },
            doc! { "_id": 10, "loc": { "type": "Point", "coordinates": [0, 90] } },
            doc! { "_id": 11, "loc": { "type": "Point", "coordinates": [174, 0] } },
            doc! { "_id": 12, "loc": { "type": "Point", "coordinates": [176, 0] } },
        ],
    );
    let r = router.handle(op(doc! {
        "createIndexes": "sp", "indexes": [{ "key": { "loc": "2dsphere" }, "name": "loc_2dsphere" }], "$db": "geo19",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
}

// The 20° band across the antimeridian: BOTH windings of the ring select the
// band, mongod normalizes every ring to the smaller region it bounds.
#[test]
fn antimeridian_band_both_windings() {
    let router = router();
    seed_sphere(&router);
    let band_a = {
        let coords = vec![
            doc! { "type": "Polygon", "coordinates": [[ [170, -10], [170, 10], [-170, 10], [-170, -10], [170, -10] ]] },
        ];
        coords
    };
    let complement = doc! { "type": "Polygon", "coordinates": [[ [170, -10], [-170, -10], [-170, 10], [170, 10], [170, -10] ]] };
    for poly in [band_a[0].clone(), complement] {
        let r = find(
            &router,
            "sp",
            doc! { "loc": { "$geoWithin": { "$geometry": poly.clone() } } },
        );
        assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{poly:?}: {r:?}");
        // mongod's probe run saw only seeds 1-10 ([1,2]); 11/12 sit inside
        // the band too (174/176 in [170,190]).
        assert_eq!(
            ids(&r),
            vec![1, 2, 11, 12],
            "winding must not matter: {poly:?}"
        );
        let r = find(
            &router,
            "sp",
            doc! { "loc": { "$geoIntersects": { "$geometry": poly } } },
        );
        assert_eq!(ids(&r), vec![1, 2, 11, 12]);
    }
}

// A cap wider than a hemisphere ($centerSphere radius 2.1 rad) and a ring
// around the north pole both behave like mongod.
#[test]
fn big_caps_and_pole_rings() {
    let router = router();
    seed_sphere(&router);
    // 2.1 rad (~120°) around [0,0]: 100,0 in (1.75 rad); -150,0 out (2.62).
    let r = find(
        &router,
        "sp",
        doc! { "loc": { "$geoWithin": { "$centerSphere": [[0, 0], 2.1] } } },
    );
    assert_eq!(ids(&r), vec![5, 6, 7, 9, 10], "{r:?}");
    // Tiny cap on the pole: 89 and 90 in.
    let r = find(
        &router,
        "sp",
        doc! { "loc": { "$geoWithin": { "$centerSphere": [[0, 89.5], 0.02] } } },
    );
    assert_eq!(ids(&r), vec![5, 10], "{r:?}");
    // A triangle at lat 80 all the way around contains the pole.
    let r = find(
        &router,
        "sp",
        doc! { "loc": { "$geoWithin": { "$geometry": { "type": "Polygon", "coordinates": [[ [0, 80], [120, 80], [-120, 80], [0, 80] ]] } } } },
    );
    assert_eq!(ids(&r), vec![5, 10], "{r:?}");
}

// Boundary touch: a point exactly ON a polygon edge is inside ($geoWithin)
// and intersects ($geoIntersects), like mongod.
#[test]
fn boundary_touch_is_inclusive() {
    let router = router();
    seed_sphere(&router);
    let box10 = doc! { "type": "Polygon", "coordinates": [[ [174, -5], [176, -5], [176, 5], [174, 5], [174, -5] ]] };
    // 1=[175,0] interior; 11=[174,0] west edge; 12=[176,0] east edge.
    for (pred, boxdoc) in [
        ("$geoWithin", box10.clone()),
        ("$geoIntersects", box10.clone()),
    ] {
        let r = find(
            &router,
            "sp",
            doc! { "loc": { pred: { "$geometry": boxdoc.clone() } } },
        );
        assert_eq!(ids(&r), vec![1, 11, 12], "{pred}: {r:?}");
    }
    // A point on a polygon edge interior also intersects (follow-up probe).
    insert(
        &router,
        "sp2",
        vec![
            doc! { "_id": 5, "loc": { "type": "Point", "coordinates": [105, -5] } },
            doc! { "_id": 6, "loc": { "type": "Point", "coordinates": [100, -5] } },
        ],
    );
    let r = router.handle(op(doc! {
        "createIndexes": "sp2", "indexes": [{ "key": { "loc": "2dsphere" }, "name": "l" }], "$db": "geo19",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)));
    let poly = doc! { "type": "Polygon", "coordinates": [[ [100, -5], [110, -5], [110, 5], [100, 5], [100, -5] ]] };
    let r = find(
        &router,
        "sp2",
        doc! { "loc": { "$geoIntersects": { "$geometry": poly.clone() } } },
    );
    assert_eq!(
        ids(&r),
        vec![5, 6],
        "edge interior and vertex both match: {r:?}"
    );
    let r = find(
        &router,
        "sp2",
        doc! { "loc": { "$geoWithin": { "$geometry": poly } } },
    );
    assert_eq!(ids(&r), vec![5, 6]);
}

// Point vs linestring: ONLY vertices match, a point strictly inside an edge
// is a degenerate crossing mongod does not count (probes 19/19b).
#[test]
fn point_vs_line_is_vertex_only() {
    let router = router();
    insert(
        &router,
        "sl",
        vec![
            doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [170, 0] } },
            doc! { "_id": 2, "loc": { "type": "Point", "coordinates": [160, 0] } },
            doc! { "_id": 3, "loc": { "type": "Point", "coordinates": [180, 0] } },
            doc! { "_id": 4, "loc": { "type": "Point", "coordinates": [175, 0] } },
        ],
    );
    let r = router.handle(op(doc! {
        "createIndexes": "sl", "indexes": [{ "key": { "loc": "2dsphere" }, "name": "l" }], "$db": "geo19",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)));
    let line = doc! { "type": "LineString", "coordinates": [[160, 0], [180, 0]] };
    let r = find(
        &router,
        "sl",
        doc! { "loc": { "$geoIntersects": { "$geometry": line.clone() } } },
    );
    assert_eq!(ids(&r), vec![2, 3], "endpoints only: {r:?}");
    // The seam-crossing line from probe 19: only the endpoint 174 matched.
    insert(
        &router,
        "sp_x",
        vec![doc! { "_id": 11, "loc": { "type": "Point", "coordinates": [174, 0] } }],
    );
    let r = router.handle(op(doc! {
        "createIndexes": "sp_x", "indexes": [{ "key": { "loc": "2dsphere" }, "name": "l" }], "$db": "geo19",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)));
    let seam = doc! { "type": "LineString", "coordinates": [[174, 0], [-174, 0]] };
    let r = find(
        &router,
        "sp_x",
        doc! { "loc": { "$geoIntersects": { "$geometry": seam } } },
    );
    assert_eq!(ids(&r), vec![11], "{r:?}");
    // Interior points never match. (Probe 19 showed ONE interior point
    // matching, the exact-symmetric midpoint of [100,5]-[100,-5], but the
    // follow-up matrix proved that is an S2 floating-point fluke: the equally
    // interior [90,0] on [90,10]-[90,-10] and both equator midpoints were
    // rejected. Vertex-only is the rule.)
    let vline = doc! { "type": "LineString", "coordinates": [[100, 5], [100, -5]] };
    let r = find(
        &router,
        "sp",
        doc! { "loc": { "$geoIntersects": { "$geometry": vline } } },
    );
    assert!(
        ids(&r).is_empty(),
        "interior of an edge is not a match: {r:?}"
    );
}

// $near and $geoNear wrap the antimeridian: from [179,0], the ±175/174/176
// points are all within 800 km, and spherical distances match mongod's
// (R = 6378100).
#[test]
fn near_wraps_the_antimeridian() {
    let router = router();
    seed_sphere(&router);
    let r = find(
        &router,
        "sp",
        doc! { "loc": { "$near": { "$geometry": { "type": "Point", "coordinates": [179, 0] }, "$maxDistance": 800000.0 } } },
    );
    // The results come back by distance, like mongod's: 176 is 3° away,
    // 175 and 174 are 4° and 5°, and -175 is 6° across the seam.
    assert_eq!(ids(&r), vec![12, 1, 11, 2], "{r:?}");
    // $geoNear distances: 176→3°, 175→4°, 174→5°, -175→6° across the seam.
    let r = router.handle(op(doc! {
        "aggregate": "sp",
        "pipeline": [
            { "$geoNear": { "near": { "type": "Point", "coordinates": [179, 0] }, "distanceField": "d", "spherical": true } },
            { "$limit": 4 },
            { "$project": { "_id": 1, "d": 1 } },
        ],
        "$db": "geo19",
    }));
    let rows = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect::<Vec<_>>();
    let got: Vec<(i64, f64)> = rows
        .iter()
        .map(|d| (d.get_i32("_id").unwrap() as i64, d.get_f64("d").unwrap()))
        .collect();
    let expect = [(12, 333956.5), (1, 445275.4), (11, 556594.2), (2, 667913.1)];
    for ((id, d), (eid, ed)) in got.iter().zip(expect.iter()) {
        assert_eq!(id, eid);
        assert!((d - ed).abs() < 1.0, "distance {id}: {d} vs {ed}");
    }
    // Pole distances: [0,89] is 111318.845 m from [0,90] (mongod's radius).
    let r = router.handle(op(doc! {
        "aggregate": "sp",
        "pipeline": [
            { "$geoNear": { "near": { "type": "Point", "coordinates": [0, 90] }, "distanceField": "d", "spherical": true, "query": { "_id": 5 } } },
            { "$project": { "d": 1 } },
        ],
        "$db": "geo19",
    }));
    let rows = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1, "{:?}", r.body);
    let d = rows[0].get_f64("d").unwrap();
    assert!((d - 111318.845).abs() < 0.5, "1° at the pole: {d}");
}

// The `2d` index stays FLAT: the same band polygon on a plane encloses the
// points between -170..170, no seam wrap, $centerSphere uses radians as plain
// units, and $near is planar (probe 19).
#[test]
fn two_d_index_stays_flat() {
    let router = router();
    insert(
        &router,
        "pl",
        vec![
            doc! { "_id": 1, "loc": [175, 0] },
            doc! { "_id": 2, "loc": [-175, 0] },
            doc! { "_id": 3, "loc": [160, 0] },
            doc! { "_id": 4, "loc": [-160, 0] },
        ],
    );
    let r = router.handle(op(doc! {
        "createIndexes": "pl", "indexes": [{ "key": { "loc": "2d" }, "name": "l" }], "$db": "geo19",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)));
    // The band ring on a flat plane is the rectangle x in [-170,170].
    let r = find(
        &router,
        "pl",
        doc! { "loc": { "$geoWithin": { "$polygon": [[170, -10], [170, 10], [-170, 10], [-170, -10]] } } },
    );
    assert_eq!(ids(&r), vec![3, 4], "{r:?}");
    // $centerSphere on 2d: radius is plain distance units (2.1 units matches
    // nothing 160+ units away).
    let r = find(
        &router,
        "pl",
        doc! { "loc": { "$geoWithin": { "$centerSphere": [[0, 0], 2.1] } } },
    );
    assert!(ids(&r).is_empty(), "{r:?}");
    let r = find(
        &router,
        "pl",
        doc! { "loc": { "$geoWithin": { "$box": [[-176, -1], [176, 1]] } } },
    );
    assert_eq!(ids(&r), vec![1, 2, 3, 4], "{r:?}");
    let r = find(
        &router,
        "pl",
        doc! { "loc": { "$geoWithin": { "$center": [[175, 0], 6] } } },
    );
    assert_eq!(ids(&r), vec![1], "{r:?}");
    let r = find(
        &router,
        "pl",
        doc! { "loc": { "$near": [-175, 0], "$maxDistance": 20.0 } },
    );
    assert_eq!(ids(&r), vec![2, 4], "flat: 175 is 350 away, not 10: {r:?}");
}

// mongod's ring validation, exact messages (probe 19): unclosed rings, fewer
// than 3 distinct vertices, and self-crossing rings are all BadValue 2.
#[test]
fn ring_validation_matches_mongod() {
    let router = router();
    seed_sphere(&router);
    let q = |geom: Document| {
        let r = find(
            &router,
            "sp",
            doc! { "loc": { "$geoWithin": { "$geometry": geom } } },
        );
        err_of(&r)
    };
    let (code, msg) = q(doc! { "type": "Polygon", "coordinates": [[[0, 0], [10, 0], [0, 0]]] });
    assert_eq!(code, 2, "{msg}");
    assert_eq!(msg, "Loop must have at least 3 different vertices, 2 unique vertices were provided: [ [ 0, 0 ], [ 10, 0 ], [ 0, 0 ] ]");
    let (code, msg) = q(
        doc! { "type": "Polygon", "coordinates": [[[0, 0], [10, 10], [10, 0], [0, 10], [0, 0]]] },
    );
    assert_eq!(code, 2, "{msg}");
    assert_eq!(msg, "Loop is not valid: [ [ 0, 0 ], [ 10, 10 ], [ 10, 0 ], [ 0, 10 ], [ 0, 0 ] ] Edges 0 and 2 cross. Edge locations in degrees: [0.0000000, 0.0000000]-[10.0000000, 10.0000000] and [0.0000000, 10.0000000]-[10.0000000, 0.0000000]");
    let (code, msg) =
        q(doc! { "type": "Polygon", "coordinates": [[[0, 0], [10, 0], [10, 10], [0, 10]]] });
    assert_eq!(code, 2, "{msg}");
    assert_eq!(msg, "Loop is not closed, first vertex does not equal last vertex: [ [ 0, 0 ], [ 10, 0 ], [ 10, 10 ], [ 0, 10 ] ]");
    // Out-of-bounds longitude (follow-up probe).
    let (code, _msg) = q(doc! { "type": "LineString", "coordinates": [[90, 0], [190, 0]] });
    assert_eq!(code, 2);
}
