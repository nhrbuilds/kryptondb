//! Session reaping (mongod's `logicalSessionTimeoutMinutes` contract, 30
//! minutes, probed in `hello`): a session idle past its TTL dies with
//! everything it holds, its pinned snapshot, its retryable-write cache
//! entries, and its cursors INCLUDING `noCursorTimeout` ones.

use std::sync::Arc;
use std::time::Duration;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn lsid() -> Document {
    doc! { "id": Bson::Binary(bson::Binary {
        subtype: bson::spec::BinarySubtype::Uuid,
        bytes: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
    }) }
}

fn router_with_corpus() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let batch: Vec<Document> = (0..200).map(|i| doc! { "_id": i, "a": i }).collect();
    router.handle(op(doc! { "insert": "c", "documents": batch, "$db": "t" }));
    router
}

/// A session idle past its TTL is reaped; a fresh one survives.
#[test]
fn idle_session_is_reaped_fresh_one_survives() {
    let router = router_with_corpus();
    let old = lsid();
    let fresh = doc! { "id": Bson::Binary(bson::Binary {
        subtype: bson::spec::BinarySubtype::Uuid,
        bytes: vec![9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9],
    }) };
    router.handle(op(doc! { "find": "c", "lsid": old.clone(), "$db": "t" }));
    router.handle(op(doc! { "find": "c", "lsid": fresh.clone(), "$db": "t" }));
    // Zero TTL: everything idle counts.
    let expired = router.reap_idle_sessions(Duration::ZERO);
    assert_eq!(expired.len(), 2, "{expired:?}");
    assert!(expired.contains(&crate_ls_id(&old)), "{expired:?}");
    // A long TTL keeps everything.
    assert!(router
        .reap_idle_sessions(Duration::from_secs(1800))
        .is_empty());
}

fn crate_ls_id(lsid_doc: &Document) -> String {
    // The router keys activity by the same session_id() rendering (which
    // reads the `lsid` field of a command body).
    let body = doc! { "lsid": lsid_doc.clone() };
    kryptondb_server::session::session_id(&body).unwrap()
}

/// Session expiry kills a session's cursors, including a `noCursorTimeout`
/// one, and drops its retryable-write cache.
#[test]
fn session_expiry_kills_cursors_and_retry_cache() {
    let router = router_with_corpus();
    let sid = lsid();
    // A cursor with noCursorTimeout: true (needs a result over one batch).
    let batch: Vec<Document> = (0..200).map(|i| doc! { "_id": i, "a": i }).collect();
    router.handle(op(doc! {
        "insert": "big",
        "documents": (0..300).map(|i| doc! { "_id": i, "a": i }).collect::<Vec<_>>(),
        "$db": "t",
    }));
    let _ = batch;
    let reply = router
        .handle(op(doc! {
            "find": "big",
            "filter": { "a": { "$gte": 0 } },
            "batchSize": 101_i32,
            "noCursorTimeout": true,
            "lsid": sid.clone(),
            "$db": "t",
        }))
        .body;
    let cursor_id = reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get("id").and_then(|v| v.as_i64()))
        .unwrap_or(0);
    assert_ne!(cursor_id, 0, "expected a paged cursor: {reply:?}");

    // A retryable write cached under the session.
    let write = doc! {
        "insert": "big",
        "documents": [doc! { "_id": 1000_i32 }],
        "lsid": sid.clone(),
        "txnNumber": 1_i64,
        "stmtId": 0_i32,
        "$db": "t",
    };
    router.handle(op(write.clone()));
    // The retry replays the cached reply (no duplicate insert).
    let replay = router.handle(op(write.clone())).body;
    assert_eq!(replay.get_i32("n").unwrap(), 1, "{replay:?}");

    // Reap the session (injected TTL: zero).
    let expired = router.reap_idle_sessions(Duration::ZERO);
    assert!(expired.contains(&crate_ls_id(&sid)));
    let killed = router.reap_session(&crate_ls_id(&sid));
    assert_eq!(
        killed, 1,
        "the noCursorTimeout cursor died with the session"
    );

    // The cursor is gone: getMore answers CursorNotFound (43), mongod's shape.
    let more = router
        .handle(op(
            doc! { "getMore": cursor_id, "collection": "big", "$db": "t" },
        ))
        .body;
    assert_eq!(more.get_i32("code").unwrap_or(0), 43, "{more:?}");

    // The retry cache is empty: the same statement RE-EXECUTES instead of
    // replaying, it runs for real and hits the duplicate key from the first
    // execution (mongod semantics: an expired session's retryable state is
    // gone).
    let rerun = router.handle(op(write)).body;
    let dup = rerun
        .get_array("writeErrors")
        .ok()
        .and_then(|e| e.first())
        .and_then(|e| e.as_document())
        .and_then(|d| d.get_i32("code").ok());
    assert_eq!(dup, Some(11000), "the write re-ran: {rerun:?}");
    let count = router
        .handle(op(
            doc! { "count": "big", "query": { "_id": 1000_i32 }, "$db": "t" },
        ))
        .body;
    assert_eq!(
        count.get_i32("n").unwrap(),
        1,
        "exactly one write landed: {count:?}"
    );
}
