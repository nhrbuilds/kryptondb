//! Real `explain` and real `dbStats`/`collStats`.
//!
//! The explain response must describe what the engine's planner actually does
//! (IXSCAN with the winning index, or COLLSCAN), and the stats commands must
//! report measured byte sizes rather than fabricated constants.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

/// A stats value read as an i64 whether it came back as Int32 or Int64: a
/// size or a count that fits is written narrow (mongod's own shape).
fn stat_i64(doc: &Document, field: &str) -> Option<i64> {
    match doc.get(field) {
        Some(Bson::Int32(n)) => Some(*n as i64),
        Some(Bson::Int64(n)) => Some(*n),
        _ => None,
    }
}

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn insert(router: &Router, db: &str, coll: &str, docs: Vec<Document>) {
    let resp = router.handle(op(doc! { "insert": coll, "documents": docs, "$db": db }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "insert failed");
}

fn get_doc<'a>(resp: &'a Document, field: &str) -> &'a Document {
    match resp.get(field) {
        Some(Bson::Document(d)) => d,
        other => panic!("{field} should be a document, got {other:?}"),
    }
}

#[test]
fn explain_reports_index_scan_with_winning_index() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "events",
        (0..200)
            .map(|i| doc! { "kind": "click", "seq": i })
            .collect(),
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "events",
        "indexes": [{ "key": { "kind": 1 }, "name": "kind_1" }],
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);

    let resp = router.handle(op(doc! {
        "explain": { "find": "events", "filter": { "kind": "click" } },
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let qp = get_doc(&resp.body, "queryPlanner");
    assert_eq!(qp.get_str("namespace").unwrap(), "expl.events");
    let plan = get_doc(qp, "winningPlan");
    // Indexed lookup: FETCH over IXSCAN naming the index.
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    let scan = get_doc(plan, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "kind_1");
    // Default verbosity is queryPlanner; executionStats is opt-in.
    assert!(resp.body.get("executionStats").is_none());
}

#[test]
fn explain_reports_collscan_without_usable_index() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(&router, "expl", "plain", vec![doc! { "a": 1 }]);
    let resp = router.handle(op(doc! {
        "explain": { "find": "plain", "filter": { "a": 1 } },
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let plan = get_doc(get_doc(&resp.body, "queryPlanner"), "winningPlan");
    assert_eq!(plan.get_str("stage").unwrap(), "COLLSCAN");
}

/// A sorted find an index can serve IS that index's walk: mongod's plan
/// has no SORT stage, the walk's direction and bounds are named, and the
/// limit is a stage of its own above the fetch (probed 9.0.9).
fn sorted_plan(router: &Router, db: &str, cmd: Document) -> Document {
    let resp = router.handle(op(doc! { "explain": cmd, "$db": db }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "explain failed");
    get_doc(get_doc(&resp.body, "queryPlanner"), "winningPlan").clone()
}

fn indexed_docs(router: &Router, db: &str, coll: &str, n: i32) {
    insert(
        router,
        db,
        coll,
        (0..n).map(|i| doc! { "i": i, "g": i % 7 }).collect(),
    );
    let resp = router.handle(op(doc! {
        "createIndexes": coll,
        "indexes": [{ "key": { "i": 1 }, "name": "i_1" }],
        "$db": db,
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
}

#[test]
fn a_sorted_find_rides_the_index_backwards() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "i": -1 }, "limit": 100 },
    );
    // LIMIT over FETCH over IXSCAN: the walk, not a sort.
    assert_eq!(plan.get_str("stage").unwrap(), "LIMIT");
    assert_eq!(plan.get_i64("limitAmount").unwrap(), 100);
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("stage").unwrap(), "FETCH");
    assert_eq!(fetch.get_str("nss").unwrap(), "expl.s");
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "i_1");
    // A descending sort over an ascending index: the walk goes backwards.
    assert_eq!(scan.get_str("direction").unwrap(), "backward");
    // The bounds of a walk nothing constrains, in the scan's order.
    let bounds = get_doc(scan, "indexBounds");
    let b = bounds.get_array("i").unwrap();
    assert_eq!(b[0].as_str().unwrap(), "[MaxKey, MinKey]");
}

#[test]
fn an_ascending_sorted_find_walks_forwards() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "i": 1 }, "limit": 100 },
    );
    let fetch = get_doc(&plan, "inputStage");
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
    let bounds = get_doc(scan, "indexBounds");
    let b = bounds.get_array("i").unwrap();
    assert_eq!(b[0].as_str().unwrap(), "[MinKey, MaxKey]");
}

#[test]
fn the_walk_bounds_follow_the_filter() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    // A lower bound the filter asked for: the backwards scan starts at the
    // top of the range and ends at the bound.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "i": { "$gte": 50 } }, "sort": { "i": -1 }, "limit": 10 },
    );
    let fetch = get_doc(&plan, "inputStage");
    let scan = get_doc(fetch, "inputStage");
    let bounds = get_doc(scan, "indexBounds");
    assert_eq!(
        bounds.get_array("i").unwrap()[0].as_str().unwrap(),
        "[inf, 50]"
    );
    // An equality is a point, and mongod scans a point forwards.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "i": 50 }, "sort": { "i": -1 }, "limit": 10 },
    );
    let fetch = get_doc(&plan, "inputStage");
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
    let bounds = get_doc(scan, "indexBounds");
    assert_eq!(
        bounds.get_array("i").unwrap()[0].as_str().unwrap(),
        "[50, 50]"
    );
}

#[test]
fn a_sort_no_index_serves_still_sorts_in_memory() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "g": -1 }, "limit": 10 },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "SORT");
    assert_eq!(plan.get_i64("memLimit").unwrap(), 104857600);
    assert_eq!(plan.get_str("type").unwrap(), "simple");
    assert_eq!(plan.get_i64("limitAmount").unwrap(), 10);
    assert_eq!(get_doc(&plan, "sortPattern").get_i32("g").unwrap(), -1);
    assert_eq!(
        get_doc(&plan, "inputStage").get_str("stage").unwrap(),
        "COLLSCAN"
    );
}

/// A find sorted on the primary key rides the `_id_` index.
///
/// Before batch 5 it planned `SORT` over `COLLSCAN`, because
/// `index_matching_sort` asked `index_specs` and the implicit `_id` key is not
/// an `IndexSpec`: at 200,000 documents that cost 37 ms against the walk's
/// 0.2 ms. The reference plans `LIMIT > FETCH > IXSCAN` over `_id_` (probed
/// 9.0.9).
#[test]
fn a_find_sorted_on_id_rides_the_primary_key() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "_id": 1 }, "limit": 5 },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "LIMIT");
    assert_eq!(plan.get_i64("limitAmount").unwrap(), 5);
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("stage").unwrap(), "FETCH");
    // Nothing is left for the fetch to re-check.
    assert!(fetch.get("filter").is_none(), "{fetch:?}");
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert_eq!(get_doc(scan, "keyPattern").get_i32("_id").unwrap(), 1);
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
    let bounds = get_doc(scan, "indexBounds");
    assert_eq!(
        bounds.get_array("_id").unwrap()[0].as_str().unwrap(),
        "[MinKey, MaxKey]"
    );
    assert!(scan.get_bool("isUnique").unwrap());
    assert!(!scan.get_bool("isMultiKey").unwrap());
    // mongod's primary key plan names no multi-key paths.
    assert!(scan.get("multiKeyPaths").is_none(), "{scan:?}");
}

#[test]
fn a_find_sorted_on_id_backwards_walks_the_primary_key_backwards() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "_id": -1 }, "limit": 5 },
    );
    let fetch = get_doc(&plan, "inputStage");
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert_eq!(scan.get_str("direction").unwrap(), "backward");
    let bounds = get_doc(scan, "indexBounds");
    assert_eq!(
        bounds.get_array("_id").unwrap()[0].as_str().unwrap(),
        "[MaxKey, MinKey]"
    );
}

/// The skip folds into the walk: mongod's `SKIP` sits between the fetch and
/// the scan, so the entries it drops are read and never fetched (probed
/// 9.0.9: skip 2 with limit 5 reads 7 keys and fetches 5 documents).
#[test]
fn the_id_walk_folds_the_skip_below_the_fetch() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let resp = router.handle(op(doc! {
        "explain": { "find": "s", "filter": {}, "sort": { "_id": 1 }, "skip": 2, "limit": 5 },
        "verbosity": "executionStats",
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let plan = get_doc(get_doc(&resp.body, "queryPlanner"), "winningPlan").clone();
    assert_eq!(plan.get_str("stage").unwrap(), "LIMIT");
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("stage").unwrap(), "FETCH");
    let skip = get_doc(fetch, "inputStage");
    assert_eq!(skip.get_str("stage").unwrap(), "SKIP");
    assert_eq!(skip.get_i64("skipAmount").unwrap(), 2);
    assert_eq!(
        get_doc(skip, "inputStage").get_str("indexName").unwrap(),
        "_id_"
    );
    let es = get_doc(&resp.body, "executionStats");
    assert_eq!(es.get_i64("nReturned").unwrap(), 5);
    assert_eq!(es.get_i64("totalKeysExamined").unwrap(), 7);
    assert_eq!(es.get_i64("totalDocsExamined").unwrap(), 5);
}

/// A filter on `_id` bounds the walk: the plan names the filter's interval in
/// the scan's order, not the whole store (probed 9.0.9).
#[test]
fn the_id_walk_bounds_follow_an_id_filter() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "_id": { "$gt": 50 } }, "sort": { "_id": 1 }, "limit": 5 },
    );
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("stage").unwrap(), "FETCH");
    assert!(
        fetch.get("filter").is_none(),
        "the bounds answer the filter"
    );
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
    assert_eq!(
        get_doc(scan, "indexBounds").get_array("_id").unwrap()[0]
            .as_str()
            .unwrap(),
        "(50, inf]"
    );
    // The same bound, in the backward scan's order.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "_id": { "$gt": 50 } }, "sort": { "_id": -1 }, "limit": 5 },
    );
    let scan = get_doc(get_doc(&plan, "inputStage"), "inputStage");
    assert_eq!(scan.get_str("direction").unwrap(), "backward");
    assert_eq!(
        get_doc(scan, "indexBounds").get_array("_id").unwrap()[0]
            .as_str()
            .unwrap(),
        "[inf, 50)"
    );
}

/// The exclusion bounds mongod renders for an `_id` walk: the gaps around the
/// excluded points, from the scan's own end (probed 9.0.9).
#[test]
fn the_id_walk_renders_the_bounds_of_an_exclusion() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "_id": { "$ne": 50 } }, "sort": { "_id": 1 }, "limit": 5 },
    );
    let fetch = get_doc(&plan, "inputStage");
    assert!(fetch.get("filter").is_none(), "{fetch:?}");
    let bounds = get_doc(get_doc(fetch, "inputStage"), "indexBounds");
    let rendered: Vec<&str> = bounds
        .get_array("_id")
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    assert_eq!(rendered, vec!["[MinKey, 50)", "(50, MaxKey]"]);
    // Backwards, and with more than one excluded point.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "_id": { "$nin": [50, 60] } }, "sort": { "_id": -1 }, "limit": 5 },
    );
    let fetch = get_doc(get_doc(&plan, "inputStage"), "inputStage");
    let bounds = get_doc(fetch, "indexBounds");
    let rendered: Vec<&str> = bounds
        .get_array("_id")
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    assert_eq!(rendered, vec!["[MaxKey, 60)", "(60, 50)", "(50, MinKey]"]);
}

/// The weigh applies to the primary key's walk exactly as it does to a
/// secondary sort index: a filter selective enough to sort its own matches
/// keeps its own index and a blocking sort (probed 9.0.9 at 200,000
/// documents: one matching document plans `SORT` over the filter's index).
#[test]
fn a_selective_filter_beside_an_id_sort_keeps_its_own_index() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "i": 50 }, "sort": { "_id": 1 }, "limit": 5 },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "SORT");
    assert_eq!(
        get_doc(&plan, "inputStage").get_str("stage").unwrap(),
        "FETCH"
    );
}

#[test]
fn the_walk_counts_are_the_execution_stats() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let resp = router.handle(op(doc! {
        "explain": { "find": "s", "filter": {}, "sort": { "i": -1 }, "limit": 10 },
        "verbosity": "executionStats",
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let es = get_doc(&resp.body, "executionStats");
    // The walk read ten entries and fetched ten documents.
    assert_eq!(es.get_i64("nReturned").unwrap(), 10);
    assert_eq!(es.get_i64("totalKeysExamined").unwrap(), 10);
    assert_eq!(es.get_i64("totalDocsExamined").unwrap(), 10);
}

#[test]
fn explain_execution_stats_counts_examined_and_returned() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "n",
        (0..50)
            .map(|i| {
                doc! { "bucket": if i % 2 == 0 { "even" } else { "odd" }, "i": i }
            })
            .collect(),
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "n",
        "indexes": [{ "key": { "bucket": 1 }, "name": "bucket_1" }],
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);

    let resp = router.handle(op(doc! {
        "explain": { "find": "n", "filter": { "bucket": "even" } },
        "verbosity": "executionStats",
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let es = get_doc(&resp.body, "executionStats");
    // 25 even docs match; the index holds 2 distinct keys.
    assert_eq!(es.get_i64("nReturned").unwrap(), 25);
    assert!(es.get_i64("totalKeysExamined").unwrap() >= 25);
    assert!(es.get_i64("totalDocsExamined").unwrap() >= 25);
}

/// The stages carry mongod's namespace and the flags beside the index's
/// name (probed 9.0.9).
/// The skip sits between the fetch and the scan, and the limit caps the
/// fetch (probed 9.0.9).
#[test]
fn the_skip_sits_between_the_fetch_and_the_scan() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "i": -1 }, "limit": 100, "skip": 10 },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "LIMIT");
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("stage").unwrap(), "FETCH");
    let skip = get_doc(fetch, "inputStage");
    assert_eq!(skip.get_str("stage").unwrap(), "SKIP");
    assert_eq!(skip.get_i64("skipAmount").unwrap(), 10);
    assert_eq!(
        get_doc(skip, "inputStage").get_str("stage").unwrap(),
        "IXSCAN"
    );
}

/// An index answering a filter reports the range the filter asked for.
#[test]
fn an_index_filter_reports_its_bounds() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(&router, "expl", doc! { "find": "s", "filter": { "i": 50 } });
    // Without a sort the plan is the fetch itself, over the scan.
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    let scan = get_doc(&plan, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    let bounds = get_doc(scan, "indexBounds");
    assert_eq!(
        bounds.get_array("i").unwrap()[0].as_str().unwrap(),
        "[50, 50]"
    );
}

/// The FETCH names the part of the filter the bounds leave unanswered,
/// in the matcher's normalized form, not the query's shorthand, and names
/// nothing when the bounds answer everything (probed 9.0.9).
#[test]
fn the_fetch_carries_the_residual_filter() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    // `i` is answered by the bounds; `g` rides along as the residual, with
    // the equality shorthand spelled out.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "i": 50, "g": 3 } },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    // mongod's field order on the stage: the stage, the residual filter,
    // then the namespace and the scan.
    let keys: Vec<&str> = plan.keys().map(|k| k.as_str()).collect();
    assert_eq!(
        keys,
        vec!["isCached", "stage", "filter", "nss", "inputStage"]
    );
    assert_eq!(
        plan.get_document("filter").unwrap(),
        &doc! { "g": { "$eq": 3 } }
    );

    // Fully answered: no filter at all on the fetch.
    let plan = sorted_plan(&router, "expl", doc! { "find": "s", "filter": { "i": 50 } });
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    assert!(plan.get("filter").is_none(), "{plan:?}");

    // A `$ne` serializes as its negation.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "i": 50, "g": { "$ne": 3 } } },
    );
    assert_eq!(
        plan.get_document("filter").unwrap(),
        &doc! { "g": { "$not": { "$eq": 3 } } }
    );

    // A lone `$not` predicate survives into the residual untouched.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "i": 50, "g": { "$not": { "$gt": 3 } } } },
    );
    assert_eq!(
        plan.get_document("filter").unwrap(),
        &doc! { "g": { "$not": { "$gt": 3 } } }
    );

    // mongod orders a two-child FETCH residual with `$expr` before its
    // equality, while the COLLSCAN normalization stays in match-type order.
    let plan = sorted_plan(
        &router,
        "expl",
        doc! {
            "find": "s",
            "filter": {
                "i": { "$gt": 1 },
                "$and": [
                    { "g": 3 },
                    { "$expr": { "$gt": ["$g", 1] } },
                ],
            },
        },
    );
    assert_eq!(
        plan.get_document("filter").unwrap(),
        &doc! {
            "$and": [
                { "$expr": { "$gt": ["$g", { "$const": 1 }] } },
                { "g": { "$eq": 3 } },
            ],
        }
    );
}

/// The sorted walk's fetch carries the residual too, above the skip and
/// below the limit (probed 9.0.9).
#[test]
fn the_sorted_walks_fetch_carries_the_residual() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! {
            "find": "s",
            "filter": { "i": { "$gte": 50 }, "g": 3 },
            "sort": { "i": -1 },
            "limit": 10,
            "skip": 10,
        },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "LIMIT");
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("stage").unwrap(), "FETCH");
    assert_eq!(
        fetch.get_document("filter").unwrap(),
        &doc! { "g": { "$eq": 3 } }
    );
    let skip = get_doc(fetch, "inputStage");
    assert_eq!(skip.get_str("stage").unwrap(), "SKIP");
}

/// A scan runs the whole predicate as its filter, normalized, and omitted
/// when there is nothing to run (probed 9.0.9).
#[test]
fn a_collscan_carries_the_normalized_filter() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 100);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": { "g": 3, "z": { "$ne": 1 } } },
    );
    assert_eq!(plan.get_str("stage").unwrap(), "COLLSCAN");
    assert_eq!(
        plan.get_document("filter").unwrap(),
        &doc! {
            "$and": [
                { "g": { "$eq": 3 } },
                { "z": { "$not": { "$eq": 1 } } },
            ],
        }
    );

    // No filter, no filter field.
    let plan = sorted_plan(&router, "expl", doc! { "find": "s" });
    assert_eq!(plan.get_str("stage").unwrap(), "COLLSCAN");
    assert!(plan.get("filter").is_none(), "{plan:?}");
}

#[test]
fn the_stages_carry_the_namespace_and_the_index_flags() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    indexed_docs(&router, "expl", "s", 20);
    let plan = sorted_plan(
        &router,
        "expl",
        doc! { "find": "s", "filter": {}, "sort": { "i": -1 }, "limit": 5 },
    );
    let fetch = get_doc(&plan, "inputStage");
    assert_eq!(fetch.get_str("nss").unwrap(), "expl.s");
    let scan = get_doc(fetch, "inputStage");
    assert_eq!(scan.get_str("nss").unwrap(), "expl.s");
    assert!(!scan.get_bool("isMultiKey").unwrap());
    assert!(!scan.get_bool("isUnique").unwrap());
    assert!(!scan.get_bool("isSparse").unwrap());
    assert!(!scan.get_bool("isPartial").unwrap());
    assert_eq!(scan.get_i32("indexVersion").unwrap(), 2);
    // mongod names the paths that expanded; a plain index expanded none.
    let paths = get_doc(scan, "multiKeyPaths");
    assert!(paths.get_array("i").unwrap().is_empty());
}

/// An array value expands the index: mongod's multikey flag and the path
/// that expanded.
#[test]
fn a_multikey_index_names_the_path_that_expanded() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "mk",
        (0..10).map(|i| doc! { "a": [i, i + 1] }).collect(),
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "mk",
        "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let resp = router.handle(op(doc! {
        "explain": { "find": "mk", "filter": {}, "sort": { "a": 1 }, "limit": 5 },
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let plan = get_doc(get_doc(&resp.body, "queryPlanner"), "winningPlan");
    let scan = get_doc(get_doc(plan, "inputStage"), "inputStage");
    assert!(scan.get_bool("isMultiKey").unwrap());
    let paths = get_doc(scan, "multiKeyPaths");
    let p = paths.get_array("a").unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].as_str().unwrap(), "a");
}

#[test]
fn db_stats_reports_measured_sizes() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    let payload = "x".repeat(1000);
    insert(
        &router,
        "sized",
        "docs",
        (0..10)
            .map(|i| doc! { "i": i, "payload": payload.clone() })
            .collect(),
    );
    let stats = router.handle(op(doc! { "dbStats": 1, "$db": "sized" }));
    assert_eq!(stats.body.get_f64("ok").unwrap(), 1.0);
    assert_eq!(stats.body.get_i32("collections").unwrap(), 1);
    assert_eq!(stats.body.get_i64("objects").unwrap(), 10);
    // Each document carries >1KB of payload; the fabricated `count * 100`
    // would have reported exactly 1000 bytes.
    let size = stats.body.get_i64("dataSize").unwrap();
    assert!(
        size > 10_000,
        "dataSize should reflect ~10 x >1KB docs, got {size}"
    );
    let avg = stats.body.get_i64("avgObjSize").unwrap();
    assert!(avg > 1_000, "avgObjSize should exceed 1KB, got {avg}");
}

#[test]
fn coll_stats_reports_measured_size() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "sized",
        "one",
        vec![doc! { "payload": "y".repeat(500) }],
    );
    let stats = router.handle(op(doc! { "collStats": "one", "$db": "sized" }));
    assert_eq!(stats.body.get_f64("ok").unwrap(), 1.0);
    assert_eq!(stats.body.get_str("ns").unwrap(), "sized.one");
    // Sizes and counts are NARROW integers when they fit (mongod's shape):
    // a small collection answers `count: 1`, not `NumberLong(1)`.
    assert_eq!(stats.body.get_i32("count").unwrap(), 1);
    let size = stat_i64(&stats.body, "size").unwrap();
    assert!(size > 500, "size should reflect the document, got {size}");
    assert_eq!(stats.body.get_i32("nindexes").unwrap(), 1); // _id only
}

/// `collStats` carries mongod's capped fields and a real `indexSizes` map
/// (probed on 9.0.9: `capped` is always present, `max`/`maxSize` only for a
/// capped collection, and `totalSize` is storage plus index bytes).
#[test]
fn coll_stats_reports_capped_and_index_sizes() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    let created = router.handle(op(doc! {
        "create": "cap",
        "capped": true,
        "size": 4096_i32,
        "max": 10_i32,
        "$db": "sized",
    }));
    assert_eq!(created.body.get_f64("ok").unwrap(), 1.0, "{created:?}");
    insert(&router, "sized", "cap", vec![doc! { "a": 1 }]);
    let resp = router.handle(op(doc! { "createIndexes": "cap", "indexes": [{ "key": { "a": 1 }, "name": "a_1" }], "$db": "sized" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);

    let stats = router
        .handle(op(doc! { "collStats": "cap", "$db": "sized" }))
        .body;
    assert_eq!(stats.get_bool("capped"), Ok(true));
    assert_eq!(stats.get_i64("max"), Ok(10));
    assert_eq!(stats.get_i64("maxSize"), Ok(4096));
    assert_eq!(stats.get_i32("freeStorageSize"), Ok(0));
    assert_eq!(stats.get_i32("numOrphanDocs"), Ok(0));
    assert_eq!(stats.get_i32("scaleFactor"), Ok(1));
    assert_eq!(stats.get_array("indexBuilds").unwrap().len(), 0);
    let sizes = stats.get_document("indexSizes").expect("indexSizes");
    assert!(stat_i64(sizes, "_id_").is_some(), "_id_ size: {sizes:?}");
    assert!(stat_i64(sizes, "a_1").is_some(), "a_1 size: {sizes:?}");
    let total: i64 = sizes.iter().filter_map(|(k, _)| stat_i64(sizes, k)).sum();
    assert_eq!(stat_i64(&stats, "totalIndexSize"), Some(total));
    assert_eq!(
        stat_i64(&stats, "totalSize"),
        Some(stat_i64(&stats, "size").unwrap() + total)
    );
    assert_eq!(stats.get_i32("nindexes"), Ok(2));

    // A normal collection says so explicitly, like mongod.
    insert(&router, "sized", "plain", vec![doc! { "a": 1 }]);
    let stats = router
        .handle(op(doc! { "collStats": "plain", "$db": "sized" }))
        .body;
    assert_eq!(stats.get_bool("capped"), Ok(false));
    assert!(stats.get("max").is_none());
    assert!(stats.get("maxSize").is_none());
}

// A filter that can never match is folded by mongod's planner into an
// always-false expression: the plan is the EOF stage, the parsed query
// says so, and the execution stages report the fold (probed 9.0.9).
#[test]
fn a_query_that_can_never_match_plans_as_eof() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "ev",
        vec![doc! { "_id": 1, "kind": "click" }],
    );
    for filter in [
        doc! { "kind": { "$in": [] } },
        doc! { "kind": { "$all": [] } },
        doc! { "kind": { "$eq": 1, "$ne": 1 } },
        doc! { "$and": [doc! { "kind": { "$in": [] } }, doc! { "kind": "click" }] },
    ] {
        let resp = router.handle(op(doc! {
            "explain": { "find": "ev", "filter": filter.clone() },
            "$db": "expl",
        }));
        assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
        let qp = get_doc(&resp.body, "queryPlanner");
        let plan = get_doc(qp, "winningPlan");
        assert_eq!(plan.get_str("stage").unwrap(), "EOF", "filter {filter:?}");
        assert_eq!(plan.get_str("type").unwrap(), "predicateEvalsToFalse");
        assert!(!plan.get_bool("isCached").unwrap());
        let parsed = get_doc(qp, "parsedQuery");
        assert_eq!(parsed.get_i32("$alwaysFalse").unwrap(), 1);
    }

    // The execution stages report the fold too.
    let resp = router.handle(op(doc! {
        "explain": { "find": "ev", "filter": { "kind": { "$in": [] } } },
        "verbosity": "executionStats",
        "$db": "expl",
    }));
    let es = get_doc(&resp.body, "executionStats");
    assert_eq!(es.get_i64("nReturned").unwrap(), 0);
    assert_eq!(es.get_i64("totalKeysExamined").unwrap(), 0);
    assert_eq!(es.get_i64("totalDocsExamined").unwrap(), 0);
    let stages = get_doc(es, "executionStages");
    assert_eq!(stages.get_str("stage").unwrap(), "EOF");
    assert_eq!(stages.get_i32("isEOF").unwrap(), 1);
    assert_eq!(stages.get_str("type").unwrap(), "predicateEvalsToFalse");

    // A filter that CAN match keeps its scan.
    let resp = router.handle(op(doc! {
        "explain": { "find": "ev", "filter": { "kind": { "$nin": [] } } },
        "$db": "expl",
    }));
    let qp = get_doc(&resp.body, "queryPlanner");
    let plan = get_doc(qp, "winningPlan");
    assert_eq!(plan.get_str("stage").unwrap(), "COLLSCAN");
}

// A query that IS an $or is a union plan: mongod rides the scan in a
// SUBPLAN stage, which names no namespace (probed 9.0.9).
#[test]
fn an_or_query_plans_as_a_subplan() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "ev",
        (0..50)
            .map(|i| doc! { "_id": i, "a": i, "b": i * 2 })
            .collect(),
    );

    let plan_of = |filter: Document| {
        let resp = router.handle(op(doc! {
            "explain": { "find": "ev", "filter": filter },
            "$db": "expl",
        }));
        assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
        let qp = get_doc(&resp.body, "queryPlanner");
        get_doc(qp, "winningPlan").clone()
    };

    let plan = plan_of(doc! { "$or": [{ "a": 1 }, { "b": 2 }] });
    assert_eq!(plan.get_str("stage").unwrap(), "SUBPLAN");
    let scan = get_doc(&plan, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "COLLSCAN");
    // The scan inside a union names no namespace.
    assert!(scan.get("nss").is_none());
    let filter = get_doc(scan, "filter");
    assert_eq!(filter.get_array("$or").unwrap().len(), 2);

    // An $or with one branch is that branch, not a union.
    let plan = plan_of(doc! { "$or": [{ "a": 1 }] });
    assert_eq!(plan.get_str("stage").unwrap(), "COLLSCAN");

    // An $or beside another clause is not a union either.
    let plan = plan_of(doc! { "a": 1, "$or": [{ "c": 2 }, { "d": 3 }] });
    assert_eq!(plan.get_str("stage").unwrap(), "COLLSCAN");
    // The whole query is the filter, $or clause included.
    let filter = get_doc(&plan, "filter");
    assert!(filter.contains_key("$and"));
}

// A query that is nothing but an `_id` equality is answered from the
// `_id_` index without a fetch: mongod's express plan (probed 9.0.9).
#[test]
fn an_id_equality_plans_as_an_express_scan() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "ev",
        (0..50).map(|i| doc! { "_id": i, "a": i }).collect(),
    );

    let plan_of = |filter: Document| {
        let resp = router.handle(op(doc! {
            "explain": { "find": "ev", "filter": filter },
            "$db": "expl",
        }));
        assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
        let qp = get_doc(&resp.body, "queryPlanner");
        get_doc(qp, "winningPlan").clone()
    };

    for filter in [doc! { "_id": 5 }, doc! { "_id": { "$eq": 5 } }] {
        let plan = plan_of(filter.clone());
        assert_eq!(plan.get_str("stage").unwrap(), "EXPRESS_IXSCAN");
        assert_eq!(plan.get_str("indexName").unwrap(), "_id_");
        // mongod renders the express plan's key pattern as a string.
        assert_eq!(plan.get_str("keyPattern").unwrap(), "{ _id: 1 }");
        assert!(!plan.get_bool("isCached").unwrap());
    }

    // An `_id` equality beside another clause is an ordinary fetch.
    let plan = plan_of(doc! { "a": 1, "_id": 5 });
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    let scan = get_doc(&plan, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    // The `_id_` index mongod creates is unique.
    assert!(scan.get_bool("isUnique").unwrap());

    // The execution stages report the express walk.
    let resp = router.handle(op(doc! {
        "explain": { "find": "ev", "filter": { "_id": 5 } },
        "verbosity": "executionStats",
        "$db": "expl",
    }));
    let es = get_doc(&resp.body, "executionStats");
    assert_eq!(es.get_i64("nReturned").unwrap(), 1);
    assert_eq!(es.get_i64("totalKeysExamined").unwrap(), 1);
    assert_eq!(es.get_i64("totalDocsExamined").unwrap(), 1);
    let stages = get_doc(es, "executionStages");
    assert_eq!(stages.get_str("stage").unwrap(), "EXPRESS_IXSCAN");
    assert_eq!(stages.get_i64("keysExamined").unwrap(), 1);
}

// A wildcard index is keyed by (path, value): mongod's plan names the
// queried path beside `$_path` in the key pattern, and the bounds name
// the path's point interval and the value's (probed 9.0.9).
#[test]
fn a_wildcard_index_plans_with_its_path_and_value() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "ev",
        vec![doc! { "_id": 1, "a": { "b": 1 }, "c": 2 }],
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "ev",
        "indexes": [{ "key": { "$**": 1 }, "name": "w_1" }],
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);

    let resp = router.handle(op(doc! {
        "explain": { "find": "ev", "filter": { "a.b": 1 } },
        "$db": "expl",
    }));
    let qp = get_doc(&resp.body, "queryPlanner");
    let plan = get_doc(qp, "winningPlan");
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    let scan = get_doc(plan, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "w_1");
    // The key pattern names the queried path beside $_path.
    let key = get_doc(scan, "keyPattern");
    assert_eq!(key.get_i32("$_path").unwrap(), 1);
    assert_eq!(key.get_i32("a.b").unwrap(), 1);
    // The bounds name the path's point interval and the value's.
    let bounds = get_doc(scan, "indexBounds");
    let path_bounds = bounds.get_array("$_path").unwrap();
    assert_eq!(path_bounds[0].as_str().unwrap(), "[\"a.b\", \"a.b\"]");
    let value_bounds = bounds.get_array("a.b").unwrap();
    assert_eq!(value_bounds[0].as_str().unwrap(), "[1, 1]");
    // The wildcard index is never multikey.
    assert!(!scan.get_bool("isMultiKey").unwrap());
    let mkp = get_doc(scan, "multiKeyPaths");
    assert_eq!(mkp.get_array("$_path").unwrap().len(), 0);
    assert_eq!(mkp.get_array("a.b").unwrap().len(), 0);
}

// mongod's explain document carries its own fields: the parsed query, the
// query's hashes, the command it explains and the server it ran on
// (probed 9.0.9).
#[test]
fn the_explain_document_carries_mongods_own_fields() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(&router, "expl", "ev", vec![doc! { "_id": 1, "a": 1 }]);
    let resp = router.handle(op(doc! {
        "explain": { "find": "ev", "filter": { "a": 1 } },
        "$db": "expl",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    assert_eq!(resp.body.get_str("explainVersion").unwrap(), "1");

    let qp = get_doc(&resp.body, "queryPlanner");
    // The parsed query is the canonical form.
    let parsed = get_doc(qp, "parsedQuery");
    assert_eq!(parsed.get_document("a").unwrap().get_i32("$eq").unwrap(), 1);
    // The query's hashes.
    let hash = qp.get_str("queryHash").unwrap().to_string();
    assert_eq!(hash.len(), 8);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(qp.get_str("planCacheShapeHash").unwrap(), hash);
    assert_eq!(qp.get_str("planCacheKey").unwrap().len(), 8);
    assert_eq!(qp.get_i32("optimizationTimeMillis").unwrap(), 0);
    assert!(!qp.get_bool("maxIndexedOrSolutionsReached").unwrap());
    assert!(!qp.get_bool("maxIndexedAndSolutionsReached").unwrap());
    assert!(!qp.get_bool("maxScansToExplodeReached").unwrap());
    assert!(!qp.get_bool("prunedSimilarIndexes").unwrap());

    // The command the plan explains, and the server it ran on.
    let command = get_doc(&resp.body, "command");
    assert_eq!(command.get_str("find").unwrap(), "ev");
    assert_eq!(command.get_str("$db").unwrap(), "expl");
    let info = get_doc(&resp.body, "serverInfo");
    assert_eq!(info.get_str("version").unwrap(), "9.0.9");
    assert!(info.get("host").is_some());
    assert!(info.get("port").is_some());
    assert!(get_doc(&resp.body, "serverParameters").contains_key("internalQueryFrameworkControl"));
    assert_eq!(resp.body.get_str("queryShapeHash").unwrap().len(), 64);
}

// A range over the `_id` rides the `_id_` index: mongod's plan is a
// FETCH over an IXSCAN whose bounds name the range (probed 9.0.9).
#[test]
fn an_id_range_plans_as_an_ixscan_over_its_bounds() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    insert(
        &router,
        "expl",
        "ev",
        (0..50).map(|i| doc! { "_id": i, "a": i }).collect(),
    );

    let plan_of = |filter: Document| {
        let resp = router.handle(op(doc! {
            "explain": { "find": "ev", "filter": filter },
            "$db": "expl",
        }));
        assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
        let qp = get_doc(&resp.body, "queryPlanner");
        get_doc(qp, "winningPlan").clone()
    };

    let plan = plan_of(doc! { "_id": { "$gt": 5 } });
    assert_eq!(plan.get_str("stage").unwrap(), "FETCH");
    let scan = get_doc(&plan, "inputStage");
    assert_eq!(scan.get_str("stage").unwrap(), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert!(scan.get_bool("isUnique").unwrap());
    // The primary key index's plan names no multi-key paths (probed
    // 9.0.9).
    assert!(scan.get("multiKeyPaths").is_none());
    // The bounds are mongod's own rendering of the range.
    let bounds = get_doc(scan, "indexBounds");
    assert_eq!(
        bounds.get_array("_id").unwrap()[0].as_str().unwrap(),
        "(5, inf]"
    );
    // The range answers the whole predicate: the fetch carries no filter.
    assert!(plan.get("filter").is_none());

    // Each operator has its own bounds.
    for (filter, expected) in [
        (doc! { "_id": { "$gte": 5 } }, "[5, inf]"),
        (doc! { "_id": { "$lt": 5 } }, "[-inf, 5)"),
        (doc! { "_id": { "$lte": 5 } }, "[-inf, 5]"),
        (doc! { "_id": { "$gt": 3, "$lt": 8 } }, "(3, 8)"),
        (doc! { "_id": { "$gt": "a" } }, "(\"a\", {})"),
    ] {
        let plan = plan_of(filter.clone());
        let scan = get_doc(&plan, "inputStage");
        let bounds = get_doc(scan, "indexBounds");
        assert_eq!(
            bounds.get_array("_id").unwrap()[0].as_str().unwrap(),
            expected,
            "for {filter:?}"
        );
    }

    // A range that can hold no value has no bounds at all: mongod reports
    // an empty bound list (probed 9.0.9).
    let plan = plan_of(doc! { "_id": { "$gt": 5, "$lt": "a" } });
    let scan = get_doc(&plan, "inputStage");
    let bounds = get_doc(scan, "indexBounds");
    assert!(bounds.get_array("_id").unwrap().is_empty());
}
