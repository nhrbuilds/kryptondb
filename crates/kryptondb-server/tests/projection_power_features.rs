//! Tier 3b: projection power features, $slice (n and [skip, limit]),
//! $elemMatch, positional `arr.$`, $meta rejection, through find and
//! findAndModify, with realistic corpora.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn one(router: &Router, coll: &str, filter: Document, projection: Document) -> Document {
    let resp = router.handle(op(doc! {
        "find": coll, "filter": filter, "projection": projection, "batchSize": 1000, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "find must succeed: {:?}",
        resp.body
    );
    let mut batch = first_batch(&resp.body);
    assert!(!batch.is_empty(), "expected a doc: {:?}", resp.body);
    batch.remove(0)
}

fn arr_i32(d: &Document, k: &str) -> Vec<i32> {
    d.get_array(k)
        .unwrap()
        .iter()
        .filter_map(|v| v.as_i32())
        .collect()
}

/// $slice: positive n, negative n, and the [skip, limit] form; $slice alone
/// does not change which other fields are included (mongod semantics).
#[test]
fn slice_forms() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![doc! { "_id": 1, "scores": [10, 20, 30, 40, 50], "name": "a" }],
    )
    .unwrap();
    let router = Router::new(e);

    let d = one(&router, "c", doc! {}, doc! { "scores": { "$slice": 2 } });
    assert_eq!(arr_i32(&d, "scores"), vec![10, 20], "first two");
    assert_eq!(
        d.get_str("name").ok(),
        Some("a"),
        "$slice alone keeps other fields"
    );
    assert_eq!(d.get_i32("_id").ok(), Some(1));

    let d = one(&router, "c", doc! {}, doc! { "scores": { "$slice": -2 } });
    assert_eq!(arr_i32(&d, "scores"), vec![40, 50], "last two");

    let d = one(
        &router,
        "c",
        doc! {},
        doc! { "scores": { "$slice": [1, 3] } },
    );
    assert_eq!(arr_i32(&d, "scores"), vec![20, 30, 40], "skip 1, take 3");

    let d = one(
        &router,
        "c",
        doc! {},
        doc! { "scores": { "$slice": [1, -2] } },
    );
    // skip 1 → [20,30,40,50]; negative limit keeps the last 2 → [40,50].
    assert_eq!(arr_i32(&d, "scores"), vec![40, 50], "skip 1, last 2");

    // $slice beside an inclusion: the sliced field IS included.
    let d = one(
        &router,
        "c",
        doc! {},
        doc! { "name": 1, "scores": { "$slice": 2 } },
    );
    assert_eq!(d.get_str("name").ok(), Some("a"));
    assert_eq!(
        arr_i32(&d, "scores"),
        vec![10, 20],
        "sliced field included beside include"
    );
    assert!(d.get("scores").is_some());
}

/// $elemMatch projection returns the first matching element only.
#[test]
fn elemmatch_projection() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "school",
        vec![doc! {
            "_id": 7, "zipcode": "63109",
            "students": [
                doc! { "name": "john", "school": 102, "age": 10 },
                doc! { "name": "jess", "school": 102, "age": 11 },
                doc! { "name": "jeff", "school": 108, "age": 15 },
            ],
        }],
    )
    .unwrap();
    let router = Router::new(e);

    // The manual's example: first student matching school 102.
    let d = one(
        &router,
        "school",
        doc! { "zipcode": "63109" },
        doc! { "students": { "$elemMatch": { "school": 102 } } },
    );
    let students = d.get_array("students").unwrap();
    assert_eq!(students.len(), 1, "only the first match: {:?}", students);
    assert_eq!(
        students[0].as_document().unwrap().get_str("name").ok(),
        Some("john")
    );

    // No match → field omitted entirely.
    let d = one(
        &router,
        "school",
        doc! { "zipcode": "63109" },
        doc! { "students": { "$elemMatch": { "school": 999 } } },
    );
    assert!(
        d.get("students").is_none(),
        "no match omits the field: {:?}",
        d
    );
    assert_eq!(d.get_i32("_id").ok(), Some(7));

    // Operator condition form ($gte).
    let d = one(
        &router,
        "school",
        doc! {},
        doc! { "students": { "$elemMatch": { "age": { "$gte": 15 } } } },
    );
    let students = d.get_array("students").unwrap();
    assert_eq!(students.len(), 1);
    assert_eq!(
        students[0].as_document().unwrap().get_str("name").ok(),
        Some("jeff")
    );
}

/// Positional projection: `arr.$` returns the first element matching the
/// FILTER condition.
#[test]
fn positional_projection() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "xs": [50, 60, 70, 80] }])
        .unwrap();
    let router = Router::new(e);

    let d = one(
        &router,
        "c",
        doc! { "xs": { "$gte": 60 } },
        doc! { "xs.$": 1 },
    );
    assert_eq!(
        arr_i32(&d, "xs"),
        vec![60],
        "first element matching the filter"
    );
    assert_eq!(d.get_i32("_id").ok(), Some(1));

    // Filter matching nothing → field omitted.
    let resp = router.handle(op(doc! {
        "find": "c", "filter": { "xs": 999 }, "projection": { "xs.$": 1 }, "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 0, "no match, no doc");

    // With a dotted array-of-subdoc filter: {"items.qty": {$gte: 5}} → first.
    let e2 = Arc::new(Engine::new());
    e2.insert_documents(
        "t",
        "orders",
        vec![doc! {
            "_id": 1,
            "items": [
                doc! { "sku": "a", "qty": 2 },
                doc! { "sku": "b", "qty": 7 },
                doc! { "sku": "c", "qty": 9 },
            ],
        }],
    )
    .unwrap();
    let router = Router::new(e2);
    let resp = router.handle(op(doc! {
        "find": "orders",
        "filter": { "items.qty": { "$gte": 5 } },
        "projection": { "items.$": 1 },
        "$db": "t",
    }));
    let d = first_batch(&resp.body).remove(0);
    let items = d.get_array("items").unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].as_document().unwrap().get_str("sku").ok(),
        Some("b")
    );
}

/// $meta projection fails with the text-index error, never silently.
#[test]
fn meta_projection_fails_without_text_index() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": "x" }])
        .unwrap();
    let router = Router::new(e);
    let resp = router.handle(op(doc! {
        "find": "c", "projection": { "score": { "$meta": "textScore" } }, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    // mongod's exact shape (probed): a $meta textScore projection without a
    // text query cannot produce the value.
    assert!(
        resp.body
            .get_str("errmsg")
            .map(|e| e.contains("text score metadata"))
            .unwrap_or(false),
        "error must name the missing text score: {:?}",
        resp.body
    );
}

/// Projection power features through findAndModify.
#[test]
fn find_and_modify_with_projection() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![doc! { "_id": 1, "xs": [1, 5, 9], "name": "n" }],
    )
    .unwrap();
    let router = Router::new(e);
    let resp = router.handle(op(doc! {
        "findAndModify": "c",
        "query": { "_id": 1 },
        "update": { "$set": { "xs.2": 10 } },
        "fields": { "xs": { "$slice": 2 } },
        "new": true,
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let value = resp
        .body
        .get_document("value")
        .cloned()
        .expect("findAndModify returns the doc");
    assert_eq!(
        arr_i32(&value, "xs"),
        vec![1, 5],
        "$slice applied to the returned doc"
    );
    // $slice alone does not restrict other fields (mongod's documented rule).
    assert_eq!(value.get_str("name").ok(), Some("n"));
}

/// All three features at once over a 2,000-doc corpus: no cross-talk.
#[test]
fn projection_features_at_scale() {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = (0..2000)
        .map(|i| {
            doc! {
                "_id": i,
                "scores": [i, (i * 2), (i * 3), (i * 4)],
                "grade": (i % 100),
            }
        })
        .collect();
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "find": "c",
        "filter": { "scores": { "$gte": 5 } },
        "projection": { "scores": { "$slice": 2 }, "grade": 1 },
        "batchSize": 5000,
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    // Docs 0 and 1 have every score below 5, so the filter excludes them.
    assert_eq!(batch.len(), 1998, "{:?}", batch.len());
    let first = &batch[0];
    assert_eq!(
        first.get_i32("_id").ok(),
        Some(2),
        "docs 0 and 1 have no score >= 5"
    );
    assert_eq!(arr_i32(first, "scores"), vec![2, 4], "sliced to two");
    assert_eq!(
        first.get_i32("grade").ok(),
        Some(2),
        "included field present"
    );
    assert!(
        first.get("name").is_none(),
        "no other fields in include mode"
    );
}
