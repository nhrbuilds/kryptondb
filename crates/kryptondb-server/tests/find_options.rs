//! The find options mongod 8.x accepts, pinned to probes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;
use std::time::Duration;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch").or_else(|| c.get("nextBatch")) {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

fn router_with_index() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "a": 1, "b": 5 },
            doc! { "_id": 2, "a": 2, "b": 4 },
            doc! { "_id": 3, "a": 3, "b": 3 },
        ],
    )
    .unwrap();
    e.create_index("t", "c", &doc! { "a": 1 }).unwrap();
    Router::new(e)
}

#[test]
fn return_key_projects_the_index_key() {
    let r = router_with_index();
    let resp = r.handle(op(doc! {
        "find": "c", "filter": { "a": { "$gte": 1 } },
        "projection": { "b": 0 }, "returnKey": true, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        batch(&resp.body),
        vec![
            doc! { "_id": 1, "a": 1 },
            doc! { "_id": 2, "a": 2 },
            doc! { "_id": 3, "a": 3 },
        ]
    );
    // No usable index: mongod ignores returnKey.
    let resp = r.handle(op(doc! {
        "find": "c", "filter": { "b": 5 }, "returnKey": true, "$db": "t",
    }));
    assert_eq!(batch(&resp.body)[0], doc! { "_id": 1, "a": 1, "b": 5 });
}

#[test]
fn show_record_id_adds_the_insertion_sequence() {
    let r = router_with_index();
    let resp = r.handle(op(doc! {
        "find": "c", "filter": {}, "showRecordId": true,
        "projection": { "_id": 1 }, "$db": "t",
    }));
    let docs = batch(&resp.body);
    assert_eq!(docs[0].get("$recordId").and_then(|v| v.as_i64()), Some(1));
    assert_eq!(docs[1].get("$recordId").and_then(|v| v.as_i64()), Some(2));
    assert_eq!(docs[2].get("$recordId").and_then(|v| v.as_i64()), Some(3));
}

/// The same for a projected find: the projection rides the cursor, and a
/// `noCursorTimeout` cursor still outlives the reaper.
#[test]
fn a_projected_no_cursor_timeout_cursor_survives_the_reaper() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        (1..=3)
            .map(|i| doc! { "_id": i, "a": i, "b": i * 2 })
            .collect(),
    )
    .unwrap();
    let r = Router::with_limits(e, Duration::from_millis(10), 100);
    let resp = r.handle(op(doc! {
        "find": "c",
        "filter": {},
        "projection": { "a": 1 },
        "batchSize": 1,
        "noCursorTimeout": true,
        "$db": "t",
    }));
    let id = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get("id")
        .and_then(|v| v.as_i64())
        .unwrap();
    assert_ne!(id, 0);
    std::thread::sleep(Duration::from_millis(30));
    r.cursors().reap_expired();
    assert_eq!(
        r.cursors().len(),
        1,
        "the noCursorTimeout cursor was reaped"
    );
    let more = r.handle(op(doc! { "getMore": id, "batchSize": 10, "$db": "t" }));
    assert_eq!(code(&more.body), 0, "getMore failed: {:?}", more.body);
    let docs = batch(&more.body);
    assert_eq!(docs.len(), 2, "{:?}", more.body);
    // The drained batch carries the projection.
    for d in &docs {
        assert!(d.get("a").is_some(), "the projection was dropped: {d:?}");
        assert!(d.get("b").is_none(), "a dropped field survived: {d:?}");
    }
}

#[test]
fn no_cursor_timeout_survives_the_reaper() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        (1..=3).map(|i| doc! { "_id": i, "a": i }).collect(),
    )
    .unwrap();
    let r = Router::with_limits(e, Duration::from_millis(10), 100);
    let resp = r.handle(op(doc! {
        "find": "c", "filter": {}, "batchSize": 1, "noCursorTimeout": true, "$db": "t",
    }));
    let id = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get("id")
        .and_then(|v| v.as_i64())
        .unwrap();
    assert_ne!(id, 0);
    std::thread::sleep(Duration::from_millis(30));
    r.cursors().reap_expired();
    assert_eq!(r.cursors().len(), 1, "noCursorTimeout cursor was reaped");
    let more = r.handle(op(doc! { "getMore": id, "batchSize": 10, "$db": "t" }));
    assert_eq!(code(&more.body), 0, "getMore failed: {:?}", more.body);
    assert_eq!(batch(&more.body).len(), 2, "{:?}", more.body);

    // A normal cursor is reaped after the same wait.
    let resp = r.handle(op(doc! {
        "find": "c", "filter": {}, "batchSize": 1, "$db": "t",
    }));
    let id = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get("id")
        .and_then(|v| v.as_i64())
        .unwrap();
    std::thread::sleep(Duration::from_millis(30));
    r.cursors().reap_expired();
    let more = r.handle(op(doc! { "getMore": id, "batchSize": 10, "$db": "t" }));
    assert_eq!(code(&more.body), 43);
}

#[test]
fn allow_disk_use_is_accepted_with_or_without_a_sort() {
    // Probed on mongod 9.0.9: both forms return ok:1 with every document.
    let r = router_with_index();
    for body in [
        doc! { "find": "c", "filter": {}, "allowDiskUse": true, "$db": "t" },
        doc! { "find": "c", "filter": {}, "allowDiskUse": true, "sort": { "a": 1 }, "$db": "t" },
    ] {
        let resp = r.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        assert_eq!(batch(&resp.body).len(), 3);
    }
}

/// A negative `limit` is mongod's BadValue refusal, in every find lane; it is
/// not a request for one batch (`singleBatch: true` is), and nothing runs.
#[test]
fn negative_limit_is_refused() {
    let r = router_with_index();
    for body in [
        doc! { "find": "c", "filter": {}, "limit": -1_i64, "singleBatch": true, "$db": "t" },
        doc! { "find": "c", "filter": {}, "limit": -2_i64, "batchSize": 1_i32, "$db": "t" },
        doc! { "find": "c", "filter": {}, "limit": -1_i32, "collation": { "locale": "en" }, "$db": "t" },
    ] {
        let resp = r.handle(op(body)).body;
        assert_eq!(resp.get("ok"), Some(&Bson::Double(0.0)), "{resp:?}");
        assert_eq!(code(&resp), 2, "{resp:?}");
        assert_eq!(resp.get_str("codeName"), Ok("BadValue"), "{resp:?}");
    }
    // Zero and positive limits still answer.
    let resp = r
        .handle(op(
            doc! { "find": "c", "filter": {}, "limit": 0_i64, "$db": "t" },
        ))
        .body;
    assert_eq!(batch(&resp).len(), 3, "{resp:?}");
    let resp = r
        .handle(op(
            doc! { "find": "c", "filter": {}, "limit": 2_i64, "$db": "t" },
        ))
        .body;
    assert_eq!(batch(&resp).len(), 2, "{resp:?}");
}
