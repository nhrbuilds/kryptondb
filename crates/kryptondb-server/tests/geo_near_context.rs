//! The near family inside an aggregation: mongod 8.3.9's refusal.
//!
//! The near operators need a sort, and an aggregation cannot sort, so mongod
//! refuses a `$match` that carries `$near`, `$nearSphere` or `$geoNear`
//! (code 5626500). Before this, KryptonDB answered the query.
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

/// mongod's message, in full (the `operationfor` is mongod's own spelling).
const MESSAGE: &str = "$geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.";

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1, "loc": [0.0, 0.0] },
                doc! { "_id": 2, "loc": [1.0, 0.0] },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "c", &doc! { "loc": "2d" })
        .unwrap();
    Router::new(engine)
}

fn aggregate(router: &Router, pipeline: Vec<Document>) -> Document {
    router
        .handle(op(
            doc! { "aggregate": "c", "pipeline": pipeline, "cursor": {}, "$db": "t" },
        ))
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

/// Every near operator is refused, with mongod's code and message.
#[test]
fn the_near_family_is_refused_in_an_aggregation_match() {
    let router = router();
    for filter in [
        doc! { "loc": { "$near": [0.0, 0.0] } },
        doc! { "loc": { "$nearSphere": [0.0, 0.0] } },
        doc! { "loc": { "$geoNear": { "near": [0.0, 0.0], "key": "loc",
        "distanceField": "d" } } },
    ] {
        let reply = aggregate(&router, vec![doc! { "$match": filter }]);
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 5626500, "{:?}", reply);
        assert_eq!(msg, MESSAGE, "{:?}", reply);
    }
}

/// The refusal reaches every `$match` of the pipeline, at any depth.
#[test]
fn the_refusal_reaches_every_match_of_the_pipeline() {
    let router = router();
    let near = doc! { "loc": { "$near": [0.0, 0.0] } };
    for pipeline in [
        vec![doc! { "$match": { "$and": [near.clone()] } }],
        vec![doc! { "$facet": { "a": [{ "$match": near.clone() }] } }],
        vec![doc! { "$lookup": { "from": "c", "localField": "loc",
        "foreignField": "loc", "as": "x",
        "pipeline": [{ "$match": near.clone() }] } }],
        vec![doc! { "$unionWith": { "coll": "c",
        "pipeline": [{ "$match": near.clone() }] } }],
        vec![doc! { "$limit": 5 }, doc! { "$match": near.clone() }],
    ] {
        let reply = aggregate(&router, pipeline);
        let (code, msg) = error_of(&reply);
        assert_eq!(code, 5626500, "{:?}", reply);
        assert_eq!(msg, MESSAGE, "{:?}", reply);
    }
}

/// Only the near family is refused: `$geoWithin` needs no sort.
#[test]
fn a_geo_within_match_is_accepted() {
    let router = router();
    let reply = aggregate(
        &router,
        vec![doc! { "$match": { "loc": { "$geoWithin": { "$box": [[0.0, 0.0], [2.0, 2.0]] } } } }],
    );
    assert_eq!(error_of(&reply).0, -1, "{:?}", reply);
}

/// The refusal belongs to the AGGREGATION context: `count` and `distinct`
/// answer a near query, like mongod.
#[test]
fn count_and_distinct_still_answer_a_near_query() {
    let router = router();
    let count = router
        .handle(op(
            doc! { "count": "c", "query": { "loc": { "$near": [0.0, 0.0] } }, "$db": "t" },
        ))
        .body;
    assert_eq!(count.get_i32("n").unwrap_or(-1), 2, "{:?}", count);
    let distinct = router
        .handle(op(doc! { "distinct": "c", "key": "loc",
        "query": { "loc": { "$near": [0.0, 0.0] } }, "$db": "t" }))
        .body;
    assert!(distinct.get("values").is_some(), "{:?}", distinct);
}
