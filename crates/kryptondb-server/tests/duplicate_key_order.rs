//! A unique index refuses a duplicate key in mongod's ORDER.
//!
//! Probed on mongod 8.3.9 on 2026-12-05, with a UNIQUE index on `i` and a
//! validator that wants a string `s`:
//!
//!   * a document with a duplicate unique key is refused with the E11000 of
//!     that index and the key it carries (`{ i: 5 }`);
//!   * a document with BOTH a duplicate unique key and a schema-validation
//!     failure is refused with the VALIDATION error (121): mongod validates
//!     the document before the index builder sees it;
//!   * a document with BOTH a duplicate `_id` and a duplicate unique key is
//!     refused with the `_id_` error: the `_id` index is checked first;
//!   * a document refused for a duplicate key leaves its `_id` free: it
//!     never entered the store, so the next document may claim it.
//!
//! KryptonDB answered the second and the third the other way round: the
//! unique pre-pass ran before the validator and before the `_id` insert,
//! and it kept a per-batch set of the keys the batch had claimed so that a
//! duplicate inside one batch could be caught. The pre-pass is gone: the
//! index insert IS the check (mongod's model), and the keys are extracted
//! once per document, for the check and for the entries alike.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

/// A collection with a UNIQUE index on `i`, a validator that wants a
/// string `s`, and one document in it.
fn router() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    router.handle(op(doc! {
        "create": "c",
        "validator": { "s": { "$type": "string" } },
        "validationLevel": "strict",
        "$db": "t",
    }));
    router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "i": 1 }, "unique": true, "name": "i_1" }],
        "$db": "t",
    }));
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1, "i": 5, "s": "a" }],
        "$db": "t",
    }));
    router
}

/// The write errors of an insert reply: the document's position in the
/// batch, the code and the message.
fn write_errors(reply: &Document) -> Vec<(i64, i32, String)> {
    reply
        .get_array("writeErrors")
        .map(|errors| {
            errors
                .iter()
                .filter_map(|e| {
                    let d = e.as_document()?;
                    let index = match d.get("index") {
                        Some(Bson::Int32(i)) => *i as i64,
                        Some(Bson::Int64(i)) => *i,
                        _ => -1,
                    };
                    let code = match d.get("code") {
                        Some(Bson::Int32(c)) => *c,
                        Some(Bson::Int64(c)) => *c as i32,
                        _ => 0,
                    };
                    Some((
                        index,
                        code,
                        d.get_str("errmsg").unwrap_or_default().to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The number of documents in the collection.
fn count(router: &Router) -> i64 {
    let reply = router.handle(op(doc! { "count": "c", "$db": "t" })).body;
    match reply.get("n") {
        Some(Bson::Int32(n)) => *n as i64,
        Some(Bson::Int64(n)) => *n,
        _ => 0,
    }
}

/// A duplicate unique key is the E11000 of that index, with the key.
#[test]
fn a_duplicate_unique_key_is_the_unique_index_error() {
    let r = router();
    let reply = r
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 2, "i": 5, "s": "b" }],
            "$db": "t",
        }))
        .body;
    let errors = write_errors(&reply);
    assert_eq!(errors.len(), 1, "{reply:?}");
    assert_eq!(errors[0].0, 0, "{reply:?}");
    assert_eq!(errors[0].1, 11000, "{reply:?}");
    assert!(errors[0].2.contains("i_1"), "{reply:?}");
    assert!(errors[0].2.contains("{ i: 5 }"), "{reply:?}");
    assert_eq!(count(&r), 1, "the document was not written");
}

/// A document that fails the validator AND holds a duplicate key is the
/// validation error: mongod validates before the index builder runs.
#[test]
fn a_validation_failure_is_reported_before_a_duplicate_key() {
    let r = router();
    let reply = r
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 3, "i": 5 }],
            "$db": "t",
        }))
        .body;
    let errors = write_errors(&reply);
    assert_eq!(errors.len(), 1, "{reply:?}");
    assert_eq!(errors[0].1, 121, "{reply:?}");
    assert_eq!(count(&r), 1, "the document was not written");
}

/// A document with a duplicate `_id` AND a duplicate unique key is the
/// `_id_` error: the `_id` index is checked first.
#[test]
fn a_duplicate_id_is_reported_before_a_duplicate_unique_key() {
    let r = router();
    let reply = r
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 1, "i": 5, "s": "c" }],
            "$db": "t",
        }))
        .body;
    let errors = write_errors(&reply);
    assert_eq!(errors.len(), 1, "{reply:?}");
    assert_eq!(errors[0].1, 11000, "{reply:?}");
    assert!(errors[0].2.contains("_id_"), "{reply:?}");
    assert_eq!(count(&r), 1, "the document was not written");
}

/// A duplicate key inside one batch is the second document of the batch,
/// and the documents around it are written.
#[test]
fn a_duplicate_key_inside_the_batch_is_the_second_document() {
    let r = router();
    let reply = r
        .handle(op(doc! {
            "insert": "c",
            "documents": [
                { "_id": 10, "i": 900, "s": "d" },
                { "_id": 11, "i": 900, "s": "e" },
                { "_id": 12, "i": 901, "s": "f" },
            ],
            "ordered": false,
            "$db": "t",
        }))
        .body;
    let errors = write_errors(&reply);
    assert_eq!(errors.len(), 1, "{reply:?}");
    assert_eq!(errors[0].0, 1, "{reply:?}");
    assert_eq!(errors[0].1, 11000, "{reply:?}");
    assert_eq!(
        count(&r),
        3,
        "the seed and the two documents that were written"
    );
}

/// A document refused for a duplicate key leaves its `_id` free.
#[test]
fn a_refused_document_releases_its_id() {
    let r = router();
    let reply = r
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 20, "i": 5, "s": "x" }],
            "$db": "t",
        }))
        .body;
    assert_eq!(write_errors(&reply).len(), 1, "{reply:?}");
    let reply = r
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 20, "i": 902, "s": "y" }],
            "$db": "t",
        }))
        .body;
    assert!(write_errors(&reply).is_empty(), "{reply:?}");
    assert_eq!(count(&r), 2);
}
