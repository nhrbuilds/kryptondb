//! The pipeline form of `$lookup` joins on one value when its first stage is
//! `{$match: {$expr: {$eq: [<field>, "$$var"]}}}`: that shape probes an index
//! built once over the foreign collection instead of re-reading and
//! re-filtering the whole collection for every local document.
//!
//! The probe only has to be a superset (a document that passes the equality
//! carries exactly that value) because the sub-pipeline still runs over the
//! candidates in full. These tests pin both halves: the answers stay identical
//! to the whole-collection path, and the shortcut is actually faster.

use std::sync::Arc;
use std::time::Instant;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &OpMsg) -> Vec<Document> {
    match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

/// `$lookup` over `foreign`, binding `let: {k: "$key"}` and running
/// `pipeline` — the fast path when it is the plain `$eq` and the
/// whole-collection path when the equality sits inside an `$and`.
fn lookup_with(pipeline: Vec<Document>) -> Document {
    doc! {
        "aggregate": "local",
        "pipeline": [{
            "$lookup": {
                "from": "foreign",
                "let": { "k": "$key" },
                "pipeline": pipeline,
                "as": "out",
            }
        }],
        "cursor": { "batchSize": 1000_i32 },
        "$db": "t",
    }
}

fn equalities(router: &Router) -> Vec<(i32, Vec<i32>)> {
    let batch = first_batch(&router.handle(op(lookup_with(vec![doc! {
        "$match": { "$expr": { "$eq": ["$k", "$$k"] } }
    }]))));
    let mut pairs = Vec::new();
    for d in batch {
        let id = d.get("_id").and_then(|v| v.as_i32()).unwrap_or_default();
        let mut joined: Vec<i32> = d
            .get("out")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_document())
                    .filter_map(|fd| fd.get("_id").and_then(|v| v.as_i32()))
                    .collect()
            })
            .unwrap_or_default();
        joined.sort_unstable();
        pairs.push((id, joined));
    }
    pairs.sort_by_key(|(id, _)| *id);
    pairs
}

fn seeded_router() -> Router {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents(
            "t",
            "foreign",
            vec![
                doc! { "_id": 1, "k": "a", "v": 10 },
                doc! { "_id": 2, "k": "b", "v": 20 },
                doc! { "_id": 3, "k": ["a", "b"], "v": 30 },
                doc! { "_id": 4, "v": 40 },
                doc! { "_id": 5, "k": Bson::Null, "v": 50 },
                doc! { "_id": 6, "k": 1, "v": 60 },
                doc! { "_id": 7, "k": 1.0, "v": 70 },
            ],
        )
        .unwrap();
    engine
        .insert_documents(
            "t",
            "local",
            vec![
                doc! { "_id": 1, "key": "a" },
                doc! { "_id": 2, "key": "b" },
                doc! { "_id": 3, "key": ["a"] },
                doc! { "_id": 4 },
                doc! { "_id": 5, "key": Bson::Null },
                doc! { "_id": 6, "key": 1 },
                doc! { "_id": 7, "key": 2 },
            ],
        )
        .unwrap();
    Router::new(engine)
}

/// The index probe's answers must equal the whole-collection path's for the
/// value shapes that make expression equality subtle: a missing field, an
/// explicit null, a scalar against an array field, a numeric compared across
/// BSON types, and a value no foreign document carries.
#[test]
fn the_equality_shortcut_answers_like_the_whole_collection_path() {
    let router = seeded_router();
    let shortcut = equalities(&router);
    let batch = first_batch(&router.handle(op(lookup_with(vec![doc! {
        "$match": { "$expr": { "$and": [{ "$eq": ["$k", "$$k"] }] } }
    }]))));
    let mut whole: Vec<(i32, Vec<i32>)> = Vec::new();
    for d in batch {
        let id = d.get("_id").and_then(|v| v.as_i32()).unwrap_or_default();
        let mut joined: Vec<i32> = d
            .get("out")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_document())
                    .filter_map(|fd| fd.get("_id").and_then(|v| v.as_i32()))
                    .collect()
            })
            .unwrap_or_default();
        joined.sort_unstable();
        whole.push((id, joined));
    }
    whole.sort_by_key(|(id, _)| *id);
    assert_eq!(shortcut, whole);

    let by_id = |id: i32| -> Vec<i32> {
        shortcut
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, j)| j.clone())
            .unwrap_or_default()
    };
    assert_eq!(by_id(1), vec![1]);
    assert_eq!(by_id(2), vec![2]);
    // An array-valued field is ONE value to `$eq`: ["a"] never equals "a".
    assert_eq!(by_id(3), Vec::<i32>::new());
    // 1 == 1.0, so the join crosses the numeric BSON types.
    assert_eq!(by_id(6), vec![6, 7]);
    assert_eq!(by_id(7), Vec::<i32>::new());
}

/// A second stage of the sub-pipeline still runs, and only over the joined
/// documents — the shortcut drops the `$match` it already applied only in the
/// sense that it runs the whole pipeline on the candidates, so a `$project`
/// after it keeps its meaning.
#[test]
fn stages_after_the_equality_still_run() {
    let router = seeded_router();
    let batch = first_batch(&router.handle(op(lookup_with(vec![
        doc! { "$match": { "$expr": { "$eq": ["$k", "$$k"] } } },
        doc! { "$project": { "_id": 0, "v": 1 } },
    ]))));
    let local6 = batch
        .iter()
        .find(|d| d.get("_id").and_then(|v| v.as_i32()) == Some(6))
        .expect("local 6");
    let out = local6.get("out").and_then(|v| v.as_array()).expect("out");
    assert_eq!(
        out,
        &vec![
            Bson::Document(doc! { "v": 60 }),
            Bson::Document(doc! { "v": 70 }),
        ]
    );
}

/// The shortcut has to be faster than re-reading the foreign collection per
/// local document; the whole-collection path is O(local x foreign) by
/// construction.
#[test]
fn the_equality_shortcut_scales_with_the_join_not_the_product() {
    let engine = Arc::new(Engine::new());
    let n: i32 = 400;
    engine
        .insert_documents(
            "t",
            "foreign",
            (0..n)
                .map(|i| doc! { "_id": i, "k": i % 100, "v": i })
                .collect(),
        )
        .unwrap();
    engine
        .insert_documents(
            "t",
            "local",
            (0..n).map(|i| doc! { "_id": i, "key": i % 100 }).collect(),
        )
        .unwrap();
    let router = Router::new(engine);

    let mut fast = std::time::Duration::MAX;
    let mut slow = std::time::Duration::MAX;
    for _ in 0..3 {
        let started = Instant::now();
        let batch = first_batch(&router.handle(op(lookup_with(vec![doc! {
            "$match": { "$expr": { "$eq": ["$k", "$$k"] } }
        }]))));
        assert_eq!(batch.len(), n as usize);
        fast = fast.min(started.elapsed());

        let started = Instant::now();
        let batch = first_batch(&router.handle(op(lookup_with(vec![doc! {
            "$match": { "$expr": { "$and": [{ "$eq": ["$k", "$$k"] }] } }
        }]))));
        assert_eq!(batch.len(), n as usize);
        slow = slow.min(started.elapsed());
    }
    println!(
        "pipeline $lookup: {:.1}ms indexed vs {:.1}ms whole-collection",
        fast.as_secs_f64() * 1000.0,
        slow.as_secs_f64() * 1000.0
    );
    assert!(
        fast < slow,
        "indexed join {fast:?} should beat the whole-collection scan {slow:?}"
    );
}
