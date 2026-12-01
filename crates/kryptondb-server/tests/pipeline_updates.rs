//! Update pipelines (`u: [stages]`): mongod's allowed stage set, the
//! expression semantics of each stage, and the loud failure for a stage
//! mongod does not allow.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn insert(router: &Router, docs: Vec<Document>) -> Document {
    router
        .handle(op(doc! { "insert": "c", "documents": docs, "$db": "t" }))
        .body
}

fn find_one(router: &Router, id: i32) -> Document {
    let resp = router.handle(op(doc! {
        "find": "c", "filter": { "_id": id }, "$db": "t",
    }));
    resp.body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .first()
        .and_then(|v| v.as_document())
        .expect("document")
        .clone()
}

/// `$set` in a pipeline computes the value with the expression evaluator.
#[test]
fn pipeline_set_computes() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(
        &router,
        vec![doc! { "_id": 1_i32, "price": 10_i32, "qty": 3_i32 }],
    );
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "_id": 1_i32 },
                "u": [{ "$set": { "total": { "$multiply": ["$price", "$qty"] } } }],
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let doc = find_one(&router, 1);
    assert_eq!(doc.get_i32("total"), Ok(30));
    // The source fields are untouched.
    assert_eq!(doc.get_i32("price"), Ok(10));
}

/// `$addFields` is the alias of `$set`.
#[test]
fn pipeline_add_fields_alias() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(&router, vec![doc! { "_id": 1_i32, "a": 1_i32 }]);
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "_id": 1_i32 },
                "u": [{ "$addFields": { "b": { "$add": ["$a", 41_i32] } } }],
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(find_one(&router, 1).get_i32("b"), Ok(42));
}

/// `$unset` removes a field (a name or an array of names).
#[test]
fn pipeline_unset_removes() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(
        &router,
        vec![doc! { "_id": 1_i32, "keep": 1_i32, "drop": 2_i32, "drop2": 3_i32 }],
    );
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "_id": 1_i32 },
                "u": [{ "$unset": ["drop", "drop2"] }],
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let doc = find_one(&router, 1);
    assert!(doc.get("drop").is_none());
    assert!(doc.get("drop2").is_none());
    assert_eq!(doc.get_i32("keep"), Ok(1));
}

/// `$replaceRoot`/`$replaceWith` replace the document.
#[test]
fn pipeline_replace_root() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(
        &router,
        vec![doc! { "_id": 1_i32, "inner": { "x": 5_i32 } }],
    );
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "_id": 1_i32 },
                "u": [{ "$replaceRoot": { "newRoot": "$inner" } }],
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let doc = find_one(&router, 1);
    assert_eq!(doc.get_i32("x"), Ok(5));
    assert!(doc.get("inner").is_none());
}

/// `$project` keeps the projected fields and drops the rest.
#[test]
fn pipeline_project_keeps_fields() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(
        &router,
        vec![doc! { "_id": 1_i32, "a": 1_i32, "b": 2_i32, "c": 3_i32 }],
    );
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "_id": 1_i32 },
                "u": [{ "$project": { "a": 1_i32, "doubled": { "$multiply": ["$b", 2_i32] } } }],
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let doc = find_one(&router, 1);
    assert_eq!(doc.get_i32("a"), Ok(1));
    assert_eq!(doc.get_i32("doubled"), Ok(4));
    assert!(doc.get("b").is_none(), "unprojected fields are dropped");
    assert!(doc.get("c").is_none());
}

/// Stages chain: each stage sees the previous one's output.
#[test]
fn pipeline_stages_chain() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(&router, vec![doc! { "_id": 1_i32, "n": 2_i32 }]);
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "_id": 1_i32 },
                "u": [
                    { "$set": { "n": { "$multiply": ["$n", 3_i32] } } },
                    { "$set": { "n": { "$add": ["$n", 1_i32] } } },
                ],
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(find_one(&router, 1).get_i32("n"), Ok(7));
}

/// A stage mongod does not allow in an update pipeline fails loudly with
/// code 40324.
#[test]
fn pipeline_disallowed_stage_fails_loudly() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(&router, vec![doc! { "_id": 1_i32, "n": 1_i32 }]);
    for stage in [
        doc! { "$match": { "n": 1_i32 } },
        doc! { "$group": { "_id": null, "c": { "$sum": 1_i32 } } },
        doc! { "$limit": 1_i32 },
    ] {
        let reply = router
            .handle(op(doc! {
                "update": "c",
                "updates": [{ "q": { "_id": 1_i32 }, "u": [stage] }],
                "$db": "t",
            }))
            .body;
        // A per-statement failure: mongod reports it in writeErrors.
        assert_eq!(
            reply.get("ok"),
            Some(&Bson::Double(1.0)),
            "disallowed stage must fail loudly: {:?}",
            reply
        );
        let errs = reply.get_array("writeErrors").expect("writeErrors");
        assert_eq!(errs.len(), 1, "{:?}", reply);
        let err = errs[0].as_document().unwrap();
        assert_eq!(err.get("code"), Some(&Bson::Int32(40324)), "{:?}", err);
        let msg = err.get_str("errmsg").unwrap_or_default();
        assert!(msg.starts_with("Unrecognized pipeline stage name"), "{msg}");
    }
}

/// A pipeline upsert synthesizes the document from the filter's equality
/// fields and then runs the pipeline.
#[test]
fn pipeline_upsert() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let reply = router
        .handle(op(doc! {
            "update": "c",
            "updates": [{
                "q": { "kind": "book" },
                "u": [{ "$set": { "title": "T", "n": { "$add": [1_i32, 2_i32] } } }],
                "upsert": true,
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let resp = router.handle(op(doc! { "find": "c", "filter": {}, "$db": "t" }));
    let docs = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let d = docs[0].as_document().unwrap();
    assert_eq!(
        d.get_str("kind"),
        Ok("book"),
        "filter equality seeds the doc"
    );
    assert_eq!(d.get_str("title"), Ok("T"));
    assert_eq!(d.get_i32("n"), Ok(3));
}

/// findAndModify accepts a pipeline too.
#[test]
fn find_and_modify_pipeline() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    insert(&router, vec![doc! { "_id": 1_i32, "v": 2_i32 }]);
    let reply = router
        .handle(op(doc! {
            "findAndModify": "c",
            "query": { "_id": 1_i32 },
            "update": [{ "$set": { "v": { "$multiply": ["$v", 10_i32] } } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(find_one(&router, 1).get_i32("v"), Ok(20));
}
