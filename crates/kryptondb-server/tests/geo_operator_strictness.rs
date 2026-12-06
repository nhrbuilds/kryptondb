//! The geo operator documents: the refusals mongod 8.3.9 implements.
//!
//! Every expected value here was produced by a real `mongod` 8.3.9 (the
//! reference server the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-06/strictness-matrix.md`.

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

fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    let msg = reply.get_str("errmsg").unwrap_or_default().to_string();
    (code, msg)
}

fn index(router: &Router, coll: &str, index_type: &str) {
    router.handle(op(doc! {
        "createIndexes": coll,
        "indexes": [{ "key": { "loc": index_type }, "name": "loc" }],
        "$db": "t",
    }));
}

fn polygon() -> Document {
    doc! { "type": "Polygon",
    "coordinates": [[[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]]] }
}

/// The distance bounds are ARGUMENTS of `$near`/`$nearSphere`, not
/// operators of their own: a standalone one is mongod's "unknown operator".
#[test]
fn a_standalone_distance_bound_is_refused() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "loc": [0.0, 0.0] }]);
    index(&router, "t", "2d");
    for (bound, message) in [
        ("$minDistance", "unknown operator: $minDistance"),
        ("$maxDistance", "unknown operator: $maxDistance"),
    ] {
        let reply = find(&router, "t", doc! { "loc": { bound: 1 } });
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 2, "{:?}", reply);
        assert_eq!(msg, message, "{:?}", reply);
    }
}

/// A `$geoWithin`/`$geoIntersects` shape takes no sibling: mongod's
/// "can't parse extra field".
#[test]
fn a_geo_shape_takes_no_sibling() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "loc": [0.0, 0.0] }]);
    index(&router, "t", "2d");
    for operator in ["$geoWithin", "$geoIntersects"] {
        for (sibling, message) in [
            ("$maxDistance", "can't parse extra field: $maxDistance: 1"),
            ("$minDistance", "can't parse extra field: $minDistance: 1"),
            ("zzUnknown", "can't parse extra field: zzUnknown: 1"),
        ] {
            let reply = find(
                &router,
                "t",
                doc! { "loc": { operator: polygon(), sibling: 1 } },
            );
            let (code, msg) = error_of(&reply);
            assert_eq!(code, 2, "{:?}", reply);
            assert_eq!(msg, message, "{:?}", reply);
        }
    }
}

/// A misspelled option inside the `$near`/`$nearSphere` operand is
/// refused: without it the bound would be IGNORED, and the answer would be
/// a different set of documents.
#[test]
fn a_misspelled_operand_option_is_refused() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "loc": { "type": "Point", "coordinates": [0.0, 0.0] } }],
    );
    index(&router, "t", "2dsphere");
    let origin = doc! { "type": "Point", "coordinates": [0.0, 0.0] };
    for operator in ["$near", "$nearSphere"] {
        let reply = find(
            &router,
            "t",
            doc! { "loc": { operator: { "$geometry": origin.clone(), "maxDistance": 1 } } },
        );
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 2, "{:?}", reply);
        assert_eq!(
            msg, "invalid argument in geo near query: maxDistance",
            "{:?}",
            reply
        );
    }
}
