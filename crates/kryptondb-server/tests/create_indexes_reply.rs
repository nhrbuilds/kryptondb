//! The `createIndexes` reply carries `createdCollectionAutomatically`, the
//! way mongod's does.
//!
//! mongod says in the reply whether the command created the collection
//! itself (probed on mongod 8.3.9 and 9.0.8, 2026-12-07).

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
