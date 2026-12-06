//! `$natural` with the near family: mongod 8.3.9's refusal.
//!
//! The two orders are exclusive: mongod refuses a `find` that sorts by
//! `$natural` and filters with the near family (code 2). The refusal comes
//! before the index rule -- a collection without a geospatial index answers
//! it too.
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
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": 1, "loc": [0.0, 0.0], "arr": [{ "loc": [0.0, 0.0] }] },
                doc! { "_id": 2, "loc": [1.0, 0.0], "arr": [{ "loc": [1.0, 0.0] }] },
            ],
        )
        .unwrap();
    engine
        .create_index("t", "c", &doc! { "loc": "2d" })
        .unwrap();
    Router::new(engine)
}

fn find(router: &Router, filter: Document, sort: Document) -> Document {
    router
        .handle(op(
            doc! { "find": "c", "filter": filter, "sort": sort, "$db": "t" },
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

/// The refusal is mongod's, in every form of the sort.
#[test]
fn a_natural_sort_with_the_near_family_is_refused() {
    let router = router();
    let expected = (
        2,
        "geoNear expression not allowed with $natural sort order".to_string(),
    );
    for filter in [
        doc! { "loc": { "$near": [0.0, 0.0] } },
        doc! { "loc": { "$nearSphere": [0.0, 0.0] } },
    ] {
        for sort in [doc! { "$natural": 1 }, doc! { "$natural": -1 }] {
            let reply = find(&router, filter.clone(), sort);
            assert_eq!(error_of(&reply), expected, "{:?}", reply);
        }
    }
    // A limit does not change it.
    let reply = router
        .handle(op(
            doc! { "find": "c", "filter": { "loc": { "$near": [0.0, 0.0] } },
            "sort": { "$natural": 1 }, "limit": 1, "$db": "t" },
        ))
        .body;
    assert_eq!(error_of(&reply), expected, "{:?}", reply);
}

/// The near operator inside a field's `$elemMatch` is a geospatial query
/// too, and mongod refuses it the same way.
#[test]
fn a_natural_sort_with_a_near_inside_an_elem_match_is_refused() {
    let router = router();
    let reply = router
        .handle(op(doc! { "find": "c",
        "filter": { "arr": { "$elemMatch": { "loc": { "$near": [0.0, 0.0] } } } },
        "sort": { "$natural": 1 }, "$db": "t" }))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            2,
            "geoNear expression not allowed with $natural sort order".to_string()
        )
    );
}

/// A `$natural` sort without the near family is answered, like mongod.
#[test]
fn a_natural_sort_without_the_near_family_is_answered() {
    let router = router();
    let reply = find(&router, doc! { "loc": [0.0, 0.0] }, doc! { "$natural": 1 });
    assert_eq!(error_of(&reply).0, -1, "{:?}", reply);
}

/// The refusal comes before the index rule: a collection without a
/// geospatial index answers it too.
#[test]
fn the_refusal_comes_before_the_index_rule() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "noidx", vec![doc! { "_id": 1, "loc": [0.0, 0.0] }])
        .unwrap();
    let router = Router::new(engine);
    let reply = router
        .handle(op(
            doc! { "find": "noidx", "filter": { "loc": { "$near": [0.0, 0.0] } },
            "sort": { "$natural": 1 }, "$db": "t" },
        ))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            2,
            "geoNear expression not allowed with $natural sort order".to_string()
        )
    );
}
