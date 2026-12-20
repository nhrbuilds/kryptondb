//! The session's transaction state: which numbers are usable and what a
//! command at a number that is not says.
//!
//! mongod 9.0.9 keeps one number per session — the highest it has seen, set by
//! a transaction or a retryable write — and answers by comparing a command's
//! `txnNumber` with it:
//!
//! | shape | answer |
//! |---|---|
//! | a number the session never used (or one above the record) | 251 `NoSuchTransaction` + `TransientTransactionError` |
//! | one below the record | 225 `TransactionTooOld`, no label |
//! | the record's number, already committed | 256 `TransactionCommitted` for a statement or abort, `ok` for a commit retry |
//! | the record's number, already aborted | 251 + the label (batch 9) |
//! | `startTransaction` at the record's number | 117 `ConflictingOperationInProgress` |
//! | `startTransaction` above the record | starts; an open transaction is discarded |
//! | a write command with `txnNumber` and no `autocommit` | a retryable write: replayed with `retriedStmtIds` |
//!
//! Every shape below was measured against the pinned reference over a raw
//! OP_MSG connection (a driver injects its own session and numbers, so the
//! shapes need the wire).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn lsid(name: &str) -> Bson {
    Bson::Document(doc! { "id": Bson::String(name.to_string()) })
}

/// A statement inside a transaction (or one trying to be).
fn statement(router: &Router, sid: &Bson, number: i64, body: Document) -> Document {
    let mut doc = body;
    doc.insert("lsid", sid.clone());
    doc.insert("txnNumber", Bson::Int64(number));
    doc.insert("autocommit", false);
    doc.insert("$db", "t");
    call(router, doc)
}

/// Open a transaction at `number` with an insert of `id`.
fn start(router: &Router, sid: &Bson, number: i64, id: i32) -> Document {
    call(
        router,
        doc! {
            "insert": "c",
            "documents": [{ "_id": id }],
            "lsid": sid.clone(),
            "txnNumber": Bson::Int64(number),
            "autocommit": false,
            "startTransaction": true,
            "$db": "t",
        },
    )
}

fn end(router: &Router, sid: &Bson, number: i64, command: &str) -> Document {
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

fn retryable(router: &Router, sid: &Bson, number: i64, body: Document) -> Document {
    let mut doc = body;
    doc.insert("lsid", sid.clone());
    doc.insert("txnNumber", Bson::Int64(number));
    doc.insert("$db", "t");
    call(router, doc)
}

fn ids(router: &Router) -> Vec<i32> {
    let reply = call(
        router,
        doc! { "find": "c", "filter": {}, "sort": { "_id": 1 }, "$db": "t" },
    );
    reply
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("firstBatch")
        .iter()
        .filter_map(|d| d.as_document()?.get_i32("_id").ok())
        .collect()
}

fn labels(reply: &Document) -> Vec<String> {
    reply
        .get_array("errorLabels")
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn assert_error(reply: &Document, code: i32, code_name: &str, transient: bool) {
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(code), "{reply:?}");
    assert_eq!(reply.get_str("codeName"), Ok(code_name), "{reply:?}");
    let want = if transient {
        vec!["TransientTransactionError".to_string()]
    } else {
        Vec::new()
    };
    assert_eq!(labels(reply), want, "{reply:?}");
}

#[test]
fn a_number_the_session_never_started_is_a_labelled_251() {
    let r = router();
    let sid = lsid("fresh");
    assert_error(
        &statement(&r, &sid, 1, doc! { "find": "c", "filter": {} }),
        251,
        "NoSuchTransaction",
        true,
    );
    assert_error(
        &end(&r, &sid, 1, "commitTransaction"),
        251,
        "NoSuchTransaction",
        true,
    );
    assert_error(
        &end(&r, &sid, 1, "abortTransaction"),
        251,
        "NoSuchTransaction",
        true,
    );
}

#[test]
fn starting_at_the_active_number_is_117_and_a_higher_number_starts_fresh() {
    let r = router();
    let sid = lsid("s1");
    assert_eq!(start(&r, &sid, 1, 1).get_f64("ok"), Ok(1.0));
    // Same number: a transaction is already open there.
    assert_error(
        &start(&r, &sid, 1, 2),
        117,
        "ConflictingOperationInProgress",
        false,
    );
    // A higher number starts a new transaction, and the open one is gone:
    // its insert must never reach the collection.
    assert_eq!(start(&r, &sid, 2, 3).get_f64("ok"), Ok(1.0));
    assert_eq!(end(&r, &sid, 2, "commitTransaction").get_f64("ok"), Ok(1.0));
    assert_eq!(
        ids(&r),
        vec![3],
        "the discarded transaction's write is gone"
    );
    // And the numbers below the record are refused from then on.
    assert_error(
        &statement(&r, &sid, 1, doc! { "find": "c", "filter": {} }),
        225,
        "TransactionTooOld",
        false,
    );
}

#[test]
fn a_lower_number_is_225() {
    let r = router();
    let sid = lsid("s2");
    assert_eq!(start(&r, &sid, 3, 1).get_f64("ok"), Ok(1.0));
    assert_eq!(end(&r, &sid, 3, "commitTransaction").get_f64("ok"), Ok(1.0));
    for reply in [
        start(&r, &sid, 1, 2),
        statement(&r, &sid, 1, doc! { "find": "c", "filter": {} }),
        end(&r, &sid, 1, "commitTransaction"),
        end(&r, &sid, 2, "abortTransaction"),
    ] {
        assert_error(&reply, 225, "TransactionTooOld", false);
    }
}

#[test]
fn a_committed_number_answers_256_but_its_commit_stays_idempotent() {
    let r = router();
    let sid = lsid("s3");
    assert_eq!(start(&r, &sid, 1, 1).get_f64("ok"), Ok(1.0));
    assert_eq!(end(&r, &sid, 1, "commitTransaction").get_f64("ok"), Ok(1.0));
    assert_error(
        &statement(&r, &sid, 1, doc! { "find": "c", "filter": {} }),
        256,
        "TransactionCommitted",
        false,
    );
    assert_error(
        &end(&r, &sid, 1, "abortTransaction"),
        256,
        "TransactionCommitted",
        false,
    );
    assert_eq!(
        end(&r, &sid, 1, "commitTransaction").get_f64("ok"),
        Ok(1.0),
        "a commit retry after a successful commit is idempotent"
    );
    // Starting again at the committed number is still a conflict.
    assert_error(
        &start(&r, &sid, 1, 2),
        117,
        "ConflictingOperationInProgress",
        false,
    );
}

#[test]
fn an_aborted_number_keeps_its_labelled_251() {
    let r = router();
    let sid = lsid("s4");
    assert_eq!(start(&r, &sid, 1, 1).get_f64("ok"), Ok(1.0));
    // A duplicate key inside the transaction aborts it.
    let dup = statement(
        &r,
        &sid,
        1,
        doc! { "insert": "c", "documents": [{ "_id": 1 }] },
    );
    assert!(dup.get_array("writeErrors").is_ok(), "{dup:?}");
    for reply in [
        statement(&r, &sid, 1, doc! { "find": "c", "filter": {} }),
        end(&r, &sid, 1, "commitTransaction"),
        end(&r, &sid, 1, "abortTransaction"),
    ] {
        assert_error(&reply, 251, "NoSuchTransaction", true);
    }
}

#[test]
fn a_number_above_the_record_is_told_apart_from_an_aborted_one_and_changes_nothing() {
    let r = router();
    let sid = lsid("s5");
    assert_eq!(start(&r, &sid, 1, 1).get_f64("ok"), Ok(1.0));
    assert_eq!(end(&r, &sid, 1, "commitTransaction").get_f64("ok"), Ok(1.0));
    // A statement at a number the session never started: the labelled 251,
    // not the committed 256 and not the aborted message.
    let reply = statement(&r, &sid, 2, doc! { "find": "c", "filter": {} });
    assert_error(&reply, 251, "NoSuchTransaction", true);
    // The record did not move: the committed number still answers idempotently.
    assert_eq!(
        end(&r, &sid, 1, "commitTransaction").get_f64("ok"),
        Ok(1.0),
        "a refused future number must not advance the session"
    );
}

#[test]
fn a_retryable_write_replays_and_names_the_statements_it_replayed() {
    let r = router();
    let sid = lsid("rw");
    let insert = |id: i32| doc! { "insert": "c", "documents": [{ "_id": id }] };
    let first = retryable(&r, &sid, 5, insert(10));
    assert_eq!(first.get_f64("ok"), Ok(1.0), "{first:?}");
    assert!(first.get("retriedStmtIds").is_none(), "{first:?}");
    let replay = retryable(&r, &sid, 5, insert(10));
    assert_eq!(replay.get("n"), Some(&Bson::Int32(1)), "{replay:?}");
    assert_eq!(
        replay.get_array("retriedStmtIds"),
        Ok(&vec![Bson::Int32(0)]),
        "{replay:?}"
    );

    // A batch names every statement it replayed.
    let batch =
        |ids: [i32; 2]| doc! { "insert": "c", "documents": [{ "_id": ids[0] }, { "_id": ids[1] }] };
    assert_eq!(
        retryable(&r, &sid, 6, batch([20, 21])).get("n"),
        Some(&Bson::Int32(2))
    );
    let replayed = retryable(&r, &sid, 6, batch([20, 21]));
    assert_eq!(
        replayed.get_array("retriedStmtIds"),
        Ok(&vec![Bson::Int32(0), Bson::Int32(1)]),
        "{replayed:?}"
    );

    // An update replays its counts too, and a delete its own.
    let update =
        doc! { "update": "c", "updates": [{ "q": { "_id": 10 }, "u": { "$set": { "v": 1 } } }] };
    assert_eq!(
        retryable(&r, &sid, 7, update.clone()).get_i32("nModified"),
        Ok(1)
    );
    let replayed = retryable(&r, &sid, 7, update);
    assert_eq!(replayed.get_i32("nModified"), Ok(1), "{replayed:?}");
    assert_eq!(
        replayed.get_array("retriedStmtIds"),
        Ok(&vec![Bson::Int32(0)])
    );
    let delete = doc! { "delete": "c", "deletes": [{ "q": { "_id": 10 }, "limit": 1 }] };
    assert_eq!(retryable(&r, &sid, 8, delete.clone()).get_i32("n"), Ok(1));
    let replayed = retryable(&r, &sid, 8, delete);
    assert_eq!(replayed.get_i32("n"), Ok(1), "{replayed:?}");
    assert_eq!(
        replayed.get_array("retriedStmtIds"),
        Ok(&vec![Bson::Int32(0)])
    );

    // Each statement was applied exactly once.
    assert_eq!(ids(&r), vec![20, 21]);
}

#[test]
fn a_retryable_write_number_is_part_of_the_session_record() {
    let r = router();
    let sid = lsid("rw2");
    assert_eq!(
        retryable(
            &r,
            &sid,
            9,
            doc! { "insert": "c", "documents": [{ "_id": 1 }] }
        )
        .get_f64("ok"),
        Ok(1.0)
    );
    // A transaction cannot be started at the retryable write's number.
    assert_error(
        &start(&r, &sid, 9, 2),
        117,
        "ConflictingOperationInProgress",
        false,
    );
    // Below it, a retryable write is refused the same way a transaction is.
    assert_error(
        &retryable(
            &r,
            &sid,
            8,
            doc! { "insert": "c", "documents": [{ "_id": 3 }] },
        ),
        225,
        "TransactionTooOld",
        false,
    );
    // Above it, a transaction starts normally.
    assert_eq!(start(&r, &sid, 10, 4).get_f64("ok"), Ok(1.0));
    assert_eq!(
        end(&r, &sid, 10, "commitTransaction").get_f64("ok"),
        Ok(1.0)
    );
}

#[test]
fn a_retryable_write_at_a_transaction_number_is_217_and_one_above_takes_the_session() {
    let r = router();
    let sid = lsid("rw3");
    assert_eq!(start(&r, &sid, 5, 1).get_f64("ok"), Ok(1.0));
    // The number was converted into a transaction: a retryable write there
    // cannot be answered without knowing whether the write already ran.
    let reply = retryable(
        &r,
        &sid,
        5,
        doc! { "insert": "c", "documents": [{ "_id": 2 }] },
    );
    assert_error(&reply, 217, "IncompleteTransactionHistory", false);
    // A higher number is a fresh retryable write, and it takes the session
    // from the open transaction (which is discarded, never committed).
    assert_eq!(
        retryable(
            &r,
            &sid,
            6,
            doc! { "insert": "c", "documents": [{ "_id": 3 }] }
        )
        .get_f64("ok"),
        Ok(1.0)
    );
    assert_error(
        &end(&r, &sid, 5, "commitTransaction"),
        225,
        "TransactionTooOld",
        false,
    );
    assert_eq!(ids(&r), vec![3], "the discarded transaction wrote nothing");
}

#[test]
fn transaction_commands_without_their_fields_are_refused_the_way_the_reference_does() {
    let r = router();
    // Nothing at all: not a transaction command.
    let reply = call(&r, doc! { "commitTransaction": 1_i32, "$db": "admin" });
    assert_error(&reply, 125, "CommandFailed", false);
    let reply = call(&r, doc! { "abortTransaction": 1_i32, "$db": "admin" });
    assert_error(&reply, 125, "CommandFailed", false);
    // A session but no number.
    let reply = call(
        &r,
        doc! { "commitTransaction": 1_i32, "lsid": lsid("x"), "$db": "admin" },
    );
    assert_error(&reply, 125, "CommandFailed", false);
    // A number but no session.
    let reply = call(
        &r,
        doc! { "commitTransaction": 1_i32, "txnNumber": Bson::Int64(1), "autocommit": false, "$db": "admin" },
    );
    assert_error(&reply, 72, "InvalidOptions", false);
    // A number and a session but no `autocommit`.
    let reply = call(
        &r,
        doc! { "commitTransaction": 1_i32, "lsid": lsid("x"), "txnNumber": Bson::Int64(1), "$db": "admin" },
    );
    assert_error(&reply, 50768, "NotARetryableWriteCommand", false);
    // A read carrying a number and no `autocommit` is not a retryable write.
    let reply = call(
        &r,
        doc! { "find": "c", "filter": {}, "lsid": lsid("x"), "txnNumber": Bson::Int64(1), "$db": "t" },
    );
    assert_error(&reply, 50768, "NotARetryableWriteCommand", false);
    // `autocommit` without a number.
    let reply = call(
        &r,
        doc! { "find": "c", "filter": {}, "lsid": lsid("x"), "autocommit": false, "$db": "t" },
    );
    assert_error(&reply, 72, "InvalidOptions", false);
    // `startTransaction` without `autocommit`.
    let reply = call(
        &r,
        doc! {
            "insert": "c",
            "documents": [{ "_id": 1 }],
            "lsid": lsid("x"),
            "txnNumber": Bson::Int64(1),
            "startTransaction": true,
            "$db": "t",
        },
    );
    assert_error(&reply, 72, "InvalidOptions", false);
    // `autocommit: true` is never allowed.
    let reply = call(
        &r,
        doc! {
            "insert": "c",
            "documents": [{ "_id": 1 }],
            "lsid": lsid("x"),
            "txnNumber": Bson::Int64(1),
            "autocommit": true,
            "$db": "t",
        },
    );
    assert_error(&reply, 72, "InvalidOptions", false);
}
