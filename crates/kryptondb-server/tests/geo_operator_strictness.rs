//! The geo operator documents: the refusals mongod 9.0.9 implements.
//!
//! Every expected value here was produced by a real `mongod` 9.0.9 (the
//! reference server the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-13/strictness-matrix-raw.txt`.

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

fn count(router: &Router, coll: &str, filter: Document) -> Document {
    router
        .handle(op(doc! { "count": coll, "query": filter, "$db": "t" }))
        .body
}

fn distinct(router: &Router, coll: &str, key: &str, filter: Document) -> Document {
    router
        .handle(op(
            doc! { "distinct": coll, "key": key, "query": filter, "$db": "t" },
        ))
        .body
}

fn aggregate(router: &Router, coll: &str, filter: Document) -> Document {
    router
        .handle(op(doc! {
            "aggregate": coll,
            "pipeline": [{ "$match": filter }],
            "cursor": {},
            "$db": "t",
        }))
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

/// The shape's extra field is refused in EVERY path, like mongod's:
/// find, count, distinct, `$and`, `$not`, `$elemMatch` and aggregate all
/// answer "can't parse extra field: $bogus: 1".
#[test]
fn a_geo_shape_takes_no_sibling_in_every_path() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "arr": [doc! { "loc": [0.0, 0.0] }] }],
    );
    index(&router, "t", "2d");
    let shape = doc! { "$geoWithin": polygon(), "$bogus": 1 };
    for filter in [
        doc! { "loc": shape.clone() },
        doc! { "arr": { "$elemMatch": { "loc": shape.clone() } } },
        doc! { "loc": { "$not": shape.clone() } },
        doc! { "$and": [doc! { "loc": shape.clone() }] },
    ] {
        let reply = find(&router, "t", filter);
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 2, "{:?}", reply);
        assert_eq!(msg, "can't parse extra field: $bogus: 1", "{:?}", reply);
    }
    for reply in [
        count(&router, "t", doc! { "loc": shape.clone() }),
        distinct(&router, "t", "loc", doc! { "loc": shape.clone() }),
        aggregate(&router, "t", doc! { "loc": shape.clone() }),
    ] {
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 2, "{:?}", reply);
        assert_eq!(msg, "can't parse extra field: $bogus: 1", "{:?}", reply);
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
