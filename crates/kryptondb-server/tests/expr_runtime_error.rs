//! An `$expr` RUNTIME error is mongod's error, not a non-match.
//!
//! mongod evaluates the expression against each document and raises when
//! the expression fails: a divide by zero fails with "can't $divide by
//! zero" (code 2) and a modulus by zero with "can't $mod by zero" (code
//! 16610). Probed on mongod 8.3.9 on 2026-12-05. An EMPTY collection
//! answers nothing at all — mongod raises the error only when it evaluates
//! the expression on a document.
//!
//! KryptonDB answered an empty result where mongod raised, which is a
//! silent wrong answer: the client cannot tell "nothing matched" from
//! "the expression blew up".

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with_seed() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            { "_id": 1, "x": 10, "y": 2 },
            { "_id": 2, "x": 10, "y": 0 },
        ],
        "$db": "t",
    }));
    router
}

fn router_empty() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    router.handle(op(doc! { "create": "c", "$db": "t" }));
    router
}

/// The error of a reply: its code and its message.
fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => 0,
    };
    (
        code,
        reply.get_str("errmsg").unwrap_or_default().to_string(),
    )
}
/// A divide by zero in an `$expr` fails the find with mongod's code.
#[test]
fn a_divide_by_zero_in_an_expr_fails_the_find() {
    let r = router_with_seed();
    let reply = r
        .handle(op(doc! {
            "find": "c",
            "filter": { "$expr": { "$divide": ["$x", 0] } },
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{reply:?}");
    assert!(msg.contains("$divide by zero"), "{reply:?}");
}

/// A modulus by zero in an `$expr` fails the find with mongod's code.
#[test]
fn a_modulus_by_zero_in_an_expr_fails_the_find() {
    let r = router_with_seed();
    let reply = r
        .handle(op(doc! {
            "find": "c",
            "filter": { "$expr": { "$mod": ["$x", 0] } },
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 16610, "{reply:?}");
    assert!(msg.contains("$mod by zero"), "{reply:?}");
}

/// The count command fails the same way.
#[test]
fn a_divide_by_zero_in_an_expr_fails_the_count() {
    let r = router_with_seed();
    let reply = r
        .handle(op(doc! {
            "count": "c",
            "query": { "$expr": { "$divide": ["$x", 0] } },
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{reply:?}");
    assert!(msg.contains("$divide by zero"), "{reply:?}");
}

/// An aggregation's `$match` fails the same way.
#[test]
fn a_divide_by_zero_in_an_expr_fails_the_aggregation() {
    let r = router_with_seed();
    let reply = r
        .handle(op(doc! {
            "aggregate": "c",
            "pipeline": [
                { "$match": { "$expr": { "$divide": ["$x", 0] } } },
                { "$count": "n" },
            ],
            "cursor": {},
            "$db": "t",
        }))
        .body;
    let (code, msg) = error_of(&reply);
    assert_eq!(code, 2, "{reply:?}");
    assert!(msg.contains("$divide by zero"), "{reply:?}");
}

/// An EMPTY collection answers nothing at all, the way mongod does: the
/// error is raised when the expression is evaluated on a document, and
/// there is none.
#[test]
fn an_expr_error_on_an_empty_collection_answers_nothing() {
    let r = router_empty();
    let reply = r
        .handle(op(doc! {
            "find": "c",
            "filter": { "$expr": { "$divide": ["$x", 0] } },
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let batch = reply
        .get("cursor")
        .and_then(|c| c.as_document())
        .and_then(|c| c.get("firstBatch"))
        .and_then(|b| b.as_array())
        .cloned()
        .unwrap_or_default();
    assert!(batch.is_empty(), "{reply:?}");
}
