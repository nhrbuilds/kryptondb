//! The duplicate-key error of every write path, in mongod's own shape.
//!
//! mongod names the plan executor in front of the duplicate-key error of
//! the paths that run through one (probed on 8.3.9 and 9.0.8):
//!
//! * the insert path: bare,
//!   "E11000 duplicate key error collection: <ns> index: <name> dup key: { ... }";
//! * the update path (the update, the upsert and the bulkWrite update op):
//!   "Plan executor error during update :: caused by :: E11000 ...";
//! * findAndModify: a COMMAND error (ok:0.0) that names the
//!   findAndModify executor and carries the codeName.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(r: &Router, body: Document) -> Document {
    r.handle(op(body)).body
}

/// The collection with a UNIQUE index over the key `k`.
fn unique() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1_i32, "k": 1_i32 },
            doc! { "_id": 2_i32, "k": 2_i32 },
        ],
    )
    .unwrap();
    let r = Router::new(e);
    let reply = call(
        &r,
        doc! {
            "createIndexes": "c",
            "indexes": [ { "key": { "k": 1_i32 }, "name": "k_1", "unique": true } ],
            "$db": "t",
        },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    r
}

/// The bulkWrite op entry: the first document of the reply's cursor.
fn op_entry(reply: &Document) -> Document {
    let batch = reply
        .get_document("cursor")
        .and_then(|c| c.get_array("firstBatch"))
        .expect("the cursor batch");
    batch
        .first()
        .and_then(|v| v.as_document())
        .cloned()
        .expect("the op entry")
}

fn write_error(reply: &Document) -> Document {
    reply
        .get_array("writeErrors")
        .expect("writeErrors")
        .first()
        .and_then(|v| v.as_document())
        .cloned()
        .expect("a writeError")
}

/// The insert path: the error is bare, and the writeError carries no
/// codeName (mongod's writeErrors never carry one).
#[test]
fn the_insert_path_answers_a_bare_duplicate_key_error() {
    let r = unique();
    let reply = call(
        &r,
        doc! { "insert": "c", "documents": [ { "_id": 3_i32, "k": 1_i32 } ], "$db": "t" },
    );
    let err = write_error(&reply);
    assert_eq!(err.get("code").and_then(|v| v.as_i32()), Some(11000));
    assert_eq!(
        err.get_str("errmsg").ok(),
        Some("E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 1 }"),
        "{err:?}"
    );
    assert!(err.get("codeName").is_none(), "{err:?}");
    assert!(err.get("keyPattern").is_some(), "{err:?}");
    assert!(err.get("keyValue").is_some(), "{err:?}");
}

/// The update path: the executor names itself in front of the error.
#[test]
fn the_update_path_names_the_plan_executor() {
    let r = unique();
    let reply = call(
        &r,
        doc! { "update": "c", "updates": [ { "q": { "_id": 1_i32 }, "u": { "$set": { "k": 2_i32 } } } ], "$db": "t" },
    );
    let err = write_error(&reply);
    assert_eq!(err.get("code").and_then(|v| v.as_i32()), Some(11000));
    assert_eq!(
        err.get_str("errmsg").ok(),
        Some(
            "Plan executor error during update :: caused by :: E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 2 }"
        ),
        "{err:?}"
    );
    // mongod's writeErrors never carry a codeName.
    assert!(err.get("codeName").is_none(), "{err:?}");
    assert_eq!(
        err.get_document("keyPattern").unwrap().get("k").cloned(),
        Some(Bson::Int32(1)),
        "{err:?}"
    );
}

/// The upsert of the update path: the same executor name.
#[test]
fn the_upsert_path_names_the_plan_executor() {
    let r = unique();
    let reply = call(
        &r,
        doc! { "update": "c", "updates": [ { "q": { "_id": 3_i32 }, "u": { "$set": { "k": 1_i32 } }, "upsert": true } ], "$db": "t" },
    );
    let err = write_error(&reply);
    assert_eq!(err.get("code").and_then(|v| v.as_i32()), Some(11000));
    assert_eq!(
        err.get_str("errmsg").ok(),
        Some(
            "Plan executor error during update :: caused by :: E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 1 }"
        ),
        "{err:?}"
    );
}

/// findAndModify: a COMMAND error that names the findAndModify executor
/// and carries the codeName (the writeErrors never do).
#[test]
fn find_and_modify_answers_a_command_error() {
    let r = unique();
    let reply = call(
        &r,
        doc! { "findAndModify": "c", "query": { "_id": 1_i32 }, "update": { "$set": { "k": 2_i32 } }, "$db": "t" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    assert_eq!(reply.get("code").and_then(|v| v.as_i32()), Some(11000));
    assert_eq!(reply.get_str("codeName").ok(), Some("DuplicateKey"));
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some(
            "Plan executor error during findAndModify :: caused by :: E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 2 }"
        ),
        "{reply:?}"
    );
    assert!(reply.get("keyPattern").is_some(), "{reply:?}");
    assert!(reply.get("keyValue").is_some(), "{reply:?}");
}

/// The findAndModify upsert: the same executor name.
#[test]
fn the_find_and_modify_upsert_names_the_plan_executor() {
    let r = unique();
    let reply = call(
        &r,
        doc! { "findAndModify": "c", "query": { "_id": 3_i32 }, "update": { "$set": { "k": 1_i32 } }, "upsert": true, "$db": "t" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some(
            "Plan executor error during findAndModify :: caused by :: E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 1 }"
        ),
        "{reply:?}"
    );
}

/// The bulkWrite update op: the executor names itself, and the op entry
/// carries no codeName but does carry nModified: 0.
#[test]
fn the_bulk_write_update_op_names_the_plan_executor() {
    let r = unique();
    let reply = call(
        &r,
        doc! {
            "bulkWrite": 1_i32,
            "ops": [ { "update": 0_i32, "filter": { "_id": 1_i32 }, "updateMods": { "$set": { "k": 2_i32 } } } ],
            "nsInfo": [ { "ns": "t.c" } ],
            "$db": "admin",
        },
    );
    assert_eq!(reply.get("nErrors").and_then(|v| v.as_i32()), Some(1));
    let entry = op_entry(&reply);
    assert_eq!(entry.get("code").and_then(|v| v.as_i32()), Some(11000));
    assert_eq!(
        entry.get_str("errmsg").ok(),
        Some(
            "Plan executor error during update :: caused by :: E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 2 }"
        ),
        "{entry:?}"
    );
    assert!(entry.get("codeName").is_none(), "{entry:?}");
    assert_eq!(entry.get("nModified").and_then(|v| v.as_i32()), Some(0));
    assert!(entry.get("keyPattern").is_some(), "{entry:?}");
}

/// The bulkWrite insert op: the error is bare, the entry carries no
/// codeName and no nModified.
#[test]
fn the_bulk_write_insert_op_answers_a_bare_error() {
    let r = unique();
    let reply = call(
        &r,
        doc! {
            "bulkWrite": 1_i32,
            "ops": [ { "insert": 0_i32, "document": { "_id": 3_i32, "k": 1_i32 } } ],
            "nsInfo": [ { "ns": "t.c" } ],
            "$db": "admin",
        },
    );
    assert_eq!(reply.get("nErrors").and_then(|v| v.as_i32()), Some(1));
    let entry = op_entry(&reply);
    assert_eq!(
        entry.get_str("errmsg").ok(),
        Some("E11000 duplicate key error collection: t.c index: k_1 dup key: { k: 1 }"),
        "{entry:?}"
    );
    assert!(entry.get("codeName").is_none(), "{entry:?}");
    assert!(entry.get("nModified").is_none(), "{entry:?}");
}
