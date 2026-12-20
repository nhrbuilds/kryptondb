//! `createIndex` (singular) is not a command, and `createIndexes` is.
//!
//! mongod 9.0.9 answers `createIndex` with 59 `CommandNotFound` — outside a
//! transaction and inside one alike — because the command does not exist;
//! only the plural takes an index list, and it refuses a request that carries
//! no `indexes` array (40414). Both shapes were probed against the reference.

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
        .insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(engine)
}

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn index_names(router: &Router) -> Vec<String> {
    let reply = call(
        router,
        doc! { "listIndexes": "c", "cursor": {}, "$db": "t" },
    );
    reply
        .get_document("cursor")
        .expect("cursor")
        .get_array("firstBatch")
        .expect("firstBatch")
        .iter()
        .filter_map(|v| v.as_document())
        .map(|d| d.get_str("name").unwrap_or_default().to_string())
        .collect()
}

fn assert_command_not_found(reply: &Document) {
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(59), "{reply:?}");
    assert_eq!(
        reply.get_str("codeName"),
        Ok("CommandNotFound"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg"),
        Ok("no such command: 'createIndex'"),
        "{reply:?}"
    );
}

#[test]
fn the_singular_create_index_is_not_a_command() {
    let r = router();
    for body in [
        doc! { "createIndex": "c", "key": { "a": 1 }, "name": "a_1", "$db": "t" },
        doc! {
            "createIndex": "c",
            "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
            "$db": "t",
        },
        doc! { "createIndex": "c", "key": { "a": 1 }, "name": "a_1", "expireAfterSeconds": 60_i32, "$db": "t" },
    ] {
        let reply = call(&r, body.clone());
        assert_command_not_found(&reply);
    }
    // Nothing was built, so the collection still has only its _id index.
    assert_eq!(index_names(&r), vec!["_id_".to_string()]);
}

#[test]
fn the_singular_create_index_is_not_a_command_inside_a_transaction_either() {
    let r = router();
    let sid = doc! { "id": Bson::String("s1".to_string()) };
    let started = call(
        &r,
        doc! {
            "insert": "c",
            "documents": [{ "_id": 5 }],
            "lsid": sid.clone(),
            "txnNumber": Bson::Int64(4),
            "autocommit": false,
            "startTransaction": true,
            "$db": "t",
        },
    );
    assert_eq!(started.get_f64("ok"), Ok(1.0), "{started:?}");

    let reply = call(
        &r,
        doc! {
            "createIndex": "c",
            "key": { "a": 1 },
            "name": "a_1",
            "lsid": sid.clone(),
            "txnNumber": Bson::Int64(4),
            "autocommit": false,
            "$db": "t",
        },
    );
    assert_command_not_found(&reply);

    // The failed statement poisons the transaction, like any other command
    // error inside one: the commit answers the labelled 251.
    let commit = call(
        &r,
        doc! {
            "commitTransaction": 1_i32,
            "lsid": sid,
            "txnNumber": Bson::Int64(4),
            "autocommit": false,
            "$db": "admin",
        },
    );
    assert_eq!(commit.get_i32("code"), Ok(251), "{commit:?}");
    assert!(commit.get_array("errorLabels").is_ok(), "{commit:?}");
}

#[test]
fn create_indexes_requires_its_indexes_array() {
    // Measured on 9.0.9: the plural is a real command, so its missing
    // required field is an IDL parse failure (40414), not an empty build.
    let r = router();
    let reply = call(&r, doc! { "createIndexes": "c", "$db": "t" });
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(40414), "{reply:?}");
    assert_eq!(
        reply.get_str("codeName"),
        Ok("IDLFailedToParse"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg"),
        Ok("BSON field 'createIndexes.indexes' is missing but a required field"),
        "{reply:?}"
    );
}
