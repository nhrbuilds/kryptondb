//! The `createIndexes` reply carries `createdCollectionAutomatically`, the
//! way mongod's does.
//!
//! mongod says in the reply whether the command created the collection
//! itself (probed on mongod 9.0.9, 2026-12-07).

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
    e.insert_documents("t", "existing", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(e)
}

#[test]
fn the_reply_says_whether_the_collection_was_created() {
    let r = router();
    // The collection exists: the command did not create it.
    let resp = r.handle(op(doc! {
        "createIndexes": "existing",
        "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("createdCollectionAutomatically"),
        Some(&Bson::Boolean(false)),
        "{:?}",
        resp.body
    );
    // The collection does not exist: the command created it.
    let resp = r.handle(op(doc! {
        "createIndexes": "brandnew",
        "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("createdCollectionAutomatically"),
        Some(&Bson::Boolean(true)),
        "{:?}",
        resp.body
    );
}

/// A build that created nothing answers with a note and no
/// `createdCollectionAutomatically`; a partly redundant list notes the
/// indexes that were already there (probed 9.0.9).
#[test]
fn a_redundant_index_list_says_so_instead() {
    let r = router();
    let build = |body: Document| r.handle(op(body)).body;
    assert_eq!(
        build(doc! {
            "createIndexes": "existing",
            "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
            "$db": "t",
        })
        .get("createdCollectionAutomatically"),
        Some(&Bson::Boolean(false))
    );

    // Nothing new to build.
    let reply = build(doc! {
        "createIndexes": "existing",
        "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
        "$db": "t",
    });
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
    assert_eq!(
        reply.get_str("note"),
        Ok("all indexes already exist"),
        "{reply:?}"
    );
    assert!(
        reply.get("createdCollectionAutomatically").is_none(),
        "{reply:?}"
    );
    assert_eq!(reply.get_i32("numIndexesBefore"), Ok(2), "{reply:?}");
    assert_eq!(reply.get_i32("numIndexesAfter"), Ok(2), "{reply:?}");

    // One of the two is new.
    let reply = build(doc! {
        "createIndexes": "existing",
        "indexes": [
            { "key": { "a": 1 }, "name": "a_1" },
            { "key": { "b": 1 }, "name": "b_1" },
        ],
        "$db": "t",
    });
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
    assert_eq!(
        reply.get_str("note"),
        Ok("index already exists"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get("createdCollectionAutomatically"),
        Some(&Bson::Boolean(false)),
        "{reply:?}"
    );
    assert_eq!(reply.get_i32("numIndexesBefore"), Ok(2), "{reply:?}");
    assert_eq!(reply.get_i32("numIndexesAfter"), Ok(3), "{reply:?}");
}
