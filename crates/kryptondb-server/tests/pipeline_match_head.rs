//! The pipeline's `$match` head, and the count fast path's `$text` plan.
//!
//! A leading `$match` is answered by the collection's own planner: the
//! index candidates, the byte matcher, the text index's postings. The
//! documents it returns must be the documents the materialized path
//! returned, and a `$text` count must be the count the pipeline answers.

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

fn any_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor").and_then(|v| v.as_document()) {
        Some(c) => match (c.get("nextBatch"), c.get("firstBatch")) {
            (Some(Bson::Array(a)), _) | (None, Some(Bson::Array(a))) => {
                a.iter().filter_map(|v| v.as_document().cloned()).collect()
            }
            _ => vec![],
        },
        None => vec![],
    }
}

/// A driver pages a cursor with getMore until it is exhausted: find
/// replies default to a 101-doc firstBatch, so drain the rest.
fn drain(router: &Router, mut resp: Document) -> Vec<Document> {
    let mut out = first_batch(&resp);
    while let Some(cursor) = resp.get("cursor").and_then(|v| v.as_document()).cloned() {
        let id = match cursor.get("id") {
            Some(Bson::Int64(0)) | None => break,
            Some(Bson::Int64(i)) => *i,
            Some(Bson::Int32(i)) => *i as i64,
            _ => break,
        };
        let ns = cursor.get_str("ns").unwrap_or_default().to_string();
        let (db, coll) = ns.split_once('.').unwrap_or(("", ""));
        resp = router
            .handle(op(doc! {
                "getMore": Bson::Int64(id), "collection": coll, "$db": db,
            }))
            .body;
        let got = any_batch(&resp);
        if got.is_empty() {
            break;
        }
        out.extend(got);
    }
    out
}

/// The `_id`s of a batch, sorted: two lanes are compared as the SETS
/// they are, because the planner may answer in index order where a
/// materialized scan answered in insertion order.
fn ids(docs: &[Document]) -> Vec<i64> {
    let mut out: Vec<i64> = docs
        .iter()
        .filter_map(|d| d.get("_id"))
        .filter_map(|v| match v {
            Bson::Int32(i) => Some(*i as i64),
            Bson::Int64(i) => Some(*i),
            _ => None,
        })
        .collect();
    out.sort_unstable();
    out
}

fn count_of(resp: &Document) -> i64 {
    let batch = first_batch(resp);
    let d = batch.first().expect("a count reply carries one document");
    match d.get("n") {
        Some(Bson::Int32(v)) => *v as i64,
        Some(Bson::Int64(v)) => *v,
        other => panic!("no count in {:?}", other),
    }
}

fn corpus() -> Vec<Document> {
    (0..200)
        .map(|i| {
            doc! {
                "_id": i,
                "g": i % 100,
                "s": format!("user{i}"),
                "body": format!("the quick brown fox number{i}"),
            }
        })
        .collect()
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", corpus()).unwrap();
    Router::new(e)
}

fn aggregate(r: &Router, pipeline: Vec<Document>) -> Document {
    r.handle(op(doc! {
        "aggregate": "c", "pipeline": pipeline, "cursor": {}, "$db": "t",
    }))
    .body
}

/// A leading `$match` must return the documents `find` returns for the
/// same filter.
#[test]
fn a_match_head_agrees_with_find() {
    let r = router();
    let filter = doc! { "g": { "$gte": 50_i32 } };

    let head = aggregate(&r, vec![doc! { "$match": filter.clone() }]);
    assert_eq!(head.get("ok"), Some(&Bson::Double(1.0)), "{:?}", head);

    let found = r
        .handle(op(doc! {
            "find": "c", "filter": filter, "$db": "t",
        }))
        .body;
    assert_eq!(found.get("ok"), Some(&Bson::Double(1.0)), "{:?}", found);

    assert_eq!(
        ids(&first_batch(&head)),
        ids(&drain(&r, found)),
        "the $match head must return the documents find returns"
    );
    assert_eq!(ids(&first_batch(&head)).len(), 100);
}

/// A `$text` match head returns the matches, and the count fast path
/// answers the same count the pipeline answers.
#[test]
fn a_text_match_head_agrees_with_find_and_with_the_count() {
    let r = router();
    let created = r
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "body": "text" }, "name": "body_text" }],
            "$db": "t",
        }))
        .body;
    assert_eq!(created.get("ok"), Some(&Bson::Double(1.0)), "{:?}", created);

    // "number7" is ONE document's token: "number17" and "number70" are
    // different tokens.
    let head = aggregate(
        &r,
        vec![doc! { "$match": { "$text": { "$search": "number7" } } }],
    );
    assert_eq!(head.get("ok"), Some(&Bson::Double(1.0)), "{:?}", head);
    let got = ids(&first_batch(&head));
    assert_eq!(got, vec![7], "{:?}", head);

    // The head carries the text score beside the document.
    assert!(
        first_batch(&head)[0].contains_key(kryptondb_core::collection::TEXT_SCORE_FIELD),
        "the head carries the text score: {:?}",
        head
    );

    let found = r
        .handle(op(doc! {
            "find": "c", "filter": { "$text": { "$search": "number7" } }, "$db": "t",
        }))
        .body;
    assert_eq!(ids(&drain(&r, found)), got);

    // The count fast path and the materialized group path must agree.
    // "fox" is in every document.
    let counted = aggregate(
        &r,
        vec![
            doc! { "$match": { "$text": { "$search": "fox" } } },
            doc! { "$count": "n" },
        ],
    );
    assert_eq!(counted.get("ok"), Some(&Bson::Double(1.0)), "{:?}", counted);
    assert_eq!(count_of(&counted), 200);

    let grouped = aggregate(
        &r,
        vec![
            doc! { "$match": { "$text": { "$search": "fox" } } },
            doc! { "$group": { "_id": Bson::Null, "n": { "$sum": 1_i32 } } },
        ],
    );
    assert_eq!(grouped.get("ok"), Some(&Bson::Double(1.0)), "{:?}", grouped);
    assert_eq!(count_of(&grouped), 200);
}

/// An invalid filter in a `$match` head fails the way the stage would
/// have failed it.
#[test]
fn an_invalid_filter_in_a_match_head_fails_loudly() {
    let r = router();
    let head = aggregate(&r, vec![doc! { "$match": { "a": { "$bogus": 1_i32 } } }]);
    assert_eq!(head.get("ok"), Some(&Bson::Double(0.0)), "{:?}", head);
    assert!(
        head.get_str("errmsg").is_ok(),
        "the failure carries a message: {:?}",
        head
    );
}

/// A `$match` head under a collation answers the collation's answer: the
/// head stays off the collated path, so the pipeline's own collation
/// rule applies.
#[test]
fn a_match_head_under_a_collation_answers_the_collation() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "s": "Café" },
            doc! { "_id": 2, "s": "cafe" },
            doc! { "_id": 3, "s": "other" },
        ],
    )
    .unwrap();
    let r = Router::new(e);

    let head = r
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [ { "$match": { "s": "café" } } ],
            "cursor": {},
            "collation": { "locale": "en", "strength": 2_i32 },
            "$db": "t",
        }))
        .body;
    assert_eq!(head.get("ok"), Some(&Bson::Double(1.0)), "{:?}", head);
    // Strength 2 ignores case but not the accent: "Café" matches,
    // "cafe" does not.
    assert_eq!(ids(&first_batch(&head)), vec![1], "{:?}", head);
}
