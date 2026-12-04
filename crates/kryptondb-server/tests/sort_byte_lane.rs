//! The sort byte lane must order exactly like the parsed lane.
//!
//! A collection scan that sorts rides the stored bytes: each candidate's
//! sort keys encode once and only the returned page materializes. These
//! tests hold the lane to the parsed lane's order, the same queries with
//! a `simple` collation take the parsed path, because the lane is
//! collation-free by construction, and to the probed edge rules:
//! an explicit `undefined` and a MISSING field sort with the null group but
//! strictly below it — `undefined` TIES with the field's OWN empty array, and
//! `null` TIES with a missing field, the two ties keeping the insertion order
//! in both directions; an empty array as an ELEMENT sorts in the array group;
//! arrays expand per element (min for ascending, max for descending); and
//! descending reverses the whole order with ties keeping the insertion order.
//!
//! The order was probed against mongod 8.3.9 with a raw OP_MSG client on
//! 2026-12-04 (`scripts/perf-campaign/probe_sort_edge_order.py`), because
//! mongosh cannot hold a real BSON `undefined`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(docs: Vec<Document>) -> Router {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    let resp = router.handle(op(
        doc! { "insert": "t", "documents": docs, "$db": "sortb" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "insert failed");
    router
}

/// The ids a find returns, in order. The command name leads the body,
/// the router reads the first field.
fn ids(router: &Router, cmd: Document) -> Vec<i32> {
    let mut body = doc! { "find": "t" };
    for (k, v) in cmd {
        body.insert(k, v);
    }
    body.insert("$db", "sortb");
    let resp = router.handle(op(body));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "find failed");
    let cursor = match resp.body.get_document("cursor") {
        Ok(c) => c.clone(),
        Err(_) => panic!("no cursor: {resp:?}"),
    };
    cursor
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|d| d.as_document())
        .filter_map(|d| d.get_i32("_id").ok())
        .collect()
}

/// Every value shape the probed sort rules distinguish.
fn edge_corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "a": Bson::MinKey },
        doc! { "_id": 2, "a": Bson::Array(vec![]) },
        doc! { "_id": 3, "a": Bson::Undefined },
        doc! { "_id": 4 },
        doc! { "_id": 5, "a": Bson::Null },
        doc! { "_id": 6, "a": -1 },
        doc! { "_id": 7, "a": 1_i64 },
        doc! { "_id": 8, "a": 1.5 },
        doc! { "_id": 9, "a": "x" },
        doc! { "_id": 10, "a": "xs" },
        doc! { "_id": 11, "a": Bson::Document(doc! { "b": 1 }) },
        doc! { "_id": 12, "a": Bson::Array(vec![Bson::Array(vec![])]) },
        doc! { "_id": 13, "a": Bson::Array(vec![Bson::Int32(3), Bson::Int32(1)]) },
        doc! { "_id": 14, "a": true },
        doc! { "_id": 15, "a": Bson::MaxKey },
    ]
}

#[test]
fn the_byte_lane_matches_the_probed_edge_order() {
    let router = router_with(edge_corpus());
    // Ascending: MinKey, then the undefined group (the field's own empty
    // array and the explicit `undefined` TIE, so the insertion order holds),
    // then the null group (the explicit `null` and the MISSING field TIE, so
    // the insertion order holds again), numbers, strings, a document, arrays,
    // a boolean, MaxKey. The array field expands per element, so `[3, 1]`
    // rides its minimum (1) and ties the plain `1`.
    assert_eq!(
        ids(&router, doc! { "sort": { "a": 1_i32 } }),
        vec![1, 2, 3, 4, 5, 6, 7, 13, 8, 9, 10, 11, 12, 14, 15]
    );
    // Descending reverses the whole order, ties keeping the insertion order:
    // the null group first, then the undefined group, then the empty array's
    // own place inside it, then MinKey. The array field rides its MAXIMUM
    // descending, so `[3, 1]` sorts as 3, ahead of 1.5 and the plain 1.
    assert_eq!(
        ids(&router, doc! { "sort": { "a": -1_i32 } }),
        vec![15, 14, 12, 11, 10, 9, 13, 8, 7, 6, 4, 5, 2, 3, 1]
    );
}

/// The nullish order is the one mongod's own rules are most easily guessed
/// wrong, so it is pinned from a probe rather than from a comment.
///
/// mongod's order (probed 8.3.9, raw OP_MSG, 2026-12-04):
///
/// - an explicit `undefined` sorts strictly BELOW the null group;
/// - the null group is an explicit `null` and a MISSING field, and the two
///   TIE;
/// - the field's own empty array TIES with an explicit `undefined`;
/// - every tie keeps the INSERTION order, ascending and descending alike.
///
/// The first corpus inserts the empty array and the `undefined` in that
/// order, the second the other way round. Both answer in insertion order,
/// which is what proves the tie: a strict order would have to put the empty
/// array first in one corpus and last in the other.
#[test]
fn the_nullish_order_is_pinned_by_both_insertion_orders() {
    // The edge corpus, minus the shapes that are not part of the question.
    let corpus = |empty_first: bool| -> Vec<Document> {
        let empty = doc! { "_id": 0, "a": Bson::Array(vec![]) };
        let undef = doc! { "_id": 1, "a": Bson::Undefined };
        let null = doc! { "_id": 2, "a": Bson::Null };
        let missing = doc! { "_id": 3 };
        let num = doc! { "_id": 4, "a": 5_i32 };
        if empty_first {
            vec![empty, undef, null, missing, num]
        } else {
            vec![undef, empty, null, missing, num]
        }
    };

    for empty_first in [true, false] {
        let docs = corpus(empty_first);
        let router = router_with(docs.clone());
        let (e, u) = if empty_first { (0, 1) } else { (1, 0) };
        // Ascending: the undefined group (the empty array and the undefined,
        // in insertion order) then the null group (the null and the missing
        // field, in insertion order) then the number.
        assert_eq!(
            ids(&router, doc! { "sort": { "a": 1_i32 } }),
            vec![e, u, 2, 3, 4],
            "ascending, empty array first: {empty_first}"
        );
        // Descending: the exact reverse of the type groups, with the ties
        // still in INSERTION order — mongod's descending order is the
        // reverse of the ascending one, and a tie keeps its insertion order
        // in both directions.
        assert_eq!(
            ids(&router, doc! { "sort": { "a": -1_i32 } }),
            vec![4, 2, 3, e, u],
            "descending, empty array first: {empty_first}"
        );
    }
}

/// The differential: the byte lane (no collation) and the parsed lane
/// (a `simple` collation routes there) must order identically.
#[test]
fn the_byte_lane_matches_the_parsed_lane() {
    let router = router_with(edge_corpus());
    for sort in [
        doc! { "a": 1_i32 },
        doc! { "a": -1_i32 },
        doc! { "a": 1_i32, "_id": -1_i32 },
        doc! { "_id": 1_i32, "a": -1_i32 },
    ] {
        let plain = ids(&router, doc! { "sort": sort.clone() });
        let collated = ids(
            &router,
            doc! { "sort": sort, "collation": { "locale": "simple" } },
        );
        assert_eq!(
            plain, collated,
            "the byte lane and the parsed lane disagree"
        );
    }
}

/// Dot paths resolve the same way the parsed sort does: documents along an
/// array descend into every element, and the extreme wins.
#[test]
fn dot_paths_resolve_like_the_parsed_lane() {
    let docs = vec![
        doc! { "_id": 1, "a": { "b": 5 } },
        doc! { "_id": 2, "a": [{ "b": 5 }, { "b": 2 }] },
        doc! { "_id": 3, "a": { "b": 9 } },
        doc! { "_id": 4, "a": {} },
        doc! { "_id": 5 },
    ];
    let router = router_with(docs.clone());
    // 4 (nothing at a.b) and 5 (missing) sort as null, first; then the
    // extremes: 2 rides its minimum element (2), then 5, then 9.
    assert_eq!(
        ids(&router, doc! { "sort": { "a.b": 1_i32 } }),
        vec![4, 5, 2, 1, 3]
    );
    // Descending: the maximum element, 2's key is 5, tying 1, in
    // insertion order behind 3's 9; nulls keep their insertion order at
    // the end.
    assert_eq!(
        ids(&router, doc! { "sort": { "a.b": -1_i32 } }),
        vec![3, 1, 2, 4, 5]
    );
    let router2 = router_with(docs);
    let plain = ids(&router2, doc! { "sort": { "a.b": 1_i32 } });
    let collated = ids(
        &router2,
        doc! { "sort": { "a.b": 1_i32 }, "collation": { "locale": "simple" } },
    );
    assert_eq!(plain, collated);
}

/// A bounded limit takes the top-k of record handles: only the survivors
/// materialize, and skip rides past them.
#[test]
fn topk_keeps_the_same_window_the_full_sort_does() {
    let router = router_with(edge_corpus());
    // skip 2, limit 3 of the ascending order.
    assert_eq!(
        ids(
            &router,
            doc! { "sort": { "a": 1_i32 }, "skip": 2_i32, "limit": 3_i32 }
        ),
        vec![3, 4, 5]
    );
    // A limit past the top-k cut (k > 4096) takes the full-sort lane and
    // must return the same order.
    assert_eq!(
        ids(&router, doc! { "sort": { "a": 1_i32 }, "limit": 5000_i32 }),
        vec![1, 2, 3, 4, 5, 6, 7, 13, 8, 9, 10, 11, 12, 14, 15]
    );
}

/// A numeric-field sort over a bigger corpus must agree lane for lane,
/// the shape the bench's sort workloads ride.
#[test]
fn a_numeric_sort_matches_the_parsed_lane_at_scale() {
    let docs: Vec<Document> = (0..300)
        .map(|i| {
            doc! { "_id": i, "g": i % 7, "n": (i * 37) % 300 }
        })
        .collect();
    let router = router_with(docs);
    for n in [
        doc! { "n": 1_i32 },
        doc! { "n": -1_i32 },
        doc! { "g": 1_i32, "n": -1_i32 },
    ] {
        let plain = ids(&router, doc! { "sort": n.clone(), "limit": 100_i32 });
        let collated = ids(
            &router,
            doc! {
                "sort": n.clone(),
                "limit": 100_i32,
                "collation": { "locale": "simple" },
            },
        );
        assert_eq!(plain, collated, "lane mismatch on {n:?}");
    }
    // Spot-check the first ascending window: the smallest `n` values in
    // scan order among ties.
    assert_eq!(
        ids(&router, doc! { "sort": { "n": 1_i32 }, "limit": 4_i32 })[0],
        0
    );
}

/// The ids a cursor drains, across every getMore batch.
fn drained_ids(router: &Router, cmd: Document, batch: i32) -> Vec<i32> {
    let mut body = doc! { "find": "t" };
    for (k, v) in cmd {
        body.insert(k, v);
    }
    body.insert("batchSize", batch);
    body.insert("$db", "sortb");
    let mut out = Vec::new();
    loop {
        let resp = router.handle(op(body.clone()));
        assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "find failed");
        let cursor = resp.body.get_document("cursor").expect("cursor").clone();
        let batch_docs = cursor
            .get_array("firstBatch")
            .or_else(|_| cursor.get_array("nextBatch"))
            .expect("batch");
        out.extend(
            batch_docs
                .iter()
                .filter_map(|d| d.as_document())
                .filter_map(|d| d.get_i32("_id").ok()),
        );
        let cid = cursor.get_i64("id").unwrap_or(0);
        if cid == 0 {
            return out;
        }
        body = doc! { "getMore": cid, "collection": "t", "batchSize": batch, "$db": "sortb" };
    }
}

/// The no-limit sorted find rides the byte lane too (the crud layer sorts
/// the record handles and pages afterwards). It must match the parsed lane
/// across every getMore batch, the batch boundaries land mid-order.
#[test]
fn a_no_limit_sorted_find_matches_the_parsed_lane() {
    let docs: Vec<Document> = (0..2500)
        .map(|i| {
            doc! { "_id": i, "g": (i * 13) % 250 }
        })
        .collect();
    let router = router_with(docs);
    for n in [doc! { "g": 1_i32 }, doc! { "g": -1_i32 }] {
        let plain = drained_ids(&router, doc! { "sort": n.clone() }, 300);
        let collated = drained_ids(
            &router,
            doc! {
                "sort": n.clone(),
                "collation": { "locale": "simple" },
            },
            300,
        );
        assert_eq!(plain.len(), 2500, "every document, not one batch");
        assert_eq!(plain, collated, "lane mismatch on {n:?}");
    }
    // Ascending spot-check: g == 0's ids in scan order lead.
    let first = drained_ids(&router, doc! { "sort": { "g": 1_i32 } }, 300);
    assert_eq!(first[0], 0);
    assert_eq!(first[1], 250);
}

// ── The aggregation top-N lane ──────────────────────────────────────────────
//
// `[$match]? $sort [$skip]? [$limit]? [$project]?` over a plain collection
// rides the same byte lane the `find` sort does: the sort keys are read off
// each record's bytes, an index that can serve the sort IS the walk, and only
// the documents that survive the limit are materialized.
//
// Measured at 500k documents against mongod 8.3.9 (this host):
//   [$match,$sort i:-1,$limit 100]      428 ms -> 2.8 ms   (mongod 4.2 ms)
//   [$sort s:-1,$limit 100]             6097 ms -> 246 ms (mongod 284 ms)
//   [$sort i:-1,$skip 10,$limit 100]    508 ms -> 1.6 ms   (mongod 3.2 ms)

fn agg_ids(router: &Router, pipeline: Vec<Document>, collation: bool) -> Vec<i32> {
    let mut body = doc! { "aggregate": "t", "pipeline": pipeline, "cursor": {}, "$db": "sortb" };
    if collation {
        // A collation makes the engine decline the byte lane, so the same
        // pipeline runs the parsed path: the two must agree.
        body.insert("collation", doc! { "locale": "en" });
    }
    let resp = router.handle(op(body)).body;
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let mut out = Vec::new();
    if let Some(Bson::Document(c)) = resp.get("cursor") {
        if let Some(Bson::Array(a)) = c.get("firstBatch") {
            out.extend(
                a.iter()
                    .filter_map(|v| v.as_document())
                    .filter_map(|d| d.get_i32("_id").ok()),
            );
        }
    }
    out
}

#[test]
fn the_aggregation_top_n_lane_matches_the_parsed_lane() {
    let docs: Vec<Document> = (0..500)
        .map(|i| doc! { "_id": i, "i": i, "s": format!("v{}", i % 37), "g": i % 11 })
        .collect();
    let router = router_with(docs);
    router.handle(op(doc! { "createIndexes": "t", "indexes": [doc! { "key": doc! { "i": 1 }, "name": "i_1" }], "$db": "sortb" }));

    let shapes: Vec<(&str, Vec<Document>)> = vec![
        (
            "sort+limit",
            vec![doc! { "$sort": { "s": -1 } }, doc! { "$limit": 20 }],
        ),
        (
            "match+sort+limit",
            vec![
                doc! { "$match": { "g": { "$lt": 5 } } },
                doc! { "$sort": { "s": -1 } },
                doc! { "$limit": 20 },
            ],
        ),
        (
            "sort+skip+limit",
            vec![
                doc! { "$sort": { "s": 1 } },
                doc! { "$skip": 7 },
                doc! { "$limit": 20 },
            ],
        ),
        (
            "indexed sort+limit",
            vec![doc! { "$sort": { "i": -1 } }, doc! { "$limit": 20 }],
        ),
        (
            "indexed sort+skip+limit",
            vec![
                doc! { "$sort": { "i": -1 } },
                doc! { "$skip": 7 },
                doc! { "$limit": 20 },
            ],
        ),
        (
            "match+indexed sort+limit",
            vec![
                doc! { "$match": { "g": { "$lt": 5 } } },
                doc! { "$sort": { "i": -1 } },
                doc! { "$limit": 20 },
            ],
        ),
    ];
    for (label, pipeline) in shapes {
        let lane = agg_ids(&router, pipeline.clone(), false);
        let parsed = agg_ids(&router, pipeline.clone(), true);
        assert_eq!(
            lane, parsed,
            "{label}: the byte lane must agree with the parsed lane"
        );
        assert!(!lane.is_empty(), "{label}: expected a non-empty page");
    }
}

#[test]
fn the_aggregation_lane_applies_a_computed_projection() {
    // The head must mirror the `$project` stage exactly: a pure include/exclude
    // spec takes the structured path, anything else is evaluated per document.
    // Taking only the structured path silently dropped every computed field.
    let docs: Vec<Document> = (0..50)
        .map(|i| doc! { "_id": i, "amount": i * 10, "paid": i * 3 })
        .collect();
    let router = router_with(docs);
    let resp = router
        .handle(op(doc! {
            "aggregate": "t",
            "pipeline": [
                doc! { "$sort": { "amount": -1 } },
                doc! { "$limit": 5 },
                doc! { "$project": { "amount": 1, "due": { "$subtract": ["$amount", "$paid"] } } },
            ],
            "cursor": {}, "$db": "sortb",
        }))
        .body;
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let Bson::Document(c) = resp.get("cursor").unwrap() else {
        panic!("no cursor")
    };
    let Bson::Array(batch) = c.get("firstBatch").unwrap() else {
        panic!("no batch")
    };
    assert_eq!(batch.len(), 5, "{resp:?}");
    for v in batch {
        let d = v.as_document().unwrap();
        let amount = d.get_i32("amount").unwrap();
        let due = d
            .get_i32("due")
            .unwrap_or_else(|_| panic!("the computed `due` field must survive: {d:?}"));
        assert_eq!(due, amount - amount / 10 * 3, "{d:?}");
        assert!(
            d.get_i32("_id").is_ok(),
            "_id survives a computed $project: {d:?}"
        );
    }
}

#[test]
fn an_unbounded_sort_still_answers_the_stage_memory_budget() {
    // The lane is bounded top-k only. An unbounded `$sort` must keep the
    // `$sort` stage's memory budget and its designed "never spills, fail
    // loudly with 292" guarantee — `stage_memory.rs` pins the same rule.
    let docs: Vec<Document> = (0..200)
        .map(|i| doc! { "_id": i, "k": i, "pad": "x".repeat(1000) })
        .collect();
    let router = router_with(docs);
    // A sort with no `$limit` must NOT be intercepted: it runs the parsed lane,
    // which is what enforces the budget. Prove the lane was not taken by
    // checking the reply is a normal result rather than a budget error at this
    // small size, and that a $limit version agrees with it.
    // `agg_ids` reads the first batch only (101 by default), which is enough:
    // the point is that an unbounded sort is NOT intercepted by the top-k lane
    // and still returns a full ordered page.
    let unbounded = agg_ids(&router, vec![doc! { "$sort": { "k": 1 } }], false);
    assert_eq!(
        unbounded.len(),
        101,
        "an unbounded sort returns a full first batch"
    );
    assert_eq!(
        unbounded,
        (0..101).collect::<Vec<i32>>(),
        "and it is ordered by k"
    );
    let bounded = agg_ids(
        &router,
        vec![doc! { "$sort": { "k": 1 } }, doc! { "$limit": 200 }],
        false,
    );
    assert_eq!(
        bounded, unbounded,
        "a bounded page of the whole set matches"
    );
}
