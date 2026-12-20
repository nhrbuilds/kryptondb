//! What a transaction answers after it was aborted, and the label it carries.
//!
//! mongod 9.0.9 poisons a transaction when a statement inside it fails: the
//! next statement, `commitTransaction` and `abortTransaction` all answer 251
//! `NoSuchTransaction` with the message
//! `Transaction with { txnNumber: N } has been aborted.` and the
//! `TransientTransactionError` label, which is what makes a driver retry the
//! whole transaction. A transaction that was committed or one whose number
//! was never started answers differently and carries no label. Every shape
//! here was probed against the reference before it was written.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "plain", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(engine)
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn session(name: &str) -> Bson {
    Bson::Document(doc! { "id": Bson::String(name.to_string()) })
}

fn insert(router: &Router, sid: &Bson, number: i64, doc: Document, start: bool) -> Document {
    let mut body = doc! {
        "insert": "plain",
        "documents": [doc],
        "lsid": sid.clone(),
        "txnNumber": Bson::Int64(number),
        "autocommit": false,
        "$db": "t",
    };
    if start {
        body.insert("startTransaction", true);
    }
    call(router, body)
}

fn find(router: &Router, sid: &Bson, number: i64) -> Document {
    call(
        router,
        doc! {
            "find": "plain",
            "filter": {},
            "lsid": sid.clone(),
            "txnNumber": Bson::Int64(number),
            "autocommit": false,
            "$db": "t",
        },
    )
}

fn end(router: &Router, command: &str, sid: &Bson, number: i64) -> Document {
    call(
        router,
        doc! {
            command: 1_i32,
            "lsid": sid.clone(),
            "txnNumber": Bson::Int64(number),
            "autocommit": false,
            "$db": "admin",
        },
    )
}

/// The aborted-transaction answer: 251, the reference's message, and the
/// retryable label.
fn assert_aborted(reply: &Document, number: i64) {
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(251), "{reply:?}");
    assert_eq!(
        reply.get_str("codeName"),
        Ok("NoSuchTransaction"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg"),
        Ok(format!("Transaction with {{ txnNumber: {number} }} has been aborted.").as_str()),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_array("errorLabels"),
        Ok(&vec![Bson::String("TransientTransactionError".to_string())]),
        "a driver retries on this label: {reply:?}"
    );
}

#[test]
fn a_statement_error_aborts_the_transaction_and_every_later_answer_carries_the_label() {
    let r = router();
    let sid = session("s1");
    let started = insert(&r, &sid, 3, doc! { "_id": 10, "a": 1 }, true);
    assert_eq!(started.get_f64("ok"), Ok(1.0), "{started:?}");

    // A duplicate key is a writeErrors entry, not a command error, but the
    // server still aborts the transaction behind it.
    let dup = insert(&r, &sid, 3, doc! { "_id": 1, "a": 1 }, false);
    assert_eq!(dup.get_f64("ok"), Ok(1.0), "{dup:?}");
    assert!(
        dup.get_array("writeErrors").is_ok(),
        "the inner failure is a write error: {dup:?}"
    );

    assert_aborted(&find(&r, &sid, 3), 3);
    assert_aborted(&insert(&r, &sid, 3, doc! { "_id": 11 }, false), 3);
    assert_aborted(&end(&r, "commitTransaction", &sid, 3), 3);
    // Aborting a transaction the server already aborted is an error too, not
    // a clean abort: the reference answers the same 251 with the label.
    assert_aborted(&end(&r, "abortTransaction", &sid, 3), 3);

    // None of the transaction's writes may reach the collection.
    let outside = call(&r, doc! { "find": "plain", "filter": {}, "$db": "t" });
    let batch = outside
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("firstBatch");
    assert_eq!(batch.len(), 1, "only the seed document: {outside:?}");
}

#[test]
fn a_ddl_refusal_inside_a_transaction_aborts_it_the_same_way() {
    let r = router();
    let sid = session("s2");
    assert_eq!(
        insert(&r, &sid, 9, doc! { "_id": 20 }, true).get_f64("ok"),
        Ok(1.0)
    );
    // A drop cannot run in a multi-document transaction: 263, no label.
    let drop = call(
        &r,
        doc! {
            "drop": "somewhere",
            "lsid": sid.clone(),
            "txnNumber": Bson::Int64(9),
            "autocommit": false,
            "$db": "t",
        },
    );
    assert_eq!(drop.get_i32("code"), Ok(263), "{drop:?}");
    assert!(drop.get("errorLabels").is_none(), "{drop:?}");
    assert_aborted(&end(&r, "commitTransaction", &sid, 9), 9);
}

#[test]
fn a_client_abort_ends_the_transaction_and_a_later_commit_still_carries_the_label() {
    let r = router();
    let sid = session("s3");
    assert_eq!(
        insert(&r, &sid, 6, doc! { "_id": 30 }, true).get_f64("ok"),
        Ok(1.0)
    );
    assert_eq!(
        end(&r, "abortTransaction", &sid, 6).get_f64("ok"),
        Ok(1.0),
        "the first abort is clean"
    );
    assert_aborted(&end(&r, "commitTransaction", &sid, 6), 6);
    assert_aborted(&end(&r, "abortTransaction", &sid, 6), 6);
}

#[test]
fn an_unknown_transaction_number_carries_the_label() {
    // A session and txnNumber the server never ran names no transaction: the
    // reference answers 251 with the retryable label, and the number is not
    // recorded, so the session's record stays where it was (probed 9.0.9).
    let r = router();
    let reply = find(&r, &session("s4"), 1);
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(251), "{reply:?}");
    assert_eq!(
        reply.get_str("codeName"),
        Ok("NoSuchTransaction"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_array("errorLabels"),
        Ok(&vec![Bson::String("TransientTransactionError".into())]),
        "{reply:?}"
    );
}
