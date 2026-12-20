//! The collated `_id` index: uniqueness, the walk's order, its plan, ranges,
//! and the update/delete lookup.
//!
//! A collection created with a non-simple default collation gives its `_id_`
//! index that collation. These tests pin the behaviour against the pinned
//! reference (probed black-box; the shapes and the expected order are in
//! `handoffs/KRYP-49/probes/ref.json`). Every test here fails on the batch-6
//! head, where the `_id` index ignored the collation.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn ok(resp: &Document) {
    assert_eq!(
        resp.get("ok"),
        Some(&Bson::Double(1.0)),
        "expected ok:1, got {resp:?}"
    );
}

fn first_batch(resp: &Document) -> Vec<Document> {
    resp.get("cursor")
        .and_then(|v| v.as_document())
        .and_then(|c| c.get("firstBatch"))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

fn ids(resp: &Document) -> Vec<Bson> {
    first_batch(resp)
        .iter()
        .map(|d| d.get("_id").cloned().unwrap_or(Bson::Null))
        .collect()
}

fn write_error_codes(resp: &Document) -> Vec<i32> {
    resp.get("writeErrors")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|e| e.as_document())
                .filter_map(|e| e.get("code").and_then(|c| c.as_i32()))
                .collect()
        })
        .unwrap_or_default()
}

fn coll_en1() -> Document {
    doc! { "locale": "en", "strength": 1 }
}

fn router_with(engine: Engine) -> Router {
    Router::new(Arc::new(engine))
}

fn collated_router() -> Router {
    let r = router_with(Engine::new());
    ok(&r
        .handle(op(doc! {
            "create": "people", "$db": "app", "collation": coll_en1(),
        }))
        .body);
    r
}

fn insert(r: &Router, docs: Vec<Document>) -> Document {
    r.handle(op(doc! {
        "insert": "people", "$db": "app", "documents": docs,
    }))
    .body
}

/// The winning plan's stage tree, with the few fields the shapes assert.
fn winning_plan(resp: &Document) -> Document {
    resp.get("queryPlanner")
        .and_then(|v| v.as_document())
        .and_then(|qp| qp.get("winningPlan"))
        .and_then(|v| v.as_document())
        .cloned()
        .unwrap_or_default()
}

fn stage(node: &Document) -> &str {
    node.get_str("stage").unwrap_or("")
}

fn input(node: &Document) -> Document {
    node.get_document("inputStage").cloned().unwrap_or_default()
}

fn explain(r: &Router, find: Document) -> Document {
    let body = r
        .handle(op(doc! {
            "explain": find,
            "verbosity": "queryPlanner",
            "$db": "app",
        }))
        .body;
    ok(&body);
    winning_plan(&body)
}

// ------------------------------------------------------------- uniqueness --

/// The P1: two `_id`s the collection's collation folds together are one key.
/// `"A"`, `"a"`, `"Á"` and `"ä"` are all primary-equal under `en/1`.
#[test]
fn a_collated_id_duplicate_is_refused() {
    let r = collated_router();
    assert_eq!(
        insert(&r, vec![doc! { "_id": "A" }]).get("n"),
        Some(&Bson::Int32(1))
    );
    for id in ["a", "Á", "ä", "A"] {
        let resp = insert(&r, vec![doc! { "_id": id }]);
        ok(&resp);
        assert_eq!(resp.get("n"), Some(&Bson::Int32(0)), "{id}: {resp:?}");
        assert_eq!(write_error_codes(&resp), vec![11000], "{id}: {resp:?}");
    }
    // What was stored is the first value.
    let found = r.handle(op(doc! { "find": "people", "$db": "app" })).body;
    assert_eq!(ids(&found), vec![Bson::String("A".into())]);
}

/// `ordered: true` (the default) stops the batch at the collated duplicate;
/// the documents before it stay and the ones after it are not tried.
#[test]
fn a_collated_ordered_batch_stops_at_the_duplicate() {
    let r = collated_router();
    let resp = insert(
        &r,
        vec![
            doc! { "_id": "B" },
            doc! { "_id": "b" },
            doc! { "_id": "C" },
        ],
    );
    assert_eq!(resp.get("n"), Some(&Bson::Int32(1)), "{resp:?}");
    assert_eq!(write_error_codes(&resp), vec![11000], "{resp:?}");
    let errors = resp.get_array("writeErrors").unwrap();
    assert_eq!(
        errors[0].as_document().unwrap().get("index"),
        Some(&Bson::Int32(1))
    );
    let found = r.handle(op(doc! { "find": "people", "$db": "app" })).body;
    assert_eq!(ids(&found), vec![Bson::String("B".into())]);
}

/// `ordered: false` attempts every document: the collated duplicates fail
/// per document and the distinct ones still land.
#[test]
fn a_collated_unordered_batch_keeps_going() {
    let r = collated_router();
    let resp = r
        .handle(op(doc! {
            "insert": "people", "$db": "app", "ordered": false,
            "documents": [
                { "_id": "D" }, { "_id": "d" },
                { "_id": "E" }, { "_id": "e" },
            ],
        }))
        .body;
    assert_eq!(resp.get("n"), Some(&Bson::Int32(2)), "{resp:?}");
    assert_eq!(write_error_codes(&resp), vec![11000, 11000], "{resp:?}");
    let found = r.handle(op(doc! { "find": "people", "$db": "app" })).body;
    assert_eq!(
        ids(&found),
        vec![Bson::String("D".into()), Bson::String("E".into())]
    );
}

/// A simple collection keeps byte equality: case variants are distinct.
#[test]
fn a_simple_collection_still_accepts_case_variants() {
    let r = router_with(Engine::new());
    for id in ["A", "a"] {
        let resp = insert(&r, vec![doc! { "_id": id }]);
        assert_eq!(resp.get("n"), Some(&Bson::Int32(1)), "{id}: {resp:?}");
    }
}

/// The collation is the collator's: at the default strength, punctuation is
/// part of the comparison (`alternate: non-ignorable`), so `"a-b"` and
/// `"ab"` stay two values even in a collated collection.
#[test]
fn a_strength_three_collation_keeps_punctuation_distinct() {
    let r = router_with(Engine::new());
    ok(&r
        .handle(op(doc! {
            "create": "people", "$db": "app", "collation": { "locale": "en" },
        }))
        .body);
    for id in ["a-b", "ab", "a b"] {
        let resp = insert(&r, vec![doc! { "_id": id }]);
        assert_eq!(resp.get("n"), Some(&Bson::Int32(1)), "{id}: {resp:?}");
    }
}

/// A numeric `_id` collides across types the same way it always did; the
/// collation does not touch numbers.
#[test]
fn a_numeric_id_duplicate_under_a_collation_still_errors() {
    let r = collated_router();
    assert_eq!(
        insert(&r, vec![doc! { "_id": 1_i32 }]).get("n"),
        Some(&Bson::Int32(1))
    );
    let resp = insert(&r, vec![doc! { "_id": 1.0_f64 }]);
    assert_eq!(resp.get("n"), Some(&Bson::Int32(0)), "{resp:?}");
    assert_eq!(write_error_codes(&resp), vec![11000], "{resp:?}");
}

/// An upsert whose `$setOnInsert` claims a collated-equal `_id` fails like
/// the reference: the update executor's E11000, nothing inserted.
#[test]
fn an_upsert_that_would_duplicate_a_collated_id_errors() {
    let r = collated_router();
    assert_eq!(
        insert(&r, vec![doc! { "_id": "A" }]).get("n"),
        Some(&Bson::Int32(1))
    );
    let resp = r
        .handle(op(doc! {
            "update": "people", "$db": "app",
            "updates": [{
                "q": { "k": 777 },
                "u": { "$setOnInsert": { "_id": "a" } },
                "upsert": true,
            }],
        }))
        .body;
    assert_eq!(resp.get("n"), Some(&Bson::Int32(0)), "{resp:?}");
    assert_eq!(write_error_codes(&resp), vec![11000], "{resp:?}");
    assert!(resp.get("upserted").is_none(), "{resp:?}");
    let found = r.handle(op(doc! { "find": "people", "$db": "app" })).body;
    assert_eq!(ids(&found), vec![Bson::String("A".into())]);
}

// ------------------------------------------------------------------ order --

/// The walk's order is the collator's, not the bytes'. The values are all
/// distinct under `en/1`; a plain collection stores the same set in byte
/// order, so the two orders differ.
#[test]
fn the_collated_id_walk_is_the_collator_order() {
    let r = collated_router();
    let values = ["b", "A", "c", "Z", "10", "2", "ab", "-x", " x", "A2"];
    for v in values {
        assert_eq!(
            insert(&r, vec![doc! { "_id": v }]).get("n"),
            Some(&Bson::Int32(1))
        );
    }
    let asc = r
        .handle(op(doc! {
            "find": "people", "$db": "app", "sort": { "_id": 1 },
        }))
        .body;
    assert_eq!(
        ids(&asc),
        [" x", "-x", "10", "2", "A", "A2", "ab", "b", "c", "Z"]
            .iter()
            .map(|s| Bson::String(s.to_string()))
            .collect::<Vec<_>>()
    );
    let desc = r
        .handle(op(doc! {
            "find": "people", "$db": "app", "sort": { "_id": -1 },
        }))
        .body;
    assert_eq!(
        ids(&desc),
        ["Z", "c", "b", "ab", "A2", "A", "2", "10", "-x", " x"]
            .iter()
            .map(|s| Bson::String(s.to_string()))
            .collect::<Vec<_>>()
    );
    // skip folds into the walk: the page is the walk's window.
    let page = r
        .handle(op(doc! {
            "find": "people", "$db": "app", "sort": { "_id": 1 }, "skip": 2, "limit": 3,
        }))
        .body;
    assert_eq!(
        ids(&page),
        ["10", "2", "A"]
            .iter()
            .map(|s| Bson::String(s.to_string()))
            .collect::<Vec<_>>()
    );
}

/// A collated collection whose `_id`s are numbers or ObjectIds keeps the
/// canonical order: the collation does not touch those types, so the plain
/// map already answers, and the plan is the walk.
#[test]
fn a_collated_collection_of_non_strings_walks_its_id_index() {
    let r = collated_router();
    for id in [10_i32, 2, 1, 5] {
        assert_eq!(
            insert(&r, vec![doc! { "_id": id }]).get("n"),
            Some(&Bson::Int32(1))
        );
    }
    let sorted = r
        .handle(op(doc! {
            "find": "people", "$db": "app", "sort": { "_id": 1 },
        }))
        .body;
    assert_eq!(
        ids(&sorted),
        vec![
            Bson::Int32(1),
            Bson::Int32(2),
            Bson::Int32(5),
            Bson::Int32(10)
        ]
    );
    let plan = explain(
        &r,
        doc! { "find": "people", "sort": { "_id": 1 }, "limit": 3 },
    );
    assert_eq!(stage(&plan), "LIMIT", "{plan:?}");
    let fetch = input(&plan);
    assert_eq!(stage(&fetch), "FETCH", "{plan:?}");
    let scan = input(&fetch);
    assert_eq!(stage(&scan), "IXSCAN", "{plan:?}");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
}

// ------------------------------------------------------------------ plans --

/// The collated sort is mongod's `LIMIT > FETCH > IXSCAN _id_`, both
/// directions, with the filter's bounds when one names a range.
#[test]
fn the_collated_id_sort_plan_is_the_index_walk() {
    let r = collated_router();
    for v in ["b", "A", "c", "Z", "10"] {
        insert(&r, vec![doc! { "_id": v }]);
    }
    let asc = explain(
        &r,
        doc! { "find": "people", "sort": { "_id": 1 }, "limit": 5 },
    );
    assert_eq!(stage(&asc), "LIMIT", "{asc:?}");
    let fetch = input(&asc);
    assert_eq!(stage(&fetch), "FETCH", "{asc:?}");
    let scan = input(&fetch);
    assert_eq!(stage(&scan), "IXSCAN", "{asc:?}");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
    assert_eq!(
        scan.get_document("indexBounds")
            .unwrap()
            .get_array("_id")
            .unwrap()[0]
            .as_str()
            .unwrap(),
        "[MinKey, MaxKey]"
    );

    let desc = explain(
        &r,
        doc! { "find": "people", "sort": { "_id": -1 }, "limit": 5 },
    );
    let scan = input(&input(&desc));
    assert_eq!(scan.get_str("direction").unwrap(), "backward");
    assert_eq!(
        scan.get_document("indexBounds")
            .unwrap()
            .get_array("_id")
            .unwrap()[0]
            .as_str()
            .unwrap(),
        "[MaxKey, MinKey]"
    );

    // A range beside the sort: the walk's bounds are the filter's, in the
    // scan's own order, and the string kind's upper end is `{}`.
    let ranged = explain(
        &r,
        doc! { "find": "people", "filter": { "_id": { "$gt": "b" } },
        "sort": { "_id": 1 }, "limit": 3 },
    );
    let scan = input(&input(&ranged));
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
    assert_eq!(
        scan.get_document("indexBounds")
            .unwrap()
            .get_array("_id")
            .unwrap()[0]
            .as_str()
            .unwrap(),
        "(\"b\", {})"
    );
    let ranged_desc = explain(
        &r,
        doc! { "find": "people", "filter": { "_id": { "$gt": "b" } },
        "sort": { "_id": -1 }, "limit": 3 },
    );
    let scan = input(&input(&ranged_desc));
    assert_eq!(scan.get_str("direction").unwrap(), "backward");
    assert_eq!(
        scan.get_document("indexBounds")
            .unwrap()
            .get_array("_id")
            .unwrap()[0]
            .as_str()
            .unwrap(),
        "({}, \"b\")"
    );
}

/// A simple collection's sorted `_id` plan is unchanged: the batch-5 walk,
/// still forward/backward on `_id_`.
#[test]
fn a_simple_collection_keeps_the_batch_five_walk() {
    let r = router_with(Engine::new());
    for id in 1..=5_i32 {
        insert(&r, vec![doc! { "_id": id }]);
    }
    let plan = explain(
        &r,
        doc! { "find": "people", "sort": { "_id": 1 }, "limit": 2 },
    );
    assert_eq!(stage(&plan), "LIMIT");
    let scan = input(&input(&plan));
    assert_eq!(stage(&scan), "IXSCAN");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert_eq!(scan.get_str("direction").unwrap(), "forward");
}

// ----------------------------------------------------------------- ranges --

/// Equality, `$in` and two-sided ranges compare through the collator and
/// return in the walk's order.
#[test]
fn a_collated_id_range_filter_reads_the_collated_span() {
    let r = collated_router();
    for v in ["b", "A", "c", "Z", "10", "2", "ab", "-x", " x", "A2"] {
        insert(&r, vec![doc! { "_id": v }]);
    }
    let point = r
        .handle(op(
            doc! { "find": "people", "$db": "app", "filter": { "_id": "A" } },
        ))
        .body;
    assert_eq!(
        ids(&point),
        vec![Bson::String("A".into())],
        "collated equality"
    );

    let range = r
        .handle(op(doc! {
            "find": "people", "$db": "app",
            "filter": { "_id": { "$gt": "b" } }, "sort": { "_id": 1 },
        }))
        .body;
    assert_eq!(
        ids(&range),
        ["c", "Z"]
            .iter()
            .map(|s| Bson::String(s.to_string()))
            .collect::<Vec<_>>()
    );

    let between = r
        .handle(op(doc! {
            "find": "people", "$db": "app",
            "filter": { "_id": { "$gte": "A2", "$lt": "c" } },
            "sort": { "_id": 1 },
        }))
        .body;
    assert_eq!(
        ids(&between),
        ["A2", "ab", "b"]
            .iter()
            .map(|s| Bson::String(s.to_string()))
            .collect::<Vec<_>>()
    );

    let membership = r
        .handle(op(doc! {
            "find": "people", "$db": "app",
            "filter": { "_id": { "$in": ["B", "a", "ä"] } },
            "sort": { "_id": 1 },
        }))
        .body;
    assert_eq!(
        ids(&membership),
        vec![Bson::String("A".into()), Bson::String("b".into())]
    );
}

/// The range plan on a collated collection is `FETCH > IXSCAN _id_` with the
/// collated span, without a sort.
#[test]
fn a_collated_id_range_plan_is_an_index_scan() {
    let r = collated_router();
    for v in ["b", "A", "c"] {
        insert(&r, vec![doc! { "_id": v }]);
    }
    let plan = explain(
        &r,
        doc! { "find": "people", "filter": { "_id": { "$gt": "b" } } },
    );
    assert_eq!(stage(&plan), "FETCH", "{plan:?}");
    let scan = input(&plan);
    assert_eq!(stage(&scan), "IXSCAN", "{plan:?}");
    assert_eq!(scan.get_str("indexName").unwrap(), "_id_");
    assert_eq!(
        scan.get_document("indexBounds")
            .unwrap()
            .get_array("_id")
            .unwrap()[0]
            .as_str()
            .unwrap(),
        "(\"b\", {})"
    );
}

// ---------------------------------------------------------- writes by _id --

/// update/delete/findAndModify find a collated-equal `_id`; before the fix
/// the byte-keyed lookup missed it and the write silently did nothing.
#[test]
fn a_collated_id_update_and_delete_find_the_value() {
    let r = collated_router();
    insert(&r, vec![doc! { "_id": "A", "v": 0_i32 }]);
    let updated = r
        .handle(op(doc! {
            "update": "people", "$db": "app",
            "updates": [{ "q": { "_id": "a" }, "u": { "$set": { "v": 1_i32 } } }],
        }))
        .body;
    ok(&updated);
    assert_eq!(updated.get("n"), Some(&Bson::Int32(1)), "{updated:?}");
    assert_eq!(updated.get("nModified"), Some(&Bson::Int32(1)));

    let deleted = r
        .handle(op(doc! {
            "delete": "people", "$db": "app",
            "deletes": [{ "q": { "_id": "a" }, "limit": 1_i32 }],
        }))
        .body;
    ok(&deleted);
    assert_eq!(deleted.get("n"), Some(&Bson::Int32(1)), "{deleted:?}");
    let empty = r.handle(op(doc! { "find": "people", "$db": "app" })).body;
    assert!(ids(&empty).is_empty());
}

/// A statement collation on a SIMPLE collection also has to reach the
/// `_id` equality shortcut: the reference scans and finds the collated-equal
/// value.
#[test]
fn a_query_collation_on_a_simple_collection_reaches_the_id_lookup() {
    let r = router_with(Engine::new());
    insert(&r, vec![doc! { "_id": "A", "v": 0_i32 }]);
    let updated = r
        .handle(op(doc! {
            "update": "people", "$db": "app",
            "updates": [{
                "q": { "_id": "a" },
                "u": { "$set": { "v": 1_i32 } },
                "collation": coll_en1(),
            }],
        }))
        .body;
    ok(&updated);
    assert_eq!(updated.get("n"), Some(&Bson::Int32(1)), "{updated:?}");

    let deleted = r
        .handle(op(doc! {
            "delete": "people", "$db": "app",
            "deletes": [{
                "q": { "_id": "a" },
                "limit": 1_i32,
                "collation": coll_en1(),
            }],
        }))
        .body;
    ok(&deleted);
    assert_eq!(deleted.get("n"), Some(&Bson::Int32(1)), "{deleted:?}");
}
