//! The sort byte lane must order exactly like the parsed lane.
//!
//! A collection scan that sorts rides the stored bytes: each candidate's
//! sort keys encode once and only the returned page materializes. These
//! tests hold the lane to the parsed lane's order, the same queries with
//! a `simple` collation take the parsed path, because the lane is
//! collation-free by construction, and to the probed edge rules:
//! a missing field sorts as null, undefined ties null, the field's OWN
//! empty array sorts between MinKey and undefined, an empty array as an
//! ELEMENT sorts in the array group, arrays expand per element (min for
//! ascending, max for descending), and descending reverses the whole
//! order with ties keeping the insertion order.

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
    // Ascending: MinKey, the field's own empty array, the null group
    // (undefined, missing and null tie, in insertion order), numbers,
    // strings, a document, arrays, a boolean, MaxKey. The array field
    // expands per element, so `[3, 1]` rides its minimum (1) and ties the
    // plain `1`.
    assert_eq!(
        ids(&router, doc! { "sort": { "a": 1_i32 } }),
        vec![1, 2, 3, 4, 5, 6, 7, 13, 8, 9, 10, 11, 12, 14, 15]
    );
    // Descending reverses the whole order; ties keep the insertion order.
    // The array field rides its MAXIMUM descending, so `[3, 1]` sorts as 3
    //, ahead of 1.5 and the plain 1.
    assert_eq!(
        ids(&router, doc! { "sort": { "a": -1_i32 } }),
        vec![15, 14, 12, 11, 10, 9, 13, 8, 7, 6, 3, 4, 5, 2, 1]
    );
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
