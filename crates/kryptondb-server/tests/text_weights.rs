//! The text index `weights` option, the way mongod 8.3.9 reads it.
//!
//! Every expectation here is a value the live mongod 8.3.9 reference
//! produced (probed with createIndexes and listIndexes), not a value this
//! implementation chose.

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

fn insert(router: &Router, coll: &str, docs: Vec<Document>) -> Document {
    router
        .handle(op(doc! { "insert": coll, "documents": docs, "$db": "t" }))
        .body
}

fn find_with(router: &Router, coll: &str, filter: Document, extra: Document) -> Document {
    let mut body = doc! { "find": coll, "filter": filter, "$db": "t" };
    for (k, v) in extra {
        body.insert(k, v);
    }
    router.handle(op(body)).body
}

fn first_batch(reply: &Document) -> Vec<Document> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document().cloned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    let msg = reply.get_str("errmsg").unwrap_or_default().to_string();
    (code, msg)
}

fn scores(reply: &Document) -> Vec<(i32, f64)> {
    reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_document())
                .map(|d| {
                    let id = d.get_i32("_id").unwrap_or_default();
                    let score = d.get("score").and_then(|v| v.as_f64()).unwrap_or_default();
                    (id, score)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

/// mongod converts every numeric weight to an int32, so an integer weight
/// is the ordinary form, and it changes the score (probed 8.3.9).
#[test]
fn an_integer_weight_is_accepted_and_scores() {
    let router = router();
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "a": "alpha", "b": "beta" }],
    );
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{
            "key": { "a": "text", "b": "text" },
            "weights": { "b": 5 },
            "name": "a_text_b_text",
        }],
        "$db": "t",
    }));
    let reply = find_with(
        &router,
        "t",
        doc! { "$text": { "$search": "alpha beta" } },
        doc! { "projection": { "score": { "$meta": "textScore" } } },
    );
    let got = scores(&reply);
    assert_eq!(got.len(), 1, "{:?}", reply);
    assert!((got[0].1 - 6.6).abs() < 1e-12, "score was {}", got[0].1);
}

/// mongod's weight map carries every text field of the key (weight 1), the
/// explicitly weighted fields (even a field that is not in the key), sorted
/// by field name, as int32 (probed 8.3.9).
#[test]
fn the_weights_are_echoed_like_mongod() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "a": "x" }]);
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{
            "key": { "a": "text", "b": "text" },
            "weights": { "b": 7, "zzz": 5 },
            "name": "a_text_b_text",
        }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let batch = first_batch(&reply);
    let text = batch
        .iter()
        .find(|d| d.get_str("name").unwrap_or_default() == "a_text_b_text")
        .expect("the text index");
    let weights = text.get_document("weights").expect("the weights");
    assert_eq!(
        weights.get("a"),
        Some(&Bson::Int32(1)),
        "a key field weighs 1: {:?}",
        weights
    );
    assert_eq!(weights.get("b"), Some(&Bson::Int32(7)), "{:?}", weights);
    assert_eq!(
        weights.get("zzz"),
        Some(&Bson::Int32(5)),
        "a weighted field outside the key keeps its weight: {:?}",
        weights
    );
    let names: Vec<&str> = weights.keys().map(|k| k.as_str()).collect();
    assert_eq!(names, vec!["a", "b", "zzz"], "sorted by field name");
}

/// mongod stores a text index under its internal key and reports THAT
/// key in listIndexes, not the one the client wrote (probed 8.3.9).
#[test]
fn the_index_key_is_mongods_internal_one() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "a": "x" }]);
    router.handle(op(doc! {
        "createIndexes": "t",
        "indexes": [{ "key": { "a": "text" }, "name": "a_text" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let batch = first_batch(&reply);
    let text = batch
        .iter()
        .find(|d| d.get_str("name").unwrap_or_default() == "a_text")
        .expect("the text index");
    let key = text.get_document("key").expect("the key");
    assert_eq!(
        key.get("_fts"),
        Some(&Bson::String("text".into())),
        "{:?}",
        key
    );
    assert_eq!(key.get("_ftsx"), Some(&Bson::Int32(1)), "{:?}", key);
    assert_eq!(key.len(), 2, "{:?}", key);
}

/// Every refusal of a bad weights field, with mongod's code and message
/// (probed against mongod 8.3.9).
#[test]
fn the_refusals_match_mongod() {
    let router = router();
    router.handle(op(doc! { "create": "c", "$db": "t" }));
    // A weight that is not a number at all.
    let reply = router
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "t": "text" }, "name": "tx",
                          "weights": { "t": true } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            67,
            "Error in specification { key: { t: \"text\" }, name: \"tx\", weights: { t: true }, v: 2 } :: caused by :: weight for text index needs numeric type"
                .to_string()
        ),
        "{:?}",
        reply
    );
    // A weight outside the exclusive interval (0, 100000).
    let reply = router
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "t": "text" }, "name": "tx",
                          "weights": { "t": 0 } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            67,
            "Error in specification { key: { t: \"text\" }, name: \"tx\", weights: { t: 0 }, v: 2 } :: caused by :: text index weight must be in the exclusive interval (0,100000) but found: 0"
                .to_string()
        ),
        "{:?}",
        reply
    );
    // A weights field that is neither an object, a string nor an array.
    let reply = router
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "t": "text" }, "name": "tx",
                          "weights": 5 }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            14,
            "Error in specification { key: { t: \"text\" }, name: \"tx\", weights: 5 } :: caused by :: The field 'weights' must be an object, but got int"
                .to_string()
        ),
        "{:?}",
        reply
    );
    // A weights field that is a string instead of an object.
    let reply = router
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "t": "text" }, "name": "tx",
                          "weights": "x" }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            67,
            "Error in specification { key: { t: \"text\" }, name: \"tx\", weights: \"x\", v: 2 } :: caused by :: text index option 'weights' must be an object"
                .to_string()
        ),
        "{:?}",
        reply
    );
    // Weights on an index that is not a text index.
    let reply = router
        .handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "t": 1 }, "name": "tx",
                          "weights": { "t": 5 } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        error_of(&reply),
        (
            67,
            "Error in specification { key: { t: 1 }, name: \"tx\", weights: { t: 5 } } :: caused by :: Invalid index specification { key: { t: 1 }, name: \"tx\", weights: { t: 5 } }; the field 'weights' can only be specified with text indexes"
                .to_string()
        ),
        "{:?}",
        reply
    );
}
