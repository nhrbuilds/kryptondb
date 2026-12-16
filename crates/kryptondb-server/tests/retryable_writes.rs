//! Retryable writes the way drivers actually send them: `lsid` + `txnNumber`
//! and NO `stmtId`, which the old cache could never match, so a retried write
//! executed twice (an `$inc` applied twice, an insert answering E11000).
//!
//! The statement index is the statement's position in the batch (0..N), so a
//! retry of the same command replays the cached reply instead of re-running.

use std::sync::Arc;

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
        bytes: vec![7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7],
    }) }
}

fn router_with(docs: Vec<Document>) -> Router {
    let engine = Engine::new();
    engine.insert_documents("t", "c", docs).unwrap();
    Router::new(Arc::new(engine))
}

fn value(router: &Router, id: i32, field: &str) -> i32 {
    let resp = router
        .handle(op(doc! {
            "find": "c", "$db": "t", "filter": { "_id": id }
        }))
        .body;
    resp.get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .and_then(|a| a.first().and_then(|d| d.as_document().cloned()))
        .and_then(|d| d.get_i32(field).ok())
        .unwrap_or(i32::MIN)
}

/// A retried `$inc` applies once: the second send replays the cached reply.
#[test]
fn retried_update_inc_applies_once() {
    let router = router_with(vec![doc! { "_id": 1, "n": 0_i32 }]);
    let update = doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "n": 1_i32 } } }],
        "lsid": lsid(),
        "txnNumber": 7_i64,
        "$db": "t",
    };
    let first = router.handle(op(update.clone())).body;
    assert_eq!(first.get_i32("n").unwrap(), 1, "{first:?}");
    assert_eq!(value(&router, 1, "n"), 1);

    let retried = router.handle(op(update.clone())).body;
    assert_eq!(
        retried.get_i32("n").unwrap(),
        1,
        "the retry replays the reply, it does not apply again: {retried:?}"
    );
    assert_eq!(value(&router, 1, "n"), 1, "the value moved once");
}

/// A retried insert replays success instead of answering a duplicate `_id`.
#[test]
fn retried_insert_replays_success() {
    let router = router_with(vec![doc! { "_id": 1 }]);
    let insert = doc! {
        "insert": "c",
        "documents": [{ "_id": 2, "v": 1_i32 }],
        "lsid": lsid(),
        "txnNumber": 8_i64,
        "$db": "t",
    };
    let first = router.handle(op(insert.clone())).body;
    assert_eq!(first.get_i32("n").unwrap(), 1, "{first:?}");
    let retried = router.handle(op(insert.clone())).body;
    assert_eq!(retried.get_i32("n").unwrap(), 1, "{retried:?}");
    assert!(
        retried.get_array("writeErrors").is_err(),
        "a retry must not report a duplicate key: {retried:?}"
    );
}

/// A retried delete replays its count instead of deleting a second document.
#[test]
fn retried_delete_replays_its_count() {
    let router = router_with(vec![
        doc! { "_id": 1, "g": 1_i32 },
        doc! { "_id": 2, "g": 1_i32 },
    ]);
    let delete = doc! {
        "delete": "c",
        "deletes": [{ "q": { "g": 1_i32 }, "limit": 1_i32 }],
        "lsid": lsid(),
        "txnNumber": 9_i64,
        "$db": "t",
    };
    let first = router.handle(op(delete.clone())).body;
    assert_eq!(first.get_i32("n").unwrap(), 1, "{first:?}");
    let retried = router.handle(op(delete.clone())).body;
    assert_eq!(retried.get_i32("n").unwrap(), 1, "{retried:?}");
    let left = router
        .handle(op(doc! { "find": "c", "$db": "t", "filter": {} }))
        .body;
    let n = left
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(n, 1, "the retry deleted nothing");
}

/// A retried findAndModify replays its answer.
#[test]
fn retried_find_and_modify_replays() {
    let router = router_with(vec![doc! { "_id": 1, "n": 0_i32 }]);
    let fam = doc! {
        "findAndModify": "c",
        "query": { "_id": 1 },
        "update": { "$inc": { "n": 1_i32 } },
        "lsid": lsid(),
        "txnNumber": 10_i64,
        "$db": "t",
    };
    let first = router.handle(op(fam.clone())).body;
    assert_eq!(
        first
            .get_document("lastErrorObject")
            .ok()
            .and_then(|l| l.get_i32("n").ok()),
        Some(1),
        "{first:?}"
    );
    // The replayed reply IS the first one (value is the pre-image).
    let retried = router.handle(op(fam.clone())).body;
    assert_eq!(retried, first, "the retry replays the cached reply");
    assert_eq!(value(&router, 1, "n"), 1, "the retry must not apply twice");
}

/// A different transaction number is a different write: it runs.
#[test]
fn a_new_txn_number_runs() {
    let router = router_with(vec![doc! { "_id": 1, "n": 0_i32 }]);
    let mut update = doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "n": 1_i32 } } }],
        "lsid": lsid(),
        "txnNumber": 11_i64,
        "$db": "t",
    };
    router.handle(op(update.clone()));
    update.insert("txnNumber", 12_i64);
    let second = router.handle(op(update)).body;
    assert_eq!(second.get_i32("n").unwrap(), 1, "{second:?}");
    assert_eq!(value(&router, 1, "n"), 2, "a new txnNumber is a new write");
}

/// An explicit `stmtId` still keys the cache exactly as before.
#[test]
fn explicit_statement_ids_still_key_the_cache() {
    let router = router_with(vec![doc! { "_id": 1, "n": 0_i32 }]);
    let update = doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$inc": { "n": 1_i32 } } }],
        "lsid": lsid(),
        "txnNumber": 13_i64,
        "stmtId": 0_i32,
        "$db": "t",
    };
    router.handle(op(update.clone()));
    router.handle(op(update));
    assert_eq!(value(&router, 1, "n"), 1);
}

#[test]
fn retryable_update_refuses_multi_true_with_invalid_options() {
    let router = router_with(vec![
        doc! { "_id": 1, "n": 0_i32 },
        doc! { "_id": 2, "n": 0_i32 },
    ]);

    // Ordered batch stops at the multi: true statement with writeError code 72.
    let resp = router
        .handle(op(doc! {
            "update": "c",
            "updates": [
                { "q": {}, "u": { "$inc": { "n": 1_i32 } }, "multi": true },
                { "q": { "_id": 1 }, "u": { "$inc": { "n": 1_i32 } } },
            ],
            "ordered": true,
            "lsid": lsid(),
            "txnNumber": 20_i64,
            "$db": "t",
        }))
        .body;
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    let errs = resp.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("index").ok(), Some(0));
    assert_eq!(err.get_i32("code").ok(), Some(72));
    assert_eq!(value(&router, 1, "n"), 0);
    assert_eq!(value(&router, 2, "n"), 0);

    // Unordered batch records code 72 for multi: true and still applies single-doc updates.
    let resp = router
        .handle(op(doc! {
            "update": "c",
            "updates": [
                { "q": {}, "u": { "$inc": { "n": 1_i32 } }, "multi": true },
                { "q": { "_id": 1 }, "u": { "$inc": { "n": 5_i32 } } },
            ],
            "ordered": false,
            "lsid": lsid(),
            "txnNumber": 21_i64,
            "$db": "t",
        }))
        .body;
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(resp.get_i32("n").ok(), Some(1));
    assert_eq!(resp.get_i32("nModified").ok(), Some(1));
    let errs = resp.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1);
    assert_eq!(
        errs[0].as_document().unwrap().get_i32("code").ok(),
        Some(72)
    );
    assert_eq!(value(&router, 1, "n"), 5);
    assert_eq!(value(&router, 2, "n"), 0);

    // Multi-document transactions (autocommit: false) still allow multi: true.
    let sid = lsid();
    let txn_resp = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{ "q": {}, "u": { "$inc": { "n": 1_i32 } }, "multi": true }],
            "lsid": sid.clone(),
            "txnNumber": 22_i64,
            "startTransaction": true,
            "autocommit": false,
            "$db": "t",
        }))
        .body;
    assert_eq!(txn_resp.get("ok"), Some(&Bson::Double(1.0)));
    assert!(txn_resp.get("writeErrors").is_none(), "{txn_resp:?}");
    let commit = router
        .handle(op(doc! {
            "commitTransaction": 1_i32,
            "lsid": sid,
            "txnNumber": 22_i64,
            "autocommit": false,
            "$db": "admin",
        }))
        .body;
    assert_eq!(commit.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(value(&router, 1, "n"), 6);
    assert_eq!(value(&router, 2, "n"), 1);
}
