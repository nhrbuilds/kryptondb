//! `$sampleRate`: mongod's probabilistic query predicate. Probed on 8.3.9:
//! 0 matches nothing, 1 matches everything, a value outside [0,1] is
//! `BadValue` (2) with "numeric argument to $sampleRate must be in [0, 1]",
//! and the predicate works in find, count, update, delete and `$match`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("sr", "c", (1..=4).map(|i| doc! { "_id": i }).collect())
        .unwrap();
    Router::new(e)
}

fn docs(resp: &Document) -> Vec<Document> {
    resp.get_document("cursor")
        .ok()
        .and_then(|c| c.get("firstBatch"))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

#[test]
fn edges_are_exact_and_out_of_range_is_bad_value() {
    let r = router();
    for (p, want) in [
        (Bson::Double(0.0), 0),
        (Bson::Double(1.0), 4),
        (Bson::Int32(0), 0),
        (Bson::Int32(1), 4),
    ] {
        let resp = r.handle(op(doc! {
            "find": "c", "filter": { "$sampleRate": p }, "$db": "sr",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        assert_eq!(docs(&resp.body).len(), want);
    }
    let resp = r.handle(op(doc! {
        "find": "c", "filter": { "$sampleRate": 2.0 }, "$db": "sr",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(2)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get_str("errmsg").ok(),
        Some("numeric argument to $sampleRate must be in [0, 1]")
    );
}

#[test]
fn applies_to_count_update_delete_and_match() {
    let r = router();
    let resp = r.handle(op(doc! {
        "count": "c", "query": { "$sampleRate": 1.0 }, "$db": "sr",
    }));
    assert_eq!(resp.body.get_i32("n").ok(), Some(4), "{:?}", resp.body);

    let resp = r.handle(op(doc! {
        "delete": "c", "deletes": [{ "q": { "$sampleRate": 0.0 }, "limit": 0 }],
        "$db": "sr",
    }));
    assert_eq!(resp.body.get_i32("n").ok(), Some(0), "{:?}", resp.body);

    let resp = r.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "$sampleRate": 1.0 }, "u": { "$set": { "x": 1 } }, "multi": true }],
        "$db": "sr",
    }));
    assert_eq!(resp.body.get_i32("n").ok(), Some(4), "{:?}", resp.body);

    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$match": { "$sampleRate": 1.0 } }, { "$count": "n" }],
        "$db": "sr",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
}
