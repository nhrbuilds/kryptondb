//! The projection byte lane must project exactly like the parsed lane.
//!
//! A pure include/exclude projection lifts the kept paths off the record's
//! bytes while the find materializes, so a document the projection trims
//! never parses whole. These tests hold the lane to the parsed lane's
//! output, the aggregation `$project` stage runs the parsed projector
//! over materialized documents, and pin the shapes mongod defines: `_id`
//! leads an inclusion unless excluded, exclusion keeps the record's field
//! order, dotted includes parse only the subtree they name, and dotted
//! exclusions prune inside the subtree.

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
        doc! { "insert": "t", "documents": docs, "$db": "projb" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "insert failed");
    router
}

/// A find's documents with a projection applied.
fn projected(router: &Router, filter: Document, projection: Document) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "find": "t",
        "filter": filter,
        "projection": projection,
        "sort": { "_id": 1_i32 },
        "batchSize": 10_000_i32,
        "$db": "projb",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "find failed");
    resp.body
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("batch")
        .iter()
        .filter_map(|d| d.as_document().cloned())
        .collect()
}

/// The same query through aggregation's `$project`, the parsed lane.
fn projected_via_agg(router: &Router, filter: Document, projection: Document) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "aggregate": "t",
        "pipeline": [doc! { "$match": filter }, doc! { "$project": projection }],
        "cursor": { "batchSize": 10_000_i32 },
        "$db": "projb",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "aggregate failed");
    resp.body
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("batch")
        .iter()
        .filter_map(|d| d.as_document().cloned())
        .collect()
}

/// The documents of a cursor reply, whichever field the batch rode in.
fn batch_of(reply: &Document, field: &str) -> Vec<Document> {
    reply
        .get_document("cursor")
        .and_then(|c| c.get_array(field))
        .map(|a| {
            a.iter()
                .map(|v| v.as_document().cloned().expect("document"))
                .collect()
        })
        .unwrap_or_default()
}

/// The wire lane: a projected find's reply is composed from the records'
/// projected bytes, no BSON tree on the way out. Every page, including
/// the ones a getMore drains, must hold the parsed lane's documents.
async fn drained(router: &Router, cmd: Document, batch_size: i32) -> Vec<Document> {
    let mut body = doc! { "find": "t", "batchSize": batch_size };
    for (k, v) in cmd {
        body.insert(k, v);
    }
    body.insert("$db", "projb");
    let first = router.handle_async(op(body)).await;
    let bytes = first
        .raw_body
        .expect("the wire lane composed the projected reply");
    let decoded: Document = bson::from_slice(&bytes).expect("decode");
    let mut docs = batch_of(&decoded, "firstBatch");
    let mut id = decoded
        .get_document("cursor")
        .and_then(|c| c.get_i64("id"))
        .expect("cursor id");
    while id != 0 {
        let more = router
            .handle_async(op(doc! {
                "getMore": id,
                "collection": "t",
                "batchSize": batch_size,
                "$db": "projb",
            }))
            .await;
        let bytes = more.raw_body.expect("the wire lane composed the page");
        let decoded: Document = bson::from_slice(&bytes).expect("decode");
        docs.extend(batch_of(&decoded, "nextBatch"));
        id = decoded
            .get_document("cursor")
            .and_then(|c| c.get_i64("id"))
            .expect("cursor id");
    }
    docs
}

fn corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "g": 1, "s": "a", "nested": { "k": 5, "v": "x" }, "tags": ["t1", "t2"] },
        doc! { "_id": 2, "g": 2, "s": "b", "nested": { "k": 6 } },
        doc! { "_id": 3, "g": 3 },
        doc! { "_id": 4, "s": "d", "arr": [{ "b": 1 }, { "b": 2 }] },
        doc! { "_id": 5, "g": Bson::Null, "s": "e" },
    ]
}

#[test]
fn inclusion_matches_the_parsed_lane() {
    let router = router_with(corpus());
    for p in [
        doc! { "g": 1_i32 },
        doc! { "g": 1_i32, "s": 1_i32 },
        doc! { "_id": 0_i32, "g": 1_i32 },
        doc! { "nested": 1_i32 },
        doc! { "nested.k": 1_i32 },
        doc! { "arr.b": 1_i32 },
        doc! { "g": 1_i32, "missing": 1_i32 },
    ] {
        let lane = projected(&router, doc! {}, p.clone());
        let parsed = projected_via_agg(&router, doc! {}, p.clone());
        assert_eq!(lane, parsed, "inclusion mismatch on {p:?}");
    }
    // The shape mongod defines: _id leads, the projected fields follow.
    let docs = projected(&router, doc! {}, doc! { "s": 1_i32 });
    assert_eq!(docs.len(), 5);
    assert_eq!(docs[2], doc! { "_id": 3 });
    assert_eq!(docs[0], doc! { "_id": 1, "s": "a" });
}

/// An inclusion projection answers the RECORD's fields in the record's own
/// order, not the projection's (probed against mongod 8.3.9: a document
/// `{_id, z, a, m}` projected with `{m:1, z:1, a:1}` answers
/// `_id, z, a, m`, whatever order the projection names them in, and the
/// projection spec's own order never shows up in the answer).
///
/// Every other fixture in this file has alphabetical field order, so the
/// two orders never differed, this one is deliberately not alphabetical.
#[test]
fn an_inclusion_projection_keeps_the_record_s_field_order() {
    let router = router_with(vec![doc! { "_id": 1, "z": 26, "a": 1, "m": 13 }]);
    for p in [
        doc! { "z": 1_i32, "a": 1_i32 },
        doc! { "a": 1_i32, "z": 1_i32 },
        doc! { "m": 1_i32, "z": 1_i32, "a": 1_i32 },
        doc! { "_id": 0_i32, "z": 1_i32, "a": 1_i32 },
    ] {
        let lane = projected(&router, doc! {}, p.clone());
        let parsed = projected_via_agg(&router, doc! {}, p.clone());
        assert_eq!(lane, parsed, "lane mismatch on {p:?}");
        // The record's order, whatever the projection named: the record
        // holds _id, z, a, m, the answer keeps that order and drops the
        // fields the projection left out.
        let excluded_id = p.get("_id") == Some(&Bson::Int32(0));
        let named: Vec<&str> = p
            .keys()
            .map(|k| k.as_str())
            .filter(|k| *k != "_id")
            .collect();
        let mut expected: Vec<String> = Vec::new();
        if !excluded_id {
            expected.push("_id".to_string());
        }
        for field in ["z", "a", "m"] {
            if named.contains(&field) {
                expected.push(field.to_string());
            }
        }
        let got: Vec<String> = lane[0].keys().cloned().collect();
        assert_eq!(got, expected, "field order on {p:?}");
    }
    // The nested projection keeps the nested document's own order too.
    let router = router_with(vec![doc! { "_id": 1, "n": { "z": 1, "a": 2 } }]);
    let lane = projected(&router, doc! {}, doc! { "n.z": 1_i32, "n.a": 1_i32 });
    let parsed = projected_via_agg(&router, doc! {}, doc! { "n.z": 1_i32, "n.a": 1_i32 });
    assert_eq!(lane, parsed);
    let got: Vec<String> = lane[0]
        .get_document("n")
        .expect("nested")
        .keys()
        .cloned()
        .collect();
    assert_eq!(got, vec!["z".to_string(), "a".to_string()]);
}

#[test]
fn exclusion_matches_the_parsed_lane() {
    let router = router_with(corpus());
    for p in [
        doc! { "g": 0_i32 },
        doc! { "s": 0_i32, "tags": 0_i32 },
        doc! { "nested": 0_i32 },
        doc! { "_id": 0_i32 },
        doc! { "nested.k": 0_i32 },
    ] {
        let lane = projected(&router, doc! {}, p.clone());
        let parsed = projected_via_agg(&router, doc! {}, p.clone());
        assert_eq!(lane, parsed, "exclusion mismatch on {p:?}");
    }
    // An empty projection is the full document, field order kept.
    let lane = projected(&router, doc! { "_id": 2 }, doc! {});
    assert_eq!(lane.len(), 1);
    assert_eq!(
        lane[0],
        doc! { "_id": 2, "g": 2, "s": "b", "nested": { "k": 6 } }
    );
    // Exclusion keeps the record's field order.
    let docs = projected(&router, doc! { "_id": 1 }, doc! { "nested": 0_i32 });
    assert_eq!(docs.len(), 1);
    assert_eq!(
        docs[0],
        doc! { "_id": 1, "g": 1, "s": "a", "tags": ["t1", "t2"] }
    );
}

/// The lane rides a sorted find's materialization too, the projected
/// sort byte lane must order exactly as the parsed projector would.
#[test]
fn a_sorted_projected_find_matches_the_parsed_lane() {
    let docs: Vec<Document> = (0..200)
        .map(|i| {
            doc! { "_id": i, "g": i % 7, "s": format!("u{i}"), "big": "x".repeat(50) }
        })
        .collect();
    let router = router_with(docs);
    let lane = projected(&router, doc! {}, doc! { "g": 1_i32, "s": 1_i32 });
    let parsed = projected_via_agg(&router, doc! {}, doc! { "g": 1_i32, "s": 1_i32 });
    assert_eq!(lane, parsed);
    assert_eq!(lane.len(), 200);
    // The dropped field is gone and the kept ones are exact.
    assert_eq!(lane[3], doc! { "_id": 3, "g": 3, "s": "u3" });
    // A filter rides the lane as well.
    let lane = projected(&router, doc! { "g": 5 }, doc! { "s": 1_i32, "_id": 0_i32 });
    let parsed = projected_via_agg(&router, doc! { "g": 5 }, doc! { "s": 1_i32, "_id": 0_i32 });
    assert_eq!(lane, parsed);
}

/// The wire lane: a projected find's reply is composed from the records'
/// projected bytes. It must answer exactly what the parsed lane answers,
/// document for document, including the pages a getMore drains.
#[tokio::test]
async fn the_wire_lane_projects_exactly_like_the_parsed_lane() {
    let router = router_with(corpus());
    for p in [
        doc! { "g": 1_i32 },
        doc! { "g": 1_i32, "s": 1_i32 },
        doc! { "_id": 0_i32, "g": 1_i32 },
        doc! { "nested": 1_i32 },
        doc! { "nested.k": 1_i32 },
        doc! { "arr.b": 1_i32 },
        doc! { "s": 0_i32 },
        doc! { "nested": 0_i32 },
    ] {
        let wire = drained(&router, doc! { "projection": p.clone() }, 2).await;
        let parsed = projected(&router, doc! {}, p.clone());
        assert_eq!(wire, parsed, "wire lane mismatch on {p:?}");
        let via_agg = projected_via_agg(&router, doc! {}, p.clone());
        assert_eq!(wire, via_agg, "wire lane disagrees with $project on {p:?}");
    }
}

/// A projected find with a filter, a sort and a skip rides the lane too.
#[tokio::test]
async fn a_filtered_sorted_projected_find_pages_correctly() {
    let docs: Vec<Document> = (0..120)
        .map(|i| doc! { "_id": i, "g": i % 5, "s": format!("u{i}") })
        .collect();
    let router = router_with(docs);
    let cmd = doc! {
        "filter": { "g": { "$lt": 4 } },
        "sort": { "_id": -1_i32 },
        "projection": { "s": 1_i32 },
        "skip": 3_i32,
    };
    let wire = drained(&router, cmd.clone(), 5).await;
    // The parsed lane's own order for the same query.
    let resp = router.handle(op(doc! {
        "find": "t",
        "filter": cmd.get("filter").cloned().unwrap(),
        "sort": cmd.get("sort").cloned().unwrap(),
        "projection": cmd.get("projection").cloned().unwrap(),
        "skip": 3_i32,
        "batchSize": 10_000_i32,
        "$db": "projb",
    }));
    let reference: Vec<Document> = resp
        .body
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("batch")
        .iter()
        .filter_map(|d| d.as_document().cloned())
        .collect();
    assert_eq!(wire, reference, "the paged projected find must match");
    assert_eq!(wire.len(), 4 * 24 - 3);
}

/// A projection the byte projector cannot answer on its own, a `$slice`,
/// stays on the parsed lane: the wire answers with a built body, and the
/// documents are the parsed lane's.
#[tokio::test]
async fn a_special_projection_stays_parsed() {
    let router = router_with(corpus());
    let p = doc! { "tags": { "$slice": 1_i32 } };
    let reply = router
        .handle_async(op(doc! {
            "find": "t",
            "projection": p.clone(),
            "batchSize": 10_000_i32,
            "$db": "projb",
        }))
        .await;
    assert!(
        reply.raw_body.is_none(),
        "a $slice projection stays on the parsed lane"
    );
    let docs = batch_of(&reply.body, "firstBatch");
    let parsed = projected(&router, doc! {}, p);
    assert_eq!(docs, parsed);
    assert_eq!(docs.len(), 5);
}
