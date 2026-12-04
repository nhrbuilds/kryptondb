//! The streaming head with a `$project` in front of the `$group`.
//!
//! The head evaluates the projection over the record's BYTES, so the record
//! is never materialized, and the group reads the projected fields. The
//! answers must be the answers the ordinary `$project` + `$group` stages
//! give, for every shape the head accepts and for the shapes it declines.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn corpus() -> Vec<Document> {
    (0..12)
        .map(|i| {
            doc! {
                "_id": i,
                "g": i % 4,
                "s": format!("user{i}"),
                "n": i * 3,
            }
        })
        .collect()
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", corpus()).unwrap();
    Router::new(e)
}

fn aggregate(r: &Router, pipeline: Vec<Document>) -> Vec<Document> {
    let resp = r
        .handle(op(doc! {
            "aggregate": "c", "pipeline": pipeline, "cursor": {}, "$db": "t",
        }))
        .body;
    match resp.get("cursor").and_then(|v| v.as_document()) {
        Some(c) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        None => vec![],
    }
}

/// The groups, as (key, count) pairs, sorted: the order the group stage
/// answers in is not the order the keys were first seen in.
fn groups(docs: &[Document]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = docs
        .iter()
        .map(|d| {
            let key = match d.get("_id") {
                Some(Bson::Int32(v)) => *v as i64,
                Some(Bson::Int64(v)) => *v,
                other => panic!("no group key in {:?}", other),
            };
            let n = match d.get("n") {
                Some(Bson::Int32(v)) => *v as i64,
                Some(Bson::Int64(v)) => *v,
                other => panic!("no count in {:?}", other),
            };
            (key, n)
        })
        .collect();
    out.sort_unstable();
    out
}

/// A computed projection in front of the group: the head evaluates the
/// expression over the record's bytes.
#[test]
fn a_computed_projection_head_groups_the_projected_field() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$match": { "n": { "$gte": 9i32 } } },
            doc! { "$project": { "bucket": { "$mod": [ "$n", 4i32 ] }, "_id": 0i32 } },
            doc! { "$group": { "_id": "$bucket", "n": { "$sum": 1i32 } } },
        ],
    );
    assert_eq!(groups(&out), vec![(0, 2), (1, 3), (2, 2), (3, 2)]);
}

/// A carried-through projection in front of the group.
#[test]
fn an_inclusion_projection_head_groups_the_carried_field() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$match": { "n": { "$gte": 9i32 } } },
            doc! { "$project": { "g": 1i32, "_id": 0i32 } },
            doc! { "$group": { "_id": "$g", "n": { "$sum": 1i32 } } },
        ],
    );
    assert_eq!(groups(&out), vec![(0, 2), (1, 2), (2, 2), (3, 3)]);
}

/// The head without a `$match`: the whole collection is projected.
#[test]
fn a_projection_head_without_a_match_groups_every_record() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$project": { "bucket": { "$mod": [ "$n", 4i32 ] }, "_id": 0i32 } },
            doc! { "$group": { "_id": "$bucket", "n": { "$sum": 1i32 } } },
        ],
    );
    assert_eq!(groups(&out), vec![(0, 3), (1, 3), (2, 3), (3, 3)]);
}

/// A projection the head declines (a bare field path) must still be
/// answered by the ordinary stage.
#[test]
fn a_projection_the_head_declines_is_answered_by_the_stage() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$match": { "n": { "$gte": 9i32 } } },
            doc! { "$project": { "g2": "$g", "_id": 0i32 } },
            doc! { "$group": { "_id": "$g2", "n": { "$sum": 1i32 } } },
        ],
    );
    assert_eq!(groups(&out), vec![(0, 2), (1, 2), (2, 2), (3, 3)]);
}

/// The group's own expression over the projected field.
#[test]
fn a_group_expression_over_a_projected_field_is_answered() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$match": { "n": { "$gte": 9i32 } } },
            doc! { "$project": { "bucket": { "$mod": [ "$n", 4i32 ] }, "_id": 0i32 } },
            doc! { "$group": { "_id": { "$multiply": [ "$bucket", 10i32 ] }, "n": { "$sum": 1i32 } } },
        ],
    );
    assert_eq!(groups(&out), vec![(0, 2), (10, 3), (20, 2), (30, 2)]);
}

/// A `$count` accumulator reads no value at all: a projected source
/// (which has no document behind it) answers it too.
#[test]
fn a_count_accumulator_over_a_projected_source_is_answered() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$match": { "n": { "$gte": 9i32 } } },
            doc! { "$project": { "bucket": { "$mod": [ "$n", 4i32 ] }, "_id": 0i32 } },
            doc! { "$group": { "_id": "$bucket", "n": { "$count": {} } } },
        ],
    );
    assert_eq!(groups(&out), vec![(0, 2), (1, 3), (2, 2), (3, 2)]);
}

/// The projection keeps `_id` unless the spec excludes it, and the group
/// can key on it.
#[test]
fn a_projection_keeps_the_id_unless_it_is_excluded() {
    let r = router();
    let out = aggregate(
        &r,
        vec![
            doc! { "$match": { "n": { "$gte": 30i32 } } },
            doc! { "$project": { "g": 1i32 } },
            doc! { "$group": { "_id": "$_id", "n": { "$sum": 1i32 } } },
        ],
    );
    assert_eq!(groups(&out), vec![(10, 1), (11, 1)]);
}
