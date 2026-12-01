//! `maxTimeMS` is a running deadline: a command that runs past it aborts
//! with mongod's code 50 (MaxTimeMSExpired, "operation exceeded time
//! limit"), probed against 8.3.9 (probe62). Shapes: 0 and absent mean "no
//! limit"; a wrong type is 14, a fractional double 9, a negative 2.

use std::sync::Arc;

use bson::{doc, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with_corpus() -> Router {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    // 20k docs: an unindexed scan runs well over 1 ms on this engine, so a
    // 1 ms deadline always lands mid-scan (the release scan is ~10 ms).
    let batch: Vec<Document> = (0..20_000)
        .map(|i| doc! { "_id": i, "a": i, "pad": "xxxxxxxx" })
        .collect();
    router.handle(op(doc! {
        "insert": "c",
        "documents": batch,
        "$db": "t",
    }));
    router
}

fn error_of(reply: &Document) -> (i32, String, String) {
    (
        reply.get_i32("code").unwrap_or(0),
        reply.get_str("codeName").unwrap_or("").to_string(),
        reply.get_str("errmsg").unwrap_or("").to_string(),
    )
}

/// A scan past its 1 ms deadline aborts with mongod's 50, on find,
/// aggregate, count and distinct alike.
#[test]
fn max_time_ms_aborts_long_operations() {
    let router = router_with_corpus();
    let cases: Vec<Document> = vec![
        doc! { "find": "c", "filter": { "a": { "$gte": 0 } }, "maxTimeMS": 1_i32, "$db": "t" },
        doc! {
            "aggregate": "c",
            "pipeline": [{ "$match": { "a": { "$gte": 0 } } }],
            "cursor": {},
            "maxTimeMS": 1_i32,
            "$db": "t",
        },
        doc! { "count": "c", "query": { "a": { "$gte": 0 } }, "maxTimeMS": 1_i32, "$db": "t" },
        doc! { "distinct": "c", "key": "a", "query": { "a": { "$gte": 0 } }, "maxTimeMS": 1_i32, "$db": "t" },
    ];
    for cmd in cases {
        let reply = router.handle(op(cmd.clone())).body;
        let (code, code_name, msg) = error_of(&reply);
        assert_eq!(code, 50, "command {cmd:?} → {reply:?}");
        assert_eq!(code_name, "MaxTimeMSExpired", "{reply:?}");
        assert_eq!(msg, "operation exceeded time limit", "{reply:?}");
    }
}

/// 0 and a generous deadline mean "no limit" (mongod: the command completes).
#[test]
fn max_time_ms_zero_and_plenty_complete() {
    let router = router_with_corpus();
    let reply = router
        .handle(op(
            doc! { "count": "c", "query": { "a": 1 }, "maxTimeMS": 0_i32, "$db": "t" },
        ))
        .body;
    assert_eq!(reply.get_f64("ok").unwrap(), 1.0, "{reply:?}");
    let reply = router
        .handle(op(doc! {
            "count": "c",
            "query": { "a": 1 },
            "maxTimeMS": 60000_i32,
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get_f64("ok").unwrap(), 1.0, "{reply:?}");
}

/// mongod's validation shapes (probed: 14 / 9 / 2 with the actual value).
#[test]
fn max_time_ms_validation_matches_mongod() {
    let router = router_with_corpus();
    let cases: Vec<(Document, i32, String)> = vec![
        (
            doc! { "count": "c", "maxTimeMS": "abc", "$db": "t" },
            14,
            "BSON field 'count.maxTimeMS' is the wrong type 'string', expected types '[decimal, long, int, double]'"
                .to_string(),
        ),
        (
            doc! { "count": "c", "maxTimeMS": true, "$db": "t" },
            14,
            "BSON field 'count.maxTimeMS' is the wrong type 'bool', expected types '[decimal, long, int, double]'"
                .to_string(),
        ),
        (
            doc! { "count": "c", "maxTimeMS": 1.5, "$db": "t" },
            9,
            "Expected an integer: maxTimeMS: 1.5".to_string(),
        ),
        (
            doc! { "count": "c", "maxTimeMS": -1_i32, "$db": "t" },
            2,
            "BSON field 'maxTimeMS' value must be >= 0, actual value '-1'".to_string(),
        ),
    ];
    for (cmd, code, msg) in cases {
        let reply = router.handle(op(cmd.clone())).body;
        assert_eq!(reply.get_i32("code").unwrap(), code, "{cmd:?} → {reply:?}");
        assert_eq!(reply.get_str("errmsg").unwrap(), msg, "{cmd:?}");
    }
}

/// mongod rejects a fractional `maxTimeMS` before the command runs, so the
/// answer is the parse error and not the deadline, whatever the load.
#[test]
fn a_fractional_max_time_ms_is_a_parse_error_not_a_deadline() {
    let router = router_with_corpus();
    let reply = router
        .handle(op(doc! { "count": "c", "maxTimeMS": 1.5, "$db": "t" }))
        .body;
    assert_eq!(reply.get_i32("code").unwrap(), 9, "{reply:?}");
    assert_eq!(
        reply.get_str("errmsg").unwrap(),
        "Expected an integer: maxTimeMS: 1.5"
    );
}

/// A deadline is per command: an expired one must not leak into a later
/// command on the same connection thread (the slot is cleared after use).
#[test]
fn expired_deadline_does_not_leak_into_next_command() {
    let router = router_with_corpus();
    let reply = router
        .handle(op(doc! {
            "count": "c",
            "query": { "a": { "$gte": 0 } },
            "maxTimeMS": 1_i32,
            "$db": "t",
        }))
        .body;
    println!("first count reply: {reply:?}");
    assert_eq!(reply.get_i32("code").unwrap(), 50, "{reply:?}");
    // The very next command has no deadline and must complete.
    let reply = router
        .handle(op(doc! { "count": "c", "query": { "a": 1 }, "$db": "t" }))
        .body;
    let n = reply.get_i32("n");
    assert!(n.is_ok(), "next command replied {reply:?}");
    assert_eq!(reply.get_f64("ok").unwrap(), 1.0, "{reply:?}");
    assert_eq!(n.unwrap(), 1, "{reply:?}");
}
